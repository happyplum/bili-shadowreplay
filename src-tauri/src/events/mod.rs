mod model;
pub use model::{AppEvent, DataChange};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
use tokio::sync::broadcast;

const CONTROL_CAPACITY: usize = 1024;
#[derive(Clone)]
pub struct EventBus {
    control: broadcast::Sender<AppEvent>,
    pending_changes: Arc<Mutex<HashSet<DataChange>>>,
}

pub struct EventSubscription {
    control: broadcast::Receiver<AppEvent>,
}
impl EventBus {
    pub fn new() -> Self {
        let (control, _) = broadcast::channel(CONTROL_CAPACITY);
        Self {
            control,
            pending_changes: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn publish(&self, event: AppEvent) {
        // No subscribers must never make a business operation fail.
        let _ = self.control.send(event);
    }

    /// Aggregate frequent statistics/progress mutations across all producers.
    /// A fixed one-second window delivers the latest committed snapshot even
    /// during continuous updates; lifecycle changes still publish immediately.
    pub fn publish_coalesced_change(&self, change: DataChange) {
        if !self.pending_changes.lock().unwrap().insert(change) {
            return;
        }
        let bus = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            bus.pending_changes.lock().unwrap().remove(&change);
            bus.publish(AppEvent::DataChanged(change));
        });
    }

    pub fn subscribe(&self) -> EventSubscription {
        EventSubscription {
            control: self.control.subscribe(),
        }
    }

    #[cfg(not(test))]
    pub fn forward_to_app(&self, app: tauri::AppHandle) {
        use tauri::Emitter;
        let mut events = self.subscribe();
        tokio::spawn(async move {
            while let Ok(event) = events.recv().await {
                let event = event.client_event();
                if let Err(error) = app.emit(&event.name, &event.payload) {
                    log::warn!("Failed to emit application event: {error}");
                }
            }
        });
    }
}
impl EventSubscription {
    pub async fn recv(&mut self) -> Result<AppEvent, broadcast::error::RecvError> {
        match self.control.recv().await {
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                log::warn!("Control subscriber lagged, skipped {skipped} events; resync required");
                Ok(AppEvent::DataChanged(DataChange::Resync))
            }
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscribers_receive_the_same_task_and_state_notifications() {
        let bus = EventBus::new();
        let mut first = bus.subscribe();
        let mut second = bus.subscribe();
        bus.publish(AppEvent::ProgressUpdate {
            id: "task".into(),
            content: "working".into(),
            progress: None,
        });
        bus.publish(AppEvent::DataChanged(DataChange::Videos));
        bus.publish(AppEvent::ProgressFinished {
            id: "task".into(),
            success: true,
            message: "done".into(),
        });
        for expected in [
            "progress-update:task",
            "videos-changed",
            "progress-finished:task",
        ] {
            let a = first.recv().await.unwrap().client_event();
            let b = second.recv().await.unwrap().client_event();
            assert_eq!(a.name, expected);
            assert_eq!(a.name, b.name);
            assert_eq!(a.payload, b.payload);
        }
    }

    #[tokio::test]
    async fn control_overflow_still_requests_snapshot_reconciliation() {
        let bus = EventBus::new();
        let mut control = bus.subscribe();
        for _ in 0..CONTROL_CAPACITY + 1 {
            bus.publish(AppEvent::DataChanged(DataChange::Videos));
        }
        assert!(matches!(
            control.recv().await.unwrap(),
            AppEvent::DataChanged(DataChange::Resync)
        ));
        assert!(matches!(
            control.recv().await.unwrap(),
            AppEvent::DataChanged(DataChange::Videos)
        ));
    }
    #[tokio::test]
    async fn frequent_changes_are_coalesced_without_delaying_completion() {
        let bus = EventBus::new();
        let mut subscription = bus.subscribe();
        for _ in 0..1_000 {
            bus.publish_coalesced_change(DataChange::Projects);
            bus.publish_coalesced_change(DataChange::Tasks);
        }
        assert_eq!(bus.pending_changes.lock().unwrap().len(), 2);
        bus.publish(AppEvent::ProgressFinished {
            id: "task".into(),
            success: true,
            message: "done".into(),
        });
        assert_eq!(
            subscription.recv().await.unwrap().client_event().name,
            "progress-finished:task"
        );
        let first = subscription.recv().await.unwrap().client_event().name;
        let second = subscription.recv().await.unwrap().client_event().name;
        assert_ne!(first, second);
        assert!(["projects-changed", "tasks-changed"].contains(&first.as_str()));
        assert!(["projects-changed", "tasks-changed"].contains(&second.as_str()));
        assert!(subscription.control.try_recv().is_err());
        bus.publish_coalesced_change(DataChange::Projects);
        assert_eq!(
            subscription.recv().await.unwrap().client_event().name,
            "projects-changed"
        );
    }

    #[tokio::test]
    async fn shutdown_closes_control_subscriptions() {
        let bus = EventBus::new();
        let mut subscription = bus.subscribe();
        drop(bus);
        assert!(matches!(
            subscription.recv().await,
            Err(broadcast::error::RecvError::Closed)
        ));
    }
}
