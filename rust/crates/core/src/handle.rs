//! `CoreHandle`: the only API between the window, adapters and the core.
//!
//! Commands go in on an unbounded channel. Events come out on a broadcast.
//! Command results are typed; errors are returned or emitted as coded events.
//! Nothing here panics when a receiver goes away.

use crate::adapter::{SourceId, SourceInput, SourceMode};
use crate::error::{CoreError, CoreErrorCode};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot};

/// Status values carry data only. They hold no interface text.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RelayStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    pub clients: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OverlayStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    /// The token is held in settings. It is never placed in an event.
    pub has_token: bool,
}

/// Coded events. Payloads carry data, never sentences.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    RelayStatus {
        status: RelayStatus,
    },
    RelayError {
        code: CoreErrorCode,
        port: u16,
    },
    OverlayStatus {
        status: OverlayStatus,
    },
    OverlayError {
        code: CoreErrorCode,
        port: u16,
    },
    /// A settings value changed. The key is the changed path in dotted form,
    /// emitted at the top level of the written value: a write to
    /// `localWebSocket.port` emits `localWebSocket`.
    ///
    /// Listener rule: a listener for a key matches that key or any of its
    /// parents, so a listener for `localWebSocket.port` reacts to a
    /// `localWebSocket` event. It never matches a child of the emitted key.
    SettingsChanged {
        key: String,
    },
    TestControlReady {
        port: u16,
    },
    Shutdown,
}

/// Commands accepted in T147. New features add variants, not side channels.
#[derive(Debug)]
pub enum CoreCommand {
    RelayStatus {
        reply: oneshot::Sender<Result<RelayStatus, CoreError>>,
    },
    OverlayStatus {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    OverlayStart {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    OverlayRotateToken {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    /// A window frame for the hub: a reply or bot post (`response`) or a
    /// request (`cmd`). A request answers with a value.
    HubFrame {
        frame: Value,
        reply: oneshot::Sender<Result<Option<Value>, CoreError>>,
    },
    SourceStart {
        adapter_id: String,
        mode: SourceMode,
        input: SourceInput,
        reply: oneshot::Sender<Result<SourceId, CoreError>>,
    },
    SourceStop {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    SettingsGet {
        key: String,
        reply: oneshot::Sender<Result<Value, CoreError>>,
    },
    SettingsSet {
        key: String,
        value: Value,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Replace the whole settings file. Test control only: it is not part of
    /// the shipped surface, so the variant, this method and the runtime arm
    /// exist only behind `test-control`.
    #[cfg(feature = "test-control")]
    SettingsReset {
        snapshot: Value,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    Shutdown {
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
}

/// Cloneable handle held by the window and adapters.
#[derive(Clone)]
pub struct CoreHandle {
    commands: mpsc::UnboundedSender<CoreCommand>,
    events: broadcast::Sender<CoreEvent>,
}

impl CoreHandle {
    /// Create the pair used by the runtime and its callers.
    pub fn new(
        events: broadcast::Sender<CoreEvent>,
    ) -> (Self, mpsc::UnboundedReceiver<CoreCommand>) {
        let (commands, receiver) = mpsc::unbounded_channel();
        (Self { commands, events }, receiver)
    }

    /// Subscribe to the event broadcast before issuing commands.
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.events.subscribe()
    }

    /// Emit an event. No receivers is not an error.
    pub fn emit(&self, event: CoreEvent) {
        let _ = self.events.send(event);
    }

    /// Send a command. A closed core returns a typed error.
    pub fn send(&self, command: CoreCommand) -> Result<(), CoreError> {
        let name = command_name(&command);
        self.commands.send(command).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::NotRunning,
                serde_json::json!({ "command": name }),
            )
        })
    }

    async fn request<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, CoreError>>) -> CoreCommand,
    ) -> Result<T, CoreError> {
        let (reply, receiver) = oneshot::channel();
        self.send(make(reply))?;
        receiver
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))?
    }

    pub async fn relay_status(&self) -> Result<RelayStatus, CoreError> {
        self.request(|reply| CoreCommand::RelayStatus { reply })
            .await
    }

    pub async fn overlay_status(&self) -> Result<OverlayStatus, CoreError> {
        self.request(|reply| CoreCommand::OverlayStatus { reply })
            .await
    }

    pub async fn overlay_start(&self) -> Result<OverlayStatus, CoreError> {
        self.request(|reply| CoreCommand::OverlayStart { reply })
            .await
    }

    pub async fn overlay_rotate_token(&self) -> Result<OverlayStatus, CoreError> {
        self.request(|reply| CoreCommand::OverlayRotateToken { reply })
            .await
    }

    pub async fn hub_frame(&self, frame: Value) -> Result<Option<Value>, CoreError> {
        self.request(|reply| CoreCommand::HubFrame { frame, reply })
            .await
    }

    pub async fn source_start(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        input: SourceInput,
    ) -> Result<SourceId, CoreError> {
        let adapter_id = adapter_id.to_string();
        self.request(|reply| CoreCommand::SourceStart {
            adapter_id,
            mode,
            input,
            reply,
        })
        .await
    }

    pub async fn source_stop(&self, id: SourceId) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::SourceStop { id, reply })
            .await
    }

    pub async fn settings_get(&self, key: &str) -> Result<Value, CoreError> {
        let key = key.to_string();
        self.request(|reply| CoreCommand::SettingsGet { key, reply })
            .await
    }

    pub async fn settings_set(&self, key: &str, value: Value) -> Result<(), CoreError> {
        let key = key.to_string();
        self.request(|reply| CoreCommand::SettingsSet { key, value, reply })
            .await
    }

    /// Test control only. See [`CoreCommand::SettingsReset`].
    #[cfg(feature = "test-control")]
    pub async fn settings_reset(&self, snapshot: &Value) -> Result<(), CoreError> {
        let snapshot = snapshot.clone();
        self.request(|reply| CoreCommand::SettingsReset { snapshot, reply })
            .await
    }

    pub async fn shutdown(&self) -> Result<(), CoreError> {
        self.request(|reply| CoreCommand::Shutdown { reply }).await
    }
}

fn command_name(command: &CoreCommand) -> &'static str {
    match command {
        CoreCommand::RelayStatus { .. } => "relay.status",
        CoreCommand::OverlayStatus { .. } => "overlay.status",
        CoreCommand::OverlayStart { .. } => "overlay.start",
        CoreCommand::OverlayRotateToken { .. } => "overlay.rotate_token",
        CoreCommand::HubFrame { .. } => "hub.frame",
        CoreCommand::SourceStart { .. } => "source.start",
        CoreCommand::SourceStop { .. } => "source.stop",
        CoreCommand::SettingsGet { .. } => "settings.get",
        CoreCommand::SettingsSet { .. } => "settings.set",
        #[cfg(feature = "test-control")]
        CoreCommand::SettingsReset { .. } => "settings.reset",
        CoreCommand::Shutdown { .. } => "shutdown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn commands_and_events_are_typed() {
        let (events, _) = broadcast::channel(8);
        let (handle, mut receiver) = CoreHandle::new(events);
        let mut subscription = handle.subscribe();

        let (reply, result) = oneshot::channel();
        handle
            .send(CoreCommand::SettingsSet {
                key: "probe".into(),
                value: Value::Bool(true),
                reply,
            })
            .unwrap();
        let command = receiver.recv().await.unwrap();
        match command {
            CoreCommand::SettingsSet { key, value, reply } => {
                assert_eq!(key, "probe");
                assert_eq!(value, Value::Bool(true));
                reply.send(Ok(())).unwrap();
            }
            _ => panic!("wrong command"),
        }
        assert!(result.await.unwrap().is_ok());

        handle.emit(CoreEvent::SettingsChanged {
            key: "probe".into(),
        });
        assert_eq!(
            subscription.recv().await.unwrap(),
            CoreEvent::SettingsChanged {
                key: "probe".into()
            }
        );
    }

    #[tokio::test]
    async fn closed_core_returns_error_instead_of_panicking() {
        let (events, _) = broadcast::channel(8);
        let (handle, receiver) = CoreHandle::new(events);
        drop(receiver);
        assert_eq!(
            handle.settings_get("x").await.unwrap_err().code,
            CoreErrorCode::NotRunning
        );
    }
}
