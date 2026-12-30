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
mod material;
mod material_assets;
mod mcp;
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

#[cfg(not(test))]
use simplelog::ConfigBuilder;
use tauri_plugin_sql::{Migration, MigrationKind};

#[cfg(all(not(test), not(target_os = "windows")))]
use std::os::unix::fs::MetadataExt;
#[cfg(all(not(test), target_os = "windows"))]
use std::os::windows::fs::MetadataExt;
#[cfg(not(test))]
use {
    chrono::Utc,
    config::Config,
    database::{credentials::CredentialCipher, Database},
    events::EventBus,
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

#[cfg(not(test))]
async fn setup_logging(log_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // mkdir if not exists
    if !log_dir.exists() {
        std::fs::create_dir_all(log_dir)?;
    }

    let file = open_log_file(log_dir).await?;
    let terminal_config = ConfigBuilder::new()
        .set_target_level(simplelog::LevelFilter::Debug)
        .set_location_level(simplelog::LevelFilter::Debug)
        .add_filter_ignore_str("tokio")
        .add_filter_ignore_str("hyper")
        .add_filter_ignore_str("sqlx")
        .add_filter_ignore_str("reqwest")
        .add_filter_ignore_str("h2")
        .build();
    simplelog::CombinedLogger::init(vec![
        simplelog::TermLogger::new(
            simplelog::LevelFilter::Debug,
            terminal_config,
            simplelog::TerminalMode::Mixed,
            simplelog::ColorChoice::Auto,
        ),
        simplelog::WriteLogger::new(
            simplelog::LevelFilter::Info,
            simplelog::Config::default(),
            file,
        ),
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
        .open(app_config_dir.join("shadowreplay.db"))?;

    Ok(())
}

#[cfg(not(test))]
fn app_config_dir(identifier: &str) -> io::Result<PathBuf> {
    platform_dirs::AppDirs::new(Some(identifier), false)
        .map(|dirs| dirs.config_dir)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "系统未提供应用配置目录"))
}

fn get_migrations() -> Vec<Migration> {
    vec![Migration {
        version: 1,
        description: "initialize_editor",
        sql: include_str!("database/schema.sql"),
        kind: MigrationKind::Up,
    }]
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
    let config_path = app_dirs.config_dir.join("Conf.toml");
    let output_path = app_dirs.data_dir.join("output");
    log::info!("Loading config from {config_path:?}");
    let config = match Config::load(&config_path, &output_path) {
        Ok(config) => config,
        Err(e) => {
            log::error!("Failed to load config, exiting: {e}");
            return Err(e.into());
        }
    };
    let config = Arc::new(RwLock::new(config));
    let dbs = app.state::<tauri_plugin_sql::DbInstances>().inner();
    let events = EventBus::new();
    events.forward_to_app(app.handle().clone());
    let binding = dbs.0.read().await;
    let dbpool = binding
        .get("sqlite:shadowreplay.db")
        .ok_or("sqlite:shadowreplay.db is not registered")?;
    let tauri_plugin_sql::DbPool::Sqlite(sqlite_pool) = dbpool;
    let loaded = if cfg!(feature = "e2e") {
        CredentialCipher::new(&rand::random::<[u8; 32]>())
    } else {
        CredentialCipher::load(sqlite_pool).await
    };
    let credentials = match loaded {
        Ok(credentials) => credentials,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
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
fn setup_plugins(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    let updater = tauri_plugin_updater::Builder::new();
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
                .add_migrations("sqlite:shadowreplay.db", get_migrations())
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

// NSIS creates this version-specific marker after replacing the application.
// Removing it claims the notice once, even if the main webview is reloaded.
#[cfg(not(test))]
#[tauri::command]
fn take_update_notice(window: tauri::WebviewWindow) -> bool {
    if !cfg!(windows) || window.label() != "main" {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let marker = concat!(".shadowreplay-updated-", env!("CARGO_PKG_VERSION"));
    std::fs::remove_file(exe.with_file_name(marker)).is_ok()
}

// The Windows updater exits the process directly, bypassing the editor's close
// dialog. Uploads also run outside the media worker queue.
#[cfg(not(test))]
#[tauri::command]
async fn ensure_update_ready(
    app: tauri::AppHandle,
    state: tauri::State<'_, State>,
) -> Result<(), String> {
    if state.db.has_active_tasks().await? {
        return Err("仍有任务在排队或执行，请等任务结束后再更新。".into());
    }
    if app
        .webview_windows()
        .keys()
        .any(|label| label.starts_with("Project:"))
    {
        return Err("请先保存并关闭剪辑器，再继续更新。".into());
    }
    Ok(())
}

#[cfg(not(test))]
fn setup_invoke_handlers(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder.invoke_handler(tauri::generate_handler![
        take_update_notice,
        ensure_update_ready,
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
        crate::handlers::config::get_static_port,
        crate::handlers::config::set_output_path,
        crate::handlers::config::update_notify,
        crate::handlers::video::cancel,
        crate::handlers::video::get_video,
        crate::handlers::video::get_all_videos,
        crate::handlers::video::delete_video,
        crate::handlers::video::get_video_typelist,
        crate::handlers::video::update_video_note,
        crate::handlers::video::import_external_video,
        crate::handlers::video::batch_import_external_videos,
        crate::handlers::video::get_file_size,
        crate::handlers::cover_fonts::get_cover_font_families,
        crate::handlers::project::get_projects,
        crate::handlers::project::get_project,
        crate::handlers::project::get_material_draft,
        crate::handlers::project::save_material_draft,
        crate::handlers::project::create_project,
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
        crate::handlers::upload::draft::preview_upload,
        crate::handlers::upload::draft::save_upload_draft,
        crate::handlers::upload::delete_upload,
        crate::handlers::upload::post_upload,
        crate::handlers::task::get_tasks,
        crate::handlers::task::delete_task,
        crate::handlers::utils::show_in_folder,
        crate::handlers::utils::open_clip,
        crate::handlers::utils::open_material_editor,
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
            "应用无法访问数据目录，因此不能启动。\n\n数据目录：{}\n系统错误：{}\n\n请检查该目录及 shadowreplay.db 的读写权限，然后重新启动应用。",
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
                // Identify the linked SDK; this does not launch a CLI process.
                match ffmpeg::check_ffmpeg().await {
                    Err(e) => log::error!("Failed to check FFmpeg SDK version: {e}"),
                    Ok(v) => log::info!("Linked FFmpeg SDK version: {v}"),
                }

                app.manage(state.clone());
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
