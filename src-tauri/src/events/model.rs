use serde_json::{json, Value};

use crate::progress::progress_reporter::StageProgress;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataChange {
    Videos,
    Projects,
    Uploads,
    Tasks,
    Resync,
}

impl DataChange {
    fn event_name(self) -> &'static str {
        match self {
            Self::Videos => "videos-changed",
            Self::Projects => "projects-changed",
            Self::Uploads => "uploads-changed",
            Self::Tasks => "tasks-changed",
            Self::Resync => "state-resync",
        }
    }
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    ProgressUpdate {
        id: String,
        content: String,
        /// Structured form of `content` for clients that draw a progress bar.
        progress: Option<StageProgress>,
    },
    ProgressFinished {
        id: String,
        success: bool,
        message: String,
    },
    DataChanged(DataChange),
}

pub struct ClientEvent {
    pub name: String,
    pub payload: Value,
}

impl AppEvent {
    pub fn client_event(&self) -> ClientEvent {
        let (name, payload) = match self {
            Self::ProgressUpdate {
                id,
                content,
                progress,
            } => {
                let mut payload = json!({ "id": id, "content": content });
                if let Some(progress) = progress {
                    payload["progress"] = json!(progress);
                }
                (format!("progress-update:{id}"), payload)
            }
            Self::ProgressFinished {
                id,
                success,
                message,
            } => (
                format!("progress-finished:{id}"),
                json!({ "id": id, "success": success, "message": message }),
            ),
            Self::DataChanged(change) => (change.event_name().into(), Value::Null),
        };
        ClientEvent { name, payload }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_names_and_payloads_are_scoped_to_the_task() {
        let update = AppEvent::ProgressUpdate {
            id: "task-1".into(),
            content: "encoding".into(),
            progress: None,
        }
        .client_event();
        assert_eq!(update.name, "progress-update:task-1");
        assert_eq!(
            update.payload,
            json!({"id": "task-1", "content": "encoding"})
        );
        let measured = AppEvent::ProgressUpdate {
            id: "task-1".into(),
            content: "导出视频 40%".into(),
            progress: Some(StageProgress {
                stage: "导出视频".into(),
                processed: 12.0,
                total: Some(30.0),
                speed: None,
            }),
        }
        .client_event();
        assert_eq!(
            measured.payload,
            json!({
                "id": "task-1", "content": "导出视频 40%",
                "progress": {"stage": "导出视频", "processed": 12.0, "total": 30.0},
            })
        );
        let finish = AppEvent::ProgressFinished {
            id: "task-1".into(),
            success: false,
            message: "cancelled".into(),
        }
        .client_event();
        assert_eq!(finish.name, "progress-finished:task-1");
        assert_eq!(
            finish.payload,
            json!({"id": "task-1", "success": false, "message": "cancelled"})
        );
    }
}
