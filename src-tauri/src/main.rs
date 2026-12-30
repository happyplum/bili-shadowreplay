// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// GUI entry points are not registered by the Rust unit-test harness.
#![cfg_attr(test, allow(dead_code))]

mod config;
mod constants;
mod database;
mod delta;
mod events;
mod feedback;
mod ffmpeg;
mod handlers;
mod image_signature;
mod legacy_dirs;
mod llm;
mod material;
mod material_assets;
mod mcp;
mod migration;
mod preview_audio;
mod progress;
mod project;
mod safe_path;
mod state;
#[cfg(not(test))]
mod static_server;
mod task;
mod temp_storage;
#[cfg(not(test))]
mod tray;

use simplelog::ConfigBuilder;
use tauri_plugin_sql::{Migration, MigrationKind};

#[cfg(all(not(test), not(target_os = "windows")))]
use std::os::unix::fs::MetadataExt;
#[cfg(not(test))]
use {
    chrono::Utc,
    config::Config,
    database::{credentials::CredentialCipher, Database},
    events::EventBus,
    migration::try_convert_clip_covers,
    state::State,
    std::{
        fs::{File, OpenOptions},
        io,
        path::{Path, PathBuf},
        sync::Arc,
    },
    tauri::{Manager, WindowEvent},
    tokio::{fs, sync::RwLock},
};
#[cfg(test)]
use {
    futures::future::BoxFuture,
    sqlx::{
        error::BoxDynError,
        migrate::{Migration as SqlxMigration, MigrationSource, Migrator},
    },
};

#[cfg(all(not(test), target_os = "windows"))]
use std::os::windows::fs::MetadataExt;

#[cfg(not(test))]
/// open a log file, if file size exceeds 1MB, backup log file and create a new one.
async fn open_log_file(log_dir: &Path) -> Result<File, Box<dyn std::error::Error>> {
    let log_filename = log_dir.join("bsr.log");

    if let Ok(meta) = fs::metadata(&log_filename).await {
        #[cfg(target_os = "windows")]
        let file_size = meta.file_size();
        #[cfg(not(target_os = "windows"))]
        let file_size = meta.size();
        if file_size > 1024 * 1024 {
            // move original file to backup
            let date_str = Utc::now().format("%Y-%m-%d_%H-%M-%S").to_string();
            let backup_filename = log_dir.join(format!("bsr-{date_str}.log"));
            fs::rename(&log_filename, backup_filename).await?;
        }
    }

    Ok(File::options()
        .create(true)
        .append(true)
        .open(&log_filename)?)
}

fn log_configs() -> (simplelog::Config, simplelog::Config) {
    let mut builder = ConfigBuilder::new();
    // tracing forwards Rig's events and populated spans to log with either
    // rig_core::... or explicit rig / rig::... targets. simplelog matches
    // prefixes before formatting, including for INFO tool results and errors.
    builder.add_filter_ignore_str("rig");
    let file = builder.build();
    let terminal = builder
        .set_target_level(simplelog::LevelFilter::Debug)
        .set_location_level(simplelog::LevelFilter::Debug)
        .add_filter_ignore_str("tokio")
        .add_filter_ignore_str("hyper")
        .add_filter_ignore_str("sqlx")
        .add_filter_ignore_str("reqwest")
        .add_filter_ignore_str("h2")
        .add_filter_ignore_str("danmu_stream")
        .build();
    (terminal, file)
}

#[cfg(not(test))]
async fn setup_logging(log_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // mkdir if not exists
    if !log_dir.exists() {
        std::fs::create_dir_all(log_dir)?;
    }

    let file = open_log_file(log_dir).await?;
    let (terminal_config, file_config) = log_configs();
    simplelog::CombinedLogger::init(vec![
        simplelog::TermLogger::new(
            simplelog::LevelFilter::Debug,
            terminal_config,
            simplelog::TerminalMode::Mixed,
            simplelog::ColorChoice::Auto,
        ),
        simplelog::WriteLogger::new(simplelog::LevelFilter::Info, file_config, file),
    ])?;

    // logging current package version
    log::info!("Current version: {}", env!("CARGO_PKG_VERSION"));

    Ok(())
}

#[cfg(not(test))]
fn ensure_database_access(app_config_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(app_config_dir)?;

    // SQLite needs to create journal/WAL files beside the database. Checking
    // only the database file would miss a read-only parent directory.
    let write_probe = app_config_dir.join(format!(
        ".bsr-write-test-{}-{}",
        std::process::id(),
        Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&write_probe)?;
    std::fs::remove_file(write_probe)?;

    // Opening without truncation verifies an existing database is writable,
    // and creates the empty file that the SQL plugin would otherwise create.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(app_config_dir.join("data_v2.db"))?;

    Ok(())
}

#[cfg(not(test))]
fn app_config_dir(identifier: &str) -> io::Result<PathBuf> {
    platform_dirs::AppDirs::new(Some(identifier), false)
        .map(|dirs| dirs.config_dir)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "系统未提供应用配置目录"))
}

// SQLite checks the exact SQL of released migrations, including tables that are now archival.
fn get_migrations() -> Vec<Migration> {
    vec![
        Migration {
            version: 1,
            description: "create_initial_tables",
            sql: r"
                CREATE TABLE accounts (uid INTEGER, platform TEXT NOT NULL DEFAULT 'bilibili', name TEXT, avatar TEXT, csrf TEXT, cookies TEXT, created_at TEXT, PRIMARY KEY(uid, platform));
                CREATE TABLE recorders (room_id INTEGER PRIMARY KEY, platform TEXT NOT NULL DEFAULT 'bilibili', created_at TEXT);
                CREATE TABLE records (live_id TEXT PRIMARY KEY, platform TEXT NOT NULL DEFAULT 'bilibili', room_id INTEGER, title TEXT, length INTEGER, size INTEGER, cover BLOB, created_at TEXT);
                CREATE TABLE danmu_statistics (live_id TEXT PRIMARY KEY, room_id INTEGER, value INTEGER, time_point TEXT);
                CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT, content TEXT, read INTEGER, created_at TEXT);
                CREATE TABLE videos (id INTEGER PRIMARY KEY AUTOINCREMENT, room_id INTEGER, cover TEXT, file TEXT, length INTEGER, size INTEGER, status INTEGER, bvid TEXT, title TEXT, desc TEXT, tags TEXT, area INTEGER, created_at TEXT);
                ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 2,
            description: "add_auto_start_column",
            sql: r"ALTER TABLE recorders ADD COLUMN auto_start INTEGER NOT NULL DEFAULT 1;",
            kind: MigrationKind::Up,
        },
        // add platform column to videos table
        Migration {
            version: 3,
            description: "add_platform_column",
            sql: r"ALTER TABLE videos ADD COLUMN platform TEXT;",
            kind: MigrationKind::Up,
        },
        // add task table to record encode/upload task
        Migration {
            version: 4,
            description: "add_task_table",
            sql: r"CREATE TABLE tasks (id TEXT PRIMARY KEY, type TEXT, status TEXT, message TEXT, metadata TEXT, created_at TEXT);",
            kind: MigrationKind::Up,
        },
        // add id_str column to support string IDs like Douyin sec_uid while keeping uid for Bilibili compatibility
        Migration {
            version: 5,
            description: "add_id_str_column",
            sql: r"ALTER TABLE accounts ADD COLUMN id_str TEXT;",
            kind: MigrationKind::Up,
        },
        // add extra column to recorders
        Migration {
            version: 6,
            description: "add_extra_column_to_recorders",
            sql: r"ALTER TABLE recorders ADD COLUMN extra TEXT;",
            kind: MigrationKind::Up,
        },
        // add indexes
        Migration {
            version: 7,
            description: "add_indexes",
            sql: r"
                CREATE INDEX idx_records_live_id ON records (room_id, live_id);
                CREATE INDEX idx_records_created_at ON records (room_id, created_at);
                CREATE INDEX idx_videos_room_id ON videos (room_id);
                CREATE INDEX idx_videos_created_at ON videos (created_at);
            ",
            kind: MigrationKind::Up,
        },
        // add note column for video
        Migration {
            version: 8,
            description: "add_note_column_for_video",
            sql: r"ALTER TABLE videos ADD COLUMN note TEXT;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 9,
            description: "add_parent_id_column_for_record",
            sql: r"ALTER TABLE records ADD COLUMN parent_id TEXT;",
            kind: MigrationKind::Up,
        },
        // change records table primary key to (parent_id, live_id)
        Migration {
            version: 10,
            description: "change_records_primary_key",
            sql: r"
                CREATE TABLE records_new (
                    parent_id TEXT NOT NULL DEFAULT '',
                    live_id TEXT NOT NULL,
                    platform TEXT NOT NULL DEFAULT 'bilibili',
                    room_id TEXT,
                    title TEXT,
                    length INTEGER,
                    size INTEGER,
                    cover BLOB,
                    created_at TEXT,
                    PRIMARY KEY (parent_id, live_id)
                );
                INSERT INTO records_new (
                    parent_id,
                    live_id,
                    platform,
                    room_id,
                    title,
                    length,
                    size,
                    cover,
                    created_at
                )
                SELECT
                    COALESCE(parent_id, live_id) AS parent_id,
                    live_id,
                    platform,
                    CAST(room_id AS TEXT),
                    title,
                    length,
                    size,
                    cover,
                    created_at
                FROM records;
                DROP TABLE records;
                ALTER TABLE records_new RENAME TO records;
                CREATE INDEX IF NOT EXISTS idx_records_live_id ON records (room_id, live_id);
                CREATE INDEX IF NOT EXISTS idx_records_created_at ON records (room_id, created_at);
            ",
            kind: MigrationKind::Up,
        },
        // convert room_id columns to TEXT across tables
        Migration {
            version: 11,
            description: "convert_room_id_to_text",
            sql: r"
                CREATE TABLE recorders_new (
                    room_id TEXT PRIMARY KEY,
                    platform TEXT NOT NULL DEFAULT 'bilibili',
                    created_at TEXT,
                    auto_start INTEGER NOT NULL DEFAULT 1,
                    extra TEXT
                );
                INSERT INTO recorders_new (
                    room_id,
                    platform,
                    created_at,
                    auto_start,
                    extra
                )
                SELECT
                    CAST(room_id AS TEXT),
                    platform,
                    created_at,
                    COALESCE(auto_start, 1),
                    extra
                FROM recorders;
                DROP TABLE recorders;
                ALTER TABLE recorders_new RENAME TO recorders;

                CREATE TABLE danmu_statistics_new (
                    live_id TEXT PRIMARY KEY,
                    room_id TEXT,
                    value INTEGER,
                    time_point TEXT
                );
                INSERT INTO danmu_statistics_new (
                    live_id,
                    room_id,
                    value,
                    time_point
                )
                SELECT
                    live_id,
                    CAST(room_id AS TEXT),
                    value,
                    time_point
                FROM danmu_statistics;
                DROP TABLE danmu_statistics;
                ALTER TABLE danmu_statistics_new RENAME TO danmu_statistics;

                CREATE TABLE videos_new (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    room_id TEXT,
                    cover TEXT,
                    file TEXT,
                    length INTEGER,
                    size INTEGER,
                    status INTEGER,
                    bvid TEXT,
                    title TEXT,
                    desc TEXT,
                    tags TEXT,
                    area INTEGER,
                    created_at TEXT,
                    platform TEXT,
                    note TEXT
                );
                INSERT INTO videos_new (
                    id,
                    room_id,
                    cover,
                    file,
                    length,
                    size,
                    status,
                    bvid,
                    title,
                    desc,
                    tags,
                    area,
                    created_at,
                    platform,
                    note
                )
                SELECT
                    id,
                    CAST(room_id AS TEXT),
                    cover,
                    file,
                    length,
                    size,
                    status,
                    bvid,
                    title,
                    desc,
                    tags,
                    area,
                    created_at,
                    platform,
                    note
                FROM videos;
                DROP TABLE videos;
                ALTER TABLE videos_new RENAME TO videos;

                CREATE INDEX IF NOT EXISTS idx_videos_room_id ON videos (room_id);
                CREATE INDEX IF NOT EXISTS idx_videos_created_at ON videos (created_at);
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 12,
            description: "convert_account_uid_to_text",
            sql: r"
                CREATE TABLE accounts_new (
                    uid TEXT,
                    platform TEXT NOT NULL DEFAULT 'bilibili',
                    name TEXT,
                    avatar TEXT,
                    csrf TEXT,
                    cookies TEXT,
                    created_at TEXT,
                    PRIMARY KEY (uid, platform)
                );
                INSERT INTO accounts_new (
                    uid,
                    platform,
                    name,
                    avatar,
                    csrf,
                    cookies,
                    created_at
                )
                SELECT
                    COALESCE(NULLIF(id_str, ''), CAST(uid AS TEXT)),
                    platform,
                    name,
                    avatar,
                    csrf,
                    cookies,
                    created_at
                FROM accounts;
                DROP TABLE accounts;
                ALTER TABLE accounts_new RENAME TO accounts;
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 13,
            description: "change_records_length_to_float",
            sql: r"
            ALTER TABLE records ADD COLUMN length_float FLOAT;
            UPDATE records SET length_float = CAST(length AS FLOAT);
            ALTER TABLE records DROP COLUMN length;
            ALTER TABLE records RENAME COLUMN length_float TO length;
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 14,
            description: "add_record_summaries_table",
            sql: r#"
                CREATE TABLE record_summaries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    platform TEXT NOT NULL,
                    room_id TEXT NOT NULL,
                    live_id TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'pending',
                    stage TEXT NOT NULL DEFAULT 'pending',
                    subtitle_srt TEXT,
                    subtitle_text TEXT,
                    summary_markdown TEXT,
                    highlights_json TEXT,
                    model_provider TEXT,
                    model_name TEXT,
                    prompt_version INTEGER NOT NULL DEFAULT 1,
                    source_duration FLOAT,
                    error_message TEXT,
                    task_id TEXT,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL,
                    UNIQUE(platform, room_id, live_id)
                );
                CREATE INDEX idx_record_summaries_record
                    ON record_summaries(platform, room_id, live_id);
            "#,
            kind: MigrationKind::Up,
        },
        Migration {
            version: 15,
            description: "add_bilibili_user_profiles_cache",
            sql: r"
                CREATE TABLE bilibili_user_profiles (
                    user_id TEXT PRIMARY KEY,
                    user_name TEXT NOT NULL,
                    user_avatar TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 16,
            description: "encrypt_account_credentials",
            sql:
                "ALTER TABLE accounts ADD COLUMN credentials_encrypted INTEGER NOT NULL DEFAULT 0;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 17,
            description: "track_account_credential_cleanup",
            sql: "CREATE TABLE account_credential_cleanup (id INTEGER PRIMARY KEY);",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 18,
            description: "add_materials_and_projects",
            // Existing videos become materials. `needs_project` marks the rows
            // that get a single-material project at startup, which also needs
            // their subtitle files and therefore cannot happen in SQL.
            sql: r"
                ALTER TABLE videos ADD COLUMN live_id TEXT NOT NULL DEFAULT '';
                ALTER TABLE videos ADD COLUMN source TEXT NOT NULL DEFAULT '';
                ALTER TABLE videos ADD COLUMN duration REAL NOT NULL DEFAULT 0;
                ALTER TABLE videos ADD COLUMN needs_project INTEGER NOT NULL DEFAULT 0;
                UPDATE videos SET needs_project = 1;
                CREATE TABLE projects (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    room_id TEXT NOT NULL DEFAULT '',
                    platform TEXT NOT NULL DEFAULT '',
                    title TEXT NOT NULL DEFAULT '',
                    note TEXT NOT NULL DEFAULT '',
                    cover TEXT NOT NULL DEFAULT '',
                    timeline TEXT NOT NULL DEFAULT '',
                    profile TEXT NOT NULL DEFAULT '',
                    output TEXT NOT NULL DEFAULT '',
                    output_hash TEXT NOT NULL DEFAULT '',
                    status INTEGER NOT NULL DEFAULT 0,
                    bvid TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE INDEX idx_projects_room_id ON projects(room_id);
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 19,
            description: "add_uploads",
            // Projects posted before uploads existed keep their history. Legacy
            // projects created at startup add their own records.
            sql: r"
                CREATE TABLE uploads (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    source TEXT NOT NULL DEFAULT 'file',
                    source_id INTEGER NOT NULL DEFAULT 0,
                    file TEXT NOT NULL DEFAULT '',
                    room_id TEXT NOT NULL DEFAULT '',
                    uid TEXT NOT NULL DEFAULT '',
                    cover TEXT NOT NULL DEFAULT '',
                    profile TEXT NOT NULL DEFAULT '',
                    status TEXT NOT NULL DEFAULT 'draft',
                    message TEXT NOT NULL DEFAULT '',
                    bvid TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO uploads (source, source_id, room_id, profile, status, bvid, created_at, updated_at)
                    SELECT 'project', id, room_id, profile, 'posted', bvid, updated_at, updated_at
                    FROM projects WHERE bvid != '';
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 20,
            description: "drop_project_exports",
            // Exports are written to a file the user picks and uploads render
            // their own video, so projects no longer track an export.
            sql: r"
                ALTER TABLE projects DROP COLUMN output;
                ALTER TABLE projects DROP COLUMN output_hash;
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 21,
            description: "add_upload_danmu",
            sql: "ALTER TABLE uploads ADD COLUMN danmu INTEGER NOT NULL DEFAULT 0;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 22,
            description: "add_upload_cover43",
            sql: "ALTER TABLE uploads ADD COLUMN cover43 TEXT NOT NULL DEFAULT '';",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 23,
            description: "add_audio_files",
            sql: r"
                CREATE TABLE audio_files (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    name TEXT NOT NULL DEFAULT '',
                    file TEXT NOT NULL,
                    duration REAL NOT NULL DEFAULT 0,
                    size INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 24,
            description: "add_video_danmu_embedded",
            sql: "ALTER TABLE videos ADD COLUMN danmu_embedded INTEGER NOT NULL DEFAULT 0;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 25,
            description: "add_material_upload_render_settings",
            sql: "ALTER TABLE uploads ADD COLUMN render_settings_json TEXT NOT NULL DEFAULT '{}';",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 26,
            description: "add_recording_storage_bindings",
            sql: "
    CREATE TABLE IF NOT EXISTS recording_storage_bindings (
        platform TEXT NOT NULL,
        room_id TEXT NOT NULL,
        live_id TEXT NOT NULL,
        storage_id TEXT NOT NULL CHECK(length(storage_id) > 0),
        PRIMARY KEY (platform, room_id, live_id)
    );
    CREATE TABLE IF NOT EXISTS recording_storage_backends (
        storage_id TEXT PRIMARY KEY NOT NULL,
        kind TEXT NOT NULL,
        location TEXT NOT NULL
    );
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 27,
            description: "add_recorder_storage_selection",
            sql: "ALTER TABLE recorders ADD COLUMN storage_backend_id TEXT;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 28,
            description: "persist_recording_storage_configuration",
            sql: "
    CREATE TABLE IF NOT EXISTS recording_storage_configuration (
        singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
        default_backend TEXT NOT NULL,
        legacy_backend TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS recording_storage_enabled (
        storage_id TEXT PRIMARY KEY NOT NULL
    );
    CREATE VIEW IF NOT EXISTS recording_records AS
        SELECT r.*,
            COALESCE(binding.storage_id, config.legacy_backend, 'default') AS storage_backend_id,
            (enabled.storage_id IS NOT NULL AND backend.kind = 'local') AS storage_available,
            CASE WHEN enabled.storage_id IS NULL THEN 'Storage backend is removed or unconfigured'
                 WHEN backend.kind != 'local' THEN 'Storage backend type is unavailable'
                 ELSE NULL END AS storage_unavailable_reason
        FROM records r
        LEFT JOIN recording_storage_bindings binding
          ON binding.platform = r.platform AND binding.room_id = r.room_id AND binding.live_id = r.live_id
        LEFT JOIN recording_storage_configuration config ON config.singleton = 1
        LEFT JOIN recording_storage_enabled enabled
          ON enabled.storage_id = COALESCE(binding.storage_id, config.legacy_backend, 'default')
        LEFT JOIN recording_storage_backends backend ON backend.storage_id = enabled.storage_id;
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 29,
            description: "prevent_deleted_recording_resurrection",
            sql: "
    CREATE TABLE IF NOT EXISTS recording_storage_deletions (
        platform TEXT NOT NULL,
        room_id TEXT NOT NULL,
        live_id TEXT NOT NULL,
        PRIMARY KEY (platform, room_id, live_id)
    );
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 30,
            description: "journal_recording_storage_transfers",
            sql: "
CREATE TABLE IF NOT EXISTS recording_storage_transfers (
    platform TEXT NOT NULL, room_id TEXT NOT NULL, live_id TEXT NOT NULL,
    source_id TEXT NOT NULL, target_id TEXT NOT NULL, token TEXT NOT NULL UNIQUE,
    manifest TEXT NOT NULL, phase TEXT NOT NULL CHECK(phase IN ('copying', 'cleanup', 'finalizing')),
    mode TEXT NOT NULL CHECK(mode IN ('copy', 'rename')),
    PRIMARY KEY(platform, room_id, live_id)
);",
            kind: MigrationKind::Up,
        },
        // Room numbers are not unique across platforms. A room_id-only primary
        // key made adding Douyu 6 replace Bilibili 6.
        Migration {
            version: 31,
            description: "recorders_primary_key_platform_room",
            sql: r"
                CREATE TABLE recorders_platform_room (
                    room_id TEXT NOT NULL,
                    platform TEXT NOT NULL,
                    created_at TEXT,
                    auto_start INTEGER NOT NULL DEFAULT 1,
                    extra TEXT,
                    storage_backend_id TEXT,
                    PRIMARY KEY (platform, room_id)
                );
                INSERT INTO recorders_platform_room (
                    room_id, platform, created_at, auto_start, extra, storage_backend_id
                )
                SELECT room_id, platform, created_at, auto_start, extra, storage_backend_id
                FROM recorders;
                DROP TABLE recorders;
                ALTER TABLE recorders_platform_room RENAME TO recorders;
            ",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 32,
            description: "enable_s3_recording_storage",
            sql: "
    DROP VIEW IF EXISTS recording_records;
    CREATE VIEW recording_records AS
        SELECT r.*,
            COALESCE(binding.storage_id, config.legacy_backend, 'default') AS storage_backend_id,
            (enabled.storage_id IS NOT NULL AND backend.kind IN ('local', 's3')) AS storage_available,
            CASE WHEN enabled.storage_id IS NULL THEN 'Storage backend is removed or unconfigured'
                 WHEN backend.kind NOT IN ('local', 's3') THEN 'Storage backend type is unavailable'
                 ELSE NULL END AS storage_unavailable_reason
        FROM records r
        LEFT JOIN recording_storage_bindings binding
          ON binding.platform = r.platform AND binding.room_id = r.room_id AND binding.live_id = r.live_id
        LEFT JOIN recording_storage_configuration config ON config.singleton = 1
        LEFT JOIN recording_storage_enabled enabled
          ON enabled.storage_id = COALESCE(binding.storage_id, config.legacy_backend, 'default')
        LEFT JOIN recording_storage_backends backend ON backend.storage_id = enabled.storage_id;
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 33,
            description: "persist_s3_storage_credentials",
            sql: "
    CREATE TABLE IF NOT EXISTS recording_storage_credentials (
        storage_id TEXT PRIMARY KEY NOT NULL,
        credentials TEXT NOT NULL,
        encrypted INTEGER NOT NULL,
        revision TEXT NOT NULL
    );
    UPDATE recording_storage_backends
       SET location = json_remove(location, '$.credentials_env')
     WHERE kind = 's3' AND json_valid(location)
       AND json_type(location, '$.credentials_env') IS NOT NULL;
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 34,
            description: "support_object_storage_transfers",
            sql: "
CREATE TABLE recording_storage_transfers_objects (
    platform TEXT NOT NULL, room_id TEXT NOT NULL, live_id TEXT NOT NULL,
    source_id TEXT NOT NULL, target_id TEXT NOT NULL, token TEXT NOT NULL UNIQUE,
    manifest TEXT NOT NULL, phase TEXT NOT NULL CHECK(phase IN ('copying', 'cleanup', 'finalizing')),
    mode TEXT NOT NULL CHECK(mode IN ('copy', 'rename', 'object')),
    PRIMARY KEY(platform, room_id, live_id)
);
INSERT INTO recording_storage_transfers_objects
    SELECT platform, room_id, live_id, source_id, target_id, token, manifest, phase, mode
    FROM recording_storage_transfers;
DROP TABLE recording_storage_transfers;
ALTER TABLE recording_storage_transfers_objects RENAME TO recording_storage_transfers;
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 35,
            description: "stage_storage_owned_recording_catalogs",
            sql: "
    CREATE TABLE IF NOT EXISTS catalog_legacy_imports (
        source_id TEXT PRIMARY KEY NOT NULL,
        import_id TEXT UNIQUE NOT NULL,
        storage_uuid TEXT UNIQUE NOT NULL,
        plan TEXT NOT NULL,
        complete INTEGER NOT NULL DEFAULT 0 CHECK(complete IN (0, 1))
    );
    CREATE TABLE IF NOT EXISTS catalog_legacy_entries (
        import_id TEXT NOT NULL,
        ordinal INTEGER NOT NULL CHECK(ordinal >= 0),
        record TEXT NOT NULL,
        PRIMARY KEY(import_id, ordinal)
    );
    CREATE TABLE IF NOT EXISTS catalog_mounts (
        alias TEXT PRIMARY KEY NOT NULL CHECK(length(alias) > 0),
        storage_uuid TEXT UNIQUE NOT NULL,
        epoch TEXT UNIQUE NOT NULL,
        online INTEGER NOT NULL DEFAULT 0 CHECK(online IN (0, 1)),
        error TEXT
    );
    CREATE TABLE IF NOT EXISTS catalog_projection_heads (
        storage_uuid TEXT PRIMARY KEY NOT NULL,
        generation TEXT,
        revision INTEGER NOT NULL DEFAULT -1
    );
    CREATE TABLE IF NOT EXISTS catalog_projection_entries (
        storage_uuid TEXT NOT NULL,
        generation TEXT NOT NULL,
        recording_uuid TEXT NOT NULL,
        created_at_ms INTEGER NOT NULL,
        length REAL NOT NULL CHECK(length >= 0),
        size INTEGER NOT NULL CHECK(size >= 0),
        entry TEXT NOT NULL,
        PRIMARY KEY(storage_uuid, generation, recording_uuid)
    );
    CREATE INDEX IF NOT EXISTS catalog_projection_time
        ON catalog_projection_entries(created_at_ms DESC, storage_uuid, recording_uuid);
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 36,
            description: "activate_storage_owned_recording_catalogs",
            sql: "
    CREATE TABLE catalog_original_records AS SELECT * FROM records;
    CREATE TABLE catalog_original_summaries AS SELECT * FROM record_summaries;
    CREATE TABLE catalog_runtime_backends (
        alias TEXT PRIMARY KEY, storage_uuid TEXT UNIQUE,
        ready INTEGER NOT NULL DEFAULT 0, writable INTEGER NOT NULL DEFAULT 0,
        error TEXT
    );
    CREATE TABLE catalog_record_links (
        live_id TEXT PRIMARY KEY, storage_uuid TEXT NOT NULL,
        recording_uuid TEXT NOT NULL, revision INTEGER NOT NULL
    );
    CREATE TABLE catalog_record_keys (
        live_id TEXT PRIMARY KEY, recording_uuid TEXT NOT NULL
    );
    CREATE TABLE catalog_active_recordings (
        live_id TEXT PRIMARY KEY, storage_uuid TEXT NOT NULL
    );
    CREATE TABLE catalog_transfer_intents (
        token TEXT PRIMARY KEY, source_uuid TEXT NOT NULL, target_uuid TEXT NOT NULL,
        entry TEXT NOT NULL
    );
    CREATE TABLE catalog_room_preferences (
        platform TEXT NOT NULL, room_id TEXT NOT NULL, storage_uuid TEXT NOT NULL,
        PRIMARY KEY(platform, room_id)
    );
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 37,
            description: "enable_webdav_recording_storage",
            sql: "
    DROP VIEW IF EXISTS recording_records;
    CREATE VIEW recording_records AS
        SELECT r.*,
            COALESCE(binding.storage_id, config.legacy_backend, 'default') AS storage_backend_id,
            (enabled.storage_id IS NOT NULL AND backend.kind IN ('local', 's3', 'webdav')) AS storage_available,
            CASE WHEN enabled.storage_id IS NULL THEN 'Storage backend is removed or unconfigured'
                 WHEN backend.kind NOT IN ('local', 's3', 'webdav') THEN 'Storage backend type is unavailable'
                 ELSE NULL END AS storage_unavailable_reason
        FROM records r
        LEFT JOIN recording_storage_bindings binding
          ON binding.platform = r.platform AND binding.room_id = r.room_id AND binding.live_id = r.live_id
        LEFT JOIN recording_storage_configuration config ON config.singleton = 1
        LEFT JOIN recording_storage_enabled enabled
          ON enabled.storage_id = COALESCE(binding.storage_id, config.legacy_backend, 'default')
        LEFT JOIN recording_storage_backends backend ON backend.storage_id = enabled.storage_id;
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 38,
            description: "persist_upload_cover_projects",
            sql: "ALTER TABLE uploads ADD COLUMN cover_project TEXT NOT NULL DEFAULT '';",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 39,
            description: "cache_complete_storage_catalog_documents",
            sql: "
    CREATE TABLE catalog_document_cache (
        storage_uuid TEXT NOT NULL, recording_uuid TEXT NOT NULL, document BLOB NOT NULL,
        PRIMARY KEY(storage_uuid, recording_uuid)
    );
    CREATE TABLE catalog_cache_heads (
        storage_uuid TEXT PRIMARY KEY NOT NULL, complete INTEGER NOT NULL, projected_epoch TEXT
    );
",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 40,
            description: "preserve_legacy_catalog_adoptions",
            sql: "
    CREATE TABLE catalog_legacy_matches (
        import_id TEXT NOT NULL, live_id TEXT NOT NULL, recording_uuid TEXT NOT NULL,
        record TEXT, frozen_ordinal INTEGER CHECK(frozen_ordinal>=0),
        CHECK((record IS NULL) != (frozen_ordinal IS NULL)),
        PRIMARY KEY(import_id,live_id), UNIQUE(import_id,frozen_ordinal),
        FOREIGN KEY(import_id,frozen_ordinal) REFERENCES catalog_legacy_entries(import_id,ordinal)
    );
    CREATE INDEX catalog_legacy_matches_live ON catalog_legacy_matches(live_id);
    CREATE INDEX catalog_legacy_matches_uuid ON catalog_legacy_matches(recording_uuid);
    CREATE INDEX catalog_record_keys_uuid ON catalog_record_keys(recording_uuid);
    CREATE INDEX catalog_record_links_uuid ON catalog_record_links(recording_uuid);
    CREATE INDEX recording_storage_bindings_live ON recording_storage_bindings(live_id);
",
            kind: MigrationKind::Up,
        },
        // Recorder progress and permanent catalog UUID reservations both address a
        // live_id globally. Never silently pick a winner in an ambiguous old DB.
        Migration {
            version: 41,
            description: "enforce_unique_recording_live_ids",
            sql: "CREATE UNIQUE INDEX records_live_id ON records(live_id);
                  CREATE UNIQUE INDEX recording_storage_unique_live_id ON recording_storage_bindings(live_id);
                  DROP INDEX recording_storage_bindings_live;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 42,
            description: "per_room_audio_only_recording",
            sql: "ALTER TABLE recorders ADD COLUMN audio_only INTEGER NOT NULL DEFAULT 0;",
            kind: MigrationKind::Up,
        },
        Migration {
            version: 43,
            description: "reference_external_video_sources",
            sql: "ALTER TABLE videos ADD COLUMN external_path TEXT NOT NULL DEFAULT '';
                  CREATE UNIQUE INDEX videos_external_path ON videos(external_path) WHERE external_path <> '';
                  CREATE UNIQUE INDEX videos_external_key ON videos(file) WHERE external_path <> '';",
            kind: MigrationKind::Up,
        },
    ]
}

#[cfg(test)]
#[derive(Debug)]
struct MigrationList(Vec<Migration>);

#[cfg(test)]
impl MigrationSource<'static> for MigrationList {
    fn resolve(self) -> BoxFuture<'static, std::result::Result<Vec<SqlxMigration>, BoxDynError>> {
        Box::pin(async move {
            let mut migrations = Vec::new();
            for migration in self.0 {
                if matches!(migration.kind, MigrationKind::Up) {
                    migrations.push(SqlxMigration::new(
                        migration.version,
                        migration.description.into(),
                        sqlx::migrate::MigrationType::ReversibleUp,
                        migration.sql.into(),
                        false,
                    ));
                }
            }
            Ok(migrations)
        })
    }
}

#[cfg(test)]
mod storage_migration_tests {
    use super::*;

    #[tokio::test]
    async fn webdav_upgrade_preserves_released_migration_checksums() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let released = get_migrations()
            .into_iter()
            .filter(|m| m.version <= 36)
            .collect();
        Migrator::new(MigrationList(released))
            .await
            .unwrap()
            .run(&pool)
            .await
            .unwrap();
        Migrator::new(MigrationList(get_migrations()))
            .await
            .unwrap()
            .run(&pool)
            .await
            .unwrap();
        let view: String =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name = 'recording_records'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(view.contains("'webdav'"));
    }

    #[tokio::test]
    async fn ambiguous_legacy_live_ids_fail_upgrade_without_removing_either_row() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let released = get_migrations()
            .into_iter()
            .filter(|m| m.version < 41)
            .collect();
        Migrator::new(MigrationList(released))
            .await
            .unwrap()
            .run(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO records(platform,room_id,parent_id,live_id) VALUES
            ('bilibili','1','old','same'), ('douyin','1','new','same')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let error = Migrator::new(MigrationList(get_migrations()))
            .await
            .unwrap()
            .run(&pool)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("UNIQUE constraint failed: records.live_id"),
            "{error}"
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records WHERE live_id='same'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn released_database_upgrades_directly_to_final_storage_schema() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        let released = get_migrations()
            .into_iter()
            .filter(|migration| migration.version <= 25)
            .collect();
        Migrator::new(MigrationList(released))
            .await
            .unwrap()
            .run(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO records (platform, room_id, live_id) VALUES ('bilibili', '123', 'existing')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO videos (file, platform) VALUES ('existing.mp4', 'imported')")
            .execute(&pool)
            .await
            .unwrap();
        let current = Migrator::new(MigrationList(get_migrations()))
            .await
            .unwrap();
        current.run(&pool).await.unwrap();
        current.run(&pool).await.unwrap();
        let version: i64 = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(version, 43);
        let old_path: String =
            sqlx::query_scalar("SELECT external_path FROM videos WHERE file = 'existing.mp4'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(old_path.is_empty(), "old imports keep their library files");
        let legacy_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM records")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            legacy_count, 1,
            "catalog migration must not hide or remove legacy rows"
        );
        let staged_count: i64 = sqlx::query_scalar(
            "SELECT (SELECT COUNT(*) FROM catalog_legacy_imports) + (SELECT COUNT(*) FROM catalog_mounts)",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(
            staged_count, 0,
            "schema upgrade must not start imports or mounts"
        );
        let mode: (String, i64, Option<String>) = sqlx::query_as(
            "SELECT type, \"notnull\", dflt_value FROM pragma_table_info('recording_storage_transfers') WHERE name = 'mode'",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(mode, ("TEXT".into(), 1, None));
        let obsolete_table: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'recording_storage_migrations'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(obsolete_table, 0);
    }
}

#[cfg(not(test))]
async fn setup_app_state(app: &tauri::App) -> Result<Option<State>, Box<dyn std::error::Error>> {
    use platform_dirs::AppDirs;
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    use crate::{static_server::start_static_server, task::TaskManager};

    let log_dir = app.path().app_log_dir()?;
    setup_logging(&log_dir).await?;

    log::info!("Setting up app state...");
    #[cfg(not(feature = "e2e"))]
    let app_dirs =
        AppDirs::new(Some(&app.config().identifier), false).ok_or("系统未提供应用配置目录")?;
    #[cfg(feature = "e2e")]
    let app_dirs = {
        let root = PathBuf::from(std::env::var_os("BSR_E2E_DIR").ok_or("missing test directory")?);
        if !root.is_absolute() || !root.is_dir() {
            return Err("invalid test directory".into());
        }
        AppDirs {
            cache_dir: root.join("cache"),
            config_dir: root.clone(),
            data_dir: root.clone(),
            state_dir: root,
        }
    };
    // Older versions kept the config, cache and output under another name.
    let legacy = if cfg!(feature = "e2e") {
        None
    } else {
        AppDirs::new(Some(legacy_dirs::LEGACY_IDENTIFIER), false)
    };
    if let Some(legacy) = &legacy {
        legacy_dirs::migrate(legacy, &app_dirs);
    }
    let config_path = match &legacy {
        Some(legacy) => legacy_dirs::config_path(legacy, &app_dirs, "Conf.toml"),
        None => app_dirs.config_dir.join("Conf.toml"),
    };
    let output_path = app_dirs.data_dir.join("output");
    log::info!("Loading config from {config_path:?}");
    let mut config = match Config::load(&config_path, &output_path) {
        Ok(config) => config,
        Err(e) => {
            log::error!("Failed to load config, exiting: {e}");
            return Err(e.into());
        }
    };
    if let Some(legacy) = &legacy {
        legacy_dirs::relocate_config(&mut config, legacy, &app_dirs);
    }

    let config = Arc::new(RwLock::new(config));
    let dbs = app.state::<tauri_plugin_sql::DbInstances>().inner();
    let events = EventBus::new();
    events.forward_to_app(app.handle().clone());
    let binding = dbs.0.read().await;
    let dbpool = binding
        .get("sqlite:data_v2.db")
        .ok_or("sqlite:data_v2.db is not registered")?;
    let tauri_plugin_sql::DbPool::Sqlite(sqlite_pool) = dbpool;
    let loaded = if cfg!(feature = "e2e") {
        CredentialCipher::new(&rand::random::<[u8; 32]>())
    } else {
        CredentialCipher::load(sqlite_pool).await
    };
    let credentials = match loaded {
        Ok(credentials) => credentials,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            // Account deletion cannot unlock the keychain or replace a missing
            // key shared with credentials saved by older versions.
            let handle = app.handle().clone();
            app.dialog()
                .message(error.to_string())
                .title("bili-shadowreplay")
                .kind(MessageDialogKind::Error)
                .show(move |_| handle.exit(1));
            return Ok(None);
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            let pool = sqlite_pool.clone();
            let handle = app.handle().clone();
            app.dialog()
                .message(error.to_string())
                .title("bili-shadowreplay")
                .kind(MessageDialogKind::Error)
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Clear all login information and restart".into(),
                    "Quit & configure keychain".into(),
                ))
                .show(move |clear| {
                    if !clear {
                        handle.exit(0);
                        return;
                    }
                    match tauri::async_runtime::block_on(
                        sqlx::query("DELETE FROM accounts").execute(&pool),
                    ) {
                        Ok(_) => handle.request_restart(),
                        Err(error) => {
                            log::error!("Failed to clear saved logins: {error}");
                            handle.exit(1);
                        }
                    }
                });
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let db = Arc::new(Database::new(
        sqlite_pool.clone(),
        credentials,
        events.clone(),
    ));
    db.recover_on_startup().await?;
    if let Some(legacy) = &legacy {
        legacy_dirs::relocate_uploads(&db, legacy, &app_dirs).await;
    }
    let mut task_manager = TaskManager::new();
    task_manager.start();
    let temp_storage = temp_storage::TempStorage::new()?;
    let static_server =
        Arc::new(start_static_server(config.clone(), db.clone(), temp_storage.clone()).await?);
    let state = State {
        mcp_server: Arc::new(mcp::McpServer::default()),
        temp_storage,
        events,
        db,
        config,
        task_manager: Arc::new(task_manager),
        static_server,
        app_handle: app.handle().clone(),
    };
    Ok(Some(state))
}

#[cfg(not(test))]
async fn migrate_legacy_materials(state: State) {
    let output = PathBuf::from(&state.config.read().await.output);
    if let Err(error) = try_convert_clip_covers(&state.db, output.clone()).await {
        log::warn!("Failed to migrate legacy covers: {error}");
    }
    crate::handlers::project::create_legacy_projects(state.db, output).await;
}

#[cfg(not(test))]
fn setup_plugins(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    let migrations = get_migrations();
    let updater = tauri_plugin_updater::Builder::new();
    // Keep existing Windows installations on their current update channel.
    #[cfg(target_os = "windows")]
    let updater = updater.target(delta::target());
    let builder = builder
        .plugin(updater.build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main_window(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_os::init())
        .plugin(
            tauri_plugin_sql::Builder::default()
                .add_migrations("sqlite:data_v2.db", migrations)
                .build(),
        )
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::AppleScript,
            None,
        ));

    println!("Plugins initialized");

    builder
}

#[cfg(all(not(test), target_os = "macos"))]
fn remove_legacy_macos_launch_agent() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let plist = std::path::PathBuf::from(home).join("Library/LaunchAgents/bili-shadowreplay.plist");
    if plist.is_file() {
        if let Err(e) = std::fs::remove_file(&plist) {
            log::warn!(
                "Failed to remove legacy LaunchAgent {}: {e}",
                plist.display()
            );
        } else {
            log::info!("Removed legacy LaunchAgent {}", plist.display());
        }
    }
}

#[cfg(not(test))]
fn setup_event_handlers(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder.on_window_event(|window, event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            // main window is not closable
            if window.label() == "main" {
                if let Err(e) = window.hide() {
                    log::error!("Failed to hide main window: {e}");
                }
                api.prevent_close();
            }
        }
    })
}

#[cfg(not(test))]
fn setup_invoke_handlers(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder.invoke_handler(tauri::generate_handler![
        crate::delta::install_delta,
        crate::feedback::submit_feedback,
        crate::handlers::account::get_accounts,
        crate::handlers::account::add_account,
        crate::handlers::account::remove_account,
        crate::handlers::account::get_qr_status,
        crate::handlers::account::get_qr,
        crate::handlers::config::get_config,
        crate::handlers::config::get_mcp_server_status,
        crate::handlers::config::update_mcp_server,
        crate::handlers::config::get_llm_config,
        crate::handlers::config::list_llm_models,
        crate::handlers::config::get_static_port,
        crate::handlers::config::set_output_path,
        crate::handlers::config::update_notify,
        crate::handlers::config::update_llm_config,
        crate::handlers::video::cancel,
        crate::handlers::video::get_video,
        crate::handlers::video::get_all_videos,
        crate::handlers::video::get_video_cover,
        crate::handlers::video::delete_video,
        crate::handlers::video::get_video_typelist,
        crate::handlers::video::update_video_cover,
        crate::handlers::video::update_video_note,
        crate::handlers::video::import_external_video,
        crate::handlers::video::batch_import_external_videos,
        crate::handlers::video::get_file_size,
        crate::handlers::cover_fonts::get_cover_font_families,
        crate::handlers::project::get_projects,
        crate::handlers::project::get_project,
        crate::handlers::project::create_project,
        crate::handlers::project::create_project_from_material_range,
        crate::handlers::project::create_project_from_range,
        crate::handlers::project::update_project_info,
        crate::handlers::project::update_project_timeline,
        crate::handlers::project::update_project_output_settings,
        crate::handlers::project::delete_project,
        crate::handlers::project::export_project,
        crate::handlers::project::export_project_materials,
        crate::handlers::project::export_project_quick_cut,
        crate::handlers::project::get_material_usage,
        crate::handlers::project::get_material_peaks,
        crate::handlers::project::get_project_frame_rate,
        crate::handlers::sticker::get_cover_stickers,
        crate::handlers::sticker::add_cover_sticker,
        crate::handlers::sticker::delete_cover_sticker,
        crate::handlers::upload::get_uploads,
        crate::handlers::upload::get_upload_archives,
        crate::handlers::upload::get_upload_seasons,
        crate::handlers::upload::get_upload,
        crate::handlers::upload::create_upload,
        crate::handlers::upload::draft::preview_upload,
        crate::handlers::upload::draft::save_upload_draft,
        crate::handlers::upload::update_upload,
        crate::handlers::upload::update_upload_cover,
        crate::handlers::cover_ai::suggest_upload_cover,
        crate::handlers::cover_ai::design_upload_cover,
        crate::handlers::upload::delete_upload,
        crate::handlers::upload::post_upload,
        crate::handlers::task::get_tasks,
        crate::handlers::task::delete_task,
        crate::handlers::utils::show_in_folder,
        crate::handlers::screenshot::list_recording_screenshots,
        crate::handlers::utils::open_clip,
        crate::handlers::utils::open_project,
        crate::handlers::utils::set_window_title,
        crate::handlers::utils::open_log_folder,
        crate::handlers::utils::open_material_folder,
        crate::handlers::utils::console_log,
    ])
}

/// Initializes Sentry only when a DSN is provided at build time via the
/// `SENTRY_ENDPOINT` env var. Returns `None` (Sentry disabled) when unset or
/// empty. The returned guard must be kept alive for the lifetime of the app.
#[cfg(not(test))]
fn init_sentry_from_env() -> Option<sentry::ClientInitGuard> {
    option_env!("SENTRY_ENDPOINT")
        .filter(|s| !s.is_empty())
        .map(|dsn| {
            sentry::init((
                dsn,
                sentry::ClientOptions {
                    release: sentry::release_name!(),
                    // Capture user IPs and potentially sensitive headers when using HTTP server integrations
                    // see https://docs.sentry.io/platforms/rust/data-management/data-collected for more info
                    send_default_pii: true,
                    session_mode: sentry::SessionMode::Application,
                    ..Default::default()
                },
            ))
        })
}

#[cfg(not(test))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

    let _guard = init_sentry_from_env();

    let _ = fix_path_env::fix();

    let context = tauri::generate_context!();
    // The desktop integration fixture uses a fresh Tauri SQL database, never the
    // user's data or single-instance lock. Its platform endpoint is local only.
    #[cfg(feature = "e2e")]
    let context = {
        let mut context = context;
        let port: u16 = std::env::var("BSR_E2E_PORT")?.parse()?;
        context.config_mut().identifier = format!("cn.vjoi.bilishadowreplay.e2e.{port}");
        context
    };
    let database_access_error = match app_config_dir(&context.config().identifier) {
        Ok(config_dir) => ensure_database_access(&config_dir)
            .err()
            .map(|error| (Some(config_dir), error)),
        Err(error) => Some((None, error)),
    };
    if let Some((config_dir, error)) = database_access_error {
        let path = config_dir
            .as_deref()
            .map_or_else(|| "无法确定".to_string(), |path| path.display().to_string());
        let message = format!(
            "应用无法访问数据目录，因此不能启动。\n\n数据目录：{}\n系统错误：{}\n\n请检查该目录及 data_v2.db 的读写权限，然后重新启动应用。",
            path, error
        );
        sentry::capture_message(&message, sentry::Level::Error);

        tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .setup(move |app| {
                app.dialog()
                    .message(&message)
                    .title("bili-shadowreplay 启动失败")
                    .kind(MessageDialogKind::Error)
                    .blocking_show();
                app.handle().exit(1);
                Ok(())
            })
            .build(context)?
            .run(|_, _| {});
        return Ok(());
    }

    let builder = tauri::Builder::default();
    let builder = setup_plugins(builder);
    let builder = setup_event_handlers(builder);
    let builder = setup_invoke_handlers(builder);

    builder
        .setup(|app| {
            tauri::async_runtime::block_on(async {
                let Some(state) = setup_app_state(app).await? else {
                    return Ok(());
                };
                if let Err(e) = tray::create_tray(app.handle()) {
                    log::error!("Failed to create tray: {e}");
                }
                #[cfg(target_os = "macos")]
                remove_legacy_macos_launch_agent();

                // Identify the linked SDK; this does not launch a CLI process.
                match ffmpeg::check_ffmpeg().await {
                    Err(e) => log::error!("Failed to check FFmpeg SDK version: {e}"),
                    Ok(v) => log::info!("Linked FFmpeg SDK version: {v}"),
                }

                app.manage(state.clone());
                tauri::async_runtime::spawn(migrate_legacy_materials(state.clone()));
                state.mcp_server.restore(state.clone()).await;
                Ok(())
            })
        })
        .build(context)?
        .run(|app_handle: &tauri::AppHandle, event| {
            // Dock clicks and LaunchServices reopening an already-running app
            // do not necessarily invoke the single-instance plugin callback.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                tray::show_main_window(app_handle);
            }
            if let tauri::RunEvent::ExitRequested { .. } = event {
                let Some(state) = app_handle.try_state::<State>() else {
                    return;
                };
                tauri::async_runtime::block_on(state.mcp_server.stop());
            }
        });

    Ok(())
}

#[test]
fn both_log_configs_drop_rig_but_keep_app_diagnostics() {
    use log::{Level, Log, Record};

    // Exercise simplelog's actual target filtering without installing a global logger.
    let (terminal, file) = log_configs();
    for config in [terminal, file] {
        let output = tempfile::NamedTempFile::new().unwrap();
        let logger = simplelog::WriteLogger::new(
            simplelog::LevelFilter::Debug,
            config,
            output.reopen().unwrap(),
        );
        for (target, level) in [
            ("rig", Level::Debug),
            ("rig::agent_chat", Level::Info),
            ("rig::completions", Level::Info),
            ("rig_core::agent::runner", Level::Info),
            ("rig_core::providers::openai", Level::Error),
            ("bili_shadowreplay::llm", Level::Info),
        ] {
            logger.log(
                &Record::builder()
                    .target(target)
                    .level(level)
                    .args(format_args!("{target}"))
                    .build(),
            );
        }
        let text = std::fs::read_to_string(output.path()).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("bili_shadowreplay::llm"));
    }
}
