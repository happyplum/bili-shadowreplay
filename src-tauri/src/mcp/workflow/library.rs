//! Operations on imported media, background tasks and account display data.

use super::{argument, id_schema, integer, optional, render_settings_schema, schema, text};
use crate::{
    database::account::AccountRow,
    handlers::{project, sticker, video},
    state::State,
};
use serde_json::{json, Value};

const MAX_PAGE: usize = 500;
const DEFAULT_PAGE: usize = 100;
fn paged(mut properties: Value, required: &[&str]) -> Value {
    properties["offset"] = json!({ "type": "integer", "minimum": 0, "default": 0 });
    properties["limit"] =
        json!({ "type": "integer", "minimum": 1, "maximum": MAX_PAGE, "default": DEFAULT_PAGE });
    schema(properties, required)
}

pub(super) fn definitions() -> Vec<(&'static str, String, Value)> {
    let id = || json!({"type":"integer","minimum":1});
    let by_id = || schema(json!({"id":id()}), &["id"]);
    vec![
        (
            "get_accounts",
            "List configured Bilibili accounts without exposing credentials.".into(),
            schema(json!({}), &[]),
        ),
        (
            "remove_account",
            "Remove a configured Bilibili account.".into(),
            schema(json!({
                "platform":{"type":"string","enum":["bilibili"]},
                "uid":text("Account UID.")
            }), &["platform","uid"]),
        ),
        (
            "get_background_tasks",
            "List background tasks.".into(),
            schema(json!({}), &[]),
        ),
        (
            "delete_background_task",
            "Delete a background task record.".into(),
            schema(json!({"id":text("Task id.")}), &["id"]),
        ),
        (
            "get_all_videos",
            "List local video materials, including videos imported by the desktop app.".into(),
            schema(json!({}), &[]),
        ),
        (
            "get_video",
            "Get one video material.".into(),
            id_schema("Material id."),
        ),
        (
            "get_projects",
            "List projects in descending edit order. Use get_project for the saved timeline and output settings.".into(),
            schema(json!({
                "offset":{"type":"integer","minimum":0,"default":0},
                "limit":{"type":"integer","minimum":1,"maximum":100,"default":20}
            }), &[]),
        ),
        (
            "get_video_cover",
            "Get the cover image of a material, its id and the stored cover filename.".into(),
            id_schema("Material id."),
        ),
        (
            "delete_video",
            "Delete a material and its files and remove its clips from projects. Check get_material_usage before deletion.".into(),
            id_schema("Material id."),
        ),
        (
            "extract_video_frames",
            "Extract local material frames as JPEG images with timestamps in seconds.".into(),
            schema(json!({
                "video_id":integer(),
                "timestamps":{"type":"array","items":{"type":"number","minimum":0},"maxItems":10},
                "max_frames":{"type":"integer","minimum":1,"maximum":10,"default":5}
            }), &["video_id"]),
        ),
        (
            "get_video_metadata",
            "Inspect local video metadata.".into(),
            schema(json!({"video_id":integer()}), &["video_id"]),
        ),
        (
            "merge_videos",
            "Merge materials into one new video. To interpolate to 60 fps, use a project export instead.".into(),
            schema(json!({
                "video_ids": {"type":"array","minItems":1,"items":integer()},
                "output_title":text("Title for the merged material."),
                "output_note":text("Note for the merged material."),
                "transition":{"type":"string","enum":["none","fade","dissolve","wipeleft","wiperight","slideup","slidedown"]},
                "render_settings":render_settings_schema()
            }), &["video_ids","output_title","output_note"]),
        ),
        (
            "update_video_note",
            "Replace a material's note. An empty string clears it.".into(),
            schema(json!({ "id": id(), "note": { "type": "string", "maxLength": 4096 } }), &["id", "note"]),
        ),
        (
            "get_material_usage",
            "List projects using this material by ID and title. Check before deleting a video.".into(),
            by_id(),
        ),
        (
            "get_cover_stickers",
            "List imported PNG cover stickers, oldest first, with IDs and relative asset names.".into(),
            paged(json!({}), &[]),
        ),
    ]
}

pub(in crate::mcp) fn account_result(accounts: Vec<AccountRow>) -> Value {
    // Explicitly select display fields: neither authentication cookies nor
    // CSRF tokens (including future credential fields) belong in tool output.
    json!({"accounts": accounts.into_iter().map(|account| json!({
            "platform": account.platform,
            "uid": account.uid,
            "name": account.name,
            "avatar": account.avatar,
            "created_at": account.created_at,
        })).collect::<Vec<_>>()})
}

struct Page {
    offset: usize,
    limit: usize,
}

impl Page {
    fn parse(args: &Value) -> Result<Self, String> {
        let offset = optional(args, "offset")?.unwrap_or(0);
        let limit = optional(args, "limit")?.unwrap_or(DEFAULT_PAGE);
        if !(1..=MAX_PAGE).contains(&limit) {
            return Err(format!("limit must be between 1 and {MAX_PAGE}"));
        }
        Ok(Self { offset, limit })
    }

    fn result<T: serde::Serialize>(self, field: &str, rows: impl IntoIterator<Item = T>) -> Value {
        let mut rows = rows.into_iter().skip(self.offset);
        let page: Vec<_> = rows.by_ref().take(self.limit).collect();
        json!({ (field): page, "offset": self.offset, "has_more": rows.next().is_some() })
    }
}

fn id(args: &Value) -> Result<i64, String> {
    let id = argument(args, "id")?;
    if id <= 0 {
        return Err("id must be positive".into());
    }
    Ok(id)
}

pub(in crate::mcp) async fn update_video_note(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let note: String = argument(args, "note")?;
    if note.chars().count() > 4096 {
        return Err("note is limited to 4096 characters".into());
    }
    video::update_video_note(command_state!(state), id(args)?, note).await?;
    Ok(json!({ "success": true }))
}

pub(in crate::mcp) async fn get_material_usage(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let id = id(args)?;
    state.db.get_video(id).await?;
    let projects = project::get_material_usage(command_state!(state), id).await?;
    Ok(json!({ "projects": projects }))
}
pub(in crate::mcp) async fn get_cover_stickers(
    state: &State,
    args: &Value,
) -> Result<Value, String> {
    let page = Page::parse(args)?;
    Ok(page.result(
        "stickers",
        sticker::get_cover_stickers(command_state!(state)).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_tool_results_omit_all_credentials() {
        let result = account_result(vec![AccountRow {
            platform: "bilibili".into(),
            uid: "123".into(),
            name: "Streamer".into(),
            avatar: "avatar.png".into(),
            created_at: "2026-10-13".into(),
            cookies: "secret-cookie".into(),
            csrf: "secret-csrf".into(),
        }]);
        let account = result["accounts"][0].as_object().unwrap();
        assert_eq!(account.len(), 5);
        assert_eq!(account["uid"], "123");
        assert_eq!(account["name"], "Streamer");
        assert_eq!(account["platform"], "bilibili");
        assert_eq!(account["avatar"], "avatar.png");
        assert_eq!(account["created_at"], "2026-10-13");
        assert!(!account.contains_key("cookies"));
        assert!(!account.contains_key("csrf"));
        assert!(!result.to_string().contains("secret-"));
    }
}
