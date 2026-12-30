//! The editor previews an unsaved source and publishes all its edits together.
use super::{ensure_editable, new_upload, output_dir, upload_dir, upload_view, UploadView};
use crate::{
    events::DataChange,
    handlers::utils::{decode_cover, output_subdir, write_new_asset},
    project::{RenderSettings, Timeline},
    state::State,
    state_type,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
#[cfg(not(test))]
use tauri::State as TauriState;

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftSource {
    pub source: String,
    #[serde(default)]
    pub source_id: i64,
    #[serde(default)]
    pub file: String,
}

impl DraftSource {
    pub(crate) async fn row(
        self,
        state: &State,
        profile: Value,
    ) -> Result<crate::database::upload::UploadRow, String> {
        new_upload(state, self.source, self.source_id, self.file, profile).await
    }
}

async fn default_file_cover(file: &Path) -> Option<String> {
    let duration = ffmpeg_utils::extract_video_metadata(file)
        .await
        .ok()?
        .duration;
    let time = crate::ffmpeg::get_random_thumbnail_timestamp(duration);
    let bytes = ffmpeg_utils::extract_jpeg_scaled(file, time, Some(2), Some(1280))
        .await
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

#[cfg_attr(not(test), tauri::command)]
pub async fn preview_upload(
    state: state_type!(),
    source: DraftSource,
    profile: Value,
) -> Result<UploadView, String> {
    let row = source.row(&state, profile).await?;
    let mut view = upload_view(&state, row).await;
    if view.upload.source == "file" {
        view.display_cover = default_file_cover(Path::new(&view.upload.file))
            .await
            .unwrap_or_default();
    }
    Ok(view)
}

#[derive(Deserialize)]
pub struct Change<T> {
    base: T,
    value: T,
}

impl<T: PartialEq> Change<T> {
    fn apply(self, current: &mut T) -> Result<(), String> {
        if self.base != *current && self.value != *current {
            return Err("压制设置已在其他窗口修改，请重新打开草稿。".into());
        }
        *current = self.value;
        Ok(())
    }
}

#[derive(Deserialize)]
pub struct Covers {
    cover: String,
    cover43: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftEdit {
    id: i64,
    source: Option<DraftSource>,
    expected_at: Option<String>,
    uid: String,
    profile: Value,
    covers: Option<Covers>,
    cover_project: Option<native_overlay::cover::Project>,
    render_settings: Option<Change<RenderSettings>>,
}

/// MCP creates library drafts with the same validation and transaction as the editor.
pub(crate) async fn create_upload(
    state: &State,
    source: String,
    source_id: i64,
    uid: String,
    profile: Value,
) -> Result<UploadView, String> {
    save(
        state,
        DraftEdit {
            id: 0,
            source: Some(DraftSource {
                source,
                source_id,
                file: String::new(),
            }),
            expected_at: None,
            uid,
            profile,
            covers: None,
            cover_project: None,
            render_settings: None,
        },
    )
    .await
}

#[cfg_attr(not(test), tauri::command)]
pub async fn save_upload_draft(
    state: state_type!(),
    edit: DraftEdit,
) -> Result<UploadView, String> {
    #[cfg(not(test))]
    let state = (*state).clone();
    // Keep the cover guards alive through the commit acknowledgement
    // even when the caller disconnects.
    tokio::spawn(async move { save(&state, edit).await })
        .await
        .map_err(|e| e.to_string())?
}

async fn save(state: &State, edit: DraftEdit) -> Result<UploadView, String> {
    // Render before taking the storage gate or reserving a SQLite writer.
    // The optimistic updated_at check below still rejects a stale result.
    let assets = match (edit.cover_project, edit.covers) {
        (Some(_), Some(_)) => return Err("不能同时设置封面图片和工程".into()),
        (Some(project), None) => Some(
            tokio::task::spawn_blocking(move || {
                let pair = project.render()?;
                let document = serde_json::to_vec(&project).map_err(|e| e.to_string())?;
                Ok::<_, String>((pair.wide, Some(pair.home), Some(document)))
            })
            .await
            .map_err(|e| e.to_string())??,
        ),
        (None, Some(covers)) => Some((
            decode_cover(&covers.cover)?,
            covers.cover43.as_deref().map(decode_cover).transpose()?,
            None,
        )),
        (None, None) => None,
    };
    let _operation = crate::material::output_operation().await;
    let output = output_dir(state).await;
    let mut row = if edit.id == 0 {
        edit.source
            .ok_or("缺少投稿来源")?
            .row(state, edit.profile)
            .await?
    } else {
        let mut row = state.db.get_upload(edit.id).await?;
        ensure_editable(&row)?;
        row.profile = edit.profile.to_string();
        row.updated_at = chrono::Local::now().to_rfc3339();
        row
    };
    row.uid = edit.uid;
    let project = if let Some(change) = edit.render_settings {
        if row.source != "project" {
            return Err("仅切片投稿可设置渲染参数".into());
        }
        change.value.validate()?;
        let original = state.db.get_project(row.source_id).await?.timeline;
        let mut timeline = Timeline::parse(&original)?;
        change.apply(&mut timeline.render_settings)?;
        Some((original, timeline.to_json()))
    } else {
        None
    };
    let old = assets.as_ref().map(|_| {
        [
            row.cover.clone(),
            row.cover43.clone(),
            row.cover_project.clone(),
        ]
    });
    let (mut tx, id) = state
        .db
        .begin_upload_edit(
            &row,
            edit.expected_at.as_deref(),
            project.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
        )
        .await?;
    row.id = id;
    let mut artifacts = Vec::new();
    if let Some((wide, home, document)) = assets {
        let name = uuid::Uuid::new_v4();
        row.cover = format!("{}/cover_{name}.jpg", upload_dir(id));
        row.cover43.clear();
        row.cover_project.clear();
        if home.is_some() {
            row.cover43 = format!("{}/cover43_{name}.jpg", upload_dir(id));
        }
        if document.is_some() {
            row.cover_project = format!("{}/cover_{name}.json", upload_dir(id));
        }
        output_subdir(&output, Path::new(&upload_dir(id)), true).map_err(|e| e.to_string())?;
        for (relative, data) in [
            (&row.cover, Some(wide)),
            (&row.cover43, home),
            (&row.cover_project, document),
        ] {
            if let Some(data) = data {
                let path = output.join(relative);
                artifacts.push(write_new_asset(&path, &data).await?);
            }
        }
        sqlx::query("UPDATE uploads SET cover=?, cover43=?, cover_project=? WHERE id=?")
            .bind(&row.cover)
            .bind(&row.cover43)
            .bind(&row.cover_project)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    for artifact in artifacts {
        artifact.keep();
    }
    state.db.notify_change(DataChange::Uploads);
    if project.is_some() {
        state.db.notify_change(DataChange::Projects);
    }
    if let Some(old) = old {
        super::remove_upload_covers(&output, id, old.each_ref().map(String::as_str)).await;
    }
    Ok(upload_view(state, row).await)
}
