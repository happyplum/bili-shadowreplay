use super::*;
use crate::project::{EncodingPriority, RenderSettings, VideoCodec};

async fn video_frame_hashes(path: &Path) -> Vec<String> {
    let decoded = ffmpeg_command()
        .args(["-v", "error", "-xerror", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-f", "framemd5", "-"])
        .output()
        .await
        .unwrap();
    assert!(
        decoded.status.success(),
        "{}: {}",
        path.display(),
        String::from_utf8_lossy(&decoded.stderr)
    );
    String::from_utf8(decoded.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| line.rsplit(',').next().unwrap().trim().to_owned())
        .collect()
}

#[tokio::test]
async fn explicit_av1_project_export_copies_segments_and_keeps_aac_in_sync() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.mov");
    let output = directory.path().join("output.mp4");
    let cache = directory.path().join("segments");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x240:r=30:d=1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=1",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "pcm_s16le",
        ],
        &source,
    )
    .await;
    let clips = [(0.0, 0.4), (0.4, 0.6)]
        .into_iter()
        .enumerate()
        .map(|(index, (start, duration))| RenderClip {
            id: format!("av1-{index}"),
            path: source.clone(),
            start,
            duration,
            file_duration: 1.0,
            ..clip(true, 30.0)
        })
        .collect();
    let mut project = ProjectRender {
        overlays: Vec::new(),
        render_settings: RenderSettings {
            codec: VideoCodec::Av1,
            bitrate_kbps: 4_000,
            ..Default::default()
        },
        output: &output,
        segment_cache: Some(&cache),
        ..job(clips, 0.0, 0.0)
    };
    let limits = SegmentLimits {
        parts: 1,
        ..SEGMENT_LIMITS
    };

    for priority in [EncodingPriority::Quality, EncodingPriority::Speed] {
        project.render_settings.priority = priority;
        let pipeline = hwaccel::get_render_pipeline(&project.render_settings).await;
        assert!(!pipeline.uses_gpu());
        assert_eq!(
            hwaccel::material_encoder(Some(&project.render_settings)).await,
            pipeline.encoder
        );
        if priority == EncodingPriority::Quality {
            // Required release-SDK software encoder, not a hardware-dependent skip.
            assert_eq!(pipeline.encoder, "libaom-av1");
        } else {
            assert!(matches!(
                pipeline.encoder,
                "av1_nvenc" | "av1_amf" | "libaom-av1"
            ));
        }
        let stats = render_in_segments(&NoopReporter, &project, limits)
            .await
            .unwrap_or_else(|err| panic!("{priority:?} {}: {err}", pipeline.encoder));
        assert_eq!((stats.segments, stats.reused), (2, 0));

        let probed = ffmpeg_utils::ffprobe_command()
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,codec_name,codec_tag_string,width,height,pix_fmt,\
                 avg_frame_rate,sample_rate,channels,start_time,duration",
                "-of",
                "json",
            ])
            .arg(&output)
            .output()
            .await
            .unwrap();
        assert!(
            probed.status.success(),
            "{}",
            String::from_utf8_lossy(&probed.stderr)
        );
        let info: serde_json::Value = serde_json::from_slice(&probed.stdout).unwrap();
        let streams = info["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 2, "{info}");
        let stream = |kind: &str| streams.iter().find(|s| s["codec_type"] == kind).unwrap();
        let video = stream("video");
        assert_eq!(video["codec_name"], "av1");
        assert_eq!(video["codec_tag_string"], "av01");
        assert_eq!(video["width"], 320);
        assert_eq!(video["height"], 240);
        assert_eq!(video["pix_fmt"], "yuv420p");
        assert_eq!(video["avg_frame_rate"], "30/1");
        let audio = stream("audio");
        assert_eq!(audio["codec_name"], "aac");
        assert_eq!(audio["sample_rate"], "48000");
        assert_eq!(audio["channels"], 2);
        let seconds =
            |s: &serde_json::Value, key: &str| s[key].as_str().unwrap().parse::<f64>().unwrap();
        for (s, tolerance) in [(video, 1e-6), (audio, 0.025)] {
            assert!(seconds(s, "start_time").abs() < tolerance, "{s}");
            assert!((seconds(s, "duration") - 1.0).abs() < tolerance, "{s}");
        }

        // The short segment comes first. The copied join must decode to
        // exactly those ordered segment frames, including across the splice.
        let mut segments = Vec::new();
        for entry in std::fs::read_dir(&cache).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "mp4") {
                segments.push(video_frame_hashes(&path).await);
            }
        }
        segments.sort_by_key(Vec::len);
        assert_eq!(segments.iter().map(Vec::len).collect::<Vec<_>>(), [12, 18]);
        assert_eq!(
            video_frame_hashes(&output).await,
            segments.into_iter().flatten().collect::<Vec<_>>()
        );
        let cached = render_in_segments(&NoopReporter, &project, limits)
            .await
            .unwrap();
        assert_eq!((cached.segments, cached.reused), (2, 2));
        eprintln!(
            "AV1 project {priority:?} encoder={} av01 + AAC",
            pipeline.encoder
        );
    }
}
