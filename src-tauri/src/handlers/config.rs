use crate::config::{Config, LlmConfig, LlmProvider};
use crate::events::{AppEvent, DataChange};
use crate::state::State;
use tauri::State as TauriState;

#[tauri::command]
pub async fn get_config(state: TauriState<'_, State>) -> Result<Config, ()> {
    Ok(state.config.read().await.clone().redacted())
}

#[tauri::command]
pub async fn get_mcp_server_status(
    state: TauriState<'_, State>,
) -> Result<crate::mcp::McpServerStatus, String> {
    Ok(state.mcp_server.status(&state).await)
}

#[tauri::command]
pub async fn update_mcp_server(
    state: TauriState<'_, State>,
    enabled: bool,
    port: Option<u16>,
) -> Result<crate::mcp::McpServerStatus, String> {
    state
        .mcp_server
        .set_enabled(state.inner().clone(), enabled, port)
        .await
}

#[tauri::command]
pub async fn get_llm_config(state: TauriState<'_, State>) -> Result<LlmConfig, ()> {
    Ok(state.config.read().await.llm.redacted())
}

#[tauri::command]
pub async fn update_llm_config(
    state: TauriState<'_, State>,
    provider: String,
    endpoint: Option<String>,
    api_key: Option<String>,
    model: String,
) -> Result<(), String> {
    state
        .config
        .write()
        .await
        .set_llm_config(provider, endpoint, api_key, model)
}

#[derive(serde::Deserialize)]
struct OpenAiModelList {
    #[serde(default)]
    data: Vec<OpenAiModel>,
}

#[derive(serde::Deserialize)]
struct OpenAiModel {
    id: String,
}

#[derive(serde::Deserialize)]
struct OllamaModelList {
    #[serde(default)]
    models: Vec<OllamaModel>,
}

#[derive(serde::Deserialize)]
struct OllamaModel {
    name: String,
}

// Discovery contacts a caller-selected provider; expose it over desktop IPC only.
#[tauri::command]
pub async fn list_llm_models(
    state: TauriState<'_, State>,
    provider: String,
    endpoint: Option<String>,
    api_key: Option<String>,
) -> Result<Vec<String>, String> {
    let config =
        state
            .config
            .read()
            .await
            .llm
            .with_settings(provider, endpoint, api_key, String::new())?;
    let connection = config.connection()?;
    let endpoint = connection.endpoint;
    let client = reqwest::Client::new();
    let mut models: Vec<String> = match connection.provider {
        LlmProvider::Ollama => {
            let response = client
                .get(format!("{endpoint}/api/tags"))
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .json::<OllamaModelList>()
                .await
                .map_err(|e| e.to_string())?;
            response
                .models
                .into_iter()
                .map(|model| model.name)
                .collect()
        }
        _ => {
            let response = client
                .get(format!("{endpoint}/models"))
                .bearer_auth(connection.api_key)
                .send()
                .await
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .json::<OpenAiModelList>()
                .await
                .map_err(|e| e.to_string())?;
            response.data.into_iter().map(|model| model.id).collect()
        }
    };
    models.sort();
    models.dedup();
    Ok(models)
}

#[cfg(not(test))]
#[tauri::command]
pub async fn get_static_port(state: TauriState<'_, State>) -> Result<u16, ()> {
    Ok(state.static_server.port)
}

#[tauri::command]
pub async fn set_output_path(
    state: TauriState<'_, State>,
    output_path: String,
) -> Result<(), String> {
    let state = state.inner().clone();
    // Once publication starts, request cancellation must not drop staged files
    // after a database commit or leave output configuration half switched.
    tokio::spawn(set_output_path_inner(state, output_path))
        .await
        .map_err(|error| error.to_string())?
}

pub(crate) async fn set_output_path_inner(state: State, output_path: String) -> Result<(), String> {
    let _change = crate::material::output_change().await;
    // Read the old path and release the lock immediately: holding the write
    // lock across the migration would block every config reader for its whole
    // duration.
    let old_output_path = state.config.read().await.output.clone();
    log::info!("Try to set output path: {old_output_path} -> {output_path}");
    if old_output_path == output_path {
        return Ok(());
    }

    let old_output_path_obj = std::path::Path::new(&old_output_path);
    let new_output_path_obj = std::path::Path::new(&output_path);
    // check if new output path is under old output path
    if new_output_path_obj.starts_with(old_output_path_obj) {
        log::error!("New output path is under old output path: {old_output_path} -> {output_path}");
        return Err("New output path cannot be under old output path".to_string());
    }
    // An alias must not turn a retry into deleting the published files.
    tokio::fs::create_dir_all(new_output_path_obj)
        .await
        .map_err(|error| error.to_string())?;
    let new_root = tokio::fs::canonicalize(new_output_path_obj)
        .await
        .map_err(|error| error.to_string())?;
    match tokio::fs::canonicalize(old_output_path_obj).await {
        Ok(old_root) if old_root == new_root => return Ok(()),
        Ok(old_root) if new_root.starts_with(&old_root) || old_root.starts_with(&new_root) => {
            return Err("新旧素材目录不能互相包含".into());
        }
        Ok(_) => (),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.to_string()),
    }

    let sources = crate::handlers::upload::source::prepare_relocation(
        &state.db,
        old_output_path_obj,
        new_output_path_obj,
    )
    .await?;
    let mut pending = crate::handlers::migrate::prepare_output(
        &state.db,
        &sources.covers,
        old_output_path_obj,
        new_output_path_obj,
    )
    .await?;

    let publication = async {
        // Copies are complete before taking the config lock. Publish config
        // and DB paths without exposing a half-switched view to readers.
        let mut config = state.config.write().await;
        let mut next = config.clone();
        next.output = output_path.clone();
        next.try_save()?;
        let previous = match sources.commit(&state.db).await {
            Ok(previous) => previous,
            Err(error) => {
                if let Err(restore) = config.try_save() {
                    // The settings file may now point at the new directory.
                    // Both versions must remain readable.
                    pending.preserve_copies();
                    return Err(format!("{error}; 恢复原目录配置失败: {restore}"));
                }
                return Err(error);
            }
        };
        *config = next;
        Ok::<_, String>(previous)
    }
    .await;
    let published = publication.is_ok();
    let moved = tokio::task::spawn_blocking(move || pending.finish(published))
        .await
        .map_err(|error| error.to_string())?;
    let sources = publication?;
    log::info!("Output migration done: {moved} entries published");
    for (previous, next) in sources {
        if let Err(error) = crate::handlers::upload::source::cleanup_relocated_source(
            &state.db,
            old_output_path_obj,
            &previous,
            &next,
        )
        .await
        {
            log::warn!("清理迁移投稿源文件失败: {error}");
        }
    }
    state
        .events
        .publish(AppEvent::DataChanged(DataChange::Resync));
    Ok(())
}

#[tauri::command]
pub async fn update_notify(
    state: TauriState<'_, State>,
    clip_notify: bool,
    post_notify: bool,
) -> Result<(), String> {
    let mut config = state.config.write().await;
    let mut next = config.clone();
    next.clip_notify = clip_notify;
    next.post_notify = post_notify;
    next.try_save()?;
    *config = next;
    Ok(())
}
