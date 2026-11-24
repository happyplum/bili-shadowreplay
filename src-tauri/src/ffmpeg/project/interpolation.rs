//! Motion estimation is per main-track clip. Neither the editor clock nor
//! audio sample boundaries change when the output pictures run at 60 Hz.

use super::super::project_plan::Part;
use super::super::project_plan::{Segment, SAMPLE_RATE};
use super::{filter::part_input, RenderClip, EPSILON, MAX_FPS};
use std::collections::HashSet;

/// Bump when an enabled export would draw different frames (also used by posting).
pub(crate) const CACHE_VERSION: &str = "main-motion60-v1";

pub(super) fn eligible(clip: &RenderClip) -> bool {
    !clip.is_blank() && clip.fps > 0.0 && clip.fps < MAX_FPS
}

/// Keep the original plan's clip skips, blank lengths and PCM counts. Project
/// cumulative frame boundaries rather than rounding each clip's length. Split
/// between MCI inputs so libavfilter need not allocate several motion fields
/// (hundreds of MiB each at HD) at the same time.
pub(super) fn picture_grid(
    segments: Vec<Segment>,
    clips: &[RenderClip],
    base_fps: f64,
) -> Vec<Segment> {
    let at = |frame: u64| (frame as f64 * (MAX_FPS / base_fps)).round() as u64;
    let mut result = Vec::new();
    let mut clip_first = 0;
    for segment in segments {
        let mut base_frame = segment.first_frame;
        let mut group = Segment {
            first_frame: at(base_frame),
            cut: segment.cut,
            frames: 0,
            samples: 0,
            parts: Vec::new(),
        };
        let mut has_motion = false;
        for mut part in segment.parts {
            let motion = part.frames > 0 && eligible(&clips[part.clip]);
            if motion && has_motion {
                let next = Segment {
                    first_frame: at(base_frame),
                    cut: group.cut + group.samples as f64 / SAMPLE_RATE,
                    frames: 0,
                    samples: 0,
                    parts: Vec::new(),
                };
                result.push(std::mem::replace(&mut group, next));
                has_motion = false;
            }
            has_motion |= motion;
            let end = base_frame + part.frames;
            if part.skip == 0.0 {
                clip_first = at(base_frame);
            }
            part.video_skip = (at(base_frame) - clip_first) as f64 / MAX_FPS;
            part.frames = at(end) - at(base_frame);
            base_frame = end;
            group.frames += part.frames;
            group.samples += part.samples;
            group.parts.push(part);
        }
        result.push(group);
    }
    result
}

/// Source bounds relative to this input seek, not to project time. Leave real
/// preroll/postroll on internal splits, but no hidden material across edits.
#[derive(Debug)]
pub(super) struct MotionWindow {
    pub start: f64,
    pub end: f64,
}

pub(super) fn window(enabled: bool, clip: &RenderClip, part: &Part) -> Option<MotionWindow> {
    if !enabled || !eligible(clip) || part.frames == 0 || clip.duration * clip.fps < 1.0 - EPSILON {
        return None;
    }
    // A clip beyond EOF has no pair of pictures to interpolate. Its existing
    // preroll path still finds and holds the file's last usable picture.
    if clip.file_duration > 0.0 && clip.start + part.skip >= clip.file_duration {
        return None;
    }
    let (seek, preroll) = part_input(clip, part.skip);
    let end =
        (preroll + (part.video_skip - part.skip) + part.frames as f64 / MAX_FPS + 3.0 / clip.fps)
            .min(clip.start + clip.duration - seek);
    Some(MotionWindow {
        start: (clip.start - seek).max(0.0),
        end,
    })
}

/// MCI's motion field is source-sized, before the canvas scaler. A single
/// UHD input already requires over 2 GiB. Avoid opening larger motion fields.
pub(super) async fn validate_inputs(
    clips: &[RenderClip],
    segments: &[Segment],
) -> Result<(), String> {
    let mut checked = HashSet::new();
    for part in segments.iter().flat_map(|segment| &segment.parts) {
        let clip = &clips[part.clip];
        if window(true, clip, part).is_none() || !checked.insert(&clip.path) {
            continue;
        }
        let meta = ffmpeg_utils::extract_video_metadata(&clip.path).await?;
        if meta.width.min(meta.height) < 32
            || u64::from(meta.width) * u64::from(meta.height) > 4096 * 2160
        {
            return Err(format!(
                "运动补帧要求素材每边至少 32 像素，像素总数不超过 4096×2160；{} 为 {}×{}。请关闭补帧或调整素材尺寸",
                clip.path.display(), meta.width, meta.height
            ));
        }
    }
    Ok(())
}
