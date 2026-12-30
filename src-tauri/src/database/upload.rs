use sqlx::query::Query;
use sqlx::sqlite::SqliteArguments;
use sqlx::Sqlite;

use super::Database;
use super::DatabaseError;
use crate::events::DataChange;

/// An upload (投稿): a Bilibili submission of a material, a project or any
/// video file, kept as a draft until posted and as history afterwards.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct UploadRow {
    pub id: i64,
    /// `material`, `project` or `file`.
    pub source: String,
    /// Material or project id; 0 for files.
    pub source_id: i64,
    /// Absolute path of a `file` source.
    pub file: String,
    /// Bilibili account that posts it.
    pub uid: String,
    /// Cover relative to the output directory; empty to use the source's.
    pub cover: String,
    /// 4:3 cover for the homepage feed, relative to the output directory;
    /// empty to let Bilibili crop `cover`.
    pub cover43: String,
    /// Self-contained editable source for this exact pair of JPEGs, relative to output.
    pub cover_project: String,
    /// Bilibili `Profile` JSON.
    pub profile: String,
    /// `posting` prepares the media; only `submitting` can have sent the
    /// non-idempotent request. `unconfirmed` requires manual verification.
    pub status: String,
    /// Why the last attempt failed, or a warning after publication.
    pub message: String,
    pub bvid: String,
    pub created_at: String,
    pub updated_at: String,
}

impl UploadRow {
    /// Exporting or posting right now.
    pub fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "exporting" | "posting" | "submitting")
    }
}

/// Uploads that can still be edited and posted.
const EDITABLE: &str = "status IN ('draft', 'failed')";
/// Uploads being exported or posted.
const ACTIVE: &str = "status IN ('exporting', 'posting', 'submitting')";
pub(crate) const UNCONFIRMED: &str = "投稿结果待确认，请到 B 站创作中心核实，切勿重复投稿";

fn insert_upload(upload: &UploadRow) -> Query<'_, Sqlite, SqliteArguments<'_>> {
    sqlx::query(
        "INSERT INTO uploads (source, source_id, file, uid, cover, cover43, cover_project,
                              profile, status, message, bvid, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&upload.source)
    .bind(upload.source_id)
    .bind(&upload.file)
    .bind(&upload.uid)
    .bind(&upload.cover)
    .bind(&upload.cover43)
    .bind(&upload.cover_project)
    .bind(&upload.profile)
    .bind(&upload.status)
    .bind(&upload.message)
    .bind(&upload.bvid)
    .bind(&upload.created_at)
    .bind(&upload.updated_at)
}

impl Database {
    /// Reserve the row inside an uncommitted transaction. The caller uses its
    /// ID for new cover files; nothing is published until those files are ready.
    pub(crate) async fn begin_upload_edit(
        &self,
        row: &UploadRow,
        expected_at: Option<&str>,
        project: Option<(&str, &str)>,
    ) -> Result<(sqlx::Transaction<'_, Sqlite>, i64), String> {
        let mut tx = self.pool.begin().await.map_err(DatabaseError::from)?;
        let id = if row.id == 0 {
            insert_upload(row)
                .execute(&mut *tx)
                .await
                .map_err(DatabaseError::from)?
                .last_insert_rowid()
        } else {
            let updated = sqlx::query(&format!(
                "UPDATE uploads SET uid=?,profile=?,updated_at=?
                 WHERE id=? AND updated_at=? AND {EDITABLE}"
            ))
            .bind(&row.uid)
            .bind(&row.profile)
            .bind(&row.updated_at)
            .bind(row.id)
            .bind(expected_at)
            .execute(&mut *tx)
            .await
            .map_err(DatabaseError::from)?;
            if updated.rows_affected() != 1 {
                return Err("投稿已在其他窗口修改，请重新打开草稿。".into());
            }
            row.id
        };
        if let Some((base, next)) = project {
            let result = sqlx::query(
                "UPDATE projects SET timeline=?,updated_at=? WHERE id=? AND timeline=?",
            )
            .bind(next)
            .bind(&row.updated_at)
            .bind(row.source_id)
            .bind(base)
            .execute(&mut *tx)
            .await
            .map_err(DatabaseError::from)?;
            if result.rows_affected() != 1 {
                return Err("切片已发生变化，请重试。".into());
            }
        }
        Ok((tx, id))
    }

    pub async fn get_uploads(&self) -> Result<Vec<UploadRow>, DatabaseError> {
        Ok(
            sqlx::query_as::<_, UploadRow>("SELECT * FROM uploads ORDER BY updated_at DESC;")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn get_upload(&self, id: i64) -> Result<UploadRow, DatabaseError> {
        Ok(
            sqlx::query_as::<_, UploadRow>("SELECT * FROM uploads WHERE id = $1")
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    #[cfg(test)]
    pub async fn add_upload(&self, upload: &UploadRow) -> Result<UploadRow, DatabaseError> {
        let result = insert_upload(upload).execute(&self.pool).await?;
        self.notify_change(DataChange::Uploads);
        Ok(UploadRow {
            id: result.last_insert_rowid(),
            ..upload.clone()
        })
    }

    // Each update writes only its own columns. Edits of a draft only apply
    // while it is still a draft or failed, and its status only moves through
    // the posting job, so a save in flight cannot undo a claim to post it.

    /// Run `query`, which updates one upload, and tell whether it applied.
    async fn apply_upload_update<'q>(
        &self,
        query: Query<'q, Sqlite, SqliteArguments<'q>>,
    ) -> Result<bool, DatabaseError> {
        let applied = query.execute(&self.pool).await?.rows_affected() == 1;
        if applied {
            self.notify_change(DataChange::Uploads);
        }
        Ok(applied)
    }

    /// Save a draft's account and form over `base`, the account and form the
    /// edit started from. False when it is no longer editable, or when another
    /// editor saved it since.
    pub async fn update_upload_form(
        &self,
        id: i64,
        (uid, profile): (&str, &str),
        (base_uid, base_profile): (&str, &str),
        updated_at: &str,
    ) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET uid = $1, profile = $2, updated_at = $3
                 WHERE id = $4 AND uid = $5 AND profile = $6 AND {EDITABLE}"
            ))
            .bind(uid)
            .bind(profile)
            .bind(updated_at)
            .bind(id)
            .bind(base_uid)
            .bind(base_profile),
        )
        .await
    }

    /// Move a running upload between `exporting` and `posting`.
    pub async fn set_upload_progress(
        &self,
        id: i64,
        status: &str,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status = $1, updated_at = $2 WHERE id = $3 AND status IN ('posting','exporting')",
            )
            .bind(status)
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        Ok(())
    }

    /// Do not send unless this exact transition has committed.
    pub async fn begin_submission(&self, id: i64, updated_at: &str) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status='submitting', updated_at=? WHERE id=? AND status='posting'",
            )
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// A submission can be retried only if the caller has a definite rejection
    /// (including a failed connection before sending).
    pub async fn mark_submission_error(
        &self,
        id: i64,
        rejection: Option<&str>,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status=?, message=?, updated_at=? WHERE id=? AND status='submitting'",
            )
            .bind(if rejection.is_some() { "failed" } else { "unconfirmed" })
            .bind(rejection.unwrap_or(UNCONFIRMED))
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        Ok(())
    }

    /// Record a running upload's submission with the form Bilibili accepted.
    pub async fn mark_upload_posted(
        &self,
        id: i64,
        bvid: &str,
        profile: &str,
        warning: &str,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        let applied = self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status = 'posted', message = $1, bvid = $2, profile = $3, updated_at = $4 WHERE id = $5 AND status = 'submitting'",
            )
            .bind(warning)
            .bind(bvid)
            .bind(profile)
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        if !applied {
            return Err(DatabaseError::NotFound);
        }
        Ok(())
    }

    /// A stale preparation failure must never release a submission in flight.
    pub async fn mark_upload_failed(
        &self,
        id: i64,
        message: &str,
        updated_at: &str,
    ) -> Result<(), DatabaseError> {
        self.apply_upload_update(
            sqlx::query(
                "UPDATE uploads SET status = 'failed', message = $1, updated_at = $2 WHERE id = $3 AND status IN ('posting','exporting')"
            )
            .bind(message)
            .bind(updated_at)
            .bind(id),
        )
        .await?;
        Ok(())
    }

    /// Mark a draft or failed upload as posting, unless another request did so
    /// first. True when this call claimed it.
    pub async fn claim_upload(&self, id: i64, updated_at: &str) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "UPDATE uploads SET status = 'posting', message = '', updated_at = $1 WHERE id = $2 AND {EDITABLE}
                 AND NOT EXISTS (SELECT 1 FROM uploads other
                    WHERE other.source=uploads.source AND other.source_id=uploads.source_id
                    AND other.file=uploads.file AND other.uid=uploads.uid
                    AND (other.{ACTIVE} OR other.status='unconfirmed'))"
            ))
            .bind(updated_at)
            .bind(id),
        )
        .await
    }

    /// False while the upload is running, when it is kept.
    pub async fn delete_upload(&self, id: i64) -> Result<bool, DatabaseError> {
        self.apply_upload_update(
            sqlx::query(&format!(
                "DELETE FROM uploads WHERE id = $1 AND NOT {ACTIVE}"
            ))
            .bind(id),
        )
        .await
    }

    /// Only pre-submit work is safe to repeat after a crash.
    pub async fn fail_interrupted_uploads(&self) -> Result<(), DatabaseError> {
        sqlx::query(&format!(
            "UPDATE uploads SET
                status = CASE status WHEN 'submitting' THEN 'unconfirmed' ELSE 'failed' END,
                message = CASE status WHEN 'submitting' THEN ? ELSE '应用重启，投稿已中断' END
             WHERE {ACTIVE}"
        ))
        .bind(UNCONFIRMED)
        .execute(&self.pool)
        .await?;
        self.notify_change(DataChange::Uploads);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::credentials::CredentialCipher;
    use crate::events::EventBus;

    async fn database() -> Database {
        Database::new(
            crate::database::memory_pool().await,
            CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        )
    }

    fn draft(status: &str) -> UploadRow {
        UploadRow {
            id: 0,
            source: "file".into(),
            source_id: 0,
            file: "/videos/a.mp4".into(),
            uid: "1".into(),
            cover: String::new(),
            cover43: String::new(),
            cover_project: String::new(),
            profile: "{}".into(),
            status: status.into(),
            message: String::new(),
            bvid: String::new(),
            created_at: "2026-10-18T00:00:00+08:00".into(),
            updated_at: "2026-10-18T00:00:00+08:00".into(),
        }
    }

    #[tokio::test]
    async fn upload_list_matches_single_views_with_shared_and_missing_materials() {
        use crate::handlers::upload::{get_upload, get_uploads};

        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        sqlx::raw_sql(
            "INSERT INTO videos (id, cover, file, external_path, note, duration, size, status, bvid, title, created_at)
             VALUES (1, 'a.jpg', 'a.mp4', '', '', 10, 1, 0, '', 'A', ''),
                    (2, 'b.jpg', 'b.mp4', '', '', 20, 1, 0, '', '', '');",
        )
        .execute(&db.pool)
        .await
        .unwrap();
        for (updated, source, source_id, cover) in [
            ("1", "material", 2, ""),
            ("2", "material", 404, ""),
            ("3", "project", 1, ""),
            ("4", "material", 1, ""),
            ("5", "material", 2, "custom.jpg"),
        ] {
            db.add_upload(&UploadRow {
                source: source.into(),
                source_id,
                cover: cover.into(),
                updated_at: updated.into(),
                ..draft("draft")
            })
            .await
            .unwrap();
        }
        let mut expected = Vec::new();
        for row in db.get_uploads().await.unwrap() {
            expected.push(get_upload(state.clone(), row.id).await.unwrap());
        }
        let views = get_uploads(state.clone()).await.unwrap();
        assert_eq!(serde_json::json!(views), serde_json::json!(expected));
        assert_eq!(views[0].display_cover, "custom.jpg");
        assert_eq!(views[4].display_cover, "b.jpg");

        assert_eq!(views[2].source_state, "missing");
        assert_eq!(views[3].source_state, "missing");
        assert_eq!(views[0].source_title, "b");
        assert_eq!(views[4].source_title, "b");
    }

    #[tokio::test]
    async fn only_one_request_claims_an_upload_for_posting() {
        let db = database().await;
        let unposted = db.add_upload(&draft("draft")).await.unwrap();
        let posted = db.add_upload(&draft("posted")).await.unwrap();

        assert!(db.claim_upload(unposted.id, "later").await.unwrap());
        assert!(!db.claim_upload(unposted.id, "later").await.unwrap());
        assert!(!db.claim_upload(posted.id, "later").await.unwrap());
        let claimed = db.get_upload(unposted.id).await.unwrap();
        assert_eq!(
            (claimed.status.as_str(), claimed.updated_at.as_str()),
            ("posting", "later")
        );
    }

    #[tokio::test]
    async fn saves_keep_each_others_columns_and_cannot_undo_a_claim() {
        use crate::handlers::upload::draft::save_upload_draft;
        use serde_json::json;
        let root = tempfile::tempdir().unwrap();
        let state = crate::state::test_state(root.path()).await;
        let db = &state.db;
        let row = db.add_upload(&draft("draft")).await.unwrap();
        let id = row.id;
        let save_covers = |current: &UploadRow| {
            let edit = json!({
                "id": id, "expectedAt": current.updated_at, "uid": current.uid,
                "profile": serde_json::from_str::<serde_json::Value>(&current.profile).unwrap(),
                "covers": {
                    "cover": "data:image/jpeg;base64,YQ==",
                    "cover43": "data:image/jpeg;base64,Yg=="
                }
            });
            save_upload_draft(state.clone(), serde_json::from_value(edit).unwrap())
        };

        // A pending form save must not overwrite a cover chosen in the meantime.
        let first = save_covers(&row).await.unwrap().upload;
        assert!(!first.cover.is_empty());
        assert!(db
            .update_upload_form(id, ("2", "{\"title\":\"t\"}"), ("1", "{}"), "t2")
            .await
            .unwrap());
        let saved = db.get_upload(id).await.unwrap();
        assert_eq!(
            (saved.cover.as_str(), saved.uid.as_str()),
            (first.cover.as_str(), "2")
        );

        // A save from a form loaded before that one is refused, not applied
        // over it.
        assert!(!db
            .update_upload_form(id, ("3", "{}"), ("1", "{}"), "t2")
            .await
            .unwrap());
        let saved = db.get_upload(id).await.unwrap();
        assert_eq!(
            (saved.uid.as_str(), saved.profile.as_str()),
            ("2", "{\"title\":\"t\"}")
        );

        // Both covers are saved together, without touching the form.
        let pair = save_covers(&saved).await.unwrap().upload;
        assert_ne!(pair.cover, first.cover);
        assert!(!pair.cover43.is_empty());
        let saved = db.get_upload(id).await.unwrap();
        assert_eq!(saved.cover, pair.cover);
        assert_eq!(saved.cover43, pair.cover43);
        assert_eq!(saved.uid, "2");

        // Once claimed, late saves and deletion are refused and it stays posting.
        assert!(db.claim_upload(id, "t3").await.unwrap());
        assert!(!db
            .update_upload_form(id, ("3", "{}"), ("2", "{\"title\":\"t\"}"), "t4")
            .await
            .unwrap());
        assert!(save_covers(&saved).await.is_err());
        assert!(!db.delete_upload(id).await.unwrap());
        let running = db.get_upload(id).await.unwrap();
        assert_eq!(
            (
                running.status.as_str(),
                running.uid.as_str(),
                running.cover.as_str()
            ),
            ("posting", "2", saved.cover.as_str())
        );

        assert!(db.begin_submission(id, "t4").await.unwrap());
        assert!(!db.begin_submission(id, "t4").await.unwrap());
        assert!(!db.delete_upload(id).await.unwrap());
        db.mark_upload_posted(id, "BV1xx", "{}", "未能确认加入合集", "t5")
            .await
            .unwrap();
        let posted = db.get_upload(id).await.unwrap();
        assert_eq!(posted.message, "未能确认加入合集");
        assert!(!db.claim_upload(id, "t6").await.unwrap());
        assert_eq!(
            (posted.status.as_str(), posted.bvid.as_str()),
            ("posted", "BV1xx")
        );
        assert!(db.delete_upload(id).await.unwrap());
    }

    #[tokio::test]
    async fn restart_only_retries_pre_submit_work() {
        let db = database().await;
        let mut ids = Vec::new();
        for status in ["draft", "exporting", "posting", "posted", "submitting"] {
            ids.push(db.add_upload(&draft(status)).await.unwrap().id);
        }

        let task = db
            .generate_task("upload", "", &format!(r#"{{"upload_id":{}}}"#, ids[4]))
            .await
            .unwrap();
        db.recover_on_startup().await.unwrap();
        assert_eq!(db.get_task(&task.id).await.unwrap().status, "unconfirmed");
        db.delete_task(&task.id).await.unwrap();
        assert!(!db.claim_upload(ids[4], "t").await.unwrap());
        let unconfirmed = db.get_upload(ids[4]).await.unwrap();
        assert!(db
            .begin_upload_edit(&unconfirmed, Some(&unconfirmed.updated_at), None)
            .await
            .is_err());

        let mut statuses = Vec::new();
        for id in ids {
            let upload = db.get_upload(id).await.unwrap();
            assert!(!upload.is_active());
            statuses.push(upload.status);
        }
        assert_eq!(
            statuses,
            ["draft", "failed", "failed", "posted", "unconfirmed"]
        );
    }

    #[tokio::test]
    async fn separate_drafts_cannot_duplicate_an_unconfirmed_upload() {
        let db = database().await;
        let mut material = draft("draft");
        material.source = "material".into();
        material.source_id = 42;
        material.file.clear();
        let first = db.add_upload(&material).await.unwrap().id;
        let other = db.add_upload(&material).await.unwrap().id;
        assert!(db.claim_upload(first, "t1").await.unwrap());
        assert!(!db.claim_upload(other, "t1").await.unwrap());
        db.mark_upload_failed(first, "disk", "t2").await.unwrap();
        assert!(db.claim_upload(first, "t3").await.unwrap());
        db.mark_upload_failed(first, "disk", "t4").await.unwrap();
        assert!(db.claim_upload(other, "t5").await.unwrap());
        assert!(db.begin_submission(other, "t5").await.unwrap());
        db.mark_upload_failed(other, "stale", "t6").await.unwrap();
        assert_eq!(db.get_upload(other).await.unwrap().status, "submitting");
        db.mark_submission_error(other, None, "t6").await.unwrap();
        assert!(!db.claim_upload(first, "t7").await.unwrap());
        assert!(!db.claim_upload(other, "t7").await.unwrap());
        assert!(db.delete_upload(other).await.unwrap());

        assert!(db.claim_upload(first, "t8").await.unwrap());
        assert!(db.begin_submission(first, "t8").await.unwrap());
        db.mark_submission_error(first, Some("rejected"), "t8")
            .await
            .unwrap();
        assert!(db.claim_upload(first, "t8").await.unwrap());
        assert!(db.begin_submission(first, "t8").await.unwrap());
        db.mark_upload_posted(first, "BV123", "{}", "", "t9")
            .await
            .unwrap();
        assert!(!db.claim_upload(first, "t10").await.unwrap());
    }
}
