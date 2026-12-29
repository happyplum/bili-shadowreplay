mod av1;
mod interpolation;
mod project_range;

use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use ffmpeg_utils::ffmpeg_command;

use crate::progress::progress_reporter::StageProgress;

use super::super::project_plan::{
    anchor_id, plain_ids, plan_segments, PlanClip, Segment, SegmentLimits, SAMPLE_RATE,
};
use super::cache::*;
use super::filter::*;
use super::segment::*;
use super::*;

fn clip(has_audio: bool, fps: f64) -> RenderClip {
    RenderClip {
        id: String::new(),
        path: PathBuf::from("a.mp4"),
        start: 1.0,
        duration: 2.5,
        has_audio,
        fps,
        file_duration: 0.0,
        volume: 1.0,
    }
}

fn one_segment(durations: &[f64], fps: f64) -> Segment {
    let ids = plain_ids(durations.len());
    let clips: Vec<_> = ids
        .iter()
        .zip(durations)
        .map(|(id, duration)| PlanClip {
            id,
            duration: *duration,
        })
        .collect();
    let mut segments = plan_segments(&clips, fps, SEGMENT_LIMITS);
    assert_eq!(segments.len(), 1);
    segments.remove(0)
}

#[test]
fn portrait_and_square_canvases_fit_the_entire_main_picture() {
    use crate::project::RenderResolution;
    let segment = one_segment(&[2.5], 30.0);
    for resolution in [RenderResolution::Portrait, RenderResolution::Square] {
        let canvas = resolution.dimensions(1920, 1080);
        let filter = concat_filter_for_canvas(
            &[clip(false, 30.0)],
            &segment,
            30.0,
            canvas,
            (false, None),
            false,
        );
        let size = format!("{}:{}", canvas.0, canvas.1);
        assert!(filter.contains(&format!(
                "scale={size}:force_original_aspect_ratio=decrease,pad={size}:(ow-iw)/2:(oh-ih)/2,setsar=1"
            )));
        assert!(!filter.contains("crop"));
    }
}

#[tokio::test]
async fn rotation_metadata_selects_display_dimensions_for_project_canvas() {
    use crate::project::{RenderResolution, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source =
        super::super::clip::encoding_tests::rotated_landscape_source(directory.path()).await;
    let output = directory.path().join("project.mp4");
    let project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            path: source,
            start: 0.0,
            duration: 0.2,
            file_duration: 0.2,
            ..clip(false, 30.0)
        }],
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            resolution: RenderResolution::Original,
            ..Default::default()
        },
        output: &output,
        segment_cache: None,
    };
    render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
        .await
        .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (180, 320));
}

#[test]
fn canvas_dimensions_change_segment_cache_keys() {
    let project = job(vec![clip(false, 30.0)]);
    let segment = one_segment(&[2.5], 30.0);
    let mut render = render_fixture(&project);
    let mut keys = HashSet::new();
    for canvas in [(1920, 1080), (1080, 1920), (1080, 1080)] {
        render.canvas = canvas;
        assert!(keys.insert(render.key(&segment)), "{canvas:?}");
    }
}

#[test]
fn clips_are_normalized_and_joined_in_order() {
    let segment = one_segment(&[2.5, 2.5], 60.0);
    let filter = concat_filter(&[clip(true, 30.0), clip(false, 60.0)], &segment, 60.0);
    // Read from a second before the in point, which is dropped. Both
    // streams of a clip last exactly its timeline duration.
    assert!(filter.contains(
        "[0:v]setpts=PTS+0.000000/TB,fps=60:start_time=0,\
             tpad=stop_mode=clone:stop_duration=3.500000,\
             trim=start_frame=60:end_frame=210,setpts=PTS-STARTPTS,scale=1920:1080"
    ));
    assert!(filter.contains("setsar=1,format=yuv420p[pv0]"));
    assert!(filter.contains("[0:a]aresample=48000:async=1:first_pts=0,atrim=start_sample=48000,"));
    assert!(filter.contains("apad,atrim=end_sample=120000[pa0]"));
    // A clip without audio gets silence of the same length.
    assert!(filter.contains("anullsrc=r=48000:cl=stereo,atrim=end_sample=120000"));
    assert!(!filter.contains("[1:a]"));
    assert!(filter.contains("[pv0][pv1]concat=n=2:v=1:a=0,setpts=(N+0)/60/TB[joined]"));
    assert!(filter.contains("[pa0][pa1]concat=n=2:v=0:a=1[outa]"));
}

#[test]
fn a_part_cut_within_a_clip_goes_on_in_project_time() {
    let mut long = clip(true, 30.0);
    long.duration = 100.0;
    let clips = [PlanClip {
        id: "long",
        duration: 100.0,
    }];
    let segments = plan_segments(&clips, 30.0, SEGMENT_LIMITS);
    assert_eq!(segments.len(), 2);
    let second = &segments[1];
    assert_eq!(second.parts[0].skip, 50.0);
    // 51 s into the file, read from a second before.
    assert_eq!(part_input(&long, second.parts[0].skip), (50.0, 1.0));
    let filter = concat_filter(&[long], second, 30.0);
    assert!(filter.contains("[0:v]setpts=PTS+0.000000/TB,fps=30:start_time=0,"));
    assert!(filter.contains("trim=start_frame=30:end_frame=1530,"));
    assert!(filter.contains("concat=n=1:v=1:a=0,setpts=(N+1500)/30/TB[joined]"));
    // Near the start of a file, only what there is before the in point.
    let mut early = clip(true, 30.0);
    early.start = 0.4;
    assert_eq!(part_input(&early, 0.0), (0.0, 0.4));
    // Past the end of a file of 3 s, from its last two seconds.
    early.file_duration = 3.0;
    assert_eq!(part_input(&early, 4.6), (1.0, 4.0));
    let filter = concat_filter(
        &[early],
        &Segment {
            first_frame: 150,
            cut: 5.0,
            frames: 30,
            samples: 48000,
            parts: vec![crate::ffmpeg::project_plan::Part {
                clip: 0,
                skip: 4.6,
                video_skip: 4.6,
                frames: 30,
                samples: 48000,
            }],
        },
        30.0,
    );
    // Its last frame is padded on to the part.
    assert!(filter.contains(
        "[0:v]setpts=PTS+0.000000/TB,fps=30:start_time=0,\
             tpad=stop_mode=clone:stop_duration=5.000000,\
             trim=start_frame=120:end_frame=150,"
    ));
}

/// Keeps the progress it is given.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<StageProgress>>>);

#[async_trait::async_trait]
impl ProgressReporterTrait for Recorder {
    async fn update(&self, _content: &str) {}
    async fn progress(&self, progress: StageProgress) {
        self.0.lock().unwrap().push(progress);
    }
    async fn finish(&self, _success: bool, _message: &str) {}
}

#[tokio::test]
async fn segments_rendering_at_once_report_one_progress() {
    let recorder = Recorder::default();
    let progress = SegmentProgress::new(&recorder, 2, 10.0);
    let (first, second) = (progress.segment(0, 4.0), progress.segment(1, 6.0));
    let at = |processed: f64, speed: f64| StageProgress {
        stage: "导出切片".to_string(),
        processed,
        total: Some(6.0),
        speed: Some(speed),
    };
    first.progress(at(2.0, 1.5)).await;
    second.progress(at(3.0, 2.0)).await;
    first.finished().await;
    // Past its end, as FFmpeg can report, it counts as done.
    second.progress(at(7.0, 2.5)).await;
    let reported: Vec<_> = recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .map(|progress| (progress.processed, progress.total, progress.speed))
        .collect();
    assert_eq!(
        reported,
        [
            (2.0, Some(10.0), Some(1.5)),
            (5.0, Some(10.0), Some(3.5)),
            // The first reports itself done, and no longer adds its speed.
            (7.0, Some(10.0), Some(2.0)),
            (10.0, Some(10.0), Some(2.5)),
        ]
    );
}

fn timed(id: &str, duration: f64) -> RenderClip {
    RenderClip {
        id: id.to_string(),
        path: PathBuf::from("a.mp4"),
        start: 0.0,
        duration,
        has_audio: true,
        fps: 30.0,
        file_duration: 0.0,
        volume: 1.0,
    }
}

#[test]
fn a_clip_turned_down_sounds_so_in_segments_of_its_own() {
    let segment = one_segment(&[2.5], 30.0);
    let mut quiet = clip(true, 30.0);
    quiet.volume = 0.5;
    let filter = concat_filter(&[quiet], &segment, 30.0);
    assert!(filter.contains("asetpts=PTS-STARTPTS,volume=0.500,apad,"));
    let mut muted = clip(true, 30.0);
    muted.volume = 0.0;
    let filter = concat_filter(&[muted], &segment, 30.0);
    assert!(filter.contains("anullsrc") && !filter.contains("[0:a]"));

    let key = |volume: f64| {
        let mut clip = clip(true, 30.0);
        clip.volume = volume;
        keys(&job(vec![clip]))
    };
    assert_eq!(key(0.5), key(0.5));
    assert_ne!(key(0.5), key(1.0));
}

#[test]
fn changing_output_settings_invalidates_cached_segments() {
    let mut project = job(vec![clip(true, 30.0)]);
    let original = keys(&project);
    project.render_settings.priority = crate::project::EncodingPriority::Quality;
    let high = keys(&project);
    assert_ne!(original, high);
    project.render_settings.bitrate_kbps = 12_000;
    let bitrate = keys(&project);
    assert_ne!(high, bitrate);
    project.render_settings.codec = crate::project::VideoCodec::H264;
    assert_ne!(bitrate, keys(&project));
    let codec = keys(&project);
    project.render_settings.resolution = crate::project::RenderResolution::FullHd1080p;
    assert_ne!(codec, keys(&project));
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn selected_output_settings_render_and_replace_cached_video() {
    use crate::project::{EncodingPriority, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.mp4");
    let output = directory.path().join("output.mp4");
    let cache = directory.path().join("segments");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=1",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &source,
    )
    .await;
    let mut project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            id: "clip".into(),
            path: source,
            start: 0.0,
            duration: 1.0,
            has_audio: false,
            fps: 30.0,
            file_duration: 1.0,
            volume: 1.0,
        }],
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            priority: EncodingPriority::Quality,
            bitrate_kbps: 10_000,
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
    };
    async fn render(project: &ProjectRender<'_>) -> RenderStats {
        render_with_encoder(&NoopReporter, project, SEGMENT_LIMITS, "libx264")
            .await
            .unwrap()
    }
    assert_eq!(render(&project).await.reused, 0);
    assert_eq!(render(&project).await.reused, 1);
    project.render_settings.bitrate_kbps = 4000;
    assert_eq!(render(&project).await.reused, 0);
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (320, 180));
    assert!((metadata.duration - 1.0).abs() < 0.1);
}

#[tokio::test]
async fn portrait_project_resolution_switches_to_landscape_1080p_with_pillarboxing() {
    use crate::project::{RenderResolution, RenderSettings, VideoCodec};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("portrait.mp4");
    let output = directory.path().join("output.mp4");
    let cache = directory.path().join("segments");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=white:s=180x320:r=30:d=0.2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &source,
    )
    .await;
    let mut project = ProjectRender {
        fps: 30.0,
        clips: vec![RenderClip {
            id: "portrait".into(),
            path: source,
            start: 0.0,
            duration: 0.2,
            has_audio: false,
            fps: 30.0,
            file_duration: 0.2,
            volume: 1.0,
        }],
        render_settings: RenderSettings {
            codec: VideoCodec::H264,
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
    };
    for (resolution, dimensions) in [
        (RenderResolution::Original, (180, 320)),
        (RenderResolution::Square, (1080, 1080)),
        (RenderResolution::Portrait, (1080, 1920)),
        (RenderResolution::FullHd1080p, (1920, 1080)),
    ] {
        project.render_settings.resolution = resolution;
        let stats = render_with_encoder(&NoopReporter, &project, SEGMENT_LIMITS, "libx264")
            .await
            .unwrap();
        assert_eq!(stats.reused, 0);
        let probe = ffmpeg_utils::probe_media(&output).await.unwrap();
        assert_eq!((probe.metadata.width, probe.metadata.height), dimensions);
        assert_eq!(probe.display_dimensions, dimensions);
    }

    // Decode independently and verify the portrait fills the canvas height,
    // remains centered at its original aspect ratio, and has black side bars.
    let frame = ffmpeg_command()
        .arg("-i")
        .arg(&output)
        .args([
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        frame.status.success(),
        "{}",
        String::from_utf8_lossy(&frame.stderr)
    );
    assert_eq!(frame.stdout.len(), 1920 * 1080 * 3);
    let pixel = |x: usize, y: usize| &frame.stdout[(y * 1920 + x) * 3..][..3];
    for y in [10, 540, 1070] {
        for x in [10, 640, 1280, 1910] {
            assert!(pixel(x, y).iter().all(|channel| *channel < 10));
        }
        for x in [680, 960, 1240] {
            assert!(pixel(x, y).iter().all(|channel| *channel > 240));
        }
    }
}

fn silent_clip(duration: f64) -> RenderClip {
    RenderClip {
        path: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/ffmpeg_utils/src/video_frame/fixtures/seek.mp4"),
        start: 0.0,
        duration,
        file_duration: 1.1,
        ..clip(false, 10.0)
    }
}

#[tokio::test]
async fn native_generated_segments_keep_exact_pcm_cache_and_previous_export_without_cli() {
    assert_generated_segments(hwaccel::RenderPipeline::cpu("libx264")).await;
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[tokio::test]
#[ignore = "Requires a Vulkan Video GPU and the FFmpeg 9 SDK"]
async fn native_gpu_project_segments_keep_audio_cache_and_previous_export() {
    #[cfg(target_os = "windows")]
    let encoders = ["h264_vulkan", "hevc_vulkan"];
    #[cfg(target_os = "macos")]
    let encoders = ["h264_videotoolbox", "hevc_videotoolbox"];
    for encoder in encoders {
        eprintln!("native_gpu_project backend=vulkan encoder={encoder}");
        assert_generated_segments(hwaccel::RenderPipeline::gpu(encoder)).await;
    }
}

async fn assert_generated_segments(pipeline: hwaccel::RenderPipeline) {
    let encoder = pipeline.encoder;
    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("cache [项目]'s");
    let output = directory.path().join("export.mp4");
    let mut project = ProjectRender {
        fps: DEFAULT_FPS,
        clips: vec![silent_clip(0.2)],
        render_settings: crate::project::RenderSettings {
            resolution: crate::project::RenderResolution::FullHd1080p,
            codec: if encoder.starts_with("hevc_") {
                crate::project::VideoCodec::Hevc
            } else {
                crate::project::VideoCodec::H264
            },
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
    };
    let limits = SegmentLimits {
        seconds: 0.1,
        parts: 16,
    };
    let first =
        render_with_pipeline_and_resources(&NoopReporter, &project, limits, pipeline, Vec::new())
            .await
            .unwrap();
    assert_eq!(
        first,
        RenderStats {
            segments: 2,
            reused: 0
        }
    );
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (1920, 1080));
    assert_eq!(
        metadata.video_codec,
        if encoder.starts_with("hevc_") {
            "hevc"
        } else {
            "h264"
        }
    );
    assert_eq!(metadata.audio_codec, "aac");
    assert!((metadata.duration - 0.2).abs() < 1e-6);
    let mut wavs = 0;
    for entry in std::fs::read_dir(&cache).unwrap() {
        let path = entry.unwrap().path();
        assert!(is_segment_file(path.file_name().unwrap()));
        if path.extension().is_some_and(|extension| extension == "wav") {
            wavs += 1;
            let mut reader = hound::WavReader::open(path).unwrap();
            assert_eq!(reader.spec().sample_rate, 48_000);
            assert_eq!(reader.spec().channels, 2);
            assert_eq!(reader.spec().bits_per_sample, 16);
            assert_eq!(reader.spec().sample_format, hound::SampleFormat::Int);
            assert_eq!(reader.duration(), 4_800);
            assert!(reader.samples::<i16>().all(|sample| sample.unwrap() == 0));
        }
    }
    assert_eq!(wavs, 2);
    let again =
        render_with_pipeline_and_resources(&NoopReporter, &project, limits, pipeline, Vec::new())
            .await
            .unwrap();
    assert_eq!(
        again,
        RenderStats {
            segments: 2,
            reused: 2
        }
    );
    let previous = std::fs::read(&output).unwrap();
    project.clips[0].path = directory.path().join("missing.mp4");
    assert!(render_with_pipeline_and_resources(
        &NoopReporter,
        &project,
        limits,
        pipeline,
        Vec::new()
    )
    .await
    .is_err());
    assert_eq!(std::fs::read(&output).unwrap(), previous);
    assert!(std::fs::read_dir(&cache)
        .unwrap()
        .all(|entry| is_segment_file(&entry.unwrap().file_name())));
}

#[tokio::test]
async fn cancelled_native_project_cleans_worker_assets_and_keeps_previous_export_without_cli() {
    assert_cancelled_native_project(hwaccel::RenderPipeline::cpu("libx264")).await;
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
#[tokio::test]
#[ignore = "Requires a Vulkan Video GPU and the FFmpeg 9 SDK"]
async fn native_gpu_project_cancellation_keeps_previous_export_and_releases_assets() {
    #[cfg(target_os = "windows")]
    let encoders = ["h264_vulkan", "hevc_vulkan"];
    #[cfg(target_os = "macos")]
    let encoders = ["h264_videotoolbox", "hevc_videotoolbox"];
    for encoder in encoders {
        eprintln!("native_gpu_cancel backend=vulkan encoder={encoder}");
        assert_cancelled_native_project(hwaccel::RenderPipeline::gpu(encoder)).await;
    }
}

async fn assert_cancelled_native_project(pipeline: hwaccel::RenderPipeline) {
    #[derive(Clone)]
    struct PauseOnProgress(Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>);
    #[async_trait]
    impl ProgressReporterTrait for PauseOnProgress {
        async fn update(&self, _: &str) {}
        async fn finish(&self, _: bool, _: &str) {}
        async fn progress(&self, _: StageProgress) {
            if let Some(ready) = self.0.lock().unwrap().take() {
                let _ = ready.send(());
            }
            std::future::pending::<()>().await;
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let cache = directory.path().join("cache");
    let output = directory.path().join("export.mp4");
    std::fs::write(&output, b"previous export").unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (render_output, render_cache) = (output.clone(), cache.clone());
    let task = tokio::spawn(async move {
        let project = ProjectRender {
            fps: DEFAULT_FPS,
            clips: vec![silent_clip(60.0)],
            render_settings: crate::project::RenderSettings {
                resolution: crate::project::RenderResolution::FullHd1080p,
                codec: crate::project::VideoCodec::H264,
                ..Default::default()
            },
            output: &render_output,
            segment_cache: Some(&render_cache),
        };
        render_with_pipeline_and_resources(
            &PauseOnProgress(Arc::new(Mutex::new(Some(ready)))),
            &project,
            SEGMENT_LIMITS,
            pipeline,
            Vec::new(),
        )
        .await
    });
    let observed = tokio::time::timeout(std::time::Duration::from_secs(20), started).await;
    task.abort();
    let stopped = task.await;
    assert!(
        matches!(&stopped, Err(error) if error.is_cancelled()),
        "unexpected render exit: {stopped:?}"
    );
    observed
        .expect("native project did not report progress")
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if std::fs::read_dir(&cache)
                .unwrap()
                .all(|entry| is_segment_file(&entry.unwrap().file_name()))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("cancelled worker left partial files or graph assets");
    assert_eq!(std::fs::read(&output).unwrap(), b"previous export");
}

fn job(clips: Vec<RenderClip>) -> ProjectRender<'static> {
    ProjectRender {
        fps: output_fps(&clips),
        clips,
        render_settings: crate::project::RenderSettings::default(),
        output: Path::new("out.mp4"),
        segment_cache: None,
    }
}

fn render_fixture<'a>(job: &'a ProjectRender<'a>) -> Render<'a> {
    Render {
        job,
        directory: Path::new("."),
        resource: None,
        canvas: (1920, 1080),
        pipeline: hwaccel::RenderPipeline::cpu("libx264"),
        motion: motion::Motion::default(),
        motion_key: None,
        files: HashMap::new(),
    }
}

fn keys(job: &ProjectRender) -> Vec<String> {
    let render = render_fixture(job);
    let fps = job.fps;
    let clips: Vec<_> = job
        .clips
        .iter()
        .map(|clip| PlanClip {
            id: &clip.id,
            duration: clip.duration,
        })
        .collect();
    plan_segments(&clips, fps, SEGMENT_LIMITS)
        .iter()
        .map(|segment| render.key(segment))
        .collect()
}

#[test]
fn segments_moved_by_whole_frames_keep_their_keys() {
    let ids = [
        anchor_id(0),
        plain_ids(1)[0].clone(),
        anchor_id(100),
        plain_ids(2)[1].clone(),
    ];
    let clips = |before: Option<f64>, split: f64| {
        let mut clips: Vec<_> = ids
            .iter()
            .zip([split, 5.0 - split, 2.5, 1.5])
            .map(|(id, duration)| timed(id, duration))
            .collect();
        if let Some(duration) = before {
            clips.insert(0, timed(&plain_ids(3)[2], duration));
        }
        clips
    };
    // Two segments: the clips from 0 s and from 5 s.
    let first = keys(&job(clips(None, 2.0)));
    assert_eq!(first.len(), 2);
    let moved = keys(&job(clips(Some(1.0), 2.0)));
    assert_eq!(&moved[1..], &first[..]);

    // Only the prefix gains samples. Both following segments still render
    // the same source ranges with the same per-clip frame and sample counts.
    let nudged = keys(&job(clips(Some(1.0137), 2.0)));
    assert_ne!(nudged[0], moved[0]);
    assert_eq!(&nudged[1..], &first[..]);

    // At a 2.01 s cut, the same nudge pushes the cut across the nearest
    // 30 fps tick. The first segment still totals 150 frames, but the two
    // clips now supply 61 and 89 frames instead of 60 and 90.
    let split = keys(&job(clips(Some(1.0), 2.01)));
    let shifted = keys(&job(clips(Some(1.0137), 2.01)));
    assert_ne!(shifted[1], split[1]);
    assert_eq!(shifted[2], split[2]);

    // Moving one audio sample across the cut leaves every frame and both
    // segment lengths unchanged. Only the first segment needs new sound.
    let resliced = keys(&job(clips(None, 2.0 + 1.0 / SAMPLE_RATE)));
    assert_ne!(resliced[0], first[0]);
    assert_eq!(resliced[1], first[1]);

    // A trim in the second segment should not invalidate the first one.
    let mut trimmed = clips(None, 2.0);
    trimmed[2].start = 0.25;
    let changed = keys(&job(trimmed));
    assert_eq!(changed[0], first[0]);
    assert_ne!(changed[1], first[1]);
}

#[tokio::test]
async fn only_the_segments_of_a_render_stay_before_it_writes_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let (kept, other) = ("a".repeat(32), "b".repeat(32));
    for name in [
        format!("{kept}.mp4"),
        format!("{kept}.wav"),
        format!("{other}.mp4"),
        format!("{other}.wav"),
        format!("image-{}.png", "c".repeat(32)),
        "segment0.txt".to_string(),
    ] {
        std::fs::write(directory.path().join(name), b"x").unwrap();
    }
    let segments: HashSet<&str> = [kept.as_str()].into_iter().collect();
    clean_cache(directory.path(), &segments, CacheKeep::BeforeRender).await;
    let mut left: Vec<_> = std::fs::read_dir(directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [
            format!("{kept}.mp4"),
            format!("{kept}.wav"),
            format!("image-{}.png", "c".repeat(32)),
            "segment0.txt".to_string(),
        ]
    );
}

#[tokio::test]
async fn the_cache_cleanup_after_a_render_keeps_and_marks_only_what_it_used() {
    let directory = tempfile::tempdir().unwrap();
    let (used, other) = ("a".repeat(32), "b".repeat(32));
    let old = UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    // (name, stays, marked used), covering names that only look like cache
    // files: a key of another length or not hex, and other extensions.
    let files = [
        (format!("{used}.mp4"), true, true),
        (format!("{used}.wav"), true, true),
        (format!("{other}.mp4"), false, false),
        (format!("{other}.wav"), false, false),
        ("e".repeat(31) + ".mp4", true, false),
        ("z".repeat(32) + ".mp4", true, false),
        (format!("{used}.mkv"), true, false),
        (format!("image-{}.jpg", "c".repeat(32)), true, false),
        ("segment0.txt".to_string(), true, false),
    ];
    for (name, _, _) in &files {
        let path = directory.path().join(name);
        std::fs::write(&path, b"x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let segments: HashSet<&str> = [used.as_str()].into_iter().collect();
    clean_cache(directory.path(), &segments, CacheKeep::AfterRender).await;
    for (name, stays, marked) in files {
        let path = directory.path().join(&name);
        assert_eq!(path.exists(), stays, "{name}");
        if stays {
            // The filesystem may round the old time, so only a change far
            // larger than that counts as marking the file used.
            let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
            assert_eq!(
                modified > old + std::time::Duration::from_secs(60),
                marked,
                "{name}"
            );
        }
    }
}

#[tokio::test]
async fn segment_caches_beyond_the_limit_go_least_recently_used_first() {
    let root = tempfile::tempdir().unwrap();
    let now = std::time::SystemTime::now();
    for (name, age) in [("old", 300), ("newer", 100), ("current", 400)] {
        let directory = root.path().join(name);
        std::fs::create_dir(&directory).unwrap();
        let file = directory.join("segment.mp4");
        std::fs::write(&file, vec![0; 300]).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(now - std::time::Duration::from_secs(age))
            .unwrap();
    }
    let current = root.path().join("current");
    let left = || {
        let mut names: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    // Rendered long ago, used now: it is the most recently used.
    let reused = root.path().join("old").join("segment.mp4");
    mark_used(&reused);
    let age = std::fs::metadata(&reused).unwrap().modified().unwrap();
    assert!(now.duration_since(age).unwrap_or_default().as_secs() < 5);
    limit_segment_caches(root.path(), &current, 700).await;
    assert_eq!(left(), ["current", "old"]);
    // The current project's stays, even over the limit.
    limit_segment_caches(root.path(), &current, 100).await;
    assert_eq!(left(), ["current"]);
}

#[test]
fn frame_rate_follows_the_fastest_clip_within_limits() {
    assert_eq!(output_fps(&[clip(true, 25.0), clip(true, 29.97)]), 29.97);
    assert_eq!(output_fps(&[clip(true, 120.0)]), 60.0);
    assert_eq!(output_fps(&[clip(true, 0.0)]), DEFAULT_FPS);
}

#[derive(Clone)]
struct NoopReporter;

#[async_trait::async_trait]
impl ProgressReporterTrait for NoopReporter {
    async fn update(&self, _content: &str) {}
    async fn finish(&self, _success: bool, _message: &str) {}
}

async fn run_ffmpeg(args: &[&str], output: &Path) {
    let result = ffmpeg_command()
        .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
        .args(args)
        .arg("-y")
        .arg(output)
        .output()
        .await
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// Average RGB of the frame at `seconds`, scaled down to one pixel.
async fn average_color(file: &Path, seconds: f64) -> [u8; 3] {
    let result = ffmpeg_command()
        .args(["-v", "error", "-ss", &seconds.to_string(), "-i"])
        .arg(file)
        .args([
            "-frames:v",
            "1",
            "-vf",
            "crop=iw/2:ih/2,scale=1:1",
            "-f",
            "rawvideo",
        ])
        .args(["-pix_fmt", "rgb24", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    [result.stdout[0], result.stdout[1], result.stdout[2]]
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn a_clip_longer_than_its_file_keeps_its_timeline_length() {
    let directory = tempfile::tempdir().unwrap();
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let output = directory.path().join("out.mp4");
    let clip = |path: &Path, duration: f64, has_audio: bool| RenderClip {
        id: String::new(),
        path: path.to_path_buf(),
        start: 0.0,
        duration,
        has_audio,
        fps: 30.0,
        file_duration: 2.0,
        volume: 1.0,
    };
    // The timeline allows a clip to end a little after its file.
    render_project_with_resources(
        &NoopReporter,
        ProjectRender {
            fps: 30.0,
            clips: vec![clip(&red, 2.4, true), clip(&blue, 2.0, false)],
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        Vec::new(),
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 4.4).abs() < 0.1,
        "{}",
        metadata.duration
    );
    // The second clip starts where the timeline puts it, not early.
    let padded = average_color(&output, 2.2).await;
    assert!(padded[0] > 150 && padded[2] < 80, "{padded:?}");
    let second = average_color(&output, 2.6).await;
    assert!(second[2] > 150 && second[0] < 80, "{second:?}");

    // Far longer than its file, in segments of 1.5 s: those after the
    // file's end still show its last frame.
    render_in_segments(
        &NoopReporter,
        &ProjectRender {
            fps: 30.0,
            clips: vec![clip(&red, 6.0, true), clip(&blue, 2.0, false)],
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        SegmentLimits {
            seconds: 1.5,
            parts: 16,
        },
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 8.0).abs() < 0.1,
        "{}",
        metadata.duration
    );
    for seconds in [3.2, 5.5] {
        let held = average_color(&output, seconds).await;
        assert!(held[0] > 150 && held[2] < 80, "{seconds} s: {held:?}");
    }
    let second = average_color(&output, 6.5).await;
    assert!(second[2] > 150 && second[0] < 80, "{second:?}");
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn cuts_between_frames_keep_later_clips_on_the_timeline() {
    let directory = tempfile::tempdir().unwrap();
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let output = directory.path().join("out.mp4");
    // Twenty clips of 30.6 frames, red and blue in turn.
    let clips = (0..20)
        .map(|index| RenderClip {
            id: String::new(),
            path: if index % 2 == 0 { &red } else { &blue }.clone(),
            start: 0.0,
            duration: 1.02,
            has_audio: index % 2 == 0,
            fps: 30.0,
            file_duration: 2.0,
            volume: 1.0,
        })
        .collect();
    render_project_with_resources(
        &NoopReporter,
        ProjectRender {
            fps: 30.0,
            clips,
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        Vec::new(),
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 20.4).abs() < 0.05,
        "{}",
        metadata.duration
    );
    // The last clip, blue, starts at 19.38 s as on the timeline.
    let before = average_color(&output, 19.33).await;
    assert!(before[0] > 150 && before[2] < 80, "{before:?}");
    let after = average_color(&output, 19.43).await;
    assert!(after[2] > 150 && after[0] < 80, "{after:?}");
}

/// Render 1-3 s of a red 30 FPS clip and 0.5-2.5 s of a larger blue
/// 60 FPS clip without audio, then check the joined result.
async fn render_two_clips(limits: SegmentLimits) {
    let directory = tempfile::Builder::new()
        .prefix("project [it's]")
        .tempdir()
        .unwrap();
    let red = directory.path().join("red clip.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=640x360:r=60:d=3",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let output = directory.path().join("out.mp4");
    render_in_segments(
        &NoopReporter,
        &ProjectRender {
            fps: 60.0,
            clips: vec![
                RenderClip {
                    id: String::new(),
                    path: red.clone(),
                    start: 1.0,
                    duration: 2.0,
                    has_audio: true,
                    fps: 30.0,
                    file_duration: 4.0,
                    volume: 1.0,
                },
                RenderClip {
                    id: String::new(),
                    path: blue.clone(),
                    start: 0.5,
                    duration: 2.0,
                    has_audio: false,
                    fps: 60.0,
                    file_duration: 3.0,
                    volume: 1.0,
                },
            ],
            render_settings: crate::project::RenderSettings::default(),
            output: &output,
            segment_cache: None,
        },
        limits,
    )
    .await
    .unwrap();
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert_eq!((metadata.width, metadata.height), (320, 180));
    assert_eq!(metadata.fps, 60.0);
    assert!(!metadata.audio_codec.is_empty());
    assert!(
        (metadata.duration - 4.0).abs() < 0.1,
        "{}",
        metadata.duration
    );
    let first = average_color(&output, 1.0).await;
    assert!(first[0] > 150 && first[2] < 80, "{first:?}");
    let second = average_color(&output, 3.0).await;
    assert!(second[2] > 150 && second[0] < 80, "{second:?}");
}

/// Average RGB of the `width`×`height` area at `x`, `y` in the frame at `seconds`.
async fn area_color(file: &Path, seconds: f64, [x, y, width, height]: [u32; 4]) -> [u8; 3] {
    let result = ffmpeg_command()
        .args(["-v", "error", "-ss", &seconds.to_string(), "-i"])
        .arg(file)
        .args(["-frames:v", "1", "-vf"])
        .arg(format!("crop={width}:{height}:{x}:{y},scale=1:1"))
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    [result.stdout[0], result.stdout[1], result.stdout[2]]
}

/// Mean volume in dB of `duration` seconds of sound from `seconds` on.
async fn mean_volume(file: &Path, seconds: f64, duration: f64) -> f64 {
    let result = ffmpeg_command()
        .args([
            "-hide_banner",
            "-nostdin",
            "-ss",
            &seconds.to_string(),
            "-t",
        ])
        .arg(duration.to_string())
        .arg("-i")
        .arg(file)
        .args(["-af", "volumedetect", "-f", "null", "-"])
        .output()
        .await
        .unwrap();
    let log = String::from_utf8_lossy(&result.stderr);
    log.lines()
        .find_map(|line| line.split("mean_volume: ").nth(1))
        .and_then(|value| value.trim_end_matches(" dB").trim().parse().ok())
        .unwrap_or_else(|| panic!("no volume in {log}"))
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn ffmpeg_renders_trimmed_clips_on_one_canvas() {
    render_two_clips(SEGMENT_LIMITS).await;
}

/// The grey of every frame of `file`, its luma averaged.
async fn frame_greys(file: &Path) -> Vec<u8> {
    let result = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-vf", "extractplanes=y,scale=1:1", "-f", "rawvideo", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    result.stdout
}

/// The sound of `file`, mono.
async fn mono_samples(file: &Path) -> Vec<u8> {
    let result = ffmpeg_command()
        .args(["-v", "error", "-i"])
        .arg(file)
        .args(["-map", "0:a", "-ac", "1", "-f", "s16le", "-"])
        .output()
        .await
        .unwrap();
    assert!(result.status.success());
    result.stdout
}

/// The sound of `file`, mono, as samples.
async fn mono(file: &Path) -> Vec<i16> {
    mono_samples(file)
        .await
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes(*pair))
        .collect()
}

#[tokio::test]
async fn project_segments_keep_picture_and_audio_across_input_format_changes() {
    let directory = tempfile::tempdir().unwrap();
    let part = directory.path().join("part.ts");
    let mut recording = Vec::new();
    // One recording switches to portrait and back. The second segment seeks
    // into preroll, so a converter reset must not reset fps or trim.
    for (start, color, size) in [
        ("30", "red", "320x180"),
        ("31", "blue", "180x320"),
        ("32", "red", "320x180"),
    ] {
        run_ffmpeg(
            &[
                "-f",
                "lavfi",
                "-i",
                &format!("color={color}:s={size}:r=24:d=1"),
                "-f",
                "lavfi",
                "-i",
                "sine=sample_rate=48000:duration=1",
                "-c:v",
                "libx264",
                "-c:a",
                "aac",
                "-output_ts_offset",
                start,
            ],
            &part,
        )
        .await;
        recording.extend(std::fs::read(&part).unwrap());
    }
    std::fs::write(&part, recording).unwrap();
    let source = directory.path().join("clip.mp4");
    run_ffmpeg(&["-i", part.to_str().unwrap(), "-c", "copy"], &source).await;
    let output = directory.path().join("out.mp4");
    let main = RenderClip {
        path: source,
        start: 0.25,
        duration: 2.5,
        file_duration: 3.,
        ..clip(true, 24.)
    };
    let project = ProjectRender {
        fps: 24.,
        output: &output,
        ..job(vec![main])
    };
    let stats = render_with_encoder(
        &NoopReporter,
        &project,
        SegmentLimits {
            seconds: 1.25,
            parts: 16,
        },
        "libx264",
    )
    .await
    .unwrap();
    assert_eq!(stats.segments, 2);
    assert_eq!(frame_greys(&output).await.len(), 60);
    for (time, channel) in [(0.5, 0), (1., 2), (1.5, 2), (2., 0)] {
        let rgb = area_color(&output, time, [140, 80, 40, 20]).await;
        assert!(rgb[channel] > 180, "{time}: {rgb:?}");
    }
    let border = area_color(&output, 1., [0, 80, 40, 20]).await;
    assert!(border.iter().all(|value| *value < 30), "{border:?}");
    assert!(mean_volume(&output, 2., 0.25).await > -40.);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn segments_cut_within_a_clip_join_without_a_seam() {
    let directory = tempfile::tempdir().unwrap();
    // Every frame a grey of its own, and a steady tone.
    let source = directory.path().join("frames.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x180:r=25:d=6,geq=lum='16+mod(N*7,210)':cb=128:cr=128",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-qp",
            "0",
            "-c:a",
            "aac",
        ],
        &source,
    )
    .await;
    // With the encoder exports use here, and with the one they fall back to.
    let selected = hwaccel::get_x264_encoder().await;
    let encoders = std::iter::once(selected).chain((selected != "libx264").then_some("libx264"));
    for encoder in encoders {
        assert_seamless(&directory.path().join(encoder), &source, encoder).await;
    }
}

async fn assert_seamless(directory: &Path, source: &Path, encoder: &'static str) {
    std::fs::create_dir(directory).unwrap();
    let whole = directory.join("whole.mp4");
    let cut = directory.join("cut.mp4");
    // 4 s from 0.51 s, between the file's frames: in one segment, and in
    // four cut at 1, 2 and 3 s.
    for (output, seconds) in [(&whole, 60.0), (&cut, 1.3)] {
        render_with_encoder(
            &NoopReporter,
            &ProjectRender {
                fps: 25.0,
                clips: vec![RenderClip {
                    id: String::new(),
                    path: source.to_path_buf(),
                    start: 0.51,
                    duration: 4.0,
                    has_audio: true,
                    fps: 25.0,
                    file_duration: 6.0,
                    volume: 1.0,
                }],
                render_settings: crate::project::RenderSettings::default(),
                output,
                segment_cache: None,
            },
            SegmentLimits { seconds, parts: 16 },
            encoder,
        )
        .await
        .unwrap();
    }
    // Frame n shows the file's frame nearest 0.51 s + n / 25, its 13 + n,
    // with none repeated or skipped at the seams. Its grey is read in
    // full range.
    let greys = frame_greys(&cut).await;
    assert_eq!(greys.len(), 100);
    for (n, grey) in greys.into_iter().enumerate() {
        let expected = ((13 + n as i64) * 7 % 210) * 255 / 219;
        assert!(
            (i64::from(grey) - expected).abs() <= 3,
            "{encoder} frame {n}: {grey}, not {expected}"
        );
    }
    // The sound is the same as rendered in one piece, sample for sample.
    let sound = mono_samples(&cut).await;
    assert_eq!(sound.len(), 2 * 4 * 48000);
    assert!(sound == mono_samples(&whole).await);
}

#[tokio::test]
#[ignore = "requires FFmpeg with libx264"]
async fn a_render_uses_the_segments_it_finds_rendered_again() {
    let directory = tempfile::tempdir().unwrap();
    let red = directory.path().join("red.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x180:r=30:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
        ],
        &red,
    )
    .await;
    let blue = directory.path().join("blue.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x180:r=30:d=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ],
        &blue,
    )
    .await;
    let cache = directory.path().join("cache");
    let plain = plain_ids(4);
    // Three segments of a red and a blue clip each.
    let ids = [
        anchor_id(0),
        plain[0].clone(),
        anchor_id(100),
        plain[1].clone(),
        anchor_id(200),
        plain[2].clone(),
    ];
    let clips = |before: bool| {
        let mut clips: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| RenderClip {
                id: id.clone(),
                path: if index % 2 == 0 { &red } else { &blue }.clone(),
                // Distinct source offsets give each segment its own cache key.
                start: (index / 2) as f64 * 0.1,
                duration: 1.5,
                has_audio: index % 2 == 0,
                fps: 30.0,
                file_duration: 2.0,
                volume: 1.0,
            })
            .collect();
        if before {
            // 30 frames of blue before them.
            clips.insert(
                0,
                RenderClip {
                    id: plain[3].clone(),
                    path: blue.clone(),
                    start: 0.0,
                    duration: 1.0,
                    has_audio: false,
                    fps: 30.0,
                    file_duration: 2.0,
                    volume: 1.0,
                },
            );
        }
        clips
    };
    let render = |clips: Vec<RenderClip>, output: PathBuf, cached: bool| {
        let cache = cache.clone();
        async move {
            render_in_segments(
                &NoopReporter,
                &ProjectRender {
                    fps: 30.0,
                    clips,
                    render_settings: crate::project::RenderSettings::default(),
                    output: &output,
                    segment_cache: cached.then_some(cache.as_path()),
                },
                SEGMENT_LIMITS,
            )
            .await
            .unwrap()
        }
    };
    let output = directory.path().join("out.mp4");
    let stats = |segments, reused| RenderStats { segments, reused };
    assert_eq!(
        render(clips(false), output.clone(), true).await,
        stats(3, 0)
    );
    // Nothing changed: nothing to render.
    assert_eq!(
        render(clips(false), output.clone(), true).await,
        stats(3, 3)
    );
    // Change only the last segment's in point, leaving its duration intact.
    let trimmed = |before| {
        let mut clips = clips(before);
        clips.last_mut().unwrap().start += 0.1;
        clips
    };
    assert_eq!(
        render(trimmed(false), output.clone(), true).await,
        stats(3, 2)
    );
    // A segment's sound left without its video, as by a render stopped
    // between renaming them: it is rendered again.
    let videos: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "mp4"))
        .collect();
    std::fs::remove_file(&videos[0]).unwrap();
    assert_eq!(
        render(trimmed(false), output.clone(), true).await,
        stats(3, 2)
    );
    // A second before them all: they are all found again.
    assert_eq!(
        render(trimmed(true), output.clone(), true).await,
        stats(4, 3)
    );
    // The cache keeps the segments of the last render, and nothing else.
    let kept = std::fs::read_dir(&cache).unwrap().count();
    assert_eq!(kept, 8);

    // As rendered without a cache.
    let fresh = directory.path().join("fresh.mp4");
    assert_eq!(
        render(trimmed(true), fresh.clone(), false).await,
        stats(4, 0)
    );
    assert_eq!(mono_samples(&output).await, mono_samples(&fresh).await);
    for seconds in [0.5, 1.75, 3.25, 4.75, 6.25, 7.75, 9.25] {
        let (cached, rendered) = (
            average_color(&output, seconds).await,
            average_color(&fresh, seconds).await,
        );
        let close = cached.iter().zip(rendered).all(|(a, b)| a.abs_diff(b) <= 8);
        assert!(
            close,
            "{seconds} s: {cached:?} cached, {rendered:?} rendered"
        );
    }
    let metadata = ffmpeg_utils::extract_video_metadata(&output).await.unwrap();
    assert!(
        (metadata.duration - 10.0).abs() < 0.05,
        "{}",
        metadata.duration
    );
}
