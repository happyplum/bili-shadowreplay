//! Local material and project editing, plus Bilibili drafts. Only the desktop
//! submission form can publish the draft.

pub(super) mod library;

use serde_json::{json, Value};

use super::tools::argument;
use crate::{
    handlers::{self, project::ClipRequest},
    project::RenderSettings,
    state::State,
};

pub(super) mod composition;

fn integer() -> Value {
    json!({ "type": "integer" })
}

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn id_schema(description: &str) -> Value {
    schema(
        json!({ "id": { "type": "integer", "description": description } }),
        &["id"],
    )
}

fn preview_project_frames_schema() -> Value {
    use handlers::project::review_frames::{MAX_WINDOW_FRAMES, MAX_WINDOW_SAMPLES};

    let mut parameters = schema(
        json!({
            "id": {"type":"integer","minimum":1,"description":"Saved project ID."},
            "page":{"type":"integer","minimum":0,"description":"Automatic contact sheets, zero-based page (default 0). Omit frames and window. Follow next_page until null."},
            "frames": {"type":"array","minItems":1,"maxItems":5,
                "items":{"type":"integer","minimum":0},
                "description":"Detail view: 1–5 zero-based project frames, NOT material timestamps. Omit page and window."},
            "window": {
                "type":"object","additionalProperties":false,"required":["from_frame","duration_frames"],
                "description":"Short action review. Omit page and frames. One silent row-major sheet, sampled nearly uniformly including both ends. NOT video.",
                "properties":{
                    "from_frame":{"type":"integer","minimum":0,"description":"First zero-based project frame."},
                    "duration_frames":{"type":"integer","minimum":2,"maximum":MAX_WINDOW_FRAMES,
                        "description":"Frame count, at most round(4 × project fps). The entire window must fit the project."},
                    "max_frames":{"type":"integer","minimum":2,"maximum":MAX_WINDOW_SAMPLES,"default":MAX_WINDOW_SAMPLES,
                        "description":"Upper bound on sampled pictures, not the window duration."}
                }
            }
        }),
        &["id"],
    );
    parameters["not"] = json!({"anyOf":[
        {"required":["frames","page"]},
        {"required":["frames","window"]},
        {"required":["page","window"]}
    ]});
    parameters
}

fn render_settings_schema() -> Value {
    schema(
        json!({
            "resolution": super::tools::render_resolution_schema(),
            "codec": { "type": "string", "enum": ["hevc", "h264", "av1"], "default": "hevc" },
            "priority": { "type": "string", "enum": ["speed", "quality"], "default": "speed" },
            "bitrate_kbps": { "type": "integer", "minimum": 500, "maximum": 100000, "default": 10000, "description": "Target video bitrate in Kbps." }
        }),
        &["codec", "priority", "bitrate_kbps"],
    )
}

/// The upload form fields clients may fill.
fn project_settings_schema() -> Value {
    let mut settings = render_settings_schema();
    // A default in the patch schema could cause clients to overwrite a
    // previously chosen output canvas or interpolation engine.
    let fields = &mut settings["properties"];
    fields["resolution"]
        .as_object_mut()
        .unwrap()
        .remove("default");
    fields["frame_interpolation"] = json!({
        "type": "boolean",
        "description": "Render at 60 fps, interpolating eligible main-track clips below 60 fps."
    });
    fields["frame_interpolation_engine"] = json!({
        "type": "string",
        "enum": ["cpu", "amd_frc", "rife_vulkan"],
        "description": "Select the motion engine. This does not switch interpolation on."
    });
    settings
}

fn profile_properties() -> serde_json::Map<String, Value> {
    let Value::Object(properties) = json!({
        "uid": text("Bilibili account that will post it, from get_accounts (platform bilibili)."),
        "title": { "type": "string", "minLength": 1, "description": "Title of the submission." },
        "desc": text("Description."),
        "tag": text("Comma-separated tags."),
        "tid": { "type": "integer", "minimum": 1, "description": "Category (分区) id from get_video_typelist." },
        "dynamic": text("Text of the dynamic (动态) published with it.")
    }) else {
        unreachable!("a JSON object literal")
    };
    properties
}

/// Tool name, description and input schema of each tool defined here.
pub(super) fn definitions() -> Vec<(&'static str, String, Value)> {
    let mut tools = library::definitions();
    tools.extend(editing_definitions());
    tools.extend(composition::definitions());
    tools
}

fn editing_definitions() -> Vec<(&'static str, String, Value)> {
    let mut create_upload = profile_properties();
    create_upload.insert(
        "source".into(),
        json!({ "type": "string", "enum": ["material", "project"], "description": "Post a material (video) as is, or a project rendered from its timeline." }),
    );
    create_upload.insert(
        "source_id".into(),
        json!({ "type": "integer", "description": "Id of the material or project." }),
    );
    let mut update_upload = profile_properties();
    update_upload.insert(
        "id".into(),
        json!({ "type": "integer", "description": "Upload id." }),
    );
    vec![
        (
            "get_task",
            "Get a background task: status is pending, processing, success, failed or cancelled. Long tools return a task_id; once it succeeds, metadata.result holds what it produced.".into(),
            schema(json!({
                "id": text("Task id."),
                "wait_seconds": { "type": "integer", "minimum": 0, "maximum": 30, "default": 0, "description": "Wait up to this many seconds for completion. Use 20 when a later step needs the result; on timeout returns the latest status." }
            }), &["id"]),
        ),
        (
            "cancel_task",
            "Cancel a pending or running task on the task queue.".into(),
            schema(json!({ "id": text("Task id.") }), &["id"]),
        ),
        (
            "get_project",
            "Get a project with its main track. Start and end are in and out points within each material, in seconds.".into(),
            id_schema("Project id."),
        ),
        (
            "create_project",
            "Create a project with one full clip per material, in the supplied order. An empty list creates a blank project.".into(),
            schema(
                json!({
                    "material_ids": { "type": "array", "items": integer() },
                    "title": text("Defaults to the first material's title."),
                }),
                &["material_ids"],
            ),
        ),
        (
            "set_project_clips",
            "Replace the main track with clips in play order. Keep an existing clip_id only for the same material. Omitted clips are removed. Avoid editing a project at the same time in the desktop editor.".into(),
            schema(
                json!({
                    "id": { "type": "integer", "description": "Project id." },
                    "clips": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "clip_id": text("Existing clip to keep."),
                                "material_id": integer(),
                                "start": { "type": "number", "minimum": 0, "description": "In point within the material, in seconds. Default 0." },
                                "end": { "type": "number", "exclusiveMinimum": 0, "description": "Out point within the material, in seconds. Default the material's end." },
                                "volume": { "type": "number", "minimum": 0, "maximum": crate::project::MAX_VOLUME, "description": "Of the material's sound. Default 1." }
                            },
                            "required": ["material_id"],
                            "additionalProperties": false
                        }
                    }
                }),
                &["id", "clips"],
            ),
        ),
        (
            "preview_project_frames",
            "Review saved main-track frames. Choose automatic contact sheets (optional page), explicit project frames, or a short sampled window. Inspect next_page when using automatic mode.".into(),
            preview_project_frames_schema(),
        ),
        (
            "update_project_info",
            "Change a project's title, note or both.".into(),
            schema(
                json!({
                    "id": { "type": "integer", "description": "Project id." },
                    "title": { "type": "string", "minLength": 1 },
                    "note": { "type": "string" }
                }),
                &["id"],
            ),
        ),
        (
            "update_project_output_settings",
            "Update encoding for a project and its uploads. Omitted resolution, 60 fps interpolation switch and engine keep their last saved values.".into(),
            schema(json!({"id":integer(), "render_settings":project_settings_schema()}), &["id","render_settings"]),
        ),
        (
            "update_upload_render_settings",
            "Change the source project's encoding settings for a project upload draft. Omitted resolution, interpolation switch and engine keep their saved values.".into(),
            schema(json!({"id":integer(), "render_settings":project_settings_schema()}), &["id","render_settings"]),
        ),
        (
            "delete_project",
            "Delete a project and its files. Its materials are kept.".into(),
            id_schema("Project id."),
        ),
        (
            "export_project",
            "Queue an MP4 export of the saved project. Poll get_task and read metadata.result.path after success. Save a copy outside the temporary folder before quitting BSR.".into(),
            id_schema("Saved project id."),
        ),
        (
            "get_video_typelist",
            "Get Bilibili's submission categories (分区) and their ids, using a configured Bilibili account.".into(),
            schema(json!({}), &[]),
        ),
        (
            "get_uploads",
            "List uploads (投稿): drafts and earlier submissions, with their status (draft, exporting, posting, submitting, unconfirmed, posted, failed) and upload form. Verify unconfirmed submissions on Bilibili; do not retry them.".into(),
            schema(json!({}), &[]),
        ),
        (
            "get_upload",
            "Get an upload with its upload form.".into(),
            id_schema("Upload id."),
        ),
        (
            "create_upload_draft",
            "Create an upload draft of a material or project. It is not posted: a person reviews and posts it from BSR's uploads page. Omitted fields use the upload form's defaults; the cover defaults to the source's.".into(),
            schema(Value::Object(create_upload), &["source", "source_id", "title"]),
        ),
        (
            "update_upload_draft",
            "Change fields of an upload draft. Fields left out keep their stored values. Drafts being posted or already posted cannot change.".into(),
            schema(Value::Object(update_upload), &["id"]),
        ),
        (
            "design_upload_cover",
            "Preview editable 16:9 and 4:3 draft covers locally from one library material frame. Returns JPEGs in that order and a temporary design_id for apply_upload_cover. Does not change the draft.".into(),
            covers::frame_schema(),
        ),
        (
            "design_upload_cover_ai",
            "Only with explicit user consent: sends candidate frames from the selected material and the cover title to BSR's configured vision model, which may be remote. Preview 16:9 and 4:3 covers without saving; use apply_upload_cover with the returned design_id to save.".into(),
            covers::ai_schema(),
        ),
        (
            "apply_upload_cover",
            "Replace the draft's covers and editable cover project with the reviewed design. Requires the original unchanged draft and a recent, single-use design_id. Never publishes.".into(),
            schema(json!({
                "id": { "type": "integer", "minimum": 1, "description": "Original upload draft id." },
                "design_id": { "type": "string", "minLength": 36, "maxLength": 36, "description": "From design_upload_cover or design_upload_cover_ai." }
            }), &["id", "design_id"]),
        ),
        (
            "delete_upload",
            "Delete an upload record and its files. A posted video stays on Bilibili.".into(),
            id_schema("Upload id."),
        ),
    ]
}

/// `value` with the JSON text in `key` parsed, as clients read it.
fn parse_field(mut value: Value, key: &str) -> Value {
    if let Some(parsed) = value[key]
        .as_str()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
    {
        value[key] = parsed;
    }
    value
}

fn to_value(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn optional<T: serde::de::DeserializeOwned>(args: &Value, name: &str) -> Result<Option<T>, String> {
    args.get(name).map(|_| argument(args, name)).transpose()
}

fn project_result(view: handlers::project::ProjectView) -> Result<Value, String> {
    let mut project = parse_field(to_value(view)?, "timeline");
    if let Some(fields) = project.as_object_mut() {
        // Upload details of projects migrated from before uploads had records.
        fields.remove("profile");
    }
    Ok(json!({ "project": project }))
}

pub(super) async fn get_project(state: &State, args: &Value) -> Result<Value, String> {
    let view = handlers::project::get_project(command_state!(state), argument(args, "id")?).await?;
    project_result(view)
}

pub(super) async fn create_project(state: &State, args: &Value) -> Result<Value, String> {
    let material_ids: Vec<i64> = argument(args, "material_ids")?;
    let view = handlers::project::create_project_strict(
        state,
        optional(args, "title")?.unwrap_or_default(),
        material_ids,
    )
    .await?;
    project_result(view)
}

pub(super) async fn set_project_clips(state: &State, args: &Value) -> Result<Value, String> {
    let clips: Vec<ClipRequest> = argument(args, "clips")?;
    let view = handlers::project::set_project_clips(state, argument(args, "id")?, clips).await?;
    project_result(view)
}

pub(super) async fn update_project_info(state: &State, args: &Value) -> Result<Value, String> {
    let title: Option<String> = optional(args, "title")?;
    let note: Option<String> = optional(args, "note")?;
    if title.is_none() && note.is_none() {
        return Err("Provide title, note or both".into());
    }
    let id = argument(args, "id")?;
    handlers::project::update_project_info(command_state!(state), id, title, note, None).await?;
    get_project(state, args).await
}

/// Re-apply the patch to the latest saved timeline on each concurrent update.
/// Project and draft tools must keep the same settings on the source project.
async fn patch_output(state: &State, id: i64, args: &Value) -> Result<(), String> {
    let patch: OutputPatch = argument(args, "render_settings")?;
    handlers::project::try_edit_project_timeline(&state.db, id, |timeline| {
        patch.apply(&mut timeline.render_settings)
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputPatch {
    codec: crate::project::VideoCodec,
    priority: crate::project::EncodingPriority,
    bitrate_kbps: u32,
    resolution: Option<crate::project::RenderResolution>,
    frame_interpolation: Option<bool>,
    frame_interpolation_engine: Option<crate::project::FrameInterpolationEngine>,
}

impl OutputPatch {
    fn apply(&self, current: &mut RenderSettings) -> Result<bool, String> {
        let next = RenderSettings {
            codec: self.codec,
            priority: self.priority,
            bitrate_kbps: self.bitrate_kbps,
            resolution: self.resolution.unwrap_or(current.resolution),
            frame_interpolation: self
                .frame_interpolation
                .unwrap_or(current.frame_interpolation),
            frame_interpolation_engine: self
                .frame_interpolation_engine
                .unwrap_or(current.frame_interpolation_engine),
        };
        next.validate()?;
        let changed = *current != next;
        *current = next;
        Ok(changed)
    }
}

pub(super) async fn update_project_output_settings(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    patch_output(state, argument(args, "id")?, args).await?;
    get_project(state, args).await
}

pub(super) async fn update_upload_render_settings(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let upload = state.db.get_upload(argument(args, "id")?).await?;
    handlers::upload::ensure_editable(state, &upload).await?;
    if upload.source != "project" {
        return Err("Only a project draft has render settings".into());
    }
    patch_output(state, upload.source_id, args).await?;
    get_upload(state, args).await
}

pub(super) mod covers;

fn upload_result(view: handlers::upload::UploadView) -> Result<Value, String> {
    Ok(json!({ "upload": parse_field(to_value(view)?, "profile") }))
}

pub(super) async fn get_uploads(state: &State) -> Result<Value, String> {
    let uploads = handlers::upload::get_uploads(command_state!(state))
        .await?
        .into_iter()
        .map(|view| Ok(parse_field(to_value(view)?, "profile")))
        .collect::<Result<Vec<_>, String>>()?;
    Ok(json!({ "uploads": uploads }))
}

pub(super) async fn get_upload(state: &State, args: &Value) -> Result<Value, String> {
    upload_result(handlers::upload::get_upload(command_state!(state), argument(args, "id")?).await?)
}

/// Copy the upload form fields given in `args` into `profile`.
fn apply_profile_fields(args: &Value, profile: &mut Value) {
    for key in ["title", "desc", "tag", "tid", "dynamic"] {
        if let Some(value) = args.get(key) {
            profile[key] = value.clone();
        }
    }
}

pub(super) async fn create_upload_draft(state: &State, args: &Value) -> Result<Value, String> {
    let uid: Option<String> = optional(args, "uid")?;
    if let Some(uid) = &uid {
        state
            .db
            .get_account("bilibili", uid)
            .await
            .map_err(|_| format!("No Bilibili account with UID {uid}"))?;
    }
    let mut profile = to_value(recorder::platforms::bilibili::profile::Profile::default())?;
    apply_profile_fields(args, &mut profile);
    let view = handlers::upload::create_upload(
        command_state!(state),
        argument(args, "source")?,
        argument(args, "source_id")?,
        String::new(),
        profile,
    )
    .await?;
    let view = match uid {
        Some(uid) => {
            handlers::upload::patch_upload(state, view.upload.id, Some(&uid), |_| {}).await?
        }
        None => view,
    };
    upload_result(view)
}

pub(super) async fn update_upload_draft(state: &State, args: &Value) -> Result<Value, String> {
    let uid: Option<String> = optional(args, "uid")?;
    let view =
        handlers::upload::patch_upload(state, argument(args, "id")?, uid.as_deref(), |profile| {
            apply_profile_fields(args, profile)
        })
        .await?;
    upload_result(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_settings_schema_matches_current_render_settings() {
        let (_, _, schema) = definitions()
            .into_iter()
            .find(|(name, _, _)| *name == "update_project_output_settings")
            .unwrap();
        let settings = &schema["properties"]["render_settings"];
        assert_eq!(
            settings["required"],
            json!(["codec", "priority", "bitrate_kbps"])
        );
        let properties = &settings["properties"];
        assert_eq!(properties["codec"]["enum"], json!(["hevc", "h264", "av1"]));
        assert_eq!(properties["frame_interpolation"]["type"], "boolean");
        assert_eq!(
            properties["frame_interpolation_engine"]["enum"],
            json!(["cpu", "amd_frc", "rife_vulkan"])
        );
        assert_eq!(
            properties["resolution"]["enum"],
            json!(["original", "4k", "2k", "1080p", "portrait", "square"])
        );
        assert_eq!(properties["priority"]["enum"], json!(["speed", "quality"]));
        assert_eq!(properties["bitrate_kbps"]["minimum"], 500);
        assert_eq!(properties["bitrate_kbps"]["maximum"], 100000);
        assert!(properties.get("quality").is_none());
        let defaults = serde_json::to_value(RenderSettings::default()).unwrap();
        for field in ["codec", "priority", "bitrate_kbps"] {
            assert_eq!(properties[field]["default"], defaults[field]);
        }
        for field in [
            "resolution",
            "frame_interpolation",
            "frame_interpolation_engine",
        ] {
            assert!(properties[field].get("default").is_none());
        }
    }

    #[test]
    fn editing_the_bitrate_preserves_the_canvas_and_interpolation() {
        use crate::project::{FrameInterpolationEngine, RenderResolution};

        let mut settings = RenderSettings {
            resolution: RenderResolution::Portrait,
            frame_interpolation: true,
            frame_interpolation_engine: FrameInterpolationEngine::RifeVulkan,
            ..Default::default()
        };
        let mut fields = json!({"codec":"h264","priority":"quality","bitrate_kbps":5500});
        let patch = serde_json::from_value::<OutputPatch>(fields.clone()).unwrap();
        assert!(patch.apply(&mut settings).unwrap());
        assert!(!patch.apply(&mut settings).unwrap());
        assert_eq!(settings.bitrate_kbps, 5500);
        assert_eq!(settings.resolution, RenderResolution::Portrait);
        assert!(settings.frame_interpolation);
        assert_eq!(
            settings.frame_interpolation_engine,
            FrameInterpolationEngine::RifeVulkan
        );
        fields["frame_interpolation"] = json!(false);
        fields["frame_interpolation_engine"] = json!("amd_frc");
        assert!(serde_json::from_value::<OutputPatch>(fields.clone())
            .unwrap()
            .apply(&mut settings)
            .unwrap());
        assert!(!settings.frame_interpolation);
        assert_eq!(
            settings.frame_interpolation_engine,
            FrameInterpolationEngine::AmdFrc
        );
        fields["bitrate_kbps"] = json!(0);
        let saved = settings.clone();
        assert!(serde_json::from_value::<OutputPatch>(fields)
            .unwrap()
            .apply(&mut settings)
            .is_err());
        assert_eq!(settings, saved);
    }

    #[test]
    fn profile_fields_patch_only_what_is_given() {
        let mut profile =
            to_value(recorder::platforms::bilibili::profile::Profile::default()).unwrap();
        apply_profile_fields(&json!({ "title": "高光", "tid": 171 }), &mut profile);
        assert_eq!(profile["title"], "高光");
        assert_eq!(profile["tid"], 171);
        assert_eq!(profile["copyright"], 1);
        assert_eq!(profile["desc"], "");
        assert!(
            serde_json::from_value::<recorder::platforms::bilibili::profile::Profile>(profile)
                .is_ok()
        );
    }

    #[test]
    fn results_show_stored_json_as_objects() {
        let value = parse_field(json!({ "profile": "{\"title\":\"a\"}" }), "profile");
        assert_eq!(value["profile"]["title"], "a");
        // Text that is not JSON stays as it is.
        let value = parse_field(json!({ "profile": "" }), "profile");
        assert_eq!(value["profile"], "");
    }
}
