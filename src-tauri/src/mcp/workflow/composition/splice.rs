//! Plan every range against one snapshot before replacing the main track.

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use serde::Deserialize;
use serde_json::{json, Value};

use super::{changes, project_frame_rate, Composition, State, EPSILON, MAX_EDITS, STALE};
use crate::project::new_id;

// Repeating a range must not multiply an entire project's contents unchecked.
const MAX_CLIPS: usize = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: i64,
    revision: String,
    dry_run: Option<bool>,
    mode: Mode,
    ranges: Vec<FrameRange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Keep,
    Remove,
    Split,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameRange {
    from_frame: u32,
    duration_frames: u32,
}

impl Request {
    fn parse(args: &Value) -> Result<Self, String> {
        let request = Self::deserialize(args).map_err(|e| e.to_string())?;
        if !(1..=MAX_EDITS).contains(&request.ranges.len()) {
            return Err(format!("Provide 1 to {MAX_EDITS} ranges"));
        }
        Ok(request)
    }

    fn windows(&self, frames: u64) -> Result<Vec<Range<u64>>, String> {
        let mut ranges = Vec::new();
        for (i, range) in self.ranges.iter().enumerate() {
            let from = u64::from(range.from_frame);
            let end = from + u64::from(range.duration_frames);
            if end <= from || end > frames {
                return Err(format!(
                    "ranges[{i}]: expected a nonempty range within main_duration_frames ({frames})"
                ));
            }
            ranges.push(from..end);
        }
        match self.mode {
            Mode::Keep => Ok(ranges),
            Mode::Remove => {
                ranges.sort_by_key(|r| r.start);
                let mut kept = Vec::new();
                let mut at = 0;
                for range in ranges {
                    if at < range.start {
                        kept.push(at..range.start);
                    }
                    at = at.max(range.end);
                }
                if at < frames {
                    kept.push(at..frames);
                }
                if kept.is_empty() {
                    return Err("Cannot remove the whole main track".into());
                }
                Ok(kept)
            }
            Mode::Split => {
                let mut edges = vec![0, frames];
                for range in ranges {
                    edges.extend([range.start, range.end]);
                }
                edges.sort_unstable();
                edges.dedup();
                Ok(edges.windows(2).map(|e| e[0]..e[1]).collect())
            }
        }
    }
}

fn apply(c: &mut Composition, request: &Request) -> Result<(), String> {
    if request.revision != c.revision() {
        return Err(STALE.into());
    }
    let timeline = &c.timeline;
    let placed = timeline.placed();
    let duration = timeline.main_duration();
    let frames = c.frame(duration);
    let windows = request.windows(frames)?;
    // Selecting a clip by its reported edges must retain its exact source
    // times, not trim its head or add a sliver of the next fractional clip.
    let mut edges = HashMap::from([(frames, duration)]);
    for p in &placed {
        if p.clip.start < 0.0 || edges.insert(c.frame(p.offset), p.offset).is_some() {
            return Err(format!("Invalid or sub-frame clip {}", p.clip.id));
        }
    }
    let time = |frame| edges.get(&frame).copied().unwrap_or(frame as f64 / c.fps);
    let mut clips = Vec::new();
    let mut used = HashSet::new();
    for window in windows {
        let start = time(window.start);
        let end = time(window.end);
        for p in &placed {
            let out = p.offset + p.clip.duration();
            if out <= start || p.offset >= end {
                continue;
            }
            if clips.len() >= MAX_CLIPS {
                return Err(format!("A cut can produce at most {MAX_CLIPS} clips"));
            }
            let mut clip = p.clip.clone();
            if !used.insert(&p.clip.id) {
                clip.id = new_id();
            }
            if end < out {
                clip.end = p.clip.start + (end - p.offset);
            }
            if start > p.offset {
                clip.start = p.clip.start + (start - p.offset);
            }
            if clip.duration() + EPSILON < 0.1 {
                return Err(format!(
                    "Cut leaves less than 0.1s of clip {}; adjust the range edges",
                    p.clip.id
                ));
            }
            clips.push(clip);
        }
    }
    if clips.is_empty() {
        return Err("No main-track frames to keep".into());
    }
    // The removed clip may have set the original frame rate. Always plan
    // the whole cut on that grid, then compute the resulting project rate.
    let fps = project_frame_rate(clips.iter().map(|clip| c.materials[&clip.material_id].fps));
    if !fps.is_finite() || fps <= 0.0 {
        return Err("Invalid resulting project frame rate".into());
    }
    c.timeline.replace_clips(clips);
    changes::check_ids(&c.timeline)?;
    c.fps = fps;
    Ok(())
}

pub(in crate::mcp) async fn cut(state: &State, args: &Value) -> Result<Value, String> {
    let request = Request::parse(args)?;
    let dry_run = request.dry_run.unwrap_or(true);
    let _operation = crate::material::output_operation().await;
    let mut composition = Composition::load(state, request.id).await?;
    apply(&mut composition, &request)?;
    let mut view = composition.finish(state, dry_run, None).await?;
    if dry_run {
        // The preview may have a different fps. Approval addresses the old grid.
        view["revision"] = json!(request.revision);
    }
    Ok(view)
}
