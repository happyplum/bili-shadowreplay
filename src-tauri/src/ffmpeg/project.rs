//! Render a project (切片) timeline into one video.
//!
//! The timeline is rendered in segments of up to a minute (see
//! `project_plan`), each by its own native media job, a few at a time, into a video
//! file and a WAV file of its sound. The videos are then joined without
//! encoding them again, and the sound is encoded once for the whole project.
//!
//! In a segment, every part of a clip is a separate input seeked with
//! a bounded input time range, so FFmpeg only decodes what is used when material is
//! hours long. Parts are normalized to one canvas, frame rate and audio
//! format, and joined with separate video and audio concat filters.
//!
//! A project's segments are kept in its segment cache by a key of everything
//! they are made of, with times from their first frame. A later render uses
//! those it finds again, with edits elsewhere in the timeline that move them by
//! whole frames, and renders only the others.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use futures::{stream, TryStreamExt};

use crate::progress::progress_reporter::ProgressReporterTrait;
use crate::project::{ProjectExportRange, MAX_FPS};

use super::{
    hwaccel,
    project_plan::{plan_segments, PlanClip, SegmentLimits},
};

mod amf;
mod audio;
mod cache;
mod filter;
mod interpolation;
mod motion;
mod motion_io;
pub(crate) mod quick_cut;
mod range;
mod rife;
pub(crate) use interpolation::CACHE_VERSION as INTERPOLATION_VERSION;
mod segment;

impl ProjectRender<'_> {
    fn render_fps(&self) -> f64 {
        if self.render_settings.frame_interpolation {
            MAX_FPS
        } else {
            self.fps
        }
    }
}

use audio::join_segments;
use cache::{clean_cache, segment_sound_name, segment_video_name, CacheKeep, RenderWorkspace};
use segment::{Render, SegmentProgress};

pub(crate) use cache::file_identity;
pub use cache::limit_segment_caches;

/// Output frame rate when no clip reports one.
const DEFAULT_FPS: f64 = 30.0;
const SEGMENT_LIMITS: SegmentLimits = SegmentLimits {
    seconds: 60.0,
    parts: 16,
};
/// Limit concurrent segments because encoders already use several threads
/// and consumer GPUs cap their simultaneous encoding sessions.
const PARALLEL_SEGMENTS: usize = 2;
/// Inputs are read from this long before their in point: a decoder starting
/// there, as an AAC one does, first needs what comes before.
const PREROLL: f64 = 1.0;
/// Near EOF, seek into the last second to allow holding the last picture.
const LAST_FRAME_MARGIN: f64 = 1.0;
/// Overlaps this short, from rounding, do not count.
const EPSILON: f64 = 1e-6;
/// The stage segments report their progress in.
const RENDER_STAGE: &str = "导出切片";
/// Part of every segment's key: change it with what a segment's graph draws,
/// so that segments rendered before are not used again.
/// 8: render only the main track on the selected canvas.
const RENDER_VERSION: u32 = 8;

pub struct RenderClip {
    /// The same however the timeline is edited around the clip.
    pub id: String,
    pub path: PathBuf,
    /// In point within the file, in seconds.
    pub start: f64,
    pub duration: f64,
    pub has_audio: bool,
    /// Frame rate of the file, `0.0` when unknown.
    pub fps: f64,
    /// Length of the file's video, `0.0` when unknown.
    pub file_duration: f64,
    /// Gain of the original audio. A value of 1 preserves its level.
    pub volume: f64,
}

pub struct ProjectRender<'a> {
    pub clips: Vec<RenderClip>,
    /// Source frame grid used by the editor before optional interpolation.
    pub fps: f64,
    pub render_settings: crate::project::RenderSettings,
    pub output: &'a Path,
    /// Where the project's segments are kept for later renders, which use
    /// those unchanged again. Without it they are rendered in a temporary
    /// folder.
    pub segment_cache: Option<&'a Path>,
}

pub(crate) fn output_fps(clips: &[RenderClip]) -> f64 {
    project_frame_rate(clips.iter().map(|clip| clip.fps))
}

/// Source times use the container clock. Audio may lead or outlast the video.
pub(crate) fn picture_end(probe: &ffmpeg_utils::MediaProbe) -> f64 {
    let offset = probe
        .video_start_time
        .zip(probe.container_start_time)
        .map_or(0., |(video, origin)| video - origin);
    (offset + probe.metadata.duration).min(probe.playback_duration())
}

/// Render on the fastest source frame grid, capped at the editor limit.
pub fn project_frame_rate(rates: impl IntoIterator<Item = f64>) -> f64 {
    let fps = rates
        .into_iter()
        .filter(|fps| fps.is_finite() && *fps > 0.0)
        .fold(0.0, f64::max);
    let fps = if fps > 0.0 {
        fps.min(MAX_FPS)
    } else {
        DEFAULT_FPS
    };
    // Keep the usual rational rates (29.97, 59.94) precise enough for FFmpeg.
    (fps * 1000.0).round() / 1000.0
}

/// Keep caller-created assets alive through all segment workers and renderers.
pub async fn render_project_with_resources<R: ProgressReporterTrait>(
    reporter: &R,
    job: ProjectRender<'_>,
    resources: Vec<ffmpeg_utils::MediaResourceLease>,
) -> Result<(), String> {
    let pipeline = hwaccel::get_render_pipeline(&job.render_settings).await;
    render_with_pipeline_and_resources(reporter, &job, SEGMENT_LIMITS, pipeline, resources).await?;
    Ok(())
}

/// Render just the selected project frames. Use a private workspace so a
/// partial export never prunes the persistent cache of a full export.
pub async fn render_project_range_with_resources<R: ProgressReporterTrait>(
    reporter: &R,
    mut job: ProjectRender<'_>,
    range: ProjectExportRange,
    resources: Vec<ffmpeg_utils::MediaResourceLease>,
) -> Result<(), String> {
    range.validate(job.clips.iter().map(|clip| clip.duration).sum())?;
    job.segment_cache = None;
    let pipeline = hwaccel::get_render_pipeline(&job.render_settings).await;
    render_selection(
        reporter,
        &job,
        SEGMENT_LIMITS,
        pipeline,
        resources,
        Some(range),
    )
    .await?;
    Ok(())
}

/// How many segments a render had, and how many of them it found rendered.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RenderStats {
    segments: usize,
    reused: usize,
}

#[cfg(test)]
async fn render_in_segments<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
) -> Result<RenderStats, String> {
    let pipeline = hwaccel::get_render_pipeline(&job.render_settings).await;
    render_with_pipeline_and_resources(reporter, job, limits, pipeline, Vec::new()).await
}

#[cfg(test)]
async fn render_with_encoder<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
    encoder: &'static str,
) -> Result<RenderStats, String> {
    let pipeline = hwaccel::RenderPipeline::cpu(encoder);
    render_with_pipeline_and_resources(reporter, job, limits, pipeline, Vec::new()).await
}

async fn render_with_pipeline_and_resources<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
    pipeline: hwaccel::RenderPipeline,
    resources: Vec<ffmpeg_utils::MediaResourceLease>,
) -> Result<RenderStats, String> {
    render_selection(reporter, job, limits, pipeline, resources, None).await
}

async fn render_selection<R: ProgressReporterTrait>(
    reporter: &R,
    job: &ProjectRender<'_>,
    limits: SegmentLimits,
    mut pipeline: hwaccel::RenderPipeline,
    resources: Vec<ffmpeg_utils::MediaResourceLease>,
    range: Option<ProjectExportRange>,
) -> Result<RenderStats, String> {
    job.render_settings.validate()?;
    if job.clips.is_empty() {
        return Err("时间轴上没有片段".to_string());
    }
    let base_fps = job.fps;
    let canvas = hwaccel::output_dimensions(&job.clips[0].path, Some(&job.render_settings)).await?;
    if pipeline.uses_gpu() {
        let mut checked = HashSet::new();
        for clip in &job.clips {
            if !checked.insert(&clip.path) {
                continue;
            }
            if !ffmpeg_utils::video_supports_gpu_sdr(&clip.path).await? {
                log::info!(
                    "Project source colour metadata selects the existing CPU composition backend"
                );
                pipeline = hwaccel::RenderPipeline::cpu(
                    hwaccel::get_cpu_render_encoder(&job.render_settings).await,
                );
                break;
            }
        }
    }
    let output = std::path::absolute(job.output).map_err(|error| error.to_string())?;
    // Assets live in the persistent cache or beside the export on a disk with
    // room for it. Native workers and renderers share their cleanup lifetime.
    let (directory, temporary) = match job.segment_cache {
        Some(cache) => {
            let cache = std::path::absolute(cache).map_err(|error| error.to_string())?;
            tokio::fs::create_dir_all(&cache)
                .await
                .map_err(|error| error.to_string())?;
            (cache, None)
        }
        None => {
            let temporary = tempfile::Builder::new()
                .prefix(".bili-project-")
                .tempdir_in(output.parent().ok_or("导出路径无效")?)
                .map_err(|error| error.to_string())?;
            (temporary.path().to_path_buf(), Some(temporary))
        }
    };
    let workspace = ffmpeg_utils::MediaResourceLease::new(RenderWorkspace {
        directory: directory.clone(),
        _temporary: temporary,
        _resources: resources,
    });
    let motion = motion::Motion::for_project(job, canvas).await?;
    let limits = motion.limits(canvas, limits);
    let clips: Vec<PlanClip> = job
        .clips
        .iter()
        .map(|clip| PlanClip {
            id: &clip.id,
            duration: clip.duration,
        })
        .collect();
    let segments = plan_segments(&clips, base_fps, limits);
    let fps = job.render_fps();
    let grid = if job.render_settings.frame_interpolation {
        interpolation::picture_grid(segments, &job.clips, base_fps)
    } else {
        segments
    };
    let selection = range
        .map(|range| {
            range::Selection::new(
                &grid,
                fps,
                range,
                job.clips.iter().map(|clip| clip.duration).sum(),
            )
        })
        .transpose()?;
    let segments = if let Some(selected) = &selection {
        &selected.segments
    } else {
        &grid
    };
    if job.render_settings.frame_interpolation {
        interpolation::validate_inputs(&job.clips, segments).await?;
    }

    let mut files = HashMap::new();
    for clip in &job.clips {
        if !files.contains_key(&clip.path) {
            let identity = file_identity(&clip.path)
                .await
                .map_err(|error| format!("无法读取素材 {}：{error}", clip.path.display()))?;
            files.insert(clip.path.clone(), identity);
        }
    }
    let motion_key = motion.cache_key();
    let render = Render {
        job,
        directory: &directory,
        resource: Some(workspace.clone()),
        canvas,
        pipeline,
        motion,
        motion_key,
        files,
    };

    let keys: Vec<String> = segments
        .iter()
        .enumerate()
        .map(|(index, segment)| {
            if selection.is_some() {
                // Private range workspace. Distinct positions can have
                // different decoder lookahead at an original part boundary.
                format!("{index:032x}")
            } else {
                render.key(segment)
            }
        })
        .collect();
    let total = segments.iter().map(|segment| segment.frames).sum::<u64>() as f64 / fps;
    let progress = SegmentProgress::new(reporter, segments.len(), total);
    // Each segment not rendered yet, once however often it is shown; every
    // key of this render is `seen`, the segments the cache keeps.
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    for (index, (segment, key)) in segments.iter().zip(&keys).enumerate() {
        let rendered = tokio::fs::try_exists(directory.join(segment_video_name(key)))
            .await
            .unwrap_or(false)
            && tokio::fs::try_exists(directory.join(segment_sound_name(key)))
                .await
                .unwrap_or(false);
        let first = seen.insert(key.as_str());
        if rendered || !first {
            progress
                .segment(index, segment.frames as f64 / fps)
                .finished()
                .await;
        } else {
            pending.push((index, segment, key));
        }
    }
    let stats = RenderStats {
        segments: segments.len(),
        reused: segments.len() - pending.len(),
    };
    log::info!(
        "Render project in {} segments, {} of them rendered before",
        stats.segments,
        stats.reused,
    );
    if job.segment_cache.is_some() {
        // Segments of other renders go before this one writes its own, so
        // that the cache never needs room for both.
        clean_cache(&directory, &seen, CacheKeep::BeforeRender).await;
    }
    let workers = if job.render_settings.frame_interpolation
        && job.clips.iter().any(interpolation::eligible)
    {
        1
    } else {
        PARALLEL_SEGMENTS
    };
    stream::iter(pending.into_iter().map(Ok::<_, String>))
        .try_for_each_concurrent(workers, |(index, segment, key)| {
            let original = selection.as_ref().map(|s| &grid[s.originals[index]]);
            let (render, progress) = (
                &render,
                progress.segment(index, segment.frames as f64 / fps),
            );
            async move {
                render
                    .segment(index, segment, original, key, &progress)
                    .await?;
                progress.finished().await;
                Ok(())
            }
        })
        .await?;

    join_segments(
        reporter,
        &directory,
        (segments, &keys),
        fps,
        &output,
        workspace,
    )
    .await?;
    if job.segment_cache.is_some() {
        clean_cache(&directory, &seen, CacheKeep::AfterRender).await;
    }
    Ok(stats)
}

#[cfg(test)]
mod tests;
