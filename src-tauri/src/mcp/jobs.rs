//! Poll the same queue and task history as the desktop app.

use std::time::Duration;

use serde_json::{json, Value};

use crate::state::State;

/// External MCP clients control their own polling interval.
pub(super) async fn wait_for_task(state: &State, id: &str, seconds: u64) -> Result<Value, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds.min(30));
    loop {
        let result = task(state, id).await?;
        if !matches!(
            result["task"]["status"].as_str(),
            Some("pending" | "processing")
        ) || tokio::time::Instant::now() >= deadline
        {
            return Ok(result);
        }
        tokio::time::sleep_until(
            deadline.min(tokio::time::Instant::now() + Duration::from_millis(500)),
        )
        .await;
    }
}

/// A task as `get_task` reports it, with its metadata parsed.
pub(super) async fn task(state: &State, id: &str) -> Result<Value, String> {
    let task = state
        .db
        .get_task(id)
        .await
        .map_err(|_| format!("Task {id} not found"))?;
    let metadata = serde_json::from_str::<Value>(&task.metadata)
        .unwrap_or_else(|_| Value::String(task.metadata.clone()));
    Ok(json!({
        "task": {
            "id": task.id,
            "task_type": task.task_type,
            "status": task.status,
            "message": task.message,
            "metadata": metadata,
            "created_at": task.created_at,
        }
    }))
}
