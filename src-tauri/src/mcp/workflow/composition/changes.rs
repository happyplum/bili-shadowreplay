//! Update an existing clip by id. Edits are applied in order on a private snapshot.

use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

use super::{Composition, State, EPSILON, MAX_EDITS, STALE};
use crate::project::Timeline;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: i64,
    revision: String,
    dry_run: Option<bool>,
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Edit {
    Update {
        id: String,
        duration_frames: Option<u32>,
        item: Item,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Item {
    Clip {
        index: Option<usize>,
        source_start_frame: Option<u32>,
        volume: Option<f64>,
    },
}

pub(super) fn check_ids(timeline: &Timeline) -> Result<(), String> {
    let mut ids = HashSet::new();
    for clip in &timeline.clips {
        if clip.id.trim().is_empty() || !ids.insert(&clip.id) {
            return Err("Timeline contains empty or duplicate ids".into());
        }
    }
    Ok(())
}

impl Edit {
    fn apply(self, timeline: &mut Timeline, fps: f64) -> Result<String, String> {
        let Self::Update {
            id,
            duration_frames,
            item:
                Item::Clip {
                    index,
                    source_start_frame,
                    volume,
                },
        } = self;
        let current = timeline
            .clips
            .iter()
            .position(|clip| clip.id == id)
            .ok_or("Unknown clip id")?;
        let index = index.unwrap_or(current);
        if index >= timeline.clips.len() {
            return Err("Invalid clip index".into());
        }
        let mut clip = timeline.clips[current].clone();
        if let Some(frame) = source_start_frame {
            clip.start = f64::from(frame) / fps;
        }
        if let Some(frames) = duration_frames {
            clip.end = clip.start + f64::from(frames) / fps;
        }
        if clip.duration() + EPSILON < 0.1 {
            return Err("Clip must last at least 0.1s".into());
        }
        if let Some(gain) = volume {
            clip.volume = gain;
        }
        timeline.clips.remove(current);
        timeline.clips.insert(index, clip);
        Ok(id)
    }
}

impl Request {
    fn apply(self, c: &mut Composition) -> Result<Vec<String>, String> {
        if !(1..=MAX_EDITS).contains(&self.edits.len()) {
            return Err(format!("Provide 1 to {MAX_EDITS} edits"));
        }
        if self.revision != c.revision() {
            return Err(STALE.into());
        }
        let mut changed = Vec::with_capacity(self.edits.len());
        for (index, edit) in self.edits.into_iter().enumerate() {
            let id = edit
                .apply(&mut c.timeline, c.fps)
                .map_err(|e| format!("edits[{index}]: {e}"))?;
            if changed.contains(&id) {
                return Err("Edit each id once per request".into());
            }
            changed.push(id);
        }
        Ok(changed)
    }
}

pub(in crate::mcp) async fn edit(state: &State, args: &Value) -> Result<Value, String> {
    let request = Request::deserialize(args).map_err(|e| e.to_string())?;
    let dry_run = request.dry_run.unwrap_or(true);
    let _operation = crate::material::output_operation().await;
    let mut composition = Composition::load(state, request.id).await?;
    let changed = request.apply(&mut composition)?;
    composition.finish(state, dry_run, Some(changed)).await
}
