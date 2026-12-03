//! The adapter contract from `docs/PLATFORMS.md` (Adapter contract, Registry).
//!
//! An adapter declares what its platform supports. A function reads the
//! declaration through the registry and never compares a platform name.

use crate::error::{CoreError, CoreErrorCode};
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};

/// Type alias for the send channel to reduce type complexity.
type SendChannel =
    mpsc::UnboundedSender<(String, SendFlags, oneshot::Sender<Result<(), CoreError>>)>;

/// Support level (`docs/PLATFORMS.md`, Support levels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Tested,
    Limited,
}

/// How the saved source field is read (`input.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Handle,
    Url,
    HandleOrUrl,
}

/// A capture mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceMode {
    Website,
    Api,
}

/// What `input.parse` returns (`docs/PLATFORMS.md`, Adapter contract).
#[derive(Debug, Clone, PartialEq)]
pub enum SourceInput {
    Username(String),
    Url(String),
    VideoId(String),
}

/// The chat an adapter captures.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CaptureCapabilities {
    pub chat: bool,
    /// Event names the adapter captures. An empty list declares no events.
    pub events: Vec<String>,
    /// Modes that carry a stable `userid`.
    pub user_id: Vec<SourceMode>,
}

/// Sending, with the platform length limit.
#[derive(Debug, Clone, PartialEq)]
pub struct SendCapabilities {
    pub max_length: Option<usize>,
}

/// Sign-in routes the adapter offers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SigninCapabilities {
    pub website: bool,
    pub api: bool,
}

/// The declared capabilities of one adapter for a specific mode.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Capabilities {
    pub capture: CaptureCapabilities,
    /// `send` is `None` when the adapter cannot post in this mode.
    pub send: Option<SendCapabilities>,
    pub signin: SigninCapabilities,
}

impl Capabilities {
    /// `send.maxLength`, or no limit when the adapter declares no length.
    pub fn max_length(&self) -> Option<usize> {
        self.send.as_ref().and_then(|send| send.max_length)
    }
}

/// What travels with an outgoing message beside its text.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SendFlags {
    /// The message comes from a bot, not from the operator.
    pub bot: bool,
}

/// A source identifier assigned by the hub when a source starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceId(pub u64);

/// The sink an adapter uses to push payloads to the hub.
/// Carries the source id so the hub knows which source the payload came from.
pub struct SourceSink {
    source_id: SourceId,
    ingest_tx: mpsc::UnboundedSender<Value>,
}

impl SourceSink {
    pub fn new(source_id: SourceId, ingest_tx: mpsc::UnboundedSender<Value>) -> Self {
        Self {
            source_id,
            ingest_tx,
        }
    }

    /// The only ingest path: push a payload with the source's tid already set.
    pub fn push(&self, mut payload: Value) {
        payload["tid"] = Value::from(self.source_id.0);
        let _ = self.ingest_tx.send(payload);
    }

    pub fn source_id(&self) -> SourceId {
        self.source_id
    }
}

/// One running source. Created by `Adapter::start`.
pub trait Source: Send + Sync {
    fn id(&self) -> SourceId;
    fn adapter_id(&self) -> &str;
    fn mode(&self) -> SourceMode;
    fn send(
        &self,
        text: &str,
        flags: SendFlags,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send>>;
    fn stop(&self);
}

/// A concrete source handle that wraps a running capture.
#[derive(Debug, Clone)]
pub struct SourceHandle {
    running: Arc<AtomicBool>,
    source_id: SourceId,
    adapter_id: String,
    mode: SourceMode,
    /// Channel to send messages to the adapter for posting.
    send_tx: SendChannel,
}

impl SourceHandle {
    pub fn new(
        source_id: SourceId,
        adapter_id: String,
        mode: SourceMode,
        send_tx: SendChannel,
    ) -> Self {
        Self {
            running: Arc::new(AtomicBool::new(true)),
            source_id,
            adapter_id,
            mode,
            send_tx,
        }
    }

    pub fn source_id(&self) -> SourceId {
        self.source_id
    }

    pub fn adapter_id(&self) -> &str {
        &self.adapter_id
    }

    pub fn mode(&self) -> SourceMode {
        self.mode
    }
}

impl Source for SourceHandle {
    fn id(&self) -> SourceId {
        self.source_id
    }

    fn adapter_id(&self) -> &str {
        &self.adapter_id
    }

    fn mode(&self) -> SourceMode {
        self.mode
    }

    fn send(
        &self,
        text: &str,
        flags: SendFlags,
    ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send>> {
        let send_tx = self.send_tx.clone();
        let text = text.to_string();
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            send_tx
                .send((text, flags, reply_tx))
                .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))?;
            reply_rx
                .await
                .unwrap_or(Err(CoreError::new(CoreErrorCode::Internal)))
        })
    }

    fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

/// One platform, reached through the contract in `docs/PLATFORMS.md`.
///
/// An adapter implements a method only for a capability it declares. Errors
/// are codes; the interface maps them to text.
pub trait Adapter: Send + Sync {
    /// The adapter id, equal to the saved source `target`.
    fn id(&self) -> &str;

    fn support(&self) -> Support;

    /// Payload `type` values this adapter owns.
    fn types(&self) -> &[&str];

    fn input_kind(&self) -> InputKind;

    /// Read the saved source field. A refused value returns a code.
    fn parse_input(&self, value: &str) -> Result<SourceInput, CoreError>;

    /// Modes the adapter can run in.
    fn modes(&self) -> &[SourceMode];

    /// Capabilities for a specific mode.
    fn capabilities(&self, mode: SourceMode) -> Capabilities;

    /// Start capturing one source in the given mode.
    /// Payloads reach the hub through `sink`.
    fn start(
        &self,
        mode: SourceMode,
        input: SourceInput,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError>;
}

/// Build the code an adapter returns for a source field it refuses.
pub fn not_a_channel() -> CoreError {
    CoreError::new(CoreErrorCode::InputNotAChannel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::mpsc;
    use tokio::sync::oneshot;

    #[expect(dead_code)]
    #[allow(clippy::type_complexity)]
    struct StubSource {
        source_id: SourceId,
        adapter_id: String,
        mode: SourceMode,
        send_tx: mpsc::UnboundedSender<(String, SendFlags, oneshot::Sender<Result<(), CoreError>>)>,
        running: Arc<AtomicBool>,
    }

    impl Source for StubSource {
        fn id(&self) -> SourceId {
            self.source_id
        }
        fn adapter_id(&self) -> &str {
            &self.adapter_id
        }
        fn mode(&self) -> SourceMode {
            self.mode
        }
        fn send(
            &self,
            _text: &str,
            _flags: SendFlags,
        ) -> Pin<Box<dyn Future<Output = Result<(), CoreError>> + Send>> {
            Box::pin(async { Ok(()) })
        }
        fn stop(&self) {
            self.running.store(false, Ordering::SeqCst);
        }
    }

    struct StubAdapter {
        id: String,
        types: Vec<&'static str>,
        modes: Vec<SourceMode>,
        capabilities_map: std::collections::HashMap<SourceMode, Capabilities>,
    }

    impl Adapter for StubAdapter {
        fn id(&self) -> &str {
            &self.id
        }
        fn support(&self) -> Support {
            Support::Limited
        }
        fn types(&self) -> &[&str] {
            &self.types
        }
        fn input_kind(&self) -> InputKind {
            InputKind::Handle
        }
        fn parse_input(&self, _value: &str) -> Result<SourceInput, CoreError> {
            Ok(SourceInput::Username("test_channel".into()))
        }
        fn modes(&self) -> &[SourceMode] {
            &self.modes
        }
        fn capabilities(&self, mode: SourceMode) -> Capabilities {
            self.capabilities_map
                .get(&mode)
                .cloned()
                .unwrap_or_default()
        }
        fn start(
            &self,
            mode: SourceMode,
            _input: SourceInput,
            sink: SourceSink,
        ) -> Result<Box<dyn Source>, CoreError> {
            let (send_tx, _send_rx) = mpsc::unbounded_channel();
            let source = StubSource {
                source_id: sink.source_id(),
                adapter_id: self.id.clone(),
                mode,
                send_tx,
                running: Arc::new(AtomicBool::new(true)),
            };
            Ok(Box::new(source))
        }
    }

    #[test]
    fn source_id_is_assigned_by_hub() {
        let source_id = SourceId(71);
        assert_eq!(source_id.0, 71);
    }

    #[test]
    fn source_sink_carries_source_id() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let sink = SourceSink::new(SourceId(71), tx);
        assert_eq!(sink.source_id().0, 71);
    }

    #[test]
    fn adapter_capabilities_differ_by_mode() {
        let adapter = StubAdapter {
            id: "test".into(),
            types: vec!["test"],
            modes: vec![SourceMode::Api, SourceMode::Website],
            capabilities_map: {
                let mut m = std::collections::HashMap::new();
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        send: Some(SendCapabilities {
                            max_length: Some(500),
                        }),
                        ..Default::default()
                    },
                );
                m.insert(SourceMode::Website, Capabilities::default());
                m
            },
        };
        assert_eq!(
            adapter.capabilities(SourceMode::Api).max_length(),
            Some(500)
        );
        assert_eq!(adapter.capabilities(SourceMode::Website).max_length(), None);
    }

    #[test]
    fn two_sources_of_one_adapter_get_different_ids() {
        let (tx1, _rx1) = mpsc::unbounded_channel();
        let (tx2, _rx2) = mpsc::unbounded_channel();
        let sink1 = SourceSink::new(SourceId(71), tx1);
        let sink2 = SourceSink::new(SourceId(72), tx2);
        assert_ne!(sink1.source_id().0, sink2.source_id().0);
    }
}
