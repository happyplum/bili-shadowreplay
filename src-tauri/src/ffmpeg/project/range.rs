//! Cut the finished picture grid, not the editorial clips: changing a clip's
//! in point would also change its motion context, canvas and frame clock.

use super::super::project_plan::{Segment, SAMPLE_RATE};
use super::ProjectExportRange;

pub(super) struct Selection {
    pub segments: Vec<Segment>,
    pub originals: Vec<usize>,
}

impl Selection {
    pub fn new(
        grid: &[Segment],
        fps: f64,
        range: ProjectExportRange,
        duration: f64,
    ) -> Result<Self, String> {
        let count: u64 = grid.iter().map(|s| s.frames).sum();
        if count == 0 {
            return Err("导出区间内没有画面帧".into());
        }
        // Use the same nearest-frame convention as the editor. A positive
        // sub-frame selection takes one picture, including at the very end.
        let start = ((range.start * fps).round() as u64).min(count - 1);
        let end = if range.end == duration {
            count
        } else {
            ((range.end * fps).round() as u64).clamp(start + 1, count)
        };
        let mut selected = Self {
            segments: Vec::new(),
            originals: Vec::new(),
        };
        for (index, original) in grid.iter().enumerate() {
            let from = start.saturating_sub(original.first_frame);
            let to = end
                .saturating_sub(original.first_frame)
                .min(original.frames);
            if from < to {
                // WAVs are concatenated as-is; a complete segment contributes
                // its actual PCM count, not a duration rounded from its video.
                let pcm_at = |frame: u64| {
                    if frame == original.frames {
                        original.samples
                    } else {
                        ((frame as f64 / fps * SAMPLE_RATE).round() as u64).min(original.samples)
                    }
                };
                let (first, last) = (pcm_at(from), pcm_at(to));
                let mut segment = Segment {
                    first_frame: original.first_frame + from,
                    cut: original.cut + first as f64 / SAMPLE_RATE,
                    frames: to - from,
                    samples: last - first,
                    parts: Vec::new(),
                };
                let (mut frame, mut sample) = (0, 0);
                for part in &original.parts {
                    // Intersect the two clocks independently: when a clip cut
                    // is between frames its sound can begin before its picture.
                    let a = from.saturating_sub(frame).min(part.frames);
                    let b = to.saturating_sub(frame).min(part.frames);
                    let c = first.saturating_sub(sample).min(part.samples);
                    let d = last.saturating_sub(sample).min(part.samples);
                    if a < b || c < d {
                        let mut cut = part.clone();
                        cut.skip += c as f64 / SAMPLE_RATE;
                        cut.video_skip += a as f64 / fps;
                        cut.frames = b - a;
                        cut.samples = d - c;
                        segment.parts.push(cut);
                    }
                    frame += part.frames;
                    sample += part.samples;
                }
                selected.originals.push(index);
                selected.segments.push(segment);
            }
        }
        Ok(selected)
    }
}
