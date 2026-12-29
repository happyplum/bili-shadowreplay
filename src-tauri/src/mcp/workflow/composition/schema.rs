use super::super::{schema, text};
use super::{MAX_EDITS, MAX_PAGE};
use crate::project::MAX_VOLUME;
use serde_json::{json, Value};

pub(in crate::mcp::workflow) fn definitions() -> Vec<(&'static str, String, Value)> {
    let project = json!({"type":"integer","description":"Project id."});
    let revision = text("Exact revision returned by get_project_composition.");
    let dry_run = json!({
        "type":"boolean","default":true,
        "description":"Preview without writing. Repeat with false to save. New ids in a preview are temporary."
    });
    let duration = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    let start = json!({"type":"integer","minimum":0,"maximum":u32::MAX});
    let clip = schema(
        json!({
            "kind":{"type":"string","enum":["clip"]},
            "index":{"type":"integer","minimum":0,"description":"New zero-based index of the clip after preceding edits."},
            "source_start_frame":start,
            "volume":{"type":"number","minimum":0,"maximum":MAX_VOLUME,"description":"Original sound gain. 1 is unchanged, 0 is silent."}
        }),
        &["kind"],
    );
    let edit = schema(
        json!({
            "op":{"type":"string","enum":["update"]},
            "id":text("Existing main-track clip id."),
            "duration_frames":duration,
            "item":clip
        }),
        &["op", "id", "item"],
    );
    vec![
        (
            "cut_project_ranges",
            "Cut [from_frame, from_frame + duration_frames) on the original get_project_composition grid. keep concatenates in supplied order, including repeats. remove deletes the union. split cuts at both edges, keeping all footage. Leave at least 0.1s per clip and at most 500 clips. Reinspect on stale revision.".into(),
            schema(json!({
                "id":project,
                "revision":revision,
                "dry_run":dry_run,
                "mode":{"type":"string","enum":["keep","remove","split"]},
                "ranges":{"type":"array","minItems":1,"maxItems":MAX_EDITS,"items":schema(json!({
                    "from_frame":start,
                    "duration_frames":duration
                }), &["from_frame","duration_frames"])}
            }), &["id","revision","mode","ranges"]),
        ),
        (
            "get_project_composition",
            "Inspect a saved project's revision, editing fps, dimensions, duration and main-track clips. Frame spans are half open. All frame numbers use the project fps, even for source_start_frame. Omit offset and limit to read all clips.".into(),
            schema(json!({
                "id":project,
                "offset":{"type":"integer","minimum":0,"default":0},
                "limit":{"type":"integer","minimum":1,"maximum":MAX_PAGE}
            }), &["id"]),
        ),
        (
            "edit_project_composition",
            "Atomically trim, reorder or adjust the original sound of saved clips. Update each id once. source_start_frame uses project fps. Omitting duration_frames keeps the source out point. Leave at least 0.1s per clip. Returns edited_ids in request order. Reinspect on stale revision.".into(),
            schema(json!({
                "id":project,
                "revision":revision,
                "dry_run":dry_run,
                "edits":{"type":"array","minItems":1,"maxItems":MAX_EDITS,"items":edit}
            }), &["id","revision","edits"]),
        ),
    ]
}
