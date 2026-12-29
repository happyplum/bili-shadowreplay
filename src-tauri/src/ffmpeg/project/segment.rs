use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;

use crate::progress::progress_reporter::{ProgressReporterTrait, StageProgress};

use super::super::{
    hwaccel,
    project_plan::{Segment, SAMPLE_RATE},
    runner::{
        first_stream_graph_inputs, run_native_media, ProgressMode, ProgressTotal, TempArtifact,
    },
};
use super::cache::{digest, segment_sound_name, segment_video_name};
use super::filter::{concat_filter_for_canvas, part_input, volume_filter};
use super::{
    interpolation, motion, ProjectRender, INTERPOLATION_VERSION, PREROLL, RENDER_STAGE,
    RENDER_VERSION,
};

// The command-based path formatted input times to six decimal places before
// FFmpeg parsed them. Retain the same microsecond boundaries in typed plans.
fn input_time(seconds: f64) -> Result<f64, String> {
    format!("{seconds:.6}")
        .parse()
        .map_err(|error| format!("Invalid project time: {error}"))
}

pub(super) fn seeked_input(
    path: &Path,
    seek: Option<f64>,
    duration: f64,
) -> Result<ffmpeg_utils::MediaInput, String> {
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    let mut input = ffmpeg_utils::MediaInput::file(path);
    input.seek = seek
        .map(|seconds| {
            input_time(seconds).map(|seconds| ffmpeg_utils::InputSeek {
                seconds,
                accurate: true,
            })
        })
        .transpose()?;
    input.duration = Some(input_time(duration)?);
    Ok(input)
}

/// How far a segment has rendered, and how fast while it renders.
#[derive(Clone, Copy, Default)]
struct Rendered {
    seconds: f64,
    speed: Option<f64>,
}

/// Reports the segments rendering at once as one stage of the whole project.
#[derive(Clone)]
pub(super) struct SegmentProgress<'a, R> {
    reporter: &'a R,
    segments: Arc<Mutex<Vec<Rendered>>>,
    total: f64,
    /// The segment this reports, and its length.
    index: usize,
    length: f64,
}

impl<'a, R: ProgressReporterTrait> SegmentProgress<'a, R> {
    pub(super) fn new(reporter: &'a R, segments: usize, total: f64) -> Self {
        Self {
            reporter,
            segments: Arc::new(Mutex::new(vec![Rendered::default(); segments])),
            total,
            index: 0,
            length: 0.0,
        }
    }

    pub(super) fn segment(&self, index: usize, length: f64) -> Self {
        Self {
            index,
            length,
            ..self.clone()
        }
    }

    /// Note how far this segment is, and return how far all are together
    /// and how fast those rendering go.
    fn record(&self, seconds: f64, speed: Option<f64>) -> Rendered {
        let mut segments = self.segments.lock().unwrap_or_else(PoisonError::into_inner);
        segments[self.index] = Rendered {
            seconds: seconds.min(self.length),
            speed,
        };
        let speeds: Vec<f64> = segments
            .iter()
            .filter_map(|segment| segment.speed)
            .collect();
        Rendered {
            seconds: segments.iter().map(|segment| segment.seconds).sum(),
            speed: (!speeds.is_empty()).then(|| speeds.iter().sum()),
        }
    }

    pub(super) async fn finished(&self) {
        self.progress(StageProgress {
            stage: RENDER_STAGE.to_string(),
            processed: self.length,
            total: Some(self.length),
            speed: None,
        })
        .await;
    }
}

#[async_trait]
impl<R: ProgressReporterTrait> ProgressReporterTrait for SegmentProgress<'_, R> {
    async fn update(&self, content: &str) {
        self.reporter.update(content).await;
    }

    async fn progress(&self, progress: StageProgress) {
        let all = self.record(progress.processed, progress.speed);
        self.reporter
            .progress(StageProgress {
                stage: progress.stage,
                processed: all.seconds,
                total: Some(self.total),
                speed: all.speed,
            })
            .await;
    }

    // The export reports its end, not each segment.
    async fn finish(&self, _success: bool, _message: &str) {}
}

/// What the segments of one render share.
pub(super) struct Render<'a> {
    pub(super) job: &'a ProjectRender<'a>,
    /// Absolute directory containing cached segments and graph resources.
    pub(super) directory: &'a Path,
    pub(super) resource: Option<ffmpeg_utils::MediaResourceLease>,
    pub(super) canvas: (u32, u32),
    pub(super) pipeline: hwaccel::RenderPipeline,
    pub(super) motion: motion::Motion,
    pub(super) motion_key: Option<String>,
    /// What each input file is now, by path.
    pub(super) files: HashMap<PathBuf, String>,
}

impl Render<'_> {
    fn file(&self, path: &Path) -> &str {
        self.files.get(path).map_or("", String::as_str)
    }

    /// The key of `segment`: everything its files are made of, with times
    /// from its first frame, so that it is the same for the segment moved by
    /// whole frames and its files are used again.
    pub(super) fn key(&self, segment: &Segment) -> String {
        let (job, fps) = (self.job, self.job.render_fps());
        let mut key = format!(
            "{RENDER_VERSION} {fps} {} {}\n{} {}\n",
            self.pipeline.encoder,
            hwaccel::project_quality_args(self.pipeline.encoder, &job.render_settings).join(" "),
            segment.frames,
            segment.samples,
        );
        let _ = writeln!(
            key,
            "{}",
            serde_json::to_string(&job.render_settings).unwrap()
        );
        let _ = writeln!(key, "canvas {} {}", self.canvas.0, self.canvas.1);
        let _ = writeln!(key, "pipeline {}", self.pipeline.cache_identity());
        for part in &segment.parts {
            let clip = &job.clips[part.clip];
            let _ = write!(
                key,
                "clip {} {:.6} {:.6} {} {} {}",
                self.file(&clip.path),
                clip.start + part.skip,
                clip.file_duration,
                clip.has_audio,
                part.frames,
                part.samples,
            );
            // Match the gain precision used by the audio filter.
            if clip.volume != 1.0 {
                let _ = write!(key, " {}", volume_filter(clip.volume));
            }
            if job.render_settings.frame_interpolation {
                let window = interpolation::window(true, clip, part);
                let _ = write!(
                    key,
                    " {INTERPOLATION_VERSION} {} {} {window:?}",
                    clip.fps,
                    part.video_skip - part.skip
                );
                if let (Some(rate), Some(engine_key)) =
                    (self.motion.rate(clip, part), self.motion_key.as_deref())
                {
                    // Motion context is relative to the whole editorial clip,
                    // not just to the source time at the start of this part.
                    let _ = write!(
                        key,
                        " {engine_key} {rate} {:.6} {:.6} {:.6}",
                        clip.start, clip.duration, part.video_skip,
                    );
                }
            }
            key.push('\n');
        }
        digest(key.as_bytes())
    }

    /// Render segment `index` into the video and sound files named by `key`.
    pub(super) async fn segment<R: ProgressReporterTrait>(
        &self,
        index: usize,
        segment: &Segment,
        original: Option<&Segment>,
        key: &str,
        reporter: &R,
    ) -> Result<(), String> {
        let (job, fps) = (self.job, self.job.render_fps());
        let (start, end) = (segment.start(fps), segment.end(fps));
        // picture_grid groups at most one eligible motion part in a segment.
        let staged = if let Some((at, part)) = segment
            .parts
            .iter()
            .enumerate()
            .find(|(_, part)| self.motion.rate(&job.clips[part.clip], part).is_some())
        {
            // A blocking worker can finish cancellation after the render's
            // transient workspace drops. Stage beside it, not underneath it.
            let stage_root = if job.segment_cache.is_some() {
                self.directory
            } else {
                self.directory.parent().unwrap_or(self.directory)
            };
            Some((
                at,
                self.motion
                    .stage(stage_root, &job.clips[part.clip], part, self.canvas)
                    .await?,
            ))
        } else {
            None
        };
        let interpolate = job.render_settings.frame_interpolation;
        let mut filter = concat_filter_for_canvas(
            &job.clips,
            segment,
            fps,
            self.canvas,
            (interpolate, staged.as_ref()),
            original.is_some(),
        );
        let gpu = self.pipeline.uses_gpu();
        let format = if gpu {
            "scale=out_color_matrix=bt709:out_range=tv,format=nv12"
        } else {
            hwaccel::output_format_filter(self.pipeline.encoder)
        };
        // Bound the output to the planned segment even when the file ends
        // early and its last frame must be held. Reset PTS for the segment.
        filter.push_str(&format!(
            "[joined]tpad=stop_mode=clone:stop_duration={:.6},trim=end_frame={},\
             setpts=PTS-STARTPTS,{format}[outv]\n",
            end - start,
            segment.frames,
        ));
        let mut inputs = Vec::new();
        let (frame_rate_num, frame_rate_den) =
            ffmpeg_utils::parse_frame_rate(fps).map_err(|error| error.to_string())?;
        for (at, part) in segment.parts.iter().enumerate() {
            let clip = &job.clips[part.clip];
            let (seek, preroll) = part_input(clip, part.skip);
            let length = (part.frames as f64 / fps).max(part.samples as f64 / SAMPLE_RATE);
            let cpu_motion = interpolate && !staged.as_ref().is_some_and(|(index, _)| *index == at);
            let duration = if let Some(window) = interpolation::window(cpu_motion, clip, part) {
                (preroll + length).max(window.end)
            } else {
                preroll + length
            };
            // fps can need the next source picture to decide the final output
            // tick. Don't treat the range out point as a new editorial EOF,
            // but never expose frames beyond the original part's input.
            let duration = if let Some(part_before_cut) =
                original.and_then(|s| s.parts.iter().find(|p| p.clip == part.clip))
            {
                let original_end = clip.start
                    + part_before_cut.skip
                    + (part_before_cut.frames as f64 / fps)
                        .max(part_before_cut.samples as f64 / SAMPLE_RATE);
                let lookahead = if clip.fps > 0.0 {
                    1.0 / clip.fps
                } else {
                    PREROLL
                };
                let picture_end =
                    clip.start + part.video_skip + part.frames as f64 / fps + lookahead;
                duration.max(picture_end.min(original_end) - seek)
            } else {
                duration
            };
            inputs.push(seeked_input(&clip.path, Some(seek), duration)?);
        }
        if let Some((_, staged)) = &staged {
            inputs.push(staged.input.clone());
        }
        let graph_inputs = first_stream_graph_inputs(&filter, inputs.len());
        let mut video_options =
            self.pipeline
                .video_options(None, None, Some(&job.render_settings))?;
        // The composition already ends with the selected format/hardware upload.
        video_options.filter = None;
        video_options.frame_rate = ffmpeg_utils::FrameRatePolicy::Constant {
            num: frame_rate_num,
            den: frame_rate_den,
        };
        // Written under other names and renamed once complete, so that a
        // segment's files are there only when they are whole. One left
        // without the other, by a render stopped between the two renames,
        // goes first.
        let (video, sound) = (segment_video_name(key), segment_sound_name(key));
        for name in [&video, &sound] {
            let _ = tokio::fs::remove_file(self.directory.join(name)).await;
        }
        let (partial_video, partial_sound) = (format!("{key}.part.mp4"), format!("{key}.part.wav"));
        let guards = [
            TempArtifact::new(self.directory.join(&partial_video)),
            TempArtifact::new(self.directory.join(&partial_sound)),
        ];
        let plan = ffmpeg_utils::MediaPlan {
            inputs,
            normalize_graph_inputs: true,
            outputs: vec![
                ffmpeg_utils::MediaOutput::file(self.directory.join(&partial_video)),
                ffmpeg_utils::MediaOutput::file(self.directory.join(&partial_sound)),
            ],
            filter_graph: Some(ffmpeg_utils::FilterGraphPlan {
                spec: filter.clone(),
                inputs: graph_inputs,
                outputs: vec![
                    ffmpeg_utils::GraphOutput {
                        label: "outv".into(),
                        kind: ffmpeg_utils::MediaKind::Video,
                    },
                    ffmpeg_utils::GraphOutput {
                        label: "outa".into(),
                        kind: ffmpeg_utils::MediaKind::Audio,
                    },
                ],
            }),
            routes: vec![
                ffmpeg_utils::StreamRoute {
                    source: ffmpeg_utils::StreamSource::Filter {
                        label: "outv".into(),
                    },
                    output: 0,
                    required: true,
                    mode: ffmpeg_utils::StreamMode::Video(video_options),
                },
                ffmpeg_utils::StreamRoute {
                    source: ffmpeg_utils::StreamSource::Filter {
                        label: "outa".into(),
                    },
                    output: 1,
                    required: true,
                    mode: ffmpeg_utils::StreamMode::Audio(ffmpeg_utils::AudioEncodeOptions {
                        encoder: "pcm_s16le".into(),
                        ..Default::default()
                    }),
                },
            ],
            resources: self
                .resource
                .iter()
                .cloned()
                .chain(staged.as_ref().map(|(_, staged)| {
                    ffmpeg_utils::MediaResourceLease::new(staged.scratch.clone())
                }))
                .collect(),
            ..Default::default()
        };
        log::info!("Render project segment {index}: {plan:?}");
        log::debug!("Project segment {index} filter graph:\n{filter}");
        let progress = ProgressMode::stage(RENDER_STAGE, ProgressTotal::Known(end - start));
        let rendered = if gpu {
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            {
                super::super::native_gpu::run_video_plan(
                    plan,
                    self.canvas,
                    progress,
                    "Render project segment",
                    Some(reporter),
                )
                .await
            }
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            return Err("Vulkan video export is unavailable on this platform".into());
        } else {
            run_native_media(plan, progress, "Render project segment", Some(reporter)).await
        };
        let result = rendered.map_err(|error| {
            if filter.contains("minterpolate=") && error.contains("解析共享滤镜图失败") {
                format!("{error}；运动补帧需要 FFmpeg 的 minterpolate 滤镜，请使用包含该滤镜的版本或关闭运动补帧")
            } else {
                error
            }
        })?;
        if interpolate && result.video_frames != segment.frames {
            return Err(format!(
                "补帧片段需要 {} 帧，只生成了 {} 帧；请检查源视频的时间戳",
                segment.frames, result.video_frames
            ));
        }
        for (from, to) in [(partial_sound, sound), (partial_video, video)] {
            tokio::fs::rename(self.directory.join(from), self.directory.join(to))
                .await
                .map_err(|error| error.to_string())?;
        }
        for guard in guards {
            guard.keep();
        }
        Ok(())
    }
}
