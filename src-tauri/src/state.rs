use std::sync::Arc;
use tokio::sync::RwLock;

use crate::config::Config;
use crate::database::Database;
#[cfg(not(test))]
use crate::static_server::StaticServer;
use crate::task::TaskManager;

use crate::events::EventBus;

#[derive(Clone)]
pub struct State {
    pub mcp_server: Arc<crate::mcp::McpServer>,
    pub db: Arc<Database>,
    pub config: Arc<RwLock<Config>>,
    pub temp_storage: crate::temp_storage::TempStorage,
    pub task_manager: Arc<TaskManager>,
    #[cfg(not(test))]
    pub static_server: Arc<StaticServer>,
    #[cfg(not(test))]
    pub app_handle: tauri::AppHandle,
    pub events: EventBus,
}

#[cfg(test)]
pub(crate) async fn test_state(directory: &std::path::Path) -> State {
    use crate::database::credentials::CredentialCipher;

    let pool = crate::database::memory_pool().await;
    let events = EventBus::new();
    let db = Arc::new(Database::new(
        pool,
        CredentialCipher::new(&[0; 32]).unwrap(),
        events.clone(),
    ));
    let config = Arc::new(RwLock::new(
        Config::load(&directory.join("config.toml"), &directory.join("output")).unwrap(),
    ));
    let task_manager = Arc::new(TaskManager::new());
    State {
        mcp_server: Arc::new(crate::mcp::McpServer::default()),
        temp_storage: crate::temp_storage::TempStorage::new().unwrap(),
        db,
        config,
        task_manager,
        events,
    }
}
