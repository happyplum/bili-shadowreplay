use super::Database;
use super::DatabaseError;
use crate::events::DataChange;
use std::path::{Path, PathBuf};

/// A video in the local material library.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, sqlx::FromRow)]
pub struct VideoRow {
    pub id: i64,
    pub cover: String,
    /// A library-relative key, also used for previews and generated sidecars.
    pub file: String,
    /// The original file of a reference import remains outside our ownership.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub external_path: String,
    pub note: String,
    /// Duration in seconds.
    pub duration: f64,
    pub size: i64,
    pub status: i64,
    pub bvid: String,
    pub title: String,
    pub created_at: String,
}

impl VideoRow {
    pub(crate) fn is_external(&self) -> bool {
        !self.external_path.is_empty()
    }

    /// Read-only input. Never derive an output or a deletion target from this path.
    pub(crate) fn source_path(&self, output: &Path) -> PathBuf {
        if self.is_external() {
            PathBuf::from(&self.external_path)
        } else {
            output.join(&self.file)
        }
    }
}

impl Database {
    pub(crate) async fn managed_video(&self, key: &str) -> Result<Option<VideoRow>, DatabaseError> {
        Ok(
            sqlx::query_as("SELECT * FROM videos WHERE external_path = '' AND file = ?")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    pub(crate) async fn referenced_video(
        &self,
        path: &str,
    ) -> Result<Option<VideoRow>, DatabaseError> {
        Ok(
            sqlx::query_as("SELECT * FROM videos WHERE external_path <> '' AND external_path = ?")
                .bind(path)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    pub(crate) async fn referenced_source(
        &self,
        key: &str,
    ) -> Result<Option<String>, DatabaseError> {
        Ok(sqlx::query_scalar(
            "SELECT external_path FROM videos WHERE external_path <> '' AND file = ?",
        )
        .bind(key)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn get_video(&self, id: i64) -> Result<VideoRow, DatabaseError> {
        Ok(
            sqlx::query_as::<_, VideoRow>("SELECT * FROM videos WHERE id = $1")
                .bind(id)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    pub(crate) async fn refresh_recording_metadata(
        &self,
        id: i64,
        duration: f64,
        size: i64,
    ) -> Result<VideoRow, DatabaseError> {
        let video =
            sqlx::query_as("UPDATE videos SET duration = ?, size = ? WHERE id = ? RETURNING *")
                .bind(duration)
                .bind(size)
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        self.notify_change(DataChange::Videos);
        Ok(video)
    }

    pub async fn update_video_note(&self, id: i64, note: &str) -> Result<(), DatabaseError> {
        let result = sqlx::query("UPDATE videos SET note = ? WHERE id = ?")
            .bind(note)
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.finish_video_update(result)
    }

    /// Publishing must not overwrite a title or note edited during the upload.
    pub async fn mark_video_posted(&self, id: i64, bvid: &str) -> Result<(), DatabaseError> {
        let result = sqlx::query("UPDATE videos SET status = 1, bvid = ? WHERE id = ?")
            .bind(bvid)
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.finish_video_update(result)
    }

    fn finish_video_update(
        &self,
        result: sqlx::sqlite::SqliteQueryResult,
    ) -> Result<(), DatabaseError> {
        if result.rows_affected() == 0 {
            return Err(sqlx::Error::RowNotFound.into());
        }
        self.notify_change(DataChange::Videos);
        Ok(())
    }

    pub async fn delete_video(&self, id: i64) -> Result<(), DatabaseError> {
        sqlx::query("DELETE FROM videos WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        self.notify_change(DataChange::Videos);
        Ok(())
    }

    pub async fn add_video(&self, video: &VideoRow) -> Result<VideoRow, DatabaseError> {
        let sql = insert_video(video).execute(&self.pool).await?;
        let video = VideoRow {
            id: sql.last_insert_rowid(),
            ..video.clone()
        };
        self.notify_change(DataChange::Videos);
        Ok(video)
    }

    /// Commit all derived materials and task success together. Cancellation
    /// competes for the task row before `promote` exposes any output files.
    /// Run from an owned finalizer so the file guard survives SQLite's commit.
    pub(crate) async fn publish_project_materials(
        &self,
        task_id: &str,
        task_type: &str,
        message: &str,
        mut videos: Vec<VideoRow>,
        promote: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<Vec<VideoRow>>, String> {
        let db_error = |error| String::from(DatabaseError::from(error));
        let mut transaction = self.pool.begin().await.map_err(db_error)?;
        let claimed = sqlx::query(
            "UPDATE tasks SET status = 'success', message = $1
             WHERE id = $2 AND type = $3
             AND status IN ('pending', 'processing')",
        )
        .bind(message)
        .bind(task_id)
        .bind(task_type)
        .execute(&mut *transaction)
        .await
        .map_err(db_error)?;
        if claimed.rows_affected() == 0 {
            return Ok(None);
        }
        for video in &mut videos {
            video.id = insert_video(video)
                .execute(&mut *transaction)
                .await
                .map_err(db_error)?
                .last_insert_rowid();
        }
        promote()?;
        transaction.commit().await.map_err(db_error)?;
        self.notify_change(DataChange::Videos);
        self.notify_change(DataChange::Tasks);
        Ok(Some(videos))
    }

    pub async fn get_all_videos(&self) -> Result<Vec<VideoRow>, DatabaseError> {
        let videos =
            sqlx::query_as::<_, VideoRow>("SELECT * FROM videos ORDER BY created_at DESC;")
                .fetch_all(&self.pool)
                .await?;
        Ok(videos)
    }

    pub async fn get_video_cover(&self, id: i64) -> Result<String, DatabaseError> {
        Ok(sqlx::query_scalar("SELECT cover FROM videos WHERE id = $1")
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }
}

fn insert_video(
    video: &VideoRow,
) -> sqlx::query::Query<'_, sqlx::Sqlite, sqlx::sqlite::SqliteArguments<'_>> {
    sqlx::query(
        "INSERT INTO videos (cover, file, external_path, note, duration, size, status, bvid, title, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(&video.cover)
    .bind(&video.file)
    .bind(&video.external_path)
    .bind(&video.note)
    .bind(video.duration)
    .bind(video.size)
    .bind(video.status)
    .bind(&video.bvid)
    .bind(&video.title)
    .bind(&video.created_at)
}
