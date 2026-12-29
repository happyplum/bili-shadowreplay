use crate::events::{AppEvent, DataChange, EventBus};
use sqlx::SqlitePool;
use thiserror::Error;

pub mod account;
pub mod bilibili_user;
#[cfg_attr(
    not(feature = "credential-encryption"),
    path = "credentials_plaintext.rs"
)]
pub mod credentials;
pub mod project;
pub mod task;
pub mod upload;
pub mod video;

// The account key may also protect saved credentials from earlier releases.
// Never replace it just because accounts are empty after removing recording.
async fn has_legacy_storage_credentials(pool: &SqlitePool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM recording_storage_credentials WHERE encrypted = 1)",
    )
    .fetch_one(pool)
    .await
}

pub struct Database {
    pool: SqlitePool,
    credentials: credentials::CredentialCipher,
    events: EventBus,
}

#[derive(Error, Debug)]
pub enum DatabaseError {
    #[error("Entry not found")]
    NotFound,
    #[error("任务尚未结束，无法删除；请先取消任务或等待完成")]
    TaskNotFinished,
    #[error("Credential storage error: {0}")]
    Credentials(#[from] std::io::Error),
    #[error("Database contains encrypted credentials; enable the credential-encryption feature")]
    EncryptionRequired,
    #[error("DB error: {0}")]
    DB(#[from] sqlx::Error),
}

impl From<DatabaseError> for String {
    fn from(err: DatabaseError) -> Self {
        err.to_string()
    }
}

#[cfg(test)]
mod event_tests;

/// An in-memory database with every embedded migration applied.
#[cfg(test)]
pub(crate) async fn memory_pool() -> SqlitePool {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    for migration in crate::get_migrations() {
        sqlx::raw_sql(migration.sql).execute(&pool).await.unwrap();
    }
    pool
}

impl Database {
    pub(crate) async fn recover_on_startup(&self) -> Result<(), DatabaseError> {
        self.migrate_account_credentials().await?;
        // Task recovery reads each upload's last known submission state.
        self.finish_pending_tasks().await?;
        self.fail_interrupted_uploads().await
    }

    /// Keep older projects' assets with their videos when changing directories.
    pub(crate) async fn legacy_audio_paths(&self) -> Result<Vec<String>, DatabaseError> {
        Ok(
            sqlx::query_scalar("SELECT file FROM audio_files WHERE file <> ''")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub fn notify_change(&self, change: DataChange) {
        self.events.publish(AppEvent::DataChanged(change));
    }

    pub fn notify_coalesced_change(&self, change: DataChange) {
        self.events.publish_coalesced_change(change);
    }

    pub fn new(
        pool: SqlitePool,
        credentials: credentials::CredentialCipher,
        events: EventBus,
    ) -> Database {
        Database {
            pool,
            credentials,
            events,
        }
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    async fn database() -> Database {
        Database::new(
            memory_pool().await,
            credentials::CredentialCipher::new(&[0; 32]).unwrap(),
            EventBus::new(),
        )
    }

    #[tokio::test]
    async fn interrupted_export_fails_on_startup() {
        let db = database().await;
        let task = db.generate_task("export_project", "", "{}").await.unwrap();

        db.recover_on_startup().await.unwrap();

        assert_eq!(db.get_task(&task.id).await.unwrap().status, "failed");
    }

    #[tokio::test]
    async fn recovery_propagates_database_errors() {
        let db = database().await;
        db.pool.close().await;

        assert!(matches!(
            db.recover_on_startup().await,
            Err(DatabaseError::DB(sqlx::Error::PoolClosed))
        ));
    }
}
