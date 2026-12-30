use sqlx::types::Json;

use super::video::VideoRow;
use super::Database;
use super::DatabaseError;
use crate::events::DataChange;

/// An edit of local materials. The timeline holds [`crate::project::Timeline`] JSON.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct ProjectRow {
    pub id: i64,
    pub title: String,
    pub note: String,
    pub timeline: String,
    /// 0 = not posted, 1 = posted.
    pub status: i64,
    pub bvid: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(serde::Serialize, sqlx::FromRow)]
pub struct ProjectIndexRow {
    pub id: i64,
    pub title: String,
    pub note: String,
    pub updated_at: String,
}

impl Database {
    // A single bound array keeps the statement stable and avoids SQLite's
    // parameter limit. IN returns each existing asset once, not in clip order.
    pub(crate) async fn project_videos(&self, ids: &[i64]) -> Result<Vec<VideoRow>, DatabaseError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(
            sqlx::query_as("SELECT * FROM videos WHERE id IN (SELECT value FROM json_each(?))")
                .bind(Json(ids))
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub(crate) async fn project_material_covers(
        &self,
        ids: &[i64],
    ) -> Result<Vec<(i64, String)>, DatabaseError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query_as(
            "SELECT id, cover FROM videos WHERE id IN (SELECT value FROM json_each(?))",
        )
        .bind(Json(ids))
        .fetch_all(&self.pool)
        .await?)
    }

    /// Only absent rows authorize removal. Propagate query errors to the editor.
    pub(crate) async fn missing_project_materials(
        &self,
        ids: &[i64],
    ) -> Result<Vec<i64>, DatabaseError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(sqlx::query_scalar(
            "SELECT value FROM json_each(?) WHERE value NOT IN (SELECT id FROM videos) ORDER BY key",
        )
        .bind(Json(ids))
        .fetch_all(&self.pool)
        .await?)
    }

    /// MCP discovery does not need the full timeline.
    pub async fn project_index(
        &self,
        offset: i64,
        limit: i64,
    ) -> Result<Vec<ProjectIndexRow>, DatabaseError> {
        Ok(sqlx::query_as(
            "SELECT id, title, note, updated_at FROM projects
             ORDER BY updated_at DESC, id DESC LIMIT ? OFFSET ?",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn get_projects(&self) -> Result<Vec<ProjectRow>, DatabaseError> {
        Ok(
            sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects ORDER BY updated_at DESC;")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn get_project(&self, id: i64) -> Result<ProjectRow, DatabaseError> {
        Ok(
            sqlx::query_as::<_, ProjectRow>("SELECT * FROM projects WHERE id = $1")
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub async fn add_project(&self, project: &ProjectRow) -> Result<ProjectRow, DatabaseError> {
        let result = sqlx::query(
            "INSERT INTO projects (title, note, timeline, status, bvid, created_at, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(&project.title)
        .bind(&project.note)
        .bind(&project.timeline)
        .bind(project.status)
        .bind(&project.bvid)
        .bind(&project.created_at)
        .bind(&project.updated_at)
        .execute(&self.pool)
        .await?;
        self.notify_change(DataChange::Projects);
        Ok(ProjectRow {
            id: result.last_insert_rowid(),
            ..project.clone()
        })
    }

    // Each update writes only its own columns: a whole-row write from a stale
    // read would undo a concurrent change to another column, such as the
    // editor saving the timeline while the title is saved.

    /// Save the title, the note or both; `None` keeps a column as it is.
    /// A guarded rename returns the current title if the editor's base is stale.
    pub async fn update_project_info(
        &self,
        id: i64,
        title: Option<&str>,
        note: Option<&str>,
        expected_title: Option<&str>,
        updated_at: &str,
    ) -> Result<Option<String>, DatabaseError> {
        let updated = sqlx::query(
            "UPDATE projects SET title = COALESCE($1, title), note = COALESCE($2, note), updated_at = $3
             WHERE id = $4 AND ($5 IS NULL OR title = $5)",
        )
        .bind(title)
        .bind(note)
        .bind(updated_at)
        .bind(id)
        .bind(expected_title)
        .execute(&self.pool)
        .await?;
        if updated.rows_affected() == 0 {
            return Ok(Some(self.get_project(id).await?.title));
        }
        self.notify_change(DataChange::Projects);
        Ok(None)
    }

    /// Replace the timeline only if it is still `expected`. False when it
    /// changed since it was read.
    pub async fn replace_project_timeline(
        &self,
        id: i64,
        expected: &str,
        timeline: &str,
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        let replaced = sqlx::query(
            "UPDATE projects SET timeline = $1, updated_at = $2 WHERE id = $3 AND timeline = $4",
        )
        .bind(timeline)
        .bind(updated_at)
        .bind(id)
        .bind(expected)
        .execute(&self.pool)
        .await?
        .rows_affected()
            == 1;
        if replaced {
            self.notify_change(DataChange::Projects);
        }
        Ok(replaced)
    }

    pub async fn mark_project_posted(&self, id: i64, bvid: &str) -> Result<(), DatabaseError> {
        sqlx::query("UPDATE projects SET status = 1, bvid = $1 WHERE id = $2")
            .bind(bvid)
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.notify_change(DataChange::Projects);
        Ok(())
    }

    pub async fn delete_project(&self, id: i64) -> Result<(), DatabaseError> {
        sqlx::query("DELETE FROM projects WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.notify_change(DataChange::Projects);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::credentials::CredentialCipher;
    use crate::events::EventBus;

    async fn database() -> Database {
        let pool = crate::database::memory_pool().await;
        Database::new(
            pool,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        )
    }

    fn project() -> ProjectRow {
        ProjectRow {
            id: 0,
            title: "old title".into(),
            note: String::new(),
            timeline: r#"{"clips":[]}"#.into(),
            status: 0,
            bvid: String::new(),
            created_at: "2026-10-18".into(),
            updated_at: "2026-10-18".into(),
        }
    }

    async fn seed_assets(db: &Database) {
        sqlx::raw_sql(
            "INSERT INTO videos (id, cover, file, external_path, note, duration, size, status, bvid, title, created_at)
             VALUES (1, 'a.jpg', 'a.mp4', '', '', 10.0, 1, 0, '', '', ''),
                    (2, 'b.jpg', 'b.mp4', '', '', 20.0, 1, 0, '', '', '');",
        )
        .execute(&db.pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn project_assets_are_filtered_and_deduplicated_without_a_bind_per_clip() {
        let db = database().await;
        seed_assets(&db).await;
        assert!(db.project_videos(&[]).await.unwrap().is_empty());

        let mut ids = vec![404; 33_000];
        ids.extend([2, 2, 9_007_199_254_740_993, 9_007_199_254_740_993]);
        let videos = db.project_videos(&ids).await.unwrap();
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].file, "b.mp4");
    }

    #[tokio::test]
    async fn project_upload_uses_first_clip_for_frames_and_keeps_render_settings() {
        use crate::handlers::upload::{create_upload, get_uploads};

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        seed_assets(db).await;
        let mut timeline =
            crate::project::Timeline::from_materials(&[(2, 3.0), (1, 2.0), (2, 1.0)]);
        timeline.render_settings.frame_interpolation = true;
        timeline.render_settings.bitrate_kbps = 5000;
        let row = db
            .add_project(&ProjectRow {
                timeline: timeline.to_json(),
                ..project()
            })
            .await
            .unwrap();
        let view = create_upload(
            &state,
            "project".into(),
            row.id,
            String::new(),
            serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(view.source_state, "render");
        assert_eq!(view.render_settings, timeline.render_settings);
        assert_eq!(view.display_cover, "b.jpg");
        assert_eq!(view.video.unwrap().path, "b.mp4");

        sqlx::query("DELETE FROM videos WHERE id = 2")
            .execute(&db.pool)
            .await
            .unwrap();
        let view = get_uploads(state).await.unwrap().pop().unwrap();
        assert!(view.video.is_none() && view.display_cover.is_empty());
    }

    #[tokio::test]
    async fn project_list_uses_only_first_clip_covers_and_preserves_list_order() {
        use crate::handlers::project::get_projects;

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        seed_assets(db).await;
        sqlx::raw_sql(
            "UPDATE videos SET cover = 'first.jpg' WHERE id = 1;
             UPDATE videos SET cover = 'other.jpg', duration = 'invalid' WHERE id = 2;",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        let clips = |id| crate::project::Timeline::from_materials(&[(id, 2.0), (2, 3.0)]).to_json();
        for (updated, timeline) in [
            ("1", clips(1)),
            ("2", clips(404)),
            ("3", r#"{"clips":[]}"#.into()),
            ("4", clips(1)),
            ("5", clips(2)),
        ] {
            db.add_project(&ProjectRow {
                updated_at: updated.into(),
                timeline,
                ..project()
            })
            .await
            .unwrap();
        }
        let views = get_projects(state.clone()).await.unwrap();
        let summaries: Vec<_> = views
            .iter()
            .map(|v| {
                (
                    v.project.updated_at.as_str(),
                    v.display_cover.as_str(),
                    v.clip_count,
                    v.duration,
                )
            })
            .collect();
        assert_eq!(
            summaries,
            [
                ("5", "other.jpg", 2, 5.0),
                ("4", "first.jpg", 2, 5.0),
                ("3", "", 0, 0.0),
                ("2", "", 2, 5.0),
                ("1", "first.jpg", 2, 5.0),
            ]
        );
        let page = db.project_index(1, 2).await.unwrap();
        assert_eq!(
            [page[0].id, page[1].id],
            [views[1].project.id, views[2].project.id]
        );
        // A malformed duration must not hide an otherwise readable thumbnail.
        assert_eq!(db.get_video_cover(2).await.unwrap(), "other.jpg");
        assert!(matches!(
            db.get_video_cover(404).await,
            Err(DatabaseError::DB(sqlx::Error::RowNotFound))
        ));

        db.add_project(&ProjectRow {
            title: "broken timeline".into(),
            timeline: "invalid".into(),
            ..project()
        })
        .await
        .unwrap();
        let error = get_projects(state).await.unwrap_err();
        assert!(error.contains("broken timeline"));
    }

    #[tokio::test]
    async fn project_creation_preserves_repeats_and_rejects_incomplete_sequences() {
        use crate::handlers::project::create_project;

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        seed_assets(&state.db).await;
        let create = |ids| create_project(state.clone(), "test".into(), ids);
        let view = create(vec![2, 1, 2]).await.unwrap();
        let timeline = crate::project::Timeline::parse(&view.project.timeline).unwrap();
        assert_eq!(
            timeline
                .clips
                .iter()
                .map(|clip| (clip.material_id, clip.end))
                .collect::<Vec<_>>(),
            [(2, 20.0), (1, 10.0), (2, 20.0)]
        );

        assert!(create(vec![2, 404, 1, 2]).await.is_err());
        sqlx::query("UPDATE videos SET duration = 'invalid' WHERE id = 1")
            .execute(&state.db.pool)
            .await
            .unwrap();
        assert!(create(vec![2, 1, 2]).await.is_err());
        assert_eq!(state.db.get_projects().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn editor_checks_report_only_absent_ids_in_request_order() {
        let db = database().await;
        seed_assets(&db).await;
        sqlx::raw_sql("UPDATE videos SET duration = 'invalid' WHERE id = 1")
            .execute(&db.pool)
            .await
            .unwrap();
        let large = 9_007_199_254_740_993;
        let ids = [17, 1, large, 2, 4];
        assert_eq!(
            db.missing_project_materials(&ids).await.unwrap(),
            [17, large, 4]
        );

        db.pool.close().await;
        assert!(matches!(
            db.missing_project_materials(&ids).await,
            Err(DatabaseError::DB(sqlx::Error::PoolClosed))
        ));
    }

    #[tokio::test]
    async fn saving_one_part_of_a_project_keeps_the_others() {
        let db = database().await;
        let id = db.add_project(&project()).await.unwrap().id;

        let original = project().timeline;
        let edited = crate::project::Timeline::from_materials(&[(1, 1.0)]).to_json();
        // The editor saves the timeline and title while the list saves a note.
        assert!(db
            .replace_project_timeline(id, &original, &edited, "t1")
            .await
            .unwrap());
        db.update_project_info(id, Some("new title"), None, None, "t2")
            .await
            .unwrap();
        db.update_project_info(id, None, Some("note"), None, "t3")
            .await
            .unwrap();
        db.mark_project_posted(id, "BV1xx").await.unwrap();

        let saved = db.get_project(id).await.unwrap();
        assert_eq!(
            (
                saved.title.as_str(),
                saved.note.as_str(),
                saved.timeline.as_str()
            ),
            ("new title", "note", edited.as_str())
        );
        assert_eq!((saved.status, saved.bvid.as_str()), (1, "BV1xx"));
    }

    #[tokio::test]
    async fn stale_rename_reports_current_title_without_writing() {
        let db = database().await;
        let id = db.add_project(&project()).await.unwrap().id;
        let rename =
            |title, base, time| db.update_project_info(id, Some(title), None, Some(base), time);
        assert_eq!(rename("remote", "old title", "t1").await.unwrap(), None);
        assert_eq!(
            rename("draft", "old title", "t2").await.unwrap().as_deref(),
            Some("remote")
        );
        let saved = db.get_project(id).await.unwrap();
        assert_eq!(
            (saved.title.as_str(), saved.updated_at.as_str()),
            ("remote", "t1")
        );
        assert_eq!(rename("draft", "remote", "t3").await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_timeline_edit_from_a_stale_read_is_refused() {
        let db = database().await;
        let id = db.add_project(&project()).await.unwrap().id;
        let original = project().timeline;
        let saved = crate::project::Timeline::from_materials(&[(1, 1.0)]).to_json();
        let edited = crate::project::Timeline::from_materials(&[(2, 2.0)]).to_json();
        assert!(db
            .replace_project_timeline(id, &original, &saved, "t1")
            .await
            .unwrap());

        assert!(!db
            .replace_project_timeline(id, &original, &edited, "t2")
            .await
            .unwrap());
        assert!(db
            .replace_project_timeline(id, &saved, &edited, "t2")
            .await
            .unwrap());
        assert_eq!(db.get_project(id).await.unwrap().timeline, edited);
    }
}
