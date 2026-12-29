//! Inspect and edit a single main track on the editor's project-frame grid.

mod changes;
mod schema;
mod splice;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::ffmpeg::project::project_frame_rate;
use crate::project::{timeline_revision as revision, Timeline};
use crate::state::State;

pub(in crate::mcp) use changes::edit;
pub(super) use schema::definitions;
pub(in crate::mcp) use splice::cut;

const MAX_EDITS: usize = 100;
const MAX_PAGE: usize = 200;
const EPSILON: f64 = 1e-6;
const STALE: &str = "Timeline or fps changed; call get_project_composition again and replan";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspect {
    id: i64,
    offset: Option<usize>,
    limit: Option<usize>,
}

struct Media {
    duration: f64,
    fps: f64,
    dimensions: (u32, u32),
    has_audio: bool,
}

async fn probe(output: &Path, file: &str, recorded: f64) -> Result<Media, String> {
    let path = crate::safe_path::join_relative(output, file).ok_or("Invalid library file")?;
    // A media file may be a link outside the library.
    let path = tokio::fs::canonicalize(path)
        .await
        .map_err(|_| "Missing library file")?;
    if !path.starts_with(output) || !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
        return Err("Invalid library file".into());
    }
    let probe = ffmpeg_utils::probe_local_media_details(&path)
        .await
        .map_err(|_| "Cannot probe library media")?;
    inspected_media(probe, recorded)
}

fn inspected_media(probe: ffmpeg_utils::MediaProbe, recorded: f64) -> Result<Media, String> {
    let playback = probe.playback_duration();
    // Unlike the UI's lazy migration, even probing a legacy row in a dry run
    // must not write anything. Do not guess a duration from whole seconds.
    let duration = if recorded > 0.0 {
        recorded.min(playback)
    } else {
        playback
    };
    if !duration.is_finite() || duration <= 0.0 {
        return Err("Unknown source duration".into());
    }
    let dimensions = probe.display_dimensions;
    if dimensions.0 == 0 || dimensions.1 == 0 {
        return Err("Material has no picture".into());
    }
    Ok(Media {
        duration,
        fps: probe.metadata.fps,
        dimensions,
        has_audio: !probe.metadata.audio_codec.is_empty(),
    })
}

struct Composition {
    id: i64,
    saved: String,
    timeline: Timeline,
    materials: HashMap<i64, Media>,
    fps: f64,
}

impl Composition {
    async fn load(state: &State, id: i64) -> Result<Self, String> {
        let saved = state.db.get_project(id).await?.timeline;
        let timeline = Timeline::parse(&saved)?;
        if timeline.clips.is_empty() {
            return Err("Expected a project with at least one main-track clip".into());
        }
        changes::check_ids(&timeline)?;
        let output = state.config.read().await.output.clone();
        let output = tokio::fs::canonicalize(output)
            .await
            .map_err(|_| "Missing output directory")?;
        let mut materials = HashMap::new();
        for material in timeline.material_ids() {
            let video = state
                .db
                .get_video(material)
                .await
                .map_err(|_| format!("Unknown material {material}"))?;
            let source = probe(&output, &video.file, video.duration)
                .await
                .map_err(|e| format!("Material {material}: {e}"))?;
            materials.insert(material, source);
        }
        let fps = project_frame_rate(materials.values().map(|m| m.fps));
        if !fps.is_finite() || fps <= 0.0 {
            return Err("Invalid project frame rate".into());
        }
        Ok(Self {
            id,
            saved,
            timeline,
            materials,
            fps,
        })
    }

    fn revision(&self) -> String {
        revision(self.id, &self.saved, self.fps)
    }

    /// Round cumulative boundaries, not the duration of each fractional cut.
    fn frame(&self, seconds: f64) -> u64 {
        crate::project::timeline_frame(seconds, self.fps)
    }

    fn view(&self, offset: usize, limit: usize) -> Value {
        let timeline = &self.timeline;
        let clips: Vec<_> = timeline.placed().iter().skip(offset).take(limit).map(|placed| {
            let clip = placed.clip;
            let media = &self.materials[&clip.material_id];
            let from = self.frame(placed.offset);
            json!({
                "id":clip.id, "material_id":clip.material_id, "volume":clip.volume,
                "from_frame":from, "duration_frames":self.frame(placed.offset + clip.duration()) - from,
                "source_start_frame": (clip.start * self.fps).round() as u64,
                "source_start_seconds":clip.start, "source_end_seconds":clip.end,
                "material_seconds":media.duration, "material_fps":media.fps, "has_audio":media.has_audio
            })
        }).collect();
        let (width, height) = self.materials[&timeline.clips[0].material_id].dimensions;
        let (width, height) = timeline
            .render_settings
            .resolution
            .dimensions(width, height);
        let silent: Vec<_> = timeline
            .clips
            .iter()
            .filter(|clip| clip.volume == 0.0 || !self.materials[&clip.material_id].has_audio)
            .map(|clip| &clip.id)
            .collect();
        let frames = self.frame(timeline.main_duration());
        json!({
            "id":self.id, "revision":self.revision(), "fps":self.fps,
            "width":width, "height":height,
            "duration_frames":frames, "main_duration_frames":frames,
            "clips":clips, "total_clips":timeline.clips.len(),
            "quality_checks":{"clips_without_original_sound":silent}
        })
    }

    fn validate(&self, changed: Option<&[String]>) -> Result<(), String> {
        let material = |id| self.materials.get(&id).map(|m| m.duration);
        self.timeline.validate(material)?;
        // The render validator tolerates half a second of padding for legacy
        // cuts. New edits must fit their source within 0.01 frame of rounding.
        for clip in &self.timeline.clips {
            if changed.is_none_or(|ids| ids.contains(&clip.id))
                && clip.end > self.materials[&clip.material_id].duration + 0.01 / self.fps
            {
                return Err(format!("Clip {} is outside its source", clip.id));
            }
        }
        Ok(())
    }

    /// A structural cut changes the entire track. Other edits report ids in
    /// request order. In both cases a dry run leaves the saved revision intact.
    async fn finish(
        mut self,
        state: &State,
        dry_run: bool,
        changed: Option<Vec<String>>,
    ) -> Result<Value, String> {
        self.validate(changed.as_deref())?;
        if !dry_run {
            // Never rebase a validated plan onto another editor's timeline.
            let next = self.timeline.to_json();
            let now = chrono::Local::now().to_rfc3339();
            if !state
                .db
                .replace_project_timeline(self.id, &self.saved, &next, &now)
                .await?
            {
                return Err(STALE.into());
            }
            self.saved = next;
        }
        let mut view = self.view(0, usize::MAX);
        let edited = changed.unwrap_or_else(|| {
            self.timeline
                .clips
                .iter()
                .map(|clip| clip.id.clone())
                .collect()
        });
        view["dry_run"] = json!(dry_run);
        view["edited_ids"] = json!(edited);
        Ok(view)
    }
}

pub(in crate::mcp) async fn get(state: &State, args: &Value) -> Result<Value, String> {
    let args = Inspect::deserialize(args).map_err(|e| e.to_string())?;
    if args.limit.is_some_and(|n| !(1..=MAX_PAGE).contains(&n)) {
        return Err(format!("limit must be between 1 and {MAX_PAGE}"));
    }
    let _operation = crate::material::output_operation().await;
    let composition = Composition::load(state, args.id).await?;
    Ok(composition.view(args.offset.unwrap_or(0), args.limit.unwrap_or(usize::MAX)))
}
