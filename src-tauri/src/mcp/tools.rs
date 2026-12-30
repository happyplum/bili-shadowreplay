//! Desktop MCP catalog and dispatcher. Inputs are validated against the
//! published schema by the protocol layer before any operation runs.

use super::{jobs, workflow};
use crate::{database::video::VideoRow, handlers, image_signature::ImageFormat, state::State};
use base64::Engine;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::path::{Component, Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    GetAccounts,
    GetAllVideos,
    GetVideo,
    GetProjects,
    GetBackgroundTasks,
    RemoveAccount,
    UpdateVideoNote,
    GetMaterialUsage,
    GetCoverStickers,
    UpdateUploadRenderSettings,
    DeleteBackgroundTask,
    GetVideoCover,
    DeleteVideo,
    ExtractVideoFrames,
    GetVideoMetadata,
    MergeVideos,
    GetTask,
    CancelTask,
    GetProject,
    CreateProject,
    SetProjectClips,
    GetProjectComposition,
    EditProjectComposition,
    CutProjectRanges,
    PreviewProjectFrames,
    UpdateProjectInfo,
    UpdateProjectOutputSettings,
    DeleteProject,
    ExportProject,
    GetVideoTypelist,
    GetUploads,
    GetUpload,
    CreateUploadDraft,
    UpdateUploadDraft,
    DesignUploadCover,
    DesignUploadCoverAi,
    ApplyUploadCover,
    DeleteUpload,
}

struct ActionCapabilities {
    readonly: bool,
    destructive: bool,
    idempotent: bool,
    open_world: bool,
}

impl Action {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "get_accounts" => Self::GetAccounts,
            "get_all_videos" => Self::GetAllVideos,
            "get_video" => Self::GetVideo,
            "get_projects" => Self::GetProjects,
            "get_background_tasks" => Self::GetBackgroundTasks,
            "remove_account" => Self::RemoveAccount,
            "update_video_note" => Self::UpdateVideoNote,
            "get_material_usage" => Self::GetMaterialUsage,
            "get_cover_stickers" => Self::GetCoverStickers,
            "update_upload_render_settings" => Self::UpdateUploadRenderSettings,
            "delete_background_task" => Self::DeleteBackgroundTask,
            "get_video_cover" => Self::GetVideoCover,
            "delete_video" => Self::DeleteVideo,
            "extract_video_frames" => Self::ExtractVideoFrames,
            "get_video_metadata" => Self::GetVideoMetadata,
            "merge_videos" => Self::MergeVideos,
            "get_task" => Self::GetTask,
            "cancel_task" => Self::CancelTask,
            "get_project" => Self::GetProject,
            "create_project" => Self::CreateProject,
            "set_project_clips" => Self::SetProjectClips,
            "get_project_composition" => Self::GetProjectComposition,
            "edit_project_composition" => Self::EditProjectComposition,
            "cut_project_ranges" => Self::CutProjectRanges,
            "preview_project_frames" => Self::PreviewProjectFrames,
            "update_project_info" => Self::UpdateProjectInfo,
            "update_project_output_settings" => Self::UpdateProjectOutputSettings,
            "delete_project" => Self::DeleteProject,
            "export_project" => Self::ExportProject,
            "get_video_typelist" => Self::GetVideoTypelist,
            "get_uploads" => Self::GetUploads,
            "get_upload" => Self::GetUpload,
            "create_upload_draft" => Self::CreateUploadDraft,
            "update_upload_draft" => Self::UpdateUploadDraft,
            "design_upload_cover" => Self::DesignUploadCover,
            "design_upload_cover_ai" => Self::DesignUploadCoverAi,
            "apply_upload_cover" => Self::ApplyUploadCover,
            "delete_upload" => Self::DeleteUpload,
            _ => return None,
        })
    }

    fn capabilities(self) -> ActionCapabilities {
        const WRITE: ActionCapabilities = ActionCapabilities {
            readonly: false,
            destructive: false,
            idempotent: false,
            open_world: false,
        };
        const READ_ONLY: ActionCapabilities = ActionCapabilities {
            readonly: true,
            idempotent: true,
            ..WRITE
        };
        const DESTRUCTIVE: ActionCapabilities = ActionCapabilities {
            destructive: true,
            ..WRITE
        };

        match self {
            Self::GetAccounts
            | Self::GetAllVideos
            | Self::GetVideo
            | Self::GetProjects
            | Self::GetBackgroundTasks
            | Self::GetMaterialUsage
            | Self::GetCoverStickers
            | Self::GetVideoCover
            | Self::ExtractVideoFrames
            | Self::GetVideoMetadata
            | Self::GetTask
            | Self::GetProject
            | Self::GetProjectComposition
            | Self::PreviewProjectFrames
            | Self::GetUploads
            | Self::GetUpload
            | Self::DesignUploadCover => READ_ONLY,
            Self::GetVideoTypelist => ActionCapabilities {
                open_world: true,
                ..READ_ONLY
            },
            Self::DesignUploadCoverAi => ActionCapabilities {
                open_world: true,
                ..WRITE
            },
            Self::UpdateVideoNote
            | Self::UpdateUploadRenderSettings
            | Self::CancelTask
            | Self::CreateProject
            | Self::UpdateProjectInfo
            | Self::UpdateProjectOutputSettings
            | Self::ExportProject
            | Self::CreateUploadDraft
            | Self::UpdateUploadDraft
            | Self::MergeVideos => WRITE,
            Self::RemoveAccount => ActionCapabilities {
                open_world: true,
                ..DESTRUCTIVE
            },
            Self::DeleteBackgroundTask
            | Self::DeleteVideo
            | Self::SetProjectClips
            | Self::EditProjectComposition
            | Self::CutProjectRanges
            | Self::DeleteProject
            | Self::ApplyUploadCover
            | Self::DeleteUpload => DESTRUCTIVE,
        }
    }
}

pub(super) fn definitions() -> Vec<Value> {
    workflow::definitions()
        .into_iter()
        .map(|(name, description, schema)| {
            let capabilities = Action::from_name(name)
                .expect("MCP tool has a handler")
                .capabilities();
            json!({
                "name": name,
                "description": description,
                "inputSchema": schema,
                "annotations": {
                    "readOnlyHint": capabilities.readonly,
                    "destructiveHint": capabilities.destructive,
                    "idempotentHint": capabilities.idempotent,
                    "openWorldHint": capabilities.open_world
                }
            })
        })
        .collect()
}

/// Shared by the material tools and the project/upload workflow.
pub(super) fn render_resolution_schema() -> Value {
    use crate::project::RenderResolution;
    json!({
        "type": "string",
        "enum": [
            RenderResolution::Original, RenderResolution::Uhd4k, RenderResolution::Qhd2k,
            RenderResolution::FullHd1080p, RenderResolution::Portrait, RenderResolution::Square
        ],
        "default": RenderResolution::default(),
        "description": "Original keeps source dimensions. Fixed canvases: 4k 3840×2160, 2k 2560×1440, 1080p 1920×1080, portrait 1080×1920, square 1080×1080. Fit without cropping; black bars may appear."
    })
}

pub(super) fn argument<T: DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    let value = args
        .get(name)
        .ok_or_else(|| format!("Missing argument: {name}"))?;
    serde_json::from_value(value.clone())
        .map_err(|error| format!("Invalid argument {name}: {error}"))
}

/// Read current file-backed covers and legacy inline covers without duplicating
/// the image bytes in the text/structured metadata.
async fn video_cover_result(output_dir: &Path, id: i64, cover: &str) -> Result<Value, String> {
    if cover.is_empty() {
        return Err(format!("Video {id} has no cover"));
    }
    let inline = cover.starts_with("data:");
    let bytes = if inline {
        let (_, data) = cover
            .split_once(',')
            .filter(|(header, _)| header.starts_with("data:image/") && header.ends_with(";base64"))
            .ok_or_else(|| format!("Video {id} cover must be a Base64 image data URL"))?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|error| format!("Failed to decode video {id} cover: {error}"))?
    } else {
        if !Path::new(cover)
            .components()
            .all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
        {
            return Err(format!(
                "Video {id} cover must be a relative path inside the output directory"
            ));
        }
        let cover_path = handlers::project::local_path(
            output_dir,
            &cover.replace(std::path::MAIN_SEPARATOR, "/"),
        )
        .map_err(|error| format!("Failed to read video cover {cover}: {error}"))?;
        tokio::fs::read(&cover_path).await.map_err(|error| {
            format!(
                "Failed to read video cover {}: {error}",
                cover_path.display()
            )
        })?
    };
    if bytes.is_empty() {
        return Err(format!("Video cover is empty for video {id}"));
    }
    // Cover updates write to a .jpg filename even when the supplied data URL
    // contains another image format. Determine the MIME type from the bytes.
    let mime_type = match ImageFormat::detect(&bytes) {
        Some(ImageFormat::Jpeg) => "image/jpeg",
        Some(ImageFormat::Png) => "image/png",
        Some(ImageFormat::Gif) => "image/gif",
        Some(ImageFormat::WebP) => "image/webp",
        None => {
            return Err(format!(
                "Unsupported video cover image format for video {id}"
            ))
        }
    };
    Ok(json!({
        "response": { "id": id, "cover": if inline { None } else { Some(cover) } },
        "parts": [{
            "type": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            "mimeType": mime_type
        }]
    }))
}

async fn review_frames(state: &State, args: &Value) -> Result<Value, String> {
    use handlers::project::review_frames::Request;

    let request = match (args.get("frames"), args.get("page"), args.get("window")) {
        (None, None, None) => Request::Automatic(0),
        (Some(_), None, None) => Request::Explicit(argument(args, "frames")?),
        (None, Some(_), None) => Request::Automatic(argument(args, "page")?),
        (None, None, Some(_)) => Request::Window(argument(args, "window")?),
        _ => return Err("Choose at most one of frames, page or window".into()),
    };
    handlers::project::preview_project_frames(state, argument(args, "id")?, request).await
}

// Tools use the material ID and library key. Only the desktop needs the
// original's absolute path. VideoRow omits empty paths from serialization.
fn listed_video(mut video: VideoRow) -> VideoRow {
    video.external_path.clear();
    video
}

pub(super) async fn call(state: &State, name: &str, args: Value) -> Result<Value, String> {
    let action = Action::from_name(name).ok_or_else(|| format!("Unknown tool: {name}"))?;
    let command_state = command_state!(state);
    match action {
        Action::GetAccounts => Ok(workflow::library::account_result(
            state.db.get_accounts().await?,
        )),
        Action::GetAllVideos => {
            let videos: Vec<_> = state
                .db
                .get_all_videos()
                .await?
                .into_iter()
                .map(listed_video)
                .collect();
            Ok(json!({ "videos": videos }))
        }
        Action::GetVideo => {
            let video = state.db.get_video(argument(&args, "id")?).await?;
            Ok(json!({ "video": listed_video(video) }))
        }
        Action::GetProjects => {
            let offset = args["offset"].as_i64().unwrap_or(0);
            let limit = args["limit"].as_i64().unwrap_or(20);
            Ok(json!({ "projects": state.db.project_index(offset,limit).await? }))
        }
        Action::GetBackgroundTasks => Ok(json!({ "tasks": state.db.get_tasks().await? })),
        Action::UpdateVideoNote => workflow::library::update_video_note(state, &args).await,
        Action::GetMaterialUsage => workflow::library::get_material_usage(state, &args).await,
        Action::GetCoverStickers => workflow::library::get_cover_stickers(state, &args).await,
        Action::UpdateUploadRenderSettings => {
            workflow::update_upload_render_settings(state, &args).await
        }
        Action::RemoveAccount => {
            handlers::account::remove_account(
                command_state,
                argument(&args, "platform")?,
                argument(&args, "uid")?,
            )
            .await?;
            Ok(json!({ "success": true }))
        }
        Action::DeleteBackgroundTask => {
            let id: String = argument(&args, "id")?;
            handlers::task::delete_task(command_state, &id).await?;
            Ok(json!({ "success": true }))
        }
        Action::GetVideoCover => {
            let id = argument(&args, "id")?;
            let cover = state
                .db
                .get_video_cover(id)
                .await
                .map_err(|error| error.to_string())?;
            let output_dir = state.config.read().await.output.clone();
            video_cover_result(Path::new(&output_dir), id, &cover).await
        }
        Action::DeleteVideo => {
            handlers::video::delete_video(command_state, argument(&args, "id")?).await?;
            Ok(json!({ "success": true }))
        }
        Action::GetTask => {
            let wait = args["wait_seconds"].as_u64().unwrap_or(0);
            jobs::wait_for_task(state, &argument::<String>(&args, "id")?, wait).await
        }
        Action::CancelTask => {
            let id: String = argument(&args, "id")?;
            jobs::task(state, &id).await?;
            handlers::video::cancel(command_state, id.clone()).await?;
            jobs::task(state, &id).await
        }
        Action::GetProject => workflow::get_project(state, &args).await,
        Action::CreateProject => workflow::create_project(state, &args).await,
        Action::SetProjectClips => workflow::set_project_clips(state, &args).await,
        Action::GetProjectComposition => workflow::composition::get(state, &args).await,
        Action::EditProjectComposition => workflow::composition::edit(state, &args).await,
        Action::CutProjectRanges => workflow::composition::cut(state, &args).await,
        Action::PreviewProjectFrames => review_frames(state, &args).await,
        Action::UpdateProjectInfo => workflow::update_project_info(state, &args).await,
        Action::UpdateProjectOutputSettings => {
            workflow::update_project_output_settings(state, &args).await
        }
        Action::DeleteProject => {
            let id = argument(&args, "id")?;
            handlers::project::delete_project(command_state, id).await?;
            Ok(json!({ "success": true }))
        }
        Action::ExportProject => {
            let id: i64 = argument(&args, "id")?;
            if args.as_object().is_none_or(|fields| fields.len() != 1) {
                return Err("export_project accepts only the saved project id".into());
            }
            let started = handlers::project::export_saved_project(state, id).await?;
            Ok(json!({
                "task_id": started.task.id,
                "status": started.task.status,
                "path": started.path
            }))
        }
        Action::GetVideoTypelist => {
            let typelist = handlers::video::get_video_typelist(command_state).await?;
            Ok(json!({ "typelist": typelist }))
        }
        Action::GetUploads => workflow::get_uploads(state).await,
        Action::GetUpload => workflow::get_upload(state, &args).await,
        Action::CreateUploadDraft => workflow::create_upload_draft(state, &args).await,
        Action::UpdateUploadDraft => workflow::update_upload_draft(state, &args).await,
        Action::DesignUploadCover => workflow::covers::design(state, &args).await,
        Action::DesignUploadCoverAi => workflow::covers::design_ai(state, &args).await,
        Action::ApplyUploadCover => workflow::covers::apply(state, &args).await,
        Action::DeleteUpload => {
            let id = argument(&args, "id")?;
            handlers::upload::delete_upload(command_state, id).await?;
            Ok(json!({ "success": true }))
        }
        Action::ExtractVideoFrames => {
            let timestamps = args
                .get("timestamps")
                .map(|_| argument(&args, "timestamps"))
                .transpose()?
                .unwrap_or_default();
            let max_frames = args
                .get("max_frames")
                .map(|_| argument(&args, "max_frames"))
                .transpose()?
                .unwrap_or(5);
            let frames = handlers::video_editing::extract_inspection_frames(
                command_state,
                argument(&args, "video_id")?,
                timestamps,
                max_frames,
            )
            .await?;
            let timestamps = frames
                .iter()
                .map(|frame| frame.timestamp)
                .collect::<Vec<_>>();
            let parts = frames.into_iter().map(|frame| json!({ "type": "image", "data": frame.image_base64, "mimeType": "image/jpeg" })).collect::<Vec<_>>();
            Ok(
                json!({ "response": { "video_id": args["video_id"], "timestamps": timestamps, "frame_count": parts.len() }, "parts": parts }),
            )
        }
        Action::GetVideoMetadata => {
            let metadata = handlers::video_editing::get_video_metadata(
                command_state,
                argument(&args, "video_id")?,
            )
            .await?;
            serde_json::to_value(metadata).map_err(|error| error.to_string())
        }
        Action::MergeVideos => {
            let transition = args
                .get("transition")
                .map(|_| argument(&args, "transition"))
                .transpose()?;
            let video_id = handlers::video_editing::merge_videos(
                command_state,
                argument(&args, "video_ids")?,
                argument(&args, "output_title")?,
                argument(&args, "output_note")?,
                transition,
                args.get("render_settings")
                    .map(|_| argument(&args, "render_settings"))
                    .transpose()?,
            )
            .await?;
            Ok(json!({ "video_id": video_id }))
        }
    }
}

#[cfg(test)]
mod export_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[tokio::test]
    async fn video_cover_reads_output_file_and_returns_image_bytes_with_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let bytes = [0xff, 0xd8, 0xff, 0xd9];
        tokio::fs::write(directory.path().join("cover.jpg"), bytes)
            .await
            .unwrap();
        let result = video_cover_result(directory.path(), 42, "cover.jpg")
            .await
            .unwrap();
        assert_eq!(result["response"], json!({"id": 42, "cover": "cover.jpg"}));
        let image = &result["parts"][0];
        assert_eq!(image["type"], "image");
        assert_eq!(image["mimeType"], "image/jpeg");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(image["data"].as_str().unwrap())
                .unwrap(),
            bytes
        );
    }

    #[tokio::test]
    async fn video_cover_reports_absent_missing_and_empty_files() {
        let directory = tempfile::tempdir().unwrap();
        assert!(video_cover_result(directory.path(), 42, "")
            .await
            .unwrap_err()
            .contains("has no cover"));
        assert!(video_cover_result(directory.path(), 42, "missing.jpg")
            .await
            .unwrap_err()
            .contains("Failed to read video cover"));
        tokio::fs::write(directory.path().join("empty.jpg"), [])
            .await
            .unwrap();
        assert!(video_cover_result(directory.path(), 42, "empty.jpg")
            .await
            .unwrap_err()
            .contains("Video cover is empty"));
    }

    #[tokio::test]
    async fn video_cover_uses_image_bytes_instead_of_filename_for_mime_type() {
        let directory = tempfile::tempdir().unwrap();
        for (bytes, mime) in [
            (b"\x89PNG\r\n\x1a\n".as_slice(), "image/png"),
            (b"GIF89a".as_slice(), "image/gif"),
            (b"RIFF\x00\x00\x00\x00WEBP".as_slice(), "image/webp"),
        ] {
            tokio::fs::write(directory.path().join("cover.jpg"), bytes)
                .await
                .unwrap();
            let result = video_cover_result(directory.path(), 42, "cover.jpg")
                .await
                .unwrap();
            assert_eq!(result["parts"][0]["mimeType"], mime);
        }
        tokio::fs::write(directory.path().join("cover.jpg"), b"not an image")
            .await
            .unwrap();
        assert!(video_cover_result(directory.path(), 42, "cover.jpg")
            .await
            .unwrap_err()
            .contains("Unsupported video cover image format"));
    }

    #[tokio::test]
    async fn legacy_inline_video_covers_return_images_without_duplicate_base64_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let bytes = b"\x89PNG\r\n\x1a\n";
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        // The byte signature, rather than the legacy header, is authoritative.
        let cover = format!("data:image/jpeg;base64,{data}");
        let result = video_cover_result(directory.path(), 42, &cover)
            .await
            .unwrap();
        assert_eq!(result["parts"][0]["data"], data);
        assert_eq!(result["parts"][0]["mimeType"], "image/png");
        assert_eq!(result["response"], json!({"id": 42, "cover": null}));
        assert!(!result["response"].to_string().contains(&data));
        for invalid in [
            "data:image/png,unencoded",
            "data:image/png;base64,invalid!",
            "data:text/plain;base64,aGVsbG8=",
        ] {
            assert!(video_cover_result(directory.path(), 42, invalid)
                .await
                .is_err());
        }
    }

    #[tokio::test]
    async fn video_cover_rejects_absolute_paths_and_parent_traversal() {
        let directory = tempfile::tempdir().unwrap();
        for cover in [
            directory.path().join("cover.jpg").to_str().unwrap(),
            "../cover.jpg",
            "nested/../../cover.jpg",
        ] {
            assert!(video_cover_result(directory.path(), 42, cover)
                .await
                .unwrap_err()
                .contains("must be a relative path"));
        }
    }

    #[test]
    fn catalog_contains_only_unique_executable_tools() {
        let tools = definitions();
        let mut names = HashSet::new();
        for tool in &tools {
            let name = tool["name"].as_str().unwrap();
            assert!(names.insert(name));
            assert!(Action::from_name(name).is_some());
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        }
        for name in [
            "get_accounts",
            "extract_video_frames",
            "get_video_cover",
            "get_all_videos",
            "get_video",
            "get_projects",
            "create_project",
            "get_project_composition",
            "edit_project_composition",
            "cut_project_ranges",
            "preview_project_frames",
            "export_project",
            "get_task",
            "cancel_task",
            "create_upload_draft",
            "update_upload_render_settings",
            "design_upload_cover",
            "apply_upload_cover",
            "delete_video",
        ] {
            assert!(names.contains(name), "{name}");
        }
        for name in [
            "clip_range",
            "generate_materials",
            "get_recorder_list",
            "get_archives",
            "get_danmu_record",
            "prepare_rough_subtitles",
            "import_project_subtitles",
            "get_audio_files",
            "prepare_sound_effect",
            "plan_graphic_story",
            "get_powerlive_hotwords",
            "extract_video_audio",
            "list_folder",
            "generic_ffmpeg_command",
            "post_video_to_bilibili",
            "post_upload",
            "upload_procedure",
        ] {
            assert!(!names.contains(name), "{name}");
            assert!(Action::from_name(name).is_none(), "{name}");
        }
    }

    #[test]
    fn deletion_and_overwrite_annotations_warn_external_clients() {
        let tools = definitions();
        for name in [
            "delete_video",
            "remove_account",
            "delete_upload",
            "set_project_clips",
            "cut_project_ranges",
            "edit_project_composition",
            "apply_upload_cover",
        ] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(tool["annotations"]["readOnlyHint"], false);
            assert_eq!(tool["annotations"]["destructiveHint"], true);
        }
    }

    #[test]
    fn project_and_upload_render_schemas_match() {
        let tools = definitions();
        let settings = |name| {
            let tool = tools.iter().find(|t| t["name"] == name).unwrap();
            &tool["inputSchema"]["properties"]["render_settings"]
        };
        let project = settings("update_project_output_settings");
        assert_eq!(project, settings("update_upload_render_settings"));
        for settings in [project, settings("merge_videos")] {
            assert_eq!(
                settings["properties"]["resolution"]["enum"],
                render_resolution_schema()["enum"]
            );
        }
    }

    fn validate_arguments(name: &str, args: &Value) -> Result<(), String> {
        let tool = definitions()
            .into_iter()
            .find(|tool| tool["name"] == name)
            .unwrap();
        crate::mcp::protocol::validate_arguments(&tool["inputSchema"], args, "arguments")
    }

    #[test]
    fn validates_frames_with_defaults_and_limits() {
        for invalid in [
            json!({"id":1,"preview_id":null}),
            json!({"id":1,"preview_id":""}),
            json!({"id":1,"preview_id":"x".repeat(129)}),
            json!({"id":1,"preview_id":"x","timeline":"{}"}),
            json!({"id":1,"preview_id":"x","page":0,"frames":[2]}),
        ] {
            assert!(validate_arguments("preview_project_frames", &invalid).is_err());
        }
        assert!(validate_arguments("preview_project_frames", &json!({"id":1})).is_ok());
        assert!(validate_arguments("preview_project_frames", &json!({"id":1, "page":0})).is_ok());
        assert!(validate_arguments(
            "preview_project_frames",
            &json!({"id":1,"page":0,"frames":[5]})
        )
        .is_err());
        assert!(
            validate_arguments("preview_project_frames", &json!({"id":1, "frames":[0,5]})).is_ok()
        );
        for frames in [
            json!([]),
            json!([-1]),
            json!([0, 1, 2, 3, 4, 5]),
            json!([0.1]),
        ] {
            assert!(validate_arguments(
                "preview_project_frames",
                &json!({"id":1, "frames":frames})
            )
            .is_err());
        }
        assert!(validate_arguments("extract_video_frames", &json!({ "video_id": 1 })).is_ok());
        assert!(validate_arguments(
            "extract_video_frames",
            &json!({ "video_id":1, "max_frames": 0 })
        )
        .is_err());
        assert!(validate_arguments(
            "extract_video_frames",
            &json!({ "video_id":1, "max_frames": 11 })
        )
        .is_err());
        assert!(validate_arguments(
            "extract_video_frames",
            &json!({ "video_id":1, "timestamps": [-1] })
        )
        .is_err());
        assert!(validate_arguments(
            "extract_video_frames",
            &json!({ "video_id":1, "timestamps": [0, 2.5], "max_frames": 2 })
        )
        .is_ok());
    }

    #[test]
    fn window_arguments_are_strict() {
        let name = "preview_project_frames";
        let window = json!({"from_frame":0,"duration_frames":240});
        for args in [
            json!({"id":1,"window":window}),
            json!({"id":1,"window":{"from_frame":8,"duration_frames":2,"max_frames":2}}),
        ] {
            validate_arguments(name, &args).unwrap();
        }
        let draft = json!({"id":1,"window":window,"preview_id":"trial"});
        assert!(validate_arguments(name, &draft).is_err());

        let reject = |args: Value| {
            assert!(validate_arguments(name, &args).is_err(), "{args}");
        };
        reject(json!({"id":1,"window":window,"page":0}));
        reject(json!({"id":1,"window":window,"frames":[0]}));
        reject(json!({"id":1,"frames":[0],"page":0}));
        reject(json!({"id":1,"window":window,"max_frames":2}));
        for invalid in [
            Value::Null,
            json!([]),
            json!({}),
            json!({"from_frame":0}),
            json!({"duration_frames":3}),
            json!({"from_frame":-1,"duration_frames":3}),
            json!({"from_frame":0.5,"duration_frames":3}),
            json!({"from_frame":0,"duration_frames":"3"}),
            json!({"from_frame":0,"duration_frames":1}),
            json!({"from_frame":0,"duration_frames":241}),
            json!({"from_frame":0,"duration_frames":3,"fps":60}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":null}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":1}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":25}),
            json!({"from_frame":0,"duration_frames":3,"max_frames":2.5}),
        ] {
            reject(json!({"id":1,"window":invalid}));
        }
    }
}
