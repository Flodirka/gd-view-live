//! Message hub: ingest, id allocation, type mapping, duplicates, filters,
//! dock publishing, requests, reply and bot routing.
//!
//! A source starts through `Adapter::start` and pushes payloads through its
//! `SourceSink`, the only ingest path. The hub asks the registry for type
//! ownership and capabilities; it never compares a platform name.

use crate::adapter::{
    Capability, Ingest, SendFlags, SourceId, SourceInfo, SourceInput, SourceMode, SourceState,
};
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, SessionStatus};
use crate::htmltag::{get_attrs, parse_attr, scan, TagSink};
use crate::js::{truthy, JS_SPACE};
use crate::registry::Registry;
use crate::relay::RelayHandle;
use crate::runner::{sender_and_text, SourceRunner, SourceStore};
use crate::sanitize::{decode_html_entities, filter_xss, sanitize_relay_styles, sanitize_url};
use crate::settings::{numbered, setting_flag, setting_text, SettingsStore, CORE_KEYS};
use crate::split;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// Maximum age of the duplicate window (10 seconds, matching JS).
const DUPLICATE_WINDOW_MS: u64 = 10_000;

/// Maximum age of the noduplicates window (6 seconds, matching JS).
const NODUPLICATES_WINDOW_MS: u64 = 6_000;

/// Requests (`cmd`) that the hub answers. A window frame with one of these
/// names, or with `response`, goes to the hub instead of other relay clients.
const HUB_COMMANDS: &[&str] = &[
    "fakemsg",
    "getOnOffState",
    "getSettings",
    "saveSetting",
    "setOnOffState",
    "testAlert",
    "resetwaitlist",
    "startentries",
    "stopentries",
    "startgiveaway",
    "closegiveaway",
    "drawgiveaway",
    "getgiveawaystate",
];

/// `SETTINGS_OBJECT_FIELD_PATTERN` (`app/background.js:1659`).
fn is_object_field(kind: &str) -> bool {
    matches!(
        kind,
        "setting"
            | "both"
            | "textsetting"
            | "optionsetting"
            | "optionsetting2"
            | "optionsetting10"
            | "json"
    ) || numbered(kind, "param")
        || numbered(kind, "textparam")
        || numbered(kind, "optionparam")
        || kind
            .strip_prefix("numbersetting")
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_digit()))
}

/// `SETTINGS_OBJECT_TOGGLE_PATTERN` (`app/background.js:1660`).
fn is_object_toggle(kind: &str) -> bool {
    matches!(kind, "setting" | "both") || numbered(kind, "param")
}

/// `<prefix>` followed by one or more digits.
/// GD View Live turns `showdocksentmessages` on in every profile
/// (`desktop/app.js` `ensureHubRelay`), so an unset value reads as on.
fn show_own_replies(settings: &Value) -> bool {
    match settings.get("showdocksentmessages") {
        None | Some(Value::Null) => true,
        Some(_) => setting_flag(settings, "showdocksentmessages"),
    }
}

/// A message that has passed through the hub and is ready for the dock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMessage {
    pub payload: Value,
    pub source_adapter_id: String,
    pub source_tid: Option<u64>,
}

/// What a send did: how many parts the platform accepted out of how many,
/// and the text still unsent (0.2.7 `acceptedChunks`, `totalChunks`,
/// `remainingMessage`). A refused part answers an error whose data carries
/// the same fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendResult {
    pub accepted_parts: usize,
    pub total_parts: usize,
    pub remaining_text: String,
}

/// The pause between two parts of a split text (`twitch.js` 3266).
const PART_PAUSE: std::time::Duration = std::time::Duration::from_millis(350);

/// The hub's handle for the core runtime and tests.
#[derive(Clone)]
pub struct HubHandle {
    #[cfg_attr(not(test), allow(dead_code))]
    ingest_tx: mpsc::UnboundedSender<Ingest>,
    command_tx: mpsc::UnboundedSender<HubCommand>,
    events: broadcast::Sender<HubEvent>,
    #[cfg(feature = "diagnostics")]
    pub(crate) measurements: Option<crate::diagnostics::HubMeasurements>,
}

/// Events the hub emits for observers.
#[derive(Debug, Clone)]
pub enum HubEvent {
    /// A message was published to the dock channel.
    Published { message: HubMessage },
    /// A reply or bot post reached a source.
    ReplyRouted {
        source_id: u64,
        adapter_id: String,
        text: String,
        bot: bool,
    },
    /// A reply or bot post was not sent; the code says why.
    SendRefused { source_id: u64, code: CoreErrorCode },
}

impl HubHandle {
    pub(crate) async fn start_session(
        &self,
        failures: Option<watch::Sender<()>>,
    ) -> Result<SessionStatus, CoreError> {
        self.ask(|reply| HubCommand::StartSession { failures, reply })
            .await
    }

    pub(crate) async fn session_state(&self) -> Result<SessionStatus, CoreError> {
        self.ask(|reply| HubCommand::SessionState { reply }).await
    }

    pub(crate) async fn stop_session(&self) -> Result<SessionStatus, CoreError> {
        self.ask(|reply| HubCommand::StopSession { reply }).await
    }

    pub(crate) async fn stream_snapshot(&self) -> Result<crate::StreamSnapshot, CoreError> {
        self.ask(|reply| HubCommand::StreamSnapshot { reply }).await
    }

    pub(crate) async fn stream_edit(
        &self,
        id: SourceId,
        edit: crate::StreamEdit,
    ) -> Result<(), CoreError> {
        self.ask(|reply| HubCommand::StreamEdit { id, edit, reply })
            .await
    }

    /// Start one source of a registered adapter. The hub assigns its id.
    pub async fn start_source(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        input: SourceInput,
    ) -> Result<SourceId, CoreError> {
        let (reply, answer) = oneshot::channel();
        self.command(HubCommand::StartSource {
            adapter_id: adapter_id.to_string(),
            mode,
            input,
            reply,
        })?;
        answer
            .await
            .unwrap_or_else(|_| Err(CoreError::new(CoreErrorCode::NotRunning)))
    }

    /// Stop a running source. An unknown id is ignored.
    pub async fn stop_source(&self, id: SourceId) -> Result<(), CoreError> {
        self.ask(|reply| HubCommand::StopSource { id, reply }).await
    }

    /// Start a known source again from its preferred engine.
    pub async fn restart_source(&self, id: SourceId) -> Result<(), CoreError> {
        self.ask(|reply| HubCommand::RestartSource { id, reply })
            .await
    }

    /// Restart the running sources of an adapter and mode after its sign-in
    /// changed.
    pub async fn restart_signed_in(
        &self,
        adapter_id: &str,
        mode: SourceMode,
    ) -> Result<(), CoreError> {
        self.ask(|reply| HubCommand::RestartSignedIn {
            adapter_id: adapter_id.to_string(),
            mode,
            reply,
        })
        .await
    }

    /// Save a new source, and start it if enabled during a running session.
    pub async fn add_source(
        &self,
        adapter_id: &str,
        mode: SourceMode,
        input: String,
        enabled: bool,
        send: bool,
        label: String,
    ) -> Result<SourceId, CoreError> {
        let adapter_id = adapter_id.to_string();
        self.ask(|reply| HubCommand::AddSource {
            label,
            adapter_id,
            mode,
            input,
            enabled,
            send,
            reply,
        })
        .await
    }

    /// Change a saved source's mode, channel or flags.
    pub async fn edit_source(
        &self,
        id: SourceId,
        mode: SourceMode,
        input: String,
        enabled: bool,
        send: bool,
        label: Option<String>,
    ) -> Result<(), CoreError> {
        self.ask(|reply| HubCommand::EditSource {
            label,
            id,
            mode,
            input,
            enabled,
            send,
            reply,
        })
        .await
    }

    /// Stop and delete a saved source.
    pub async fn remove_source(&self, id: SourceId) -> Result<(), CoreError> {
        self.ask(|reply| HubCommand::RemoveSource { id, reply })
            .await
    }

    async fn ask<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, CoreError>>) -> HubCommand,
    ) -> Result<T, CoreError> {
        let (reply, answer) = oneshot::channel();
        self.command(make(reply))?;
        answer
            .await
            .unwrap_or_else(|_| Err(CoreError::new(CoreErrorCode::NotRunning)))
    }

    /// Every known source, lowest id first.
    pub async fn sources(&self) -> Result<Vec<SourceInfo>, CoreError> {
        let (reply, answer) = oneshot::channel();
        self.command(HubCommand::ListSources { reply })?;
        answer
            .await
            .unwrap_or_else(|_| Err(CoreError::new(CoreErrorCode::NotRunning)))
    }

    /// The state of one running source. An unknown id answers
    /// `source_missing`.
    pub async fn source_state(&self, id: SourceId) -> Result<SourceState, CoreError> {
        let (reply, answer) = oneshot::channel();
        self.command(HubCommand::SourceState { id, reply })?;
        answer
            .await
            .unwrap_or_else(|_| Err(CoreError::new(CoreErrorCode::NotRunning)))
    }

    /// Post text through one running source: cut to its engine's length
    /// limit, or split into parts when the engine declares a split. The
    /// answer comes when the last part is sent or one is refused; each part
    /// also reports through [`HubEvent::ReplyRouted`] or
    /// [`HubEvent::SendRefused`].
    pub async fn send_text(
        &self,
        id: SourceId,
        text: &str,
        bot: bool,
    ) -> Result<SendResult, CoreError> {
        self.post(
            id,
            text,
            SendFlags {
                bot,
                ..Default::default()
            },
        )
        .await
    }

    pub(crate) async fn post(
        &self,
        id: SourceId,
        text: &str,
        flags: SendFlags,
    ) -> Result<SendResult, CoreError> {
        let (reply, answer) = oneshot::channel();
        self.command(HubCommand::Send {
            id,
            text: text.to_string(),
            flags,
            reply,
        })?;
        answer
            .await
            .unwrap_or_else(|_| Err(CoreError::new(CoreErrorCode::NotRunning)))
    }

    /// Hand the hub a window frame: a reply or bot post (`response`) or a
    /// request (`cmd`, `getSettings`). A request returns its answer.
    pub async fn frame(&self, frame: Value) -> Result<Option<Value>, CoreError> {
        let (reply, answer) = oneshot::channel();
        self.command(HubCommand::Frame { frame, reply })?;
        answer
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))
    }

    /// Subscribe to hub events.
    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    /// Push a raw payload into ingest, as a sink does. Unit tests only.
    #[cfg(test)]
    pub fn inject_capture(&self, payload: Value) -> Result<(), CoreError> {
        let source_id = SourceId(payload.get("tid").and_then(Value::as_u64).unwrap_or(0));
        self.ingest_tx
            .send(Ingest {
                source_id,
                engine: crate::adapter::Engine::Api,
                launch: 0,
                signal: crate::adapter::SourceSignal::Payload(payload),
                #[cfg(feature = "diagnostics")]
                queued_at: std::time::Instant::now(),
            })
            .map_err(|_| CoreError::new(CoreErrorCode::NotRunning))
    }

    fn command(&self, command: HubCommand) -> Result<(), CoreError> {
        self.command_tx.send(command).map_err(|_| {
            CoreError::with_data(CoreErrorCode::NotRunning, json!({ "operation": "hub" }))
        })
    }
}

enum HubCommand {
    StartSession {
        failures: Option<watch::Sender<()>>,
        reply: oneshot::Sender<Result<SessionStatus, CoreError>>,
    },
    SessionState {
        reply: oneshot::Sender<Result<SessionStatus, CoreError>>,
    },
    StopSession {
        reply: oneshot::Sender<Result<SessionStatus, CoreError>>,
    },
    StartSource {
        adapter_id: String,
        mode: SourceMode,
        input: SourceInput,
        reply: oneshot::Sender<Result<SourceId, CoreError>>,
    },
    StopSource {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    RestartSignedIn {
        adapter_id: String,
        mode: SourceMode,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    RestartSource {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    AddSource {
        label: String,
        adapter_id: String,
        mode: SourceMode,
        input: String,
        enabled: bool,
        send: bool,
        reply: oneshot::Sender<Result<SourceId, CoreError>>,
    },
    EditSource {
        label: Option<String>,
        id: SourceId,
        mode: SourceMode,
        input: String,
        enabled: bool,
        send: bool,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    RemoveSource {
        id: SourceId,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    ListSources {
        reply: oneshot::Sender<Result<Vec<SourceInfo>, CoreError>>,
    },
    SourceState {
        id: SourceId,
        reply: oneshot::Sender<Result<SourceState, CoreError>>,
    },
    StreamSnapshot {
        reply: oneshot::Sender<Result<crate::StreamSnapshot, CoreError>>,
    },
    StreamEdit {
        id: SourceId,
        edit: crate::StreamEdit,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    Send {
        id: SourceId,
        text: String,
        flags: SendFlags,
        reply: oneshot::Sender<Result<SendResult, CoreError>>,
    },
    Frame {
        frame: Value,
        reply: oneshot::Sender<Option<Value>>,
    },
}

/// State for the noduplicates window (CheckDuplicateSources equivalent).
/// Key: adapter_id + (userid || chatname) + text
struct NoduplicatesWindow {
    entries: HashMap<String, Instant>,
}

impl NoduplicatesWindow {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    fn check(&mut self, adapter_id: &str, user: &str, text: &str) -> bool {
        let now = Instant::now();
        let key = format!("{}:{}:{}", adapter_id, user, text);

        // Clean old entries
        self.entries
            .retain(|_, ts| now.duration_since(*ts).as_millis() < NODUPLICATES_WINDOW_MS as u128);

        if self.entries.contains_key(&key) {
            return true;
        }

        self.entries.insert(key, now);
        false
    }
}

/// Replies shown in the dock, per source, for the last 10 seconds
/// (`messageStore` entries with `dockText`, `app/background.js:17824-17826`).
/// The copy of a reply that comes back from that source is the reply itself
/// and is hidden once (`isDisplayedDockReply`, `app/background.js:9261-9272`).
struct OwnReplies {
    entries: HashMap<u64, Vec<(String, Instant)>>,
}

impl OwnReplies {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Record a reply that the dock showed and that was sent to `source`.
    /// Entries older than the window are dropped here as well as in `take`,
    /// so a chat that sends nothing back keeps at most 10 seconds of replies.
    fn record(&mut self, source: u64, text: &str) {
        let entries = self.entries.entry(source).or_default();
        entries.retain(|(_, at)| at.elapsed().as_millis() <= DUPLICATE_WINDOW_MS as u128);
        entries.push((normalize_for_tracking(text, true), Instant::now()));
    }

    /// A stopped source keeps no replies.
    fn forget(&mut self, source: u64) {
        self.entries.remove(&source);
    }

    /// True when `text` from `source` is the copy of a recorded reply. The
    /// matched reply is used up, so a viewer who types the same words is shown.
    fn take(&mut self, source: u64, text: &str, textonly: bool) -> bool {
        let Some(entries) = self.entries.get_mut(&source) else {
            return false;
        };
        entries.retain(|(_, at)| at.elapsed().as_millis() <= DUPLICATE_WINDOW_MS as u128);
        let text = normalize_for_tracking(text, textonly);
        let found = !text.is_empty()
            && entries
                .iter()
                .position(|(entry, _)| *entry == text)
                .map(|index| entries.remove(index))
                .is_some();
        if entries.is_empty() {
            self.entries.remove(&source);
        }
        found
    }
}

/// `normalizeMessageForTracking` (`app/background.js:9202-9232`). An HTML
/// message becomes its text, with each `<img>` as its `alt` or `title`.
/// Differences: no NFC step, and only the numeric and the five XML named
/// entities are decoded, not the browser's full table.
fn normalize_for_tracking(text: &str, textonly: bool) -> String {
    const IMAGE_START: char = '\u{E000}';
    const IMAGE_END: char = '\u{E001}';
    const UNKNOWN_IMAGE: char = '\u{E002}';
    let text = if textonly {
        text.to_string()
    } else {
        struct Text(String);
        impl TagSink for Text {
            fn text(&mut self, text: &str) {
                self.0.push_str(&decode_entities(text));
            }
            fn tag(&mut self, name: &str, html: &str, closing: bool) {
                if name != "img" || closing {
                    return;
                }
                let attrs = parse_attr(&get_attrs(html).0);
                // `alt || title || marker`: an empty value falls through.
                let label = ["alt", "title"]
                    .iter()
                    .filter_map(|key| attrs.iter().find(|(name, _)| name == key))
                    .map(|(_, value)| decode_entities(value))
                    .find(|value| !value.is_empty())
                    .map(|value| value.trim_matches(JS_SPACE).to_string())
                    .unwrap_or_else(|| UNKNOWN_IMAGE.to_string());
                self.0.push(IMAGE_START);
                self.0.push_str(&label);
                self.0.push(IMAGE_END);
            }
        }
        let mut sink = Text(String::new());
        scan(text, &mut sink);
        sink.0
    };
    // Drop the variation selectors; drop the white space between an image
    // end marker and `.,!?`; drop the markers; collapse white space; trim.
    let mut out = String::new();
    let mut chars = text
        .chars()
        .filter(|ch| !matches!(ch, '\u{FE0E}' | '\u{FE0F}'))
        .peekable();
    let mut space = false;
    while let Some(ch) = chars.next() {
        if ch == IMAGE_END {
            let mut ahead = chars.clone();
            while ahead.peek().is_some_and(|next| JS_SPACE.contains(next)) {
                ahead.next();
            }
            if ahead
                .peek()
                .is_some_and(|next| matches!(next, '.' | ',' | '!' | '?'))
            {
                chars = ahead;
            }
            continue;
        }
        if ch == IMAGE_START {
            continue;
        }
        if JS_SPACE.contains(&ch) {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(ch);
    }
    out
}

/// Numeric entities and `&amp; &lt; &gt; &quot; &apos;`, as `textContent`
/// reads them.
fn decode_entities(text: &str) -> String {
    let named = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    decode_html_entities(&named).replace("&amp;", "&")
}

/// The message hub runtime.
struct HubRuntime {
    registry: Arc<Registry>,
    settings: Arc<SettingsStore>,
    relay: RelayHandle,
    /// The `streamID` that requests report.
    stream_id: String,
    noduplicates_window: NoduplicatesWindow,
    own_replies: OwnReplies,
    /// Next message id counter (for id allocation)
    next_id: u64,
    events: broadcast::Sender<HubEvent>,
    #[cfg(feature = "diagnostics")]
    measurements: Option<crate::diagnostics::HubMeasurements>,
    /// Settings writes reach window listeners as `SettingsChanged`.
    core_events: broadcast::Sender<CoreEvent>,
    /// Starts, stops and switches every source.
    runner: SourceRunner,
    stream: crate::StreamSnapshot,
}

impl HubRuntime {
    fn update_stream(&mut self, subscribed: bool) {
        self.runner.sync_stream_polls(subscribed);
        let mut snapshot = self.runner.stream_snapshot(self.stream.revision);
        if snapshot != self.stream {
            snapshot.revision += 1;
            self.stream = snapshot.clone();
            let event = CoreEvent::StreamSnapshot { snapshot };
            self.relay.publish_stream(&event);
            let _ = self.core_events.send(event);
        }
    }

    fn stop_source(&mut self, id: SourceId) {
        #[cfg(feature = "diagnostics")]
        let known = self.measurements.is_some() && self.runner.info(id).is_some();
        self.runner.stop(id);
        #[cfg(feature = "diagnostics")]
        if known && self.runner.info(id).is_none() {
            self.record_departure(id);
        }
        self.own_replies.forget(id.0);
    }

    #[cfg(feature = "diagnostics")]
    fn record_departure(&self, id: SourceId) {
        if let Some(measurements) = &self.measurements {
            measurements.update(id.0, |row| row.departed = true);
        }
    }

    /// The on/off state (`isExtensionOn`). A profile with no stored state is on,
    /// as the engine sets on a first run (`app/background.js:1905-1910`).
    fn extension_on(&self) -> bool {
        self.settings.get("state").as_bool().unwrap_or(true)
    }

    /// Process an incoming capture message through all hub steps.
    async fn process_capture(
        &mut self,
        mut payload: Value,
        ingest_source: Option<SourceId>,
    ) -> Option<HubMessage> {
        if crate::stream::reserved_frame(&payload) {
            return None;
        }

        // Step 1: a capture id is kept; a missing one takes the next counter
        // value (`app/background.js:6835-6838`).
        if payload.get("id").is_none() {
            self.next_id += 1;
            payload["id"] = json!(self.next_id);
        }

        let payload_type = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let source_tid = payload.get("tid").and_then(Value::as_u64);
        let type_adapter = self.registry.for_type(&payload_type);
        // Keep the type-first key used by the duplicate filter.
        let dedupe_adapter_id = type_adapter
            .as_ref()
            .map(|adapter| adapter.id().to_string())
            .or_else(|| {
                source_tid
                    .and_then(|tid| self.runner.info(SourceId(tid)))
                    .map(|info| info.adapter_id.clone())
            });

        // Step 3: Duplicate check - noduplicates (CheckDuplicateSources equivalent)
        if self
            .should_filter_noduplicates(&payload, dedupe_adapter_id.as_deref().unwrap_or("unknown"))
        {
            return None;
        }

        // Step 4: Filters from settings
        if self.should_filter_by_settings(&payload) {
            return None;
        }

        // Step 4b: Own-reply copy check (isDisplayedDockReply)
        let settings_snapshot = self.settings.snapshot();
        if show_own_replies(&settings_snapshot) && self.extension_on() {
            let chatmessage = payload
                .get("chatmessage")
                .and_then(Value::as_str)
                .unwrap_or("");
            let textonly = payload
                .get("textonly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // `message.event || message.hasDonation` (`app/background.js:9263`):
            // captures send an amount string and `event: true` as well as names.
            let has_donation = payload.get("hasDonation").is_some_and(truthy);
            let event = payload.get("event").is_some_and(truthy);

            if let Some(tid) = source_tid {
                let other_sender = self
                    .runner
                    .running(SourceId(tid))
                    .and_then(|source| source.posting_account())
                    .is_some_and(|account| account.names_other_sender(&payload));
                if !chatmessage.is_empty()
                    && !event
                    && !has_donation
                    && !other_sender
                    && self.own_replies.take(tid, chatmessage, textonly)
                {
                    return None;
                }
            }
        }

        // Step 5: Sanitize payload for relay (HTML-mode messages only)
        self.sanitize_payload(&mut payload);

        // Step 6: Add hub fields
        // A platform's own host or bot flag stays, as in 0.2.7.
        for field in ["host", "bot"] {
            if payload.get(field).is_none() {
                payload[field] = json!(false);
            }
        }
        payload["containsBadWords"] = json!(false);

        let adapter_id = ingest_source
            .and_then(|id| self.runner.info(id))
            .map(|info| info.adapter_id.as_str())
            .or_else(|| type_adapter.as_ref().map(|adapter| adapter.id()))
            .map(str::to_string);
        Some(self.publish(payload, adapter_id.as_deref(), source_tid))
    }

    /// A platform delete (`"delete" in request`, `app/background.js:6819-6826`):
    /// while the hub is on, a delete that names a type, a user or a message
    /// goes to the dock channel as `{ delete }` (`sendToDestinations` →
    /// `sendDataP2P`).
    fn forward_delete(&mut self, data: Value) {
        let named = ["type", "chatname", "id"]
            .iter()
            .any(|key| data.get(key).is_some_and(truthy));
        if !self.extension_on() || !named {
            return;
        }
        let frame = json!({ "delete": data, "out": 4 });
        let _ = self.relay.publish(frame.to_string());
        let _ = self.core_events.send(CoreEvent::Message {
            source_id: None,
            payload: frame,
        });
    }

    /// Step 7: publish on the dock channel (out:4) and tell observers.
    fn publish(
        &mut self,
        mut payload: Value,
        adapter_id: Option<&str>,
        tid: Option<u64>,
    ) -> HubMessage {
        payload["out"] = json!(4);
        if let Some(adapter_id) = adapter_id {
            payload["adapter"] = json!(adapter_id);
        } else if let Some(fields) = payload.as_object_mut() {
            fields.remove("adapter");
        }
        let message = HubMessage {
            payload,
            source_adapter_id: adapter_id.unwrap_or_default().to_string(),
            source_tid: tid,
        };
        let filters = self.settings.get(crate::stream_filters::KEY);
        if filters.is_null()
            || crate::stream_filters::visible(
                &serde_json::from_value::<Vec<crate::stream_filters::Rule>>(filters)
                    .unwrap_or_default(),
                tid,
                &message.payload,
                true,
            )
        {
            let result = self.relay.publish(message.payload.to_string());
            #[cfg(feature = "diagnostics")]
            if let (Ok(()), Some(source), Some(measurements)) = (&result, tid, &self.measurements) {
                measurements.update(source, |row| row.relay_enqueued += 1);
            }
            let _ = result;
        }
        let _ = self.core_events.send(CoreEvent::Message {
            source_id: tid,
            payload: message.payload.clone(),
        });
        let _ = self.events.send(HubEvent::Published {
            message: message.clone(),
        });
        message
    }

    fn should_filter_noduplicates(&mut self, payload: &Value, source_adapter_id: &str) -> bool {
        let settings = self.settings.snapshot();
        if !setting_flag(&settings, "noduplicates") {
            return false;
        }

        let (user, text) = sender_and_text(payload);
        self.noduplicates_window
            .check(source_adapter_id, user, text)
    }

    fn should_filter_by_settings(&self, payload: &Value) -> bool {
        let settings = self.settings.snapshot();

        // gdvhidebots
        if setting_flag(&settings, "gdvhidebots")
            && payload.get("bot").and_then(Value::as_bool).unwrap_or(false)
        {
            return true;
        }

        // Donations and host messages are never hidden (chat-filters.js line 27)
        if payload.get("hasDonation").is_some_and(truthy) || payload.get("host").is_some_and(truthy)
        {
            return false;
        }

        // Empty text is not hidden (chat-filters.js line 30)
        let text = payload
            .get("chatmessage")
            .and_then(Value::as_str)
            .unwrap_or("");
        if text.is_empty() {
            return false;
        }

        if setting_flag(&settings, "gdvhidecommands") && text.starts_with('!') {
            return true;
        }

        // gdvblockedwords
        let blocked_words = setting_text(&settings, "gdvblockedwords");
        {
            if !blocked_words.is_empty() {
                let text_lower = text.to_lowercase();
                for word in blocked_words.split(',') {
                    let word = word.trim().to_lowercase();
                    if !word.is_empty() && text_lower.contains(&word) {
                        return true;
                    }
                }
            }
        }

        // gdvmutedusers - Unicode lowercase for names (chat-filters.js line 31)
        let muted_users = setting_text(&settings, "gdvmutedusers");
        {
            if !muted_users.is_empty() {
                let chatname = payload
                    .get("chatname")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let chatname_lower = chatname.to_lowercase();
                for user in muted_users.split(',') {
                    let user = user.trim().to_lowercase();
                    if !user.is_empty() && chatname_lower == user {
                        return true;
                    }
                }
            }
        }

        // gdvprofanitylangs (placeholder - not fully implemented in JS either)
        // Other gdv* filter keys from CONTRACT.md would be added here

        false
    }

    fn sanitize_payload(&self, payload: &mut Value) {
        // Sanitize HTML-mode chatmessage only; textonly=true is literal text
        if payload.get("textonly").and_then(Value::as_bool) != Some(true) {
            if let Some(chatmessage) = payload.get("chatmessage").and_then(Value::as_str) {
                payload["chatmessage"] = json!(filter_xss(chatmessage));
            }
        }

        // Sanitize chatname (always)
        if let Some(chatname) = payload.get("chatname").and_then(Value::as_str) {
            payload["chatname"] = json!(filter_xss(chatname));
        }

        // Sanitize URLs in chatimg, contentimg, sourceImg
        for field in ["chatimg", "contentimg", "sourceImg"] {
            if let Some(url) = payload.get(field).and_then(Value::as_str) {
                payload[field] = json!(sanitize_url(url, true));
            }
        }

        sanitize_relay_styles(payload);
    }

    /// A window frame: `response` is a reply or bot post, anything else a request.
    async fn handle_frame(&mut self, frame: &Value) -> Option<Value> {
        if frame.get("response").is_some() {
            self.handle_response(frame);
            None
        } else {
            Some(self.handle_request(frame).await)
        }
    }

    /// `"response" in request` (`app/background.js:16241-16254`).
    fn handle_response(&mut self, frame: &Value) {
        let Some(response) = frame.get("response").and_then(Value::as_str) else {
            return;
        };
        let bot = frame.get("bot").and_then(Value::as_bool) == Some(true);
        let origin = frame
            .get("outgoingOrigin")
            .and_then(Value::as_str)
            .unwrap_or(if bot { "" } else { "host" });
        let settings = self.settings.snapshot();
        let shown = frame.get("dockInput").and_then(Value::as_bool) == Some(true)
            && origin == "host"
            && !bot
            && self.extension_on()
            && show_own_replies(&settings)
            && !response.trim().is_empty();
        let targets = self.reply_targets(frame.get("tid"));
        if shown {
            let adapter_id = targets
                .first()
                .and_then(|id| self.runner.info(SourceId(*id)))
                .map(|info| info.adapter_id.clone())
                .filter(|adapter_id| {
                    targets.iter().all(|id| {
                        self.runner
                            .info(SourceId(*id))
                            .is_some_and(|info| &info.adapter_id == adapter_id)
                    })
                });
            self.next_id += 1;
            let echo = json!({
                "id": self.next_id,
                "type": "socialstream",
                "host": true,
                "chatname": filter_xss(&first_host_name(&settings)),
                "chatmessage": response,
                "textonly": true,
            });
            self.publish(echo, adapter_id.as_deref(), None);
        }
        // `messageOrigin` (`app/background.js:18214`): `outgoingOrigin` wins
        // over `bot`; the bot account sends a `chatbot` message.
        let bot_account = match frame.get("outgoingOrigin").and_then(Value::as_str) {
            Some(origin) if !origin.is_empty() => origin == "chatbot",
            _ => bot || frame.get("botRoleControlled").is_some_and(truthy),
        };
        for id in targets {
            self.send_to_source(
                id,
                response,
                SendFlags {
                    bot: bot_account,
                    ..Default::default()
                },
                shown,
                None,
            );
        }
    }

    /// `tid` as a number or an array names sources; any other value means
    /// every running source, as the engine sends to all tabs.
    fn reply_targets(&self, tid: Option<&Value>) -> Vec<u64> {
        match tid {
            Some(Value::Number(number)) => number.as_u64().into_iter().collect(),
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_u64).collect(),
            _ => self.runner.running_ids().iter().map(|id| id.0).collect(),
        }
    }

    /// Send through one source: cut to its `send.max_length`, or split into
    /// parts when the engine declares `send.split`. The send runs off the hub
    /// task, so a slow platform never holds ingest; `reply` gets the result.
    fn send_to_source(
        &mut self,
        id: u64,
        response: &str,
        flags: SendFlags,
        shown: bool,
        reply: Option<oneshot::Sender<Result<SendResult, CoreError>>>,
    ) {
        // A send to a source the hub neither lists nor measured takes no diagnostic source slot.
        #[cfg(feature = "diagnostics")]
        let send_mode = self.runner.info(SourceId(id)).map(|info| info.mode);
        #[cfg(feature = "diagnostics")]
        let listed =
            send_mode.is_some() || self.measurements.as_ref().is_some_and(|m| m.contains(id));
        #[cfg(feature = "diagnostics")]
        if let (true, Some(measurements)) = (listed, &self.measurements) {
            measurements.update(id, |row| {
                row.attempted_sends += 1;
                if let Some(mode) = send_mode {
                    row.observe_send_mode(mode);
                }
            });
        }
        let refuse = |events: &broadcast::Sender<HubEvent>,
                      reply: Option<oneshot::Sender<Result<SendResult, CoreError>>>,
                      error: CoreError| {
            #[cfg(feature = "diagnostics")]
            if let Some(measurements) = &self.measurements {
                if listed {
                    measurements.update(id, |row| row.failed_sends += 1);
                } else {
                    measurements.refused_unknown();
                }
            }
            let _ = events.send(HubEvent::SendRefused {
                source_id: id,
                code: error.code,
            });
            if let Some(reply) = reply {
                let _ = reply.send(Err(error));
            }
        };
        let (Some(source), Some(info)) = (
            self.runner.running(SourceId(id)),
            self.runner.info(SourceId(id)),
        ) else {
            let error = CoreError::with_data(CoreErrorCode::SourceMissing, json!({ "source": id }));
            return refuse(&self.events, reply, error);
        };
        let adapter_id = info.adapter_id.clone();
        let mode = info.mode;
        let engine = info.engine;
        if !engine.is_some_and(|engine| {
            self.registry
                .can_on(&adapter_id, mode, engine, Capability::Send)
        }) {
            let error = CoreError::with_data(
                CoreErrorCode::SendNotDeclared,
                json!({ "adapter": adapter_id, "engine": engine.map(crate::adapter::Engine::as_str) }),
            );
            return refuse(&self.events, reply, error);
        }
        let send = engine
            .and_then(|engine| self.registry.send_on(&adapter_id, mode, engine))
            .unwrap_or_default();
        let parts: Vec<split::Part> = match (send.max_length, &send.split) {
            (Some(max), Some(rule)) => split::plan(response, max, rule),
            (Some(max), None) => vec![split::Part {
                text: limit_string_utf16(response, max),
                remaining_text: String::new(),
            }],
            (None, _) => vec![split::Part {
                text: response.to_string(),
                remaining_text: String::new(),
            }],
        };
        if shown {
            for part in &parts {
                self.own_replies.record(id, &part.text);
            }
        }
        let events = self.events.clone();
        #[cfg(feature = "diagnostics")]
        let measurements = self.measurements.clone();
        let unsent = response.to_string();
        tokio::spawn(async move {
            let total_parts = parts.len();
            #[cfg(feature = "diagnostics")]
            if let Some(measurements) = &measurements {
                measurements.update(id, |row| row.planned_parts += total_parts as u64);
            }
            let mut remaining_text = unsent;
            for (index, part) in parts.into_iter().enumerate() {
                if index > 0 {
                    tokio::time::sleep(PART_PAUSE).await;
                }
                #[cfg(feature = "diagnostics")]
                if let Some(measurements) = &measurements {
                    measurements.update(id, |row| row.attempted_parts += 1);
                }
                if let Err(error) = source.send(&part.text, flags.clone()).await {
                    #[cfg(feature = "diagnostics")]
                    if let Some(measurements) = &measurements {
                        measurements.update(id, |row| {
                            row.failed_sends += 1;
                            row.failed_parts += 1;
                        });
                    }
                    let _ = events.send(HubEvent::SendRefused {
                        source_id: id,
                        code: error.code,
                    });
                    if let Some(reply) = reply {
                        let mut data = error.data.clone();
                        if !data.is_object() {
                            data = json!({});
                        }
                        data["accepted_parts"] = json!(index);
                        data["total_parts"] = json!(total_parts);
                        data["remaining_text"] = json!(remaining_text);
                        let _ = reply.send(Err(CoreError::with_data(error.code, data)));
                    }
                    return;
                }
                #[cfg(feature = "diagnostics")]
                if let Some(measurements) = &measurements {
                    measurements.update(id, |row| row.accepted_parts += 1);
                }
                remaining_text = part.remaining_text;
                let _ = events.send(HubEvent::ReplyRouted {
                    source_id: id,
                    adapter_id: adapter_id.clone(),
                    text: part.text,
                    bot: flags.bot,
                });
            }
            #[cfg(feature = "diagnostics")]
            if let Some(measurements) = &measurements {
                measurements.update(id, |row| row.completed_sends += 1);
            }
            if let Some(reply) = reply {
                let _ = reply.send(Ok(SendResult {
                    accepted_parts: total_parts,
                    total_parts,
                    remaining_text,
                }));
            }
        });
    }

    /// The answer the engine gives to the window's requests
    /// (`app/background.js` `handleRuntimeMessage`).
    async fn handle_request(&mut self, frame: &Value) -> Value {
        let cmd = frame.get("cmd").and_then(Value::as_str).unwrap_or("");
        match cmd {
            "getOnOffState" | "getSettings" => self.state_answer(),
            "" if frame.get("getSettings").is_some() => self.state_answer(),
            "setOnOffState" => {
                if let Some(value) = frame.pointer("/data/value").and_then(Value::as_bool) {
                    match self.settings.set("state", json!(value)) {
                        Ok(()) => self.settings_changed("state"),
                        Err(error) => log::error!("code={}", error.code.as_str()),
                    }
                }
                self.state_answer()
            }
            "saveSetting" => {
                if let Err(error) = save_setting(&self.settings, frame) {
                    log::error!("code={}", error.code.as_str());
                    return json!({ "state": self.extension_on(), "saved": false });
                }
                if let Some(key) = frame.get("setting").and_then(Value::as_str) {
                    self.settings_changed(key);
                }
                json!({ "state": self.extension_on(), "saved": true })
            }
            "fakemsg" => {
                let payload = match frame.get("value") {
                    Some(value) if value.is_object() => value.clone(),
                    _ => json!({
                        "chatname": "Test viewer",
                        "chatmessage": "This is a fake message",
                        "textonly": true
                    }),
                };
                self.process_capture(payload, None).await;
                json!({ "state": self.extension_on() })
            }
            "testAlert" => {
                // `sendToDestinations(request.payload)`: straight to the dock.
                if let Some(payload) = frame
                    .get("payload")
                    .filter(|value| value.is_object() && !crate::stream::reserved_frame(value))
                {
                    let mut payload = payload.clone();
                    if payload.get("id").is_none() {
                        self.next_id += 1;
                        payload["id"] = json!(self.next_id);
                    }
                    self.publish(payload, None, None);
                }
                json!({ "state": self.extension_on() })
            }
            "resetwaitlist" | "startentries" | "stopentries" => {
                json!({ "state": self.extension_on() })
            }
            // Giveaways belong to T154; the answer says so with a code.
            "startgiveaway" | "closegiveaway" | "drawgiveaway" | "getgiveawaystate" => {
                json!({ "state": false, "code": CoreErrorCode::NotImplemented.as_str() })
            }
            _ => json!({ "state": false, "code": CoreErrorCode::AdapterMissing.as_str() }),
        }
    }

    fn settings_changed(&self, key: &str) {
        let _ = self.core_events.send(CoreEvent::SettingsChanged {
            key: key.to_string(),
        });
    }

    /// `{ state, streamID, settings }`, as `getOnOffState` and `getSettings` answer.
    fn state_answer(&self) -> Value {
        json!({
            "state": self.extension_on(),
            "streamID": self.stream_id,
            "settings": self.settings.hub_snapshot(),
        })
    }
}

/// `saveSetting` (`app/background.js:6297-6345`) without the side effects of
/// functions that the Rust core does not have yet.
fn save_setting(store: &SettingsStore, frame: &Value) -> Result<(), CoreError> {
    let Some(key) = frame.get("setting").and_then(Value::as_str) else {
        return Ok(());
    };
    if key.is_empty() || key.contains('.') || CORE_KEYS.contains(&key) {
        return Err(CoreError::with_data(
            CoreErrorCode::InvalidSetting,
            json!({ "setting": key }),
        ));
    }
    let value = frame.get("value").cloned().unwrap_or(Value::Null);
    let kind = frame
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| !kind.is_empty());
    let empty = value.is_null() || value == json!("");
    let existing = store.get(key);
    let Some(kind) = kind else {
        return store.set(key, value);
    };
    let delete = empty || (is_object_toggle(kind) && value == json!(false));
    let parsed = |value: &Value| -> Value {
        value
            .as_str()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or(Value::Null)
    };
    if let Value::Object(mut entry) = existing {
        if delete {
            if !is_object_field(kind) {
                return store.remove(key);
            }
            entry.remove(kind);
            if kind == "json" || !entry.contains_key("json") {
                entry.remove("object");
            }
            if entry.keys().all(|name| name == "object") {
                return store.remove(key);
            }
        } else {
            if kind == "json" {
                entry.insert("object".into(), parsed(&value));
            }
            entry.insert(kind.to_string(), value);
        }
        return store.set(key, Value::Object(entry));
    }
    if delete {
        return store.remove(key);
    }
    let mut entry = serde_json::Map::new();
    if kind == "json" {
        entry.insert("object".into(), parsed(&value));
    }
    entry.insert(kind.to_string(), value);
    store.set(key, Value::Object(entry))
}

/// The first host name from `hostnamesext`, as the engine echoes it.
fn first_host_name(settings: &Value) -> String {
    let hostnames = setting_text(settings, "hostnamesext");
    hostnames
        .split(',')
        .next()
        .map(|s| s.split(':').next().unwrap_or("").trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("Host")
        .to_string()
}

/// Port of JS limitString (background.js:18555) - UTF-16 with surrogate pair handling
fn limit_string_utf16(string: &str, max_length: usize) -> String {
    let mut count = 0;
    let mut result = String::new();

    for ch in string.chars() {
        let char_len = ch.len_utf16();
        if count + char_len <= max_length {
            result.push(ch);
            count += char_len;
        } else {
            break;
        }
    }
    result
}

/// What the hub starts with.
pub struct HubConfig {
    pub registry: Arc<Registry>,
    pub settings: Arc<SettingsStore>,
    pub relay: RelayHandle,
    pub core_events: broadcast::Sender<CoreEvent>,
    /// The `streamID` that requests report.
    pub stream_id: String,
    /// The id of the first started source.
    pub first_source_id: u64,
    /// The saved sources of the profile.
    pub sources: SourceStore,
    pub stream_demand: tokio::sync::watch::Sender<usize>,
}

/// Start the hub and return its handle.
pub async fn start_hub(config: HubConfig) -> HubHandle {
    let HubConfig {
        registry,
        settings,
        relay,
        core_events,
        stream_id,
        first_source_id,
        sources,
        stream_demand,
    } = config;
    let (events, _) = broadcast::channel(256);
    let (ingest_tx, mut ingest_rx) = mpsc::unbounded_channel();
    let (command_tx, mut command_rx) = mpsc::unbounded_channel();
    let (relay_frame_tx, mut relay_frame_rx) = mpsc::unbounded_channel::<Value>();

    let handle = HubHandle {
        ingest_tx: ingest_tx.clone(),
        command_tx,
        events: events.clone(),
        #[cfg(feature = "diagnostics")]
        measurements: crate::diagnostics::HubMeasurements::enabled(),
    };

    let runner = SourceRunner::new(
        Arc::clone(&registry),
        ingest_tx,
        core_events.clone(),
        sources,
        first_source_id,
    );
    #[cfg(feature = "diagnostics")]
    let runner = runner.measured(handle.measurements.clone());
    let mut runtime = HubRuntime {
        registry,
        settings,
        relay: relay.clone(),
        stream_id,
        noduplicates_window: NoduplicatesWindow::new(),
        own_replies: OwnReplies::new(),
        next_id: 0,
        events,
        #[cfg(feature = "diagnostics")]
        measurements: handle.measurements.clone(),
        runner,
        core_events,
        stream: crate::StreamSnapshot::default(),
    };
    let mut stream_demand_events = stream_demand.subscribe();
    relay.configure_stream(runtime.stream_id.clone(), stream_demand);

    // Window frames for the hub: replies, bot posts and hub requests.
    let _ = relay.register_hub_handler(Arc::new(tokio::sync::Mutex::new(
        move |frame: &Value| -> bool {
            let for_hub = frame.get("response").is_some()
                || frame
                    .get("cmd")
                    .and_then(Value::as_str)
                    .is_some_and(|cmd| HUB_COMMANDS.contains(&cmd));
            if for_hub {
                let _ = relay_frame_tx.send(frame.clone());
            }
            for_hub
        },
    )));

    tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(ingest) = ingest_rx.recv() => {
                    let source = (ingest.launch != 0).then_some(ingest.source_id);
                    #[cfg(feature = "diagnostics")]
                    let capture = matches!(&ingest.signal, crate::SourceSignal::Payload(_))
                        .then_some((ingest.source_id.0, ingest.queued_at, std::time::Instant::now()));
                    let published = match runtime.runner.signal(ingest) {
                        Some(crate::runner::Delivery::Payload(payload)) => {
                            runtime.process_capture(payload, source).await.is_some()
                        }
                        Some(crate::runner::Delivery::Delete(data)) => { runtime.forward_delete(data); false }
                        Some(crate::runner::Delivery::StreamChanged) => {
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            false
                        }
                        None => false,
                    };
                    #[cfg(feature = "diagnostics")]
                    if let (Some((source, queued_at, dequeued_at)), Some(measurements)) = (capture, &runtime.measurements) {
                        measurements.dequeued(source, queued_at, dequeued_at, published);
                    }
                    #[cfg(not(feature = "diagnostics"))]
                    let _ = published;
                }
                Ok(()) = stream_demand_events.changed() => {
                    runtime.runner.sync_stream_polls(*stream_demand_events.borrow_and_update() > 0);
                }
                Some(frame) = relay_frame_rx.recv() => {
                    let answer = runtime.handle_frame(&frame).await;
                    // A relay request with `get` receives its answer as a callback.
                    if let (Some(result), Some(get)) = (answer, frame.get("get")) {
                        let callback = json!({ "callback": { "get": get, "result": result } });
                        let _ = runtime.relay.publish(callback.to_string());
                    }
                }
                Some(command) = command_rx.recv() => {
                    match command {
                        HubCommand::StartSession { failures, reply } => {
                            let result = runtime.runner.start_session(failures);
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(result);
                        }
                        HubCommand::SessionState { reply } => {
                            let _ = reply.send(Ok(runtime.runner.session_state()));
                        }
                        HubCommand::StopSession { reply } => {
                            for id in runtime.runner.stop_session() {
                                runtime.own_replies.forget(id.0);
                            }
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(Ok(runtime.runner.session_state()));
                        }
                        HubCommand::StartSource { adapter_id, mode, input, reply } => {
                            let result = runtime.runner.start(&adapter_id, mode, input);
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(result);
                        }
                        HubCommand::StopSource { id, reply } => {
                            runtime.stop_source(id);
                            runtime.runner.refresh_session();
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(Ok(()));
                        }
                        HubCommand::RestartSignedIn { adapter_id, mode, reply } => {
                            runtime.runner.restart_signed_in(&adapter_id, mode);
                            runtime.runner.refresh_session();
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(Ok(()));
                        }
                        HubCommand::RestartSource { id, reply } => {
                            let result = runtime.runner.restart(id);
                            runtime.runner.refresh_session();
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(result);
                        }
                        HubCommand::AddSource { adapter_id, mode, input, enabled, send, label, reply } => {
                            let result = runtime.runner.add(&adapter_id, mode, &input, enabled, send, label);
                            runtime.runner.refresh_session();
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(result);
                        }
                        HubCommand::EditSource { id, mode, input, enabled, send, label, reply } => {
                            let result = runtime.runner.edit(id, mode, &input, enabled, send, label);
                            if result.is_ok() && !enabled && runtime.runner.session_running() {
                                runtime.own_replies.forget(id.0);
                            }
                            runtime.runner.refresh_session();
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(result);
                        }
                        HubCommand::RemoveSource { id, reply } => {
                            let result = runtime.runner.remove(id);
                            #[cfg(feature = "diagnostics")]
                            if result.is_ok() {
                                runtime.record_departure(id);
                            }
                            runtime.own_replies.forget(id.0);
                            runtime.runner.refresh_session();
                            runtime.update_stream(*stream_demand_events.borrow() > 0);
                            let _ = reply.send(result);
                        }
                        HubCommand::ListSources { reply } => {
                            let _ = reply.send(Ok(runtime.runner.list()));
                        }
                        HubCommand::SourceState { id, reply } => {
                            let _ = reply.send(runtime.runner.state(id));
                        }
                        HubCommand::StreamSnapshot { reply } => {
                            let _ = reply.send(Ok(runtime.stream.clone()));
                        }
                        HubCommand::StreamEdit { id, edit, reply } => {
                            match runtime.runner.edit_stream(id, edit) {
                                Ok(edit) => { tokio::spawn(async move { let _ = reply.send(edit.await); }); }
                                Err(error) => { let _ = reply.send(Err(error)); }
                            }
                        }
                        HubCommand::Send {
                            id,
                            text,
                            flags,
                            reply,
                        } => {
                            runtime.send_to_source(id.0, &text, flags, false, Some(reply));
                        }
                        HubCommand::Frame { frame, reply } => {
                            let _ = reply.send(runtime.handle_frame(&frame).await);
                        }
                    }
                }
                else => break,
            }
        }
        runtime.runner.stop_all();
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{
        Adapter, Capabilities, Engine, InputKind, SendCapabilities, Source, SourceHandle,
        SourceSink, Support,
    };
    use crate::relay::RelayConfig;
    use crate::settings::temp_profile;
    use std::time::Duration;

    /// Records each send; a source of this adapter starts with a `send.max_length`.
    struct TestAdapter {
        id: String,
        types: Vec<&'static str>,
        modes: Vec<SourceMode>,
        max_length: usize,
        split: Option<crate::adapter::SendSplit>,
        /// A send of this text fails, as a platform refusal.
        refuse: Option<&'static str>,
        sends: Arc<std::sync::Mutex<Vec<(u64, String, bool)>>>,
        account: Option<crate::adapter::PostingAccount>,
    }

    impl Adapter for TestAdapter {
        fn id(&self) -> &str {
            &self.id
        }
        fn support(&self) -> Support {
            Support::Tested
        }
        fn types(&self) -> &[&str] {
            &self.types
        }
        fn input_kind(&self) -> InputKind {
            InputKind::Handle
        }
        fn parse_input(&self, _value: &str) -> Result<SourceInput, CoreError> {
            Ok(SourceInput::Username("test".into()))
        }
        fn modes(&self) -> &[SourceMode] {
            &self.modes
        }
        fn capabilities(&self, _mode: SourceMode) -> Capabilities {
            Capabilities {
                capture: Default::default(),
                send: Some(SendCapabilities {
                    max_length: Some(self.max_length),
                    split: self.split.clone(),
                }),
                signin: Default::default(),
                stream: None,
            }
        }
        fn start(
            &self,
            mode: SourceMode,
            engine: Engine,
            _input: SourceInput,
            sink: SourceSink,
        ) -> Result<Box<dyn Source>, CoreError> {
            let (tx, mut rx) = mpsc::unbounded_channel::<(
                String,
                SendFlags,
                oneshot::Sender<Result<(), CoreError>>,
            )>();
            let id = sink.source_id();
            sink.connected();
            let sends = Arc::clone(&self.sends);
            let refuse = self.refuse;
            tokio::spawn(async move {
                while let Some((text, flags, reply)) = rx.recv().await {
                    let refused = refuse == Some(text.as_str());
                    sends.lock().unwrap().push((id.0, text, flags.bot));
                    let _ = reply.send(if refused {
                        Err(CoreError::new(CoreErrorCode::HttpStatus))
                    } else {
                        Ok(())
                    });
                }
            });
            let handle = SourceHandle::new(id, self.id.clone(), mode, engine, tx);
            handle.set_posting_account(self.account.clone());
            Ok(Box::new(handle))
        }
    }

    fn adapter(id: &str, types: Vec<&'static str>, max_length: usize) -> Arc<TestAdapter> {
        Arc::new(TestAdapter {
            id: id.into(),
            types,
            modes: vec![SourceMode::Website, SourceMode::Api],
            max_length,
            split: None,
            refuse: None,
            sends: Arc::new(std::sync::Mutex::new(Vec::new())),
            account: None,
        })
    }

    /// A hub with one running source (id 71) of an adapter that splits at
    /// `max_length` and keeps `/me `.
    async fn split_hub(
        name: &str,
        max_length: usize,
        refuse: Option<&'static str>,
    ) -> (TestHub, Arc<TestAdapter>) {
        let mut chat = adapter("chat", vec!["chat"], max_length);
        let declared = Arc::get_mut(&mut chat).unwrap();
        declared.split = Some(crate::adapter::SendSplit {
            kept_prefixes: vec!["/me ".into()],
        });
        declared.refuse = refuse;
        let mut registry = Registry::new();
        registry.register(chat.clone());
        let test = test_hub(name, Arc::new(registry), json!({})).await;
        test.hub
            .start_source("chat", SourceMode::Api, SourceInput::Username("x".into()))
            .await
            .unwrap();
        (test, chat)
    }

    fn sent_texts(adapter: &TestAdapter) -> Vec<String> {
        adapter
            .sends
            .lock()
            .unwrap()
            .iter()
            .map(|(_, text, _)| text.clone())
            .collect()
    }

    #[tokio::test]
    async fn a_long_text_goes_out_as_parts_with_a_pause() {
        let (test, chat) = split_hub("hub-split", 10, None).await;
        let started = Instant::now();
        let result = test
            .hub
            .send_text(SourceId(71), "/me aaa bbb ccc", false)
            .await
            .unwrap();
        assert!(started.elapsed() >= PART_PAUSE * 2);
        assert_eq!(
            result,
            SendResult {
                accepted_parts: 3,
                total_parts: 3,
                remaining_text: String::new(),
            }
        );
        assert_eq!(sent_texts(&chat), vec!["/me aaa", "/me bbb", "/me ccc"]);
    }

    #[tokio::test]
    async fn a_refused_second_part_stops_the_send() {
        let (test, chat) = split_hub("hub-split-refused", 10, Some("/me bbb")).await;
        let error = test
            .hub
            .send_text(SourceId(71), "/me aaa bbb ccc", false)
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::HttpStatus);
        assert_eq!(
            error.data,
            json!({ "accepted_parts": 1, "total_parts": 3, "remaining_text": "/me bbb ccc" })
        );
        // The third part is never tried.
        assert_eq!(sent_texts(&chat), vec!["/me aaa", "/me bbb"]);
    }

    #[tokio::test]
    async fn without_a_split_the_text_is_cut_and_sent_once() {
        let chat = adapter("chat", vec!["chat"], 5);
        let mut registry = Registry::new();
        registry.register(chat.clone());
        let test = test_hub("hub-cut", Arc::new(registry), json!({})).await;
        test.hub
            .start_source("chat", SourceMode::Api, SourceInput::Username("x".into()))
            .await
            .unwrap();
        let result = test
            .hub
            .send_text(SourceId(71), "hello world", false)
            .await
            .unwrap();
        assert_eq!((result.accepted_parts, result.total_parts), (1, 1));
        assert_eq!(sent_texts(&chat), vec!["hello"]);
    }

    /// `messageOrigin` (`app/background.js:18214`): `outgoingOrigin` wins
    /// over `bot` and `botRoleControlled`.
    #[tokio::test]
    async fn the_bot_account_follows_the_message_origin() {
        let (test, chat) = split_hub("hub-origin", 500, None).await;
        for frame in [
            json!({ "response": "a", "tid": 71, "bot": true }),
            json!({ "response": "b", "tid": 71, "bot": true, "outgoingOrigin": "relay" }),
            json!({ "response": "c", "tid": 71, "outgoingOrigin": "chatbot" }),
            json!({ "response": "d", "tid": 71, "botRoleControlled": true }),
            json!({ "response": "e", "tid": 71, "outgoingOrigin": "", "bot": true }),
            json!({ "response": "f", "tid": 71 }),
        ] {
            test.hub.frame(frame).await.unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let flags: Vec<(String, bool)> = chat
            .sends
            .lock()
            .unwrap()
            .iter()
            .map(|(_, text, bot)| (text.clone(), *bot))
            .collect();
        assert_eq!(
            flags,
            vec![
                ("a".to_string(), true),
                ("b".to_string(), false),
                ("c".to_string(), true),
                ("d".to_string(), true),
                ("e".to_string(), true),
                ("f".to_string(), false),
            ]
        );
    }

    fn make_test_registry() -> Arc<Registry> {
        let mut registry = Registry::new();
        registry.register(adapter("twitch", vec!["twitch"], 500));
        registry.register(adapter("youtube", vec!["youtube", "youtubeshorts"], 200));
        Arc::new(registry)
    }

    /// A running hub on a fresh profile with `values` stored first.
    struct TestHub {
        hub: HubHandle,
        events: broadcast::Receiver<HubEvent>,
        settings: Arc<SettingsStore>,
        dir: std::path::PathBuf,
        relay: RelayHandle,
    }

    impl Drop for TestHub {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn test_hub(name: &str, registry: Arc<Registry>, values: Value) -> TestHub {
        let dir = temp_profile(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(SettingsStore::open(&dir).unwrap());
        for (key, value) in values.as_object().unwrap() {
            settings.set(key, value.clone()).unwrap();
        }
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: 0,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (core_events, _) = broadcast::channel(8);
        let hub = start_hub(HubConfig {
            registry,
            settings: Arc::clone(&settings),
            relay: relay.clone(),
            core_events,
            stream_id: "test-room".into(),
            first_source_id: 71,
            sources: SourceStore::open(&dir),
            stream_demand: tokio::sync::watch::channel(0).0,
        })
        .await;
        let events = hub.subscribe();
        TestHub {
            hub,
            events,
            settings,
            dir,
            relay,
        }
    }

    /// Published messages so far, after the hub had time to run.
    async fn published(events: &mut broadcast::Receiver<HubEvent>) -> Vec<Value> {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut out = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let HubEvent::Published { message } = event {
                out.push(message.payload);
            }
        }
        out
    }

    async fn count_after(test: &mut TestHub, payloads: &[Value]) -> usize {
        for payload in payloads {
            test.hub.inject_capture(payload.clone()).unwrap();
        }
        published(&mut test.events).await.len()
    }

    #[tokio::test]
    async fn registry_for_type_maps_youtubeshorts_to_youtube() {
        let registry = make_test_registry();
        let adapter = registry.for_type("youtubeshorts");
        assert!(adapter.is_some());
        assert_eq!(adapter.unwrap().id(), "youtube");

        let adapter = registry.for_type("twitch");
        assert!(adapter.is_some());
        assert_eq!(adapter.unwrap().id(), "twitch");

        let adapter = registry.for_type("unknown");
        assert!(adapter.is_none());
    }

    #[tokio::test]
    async fn registry_can_checks_send_capability() {
        let registry = make_test_registry();
        assert!(registry.can("twitch", SourceMode::Api, Capability::Send));
        assert!(registry.can("youtube", SourceMode::Api, Capability::Send));
        assert!(!registry.can("twitch", SourceMode::Api, Capability::CaptureUserId));
        assert!(!registry.can("unknown", SourceMode::Api, Capability::Send));
    }

    fn chat(name: &str, text: &str) -> Value {
        json!({ "type": "twitch", "chatmessage": text, "chatname": name, "textonly": true })
    }

    #[tokio::test]
    async fn hub_allocates_increasing_ids_and_keeps_capture_id() {
        let mut test = test_hub("hub-ids", make_test_registry(), json!({})).await;
        test.hub.inject_capture(chat("user", "first")).unwrap();
        test.hub.inject_capture(chat("user", "second")).unwrap();
        let mut kept = chat("user", "kept");
        kept["id"] = json!(42);
        test.hub.inject_capture(kept).unwrap();
        test.hub.inject_capture(chat("user", "after")).unwrap();
        let ids: Vec<u64> = published(&mut test.events)
            .await
            .iter()
            .map(|payload| payload["id"].as_u64().unwrap())
            .collect();
        assert_eq!(ids, vec![1, 2, 42, 3]);
    }

    #[tokio::test]
    async fn noduplicates_keyed_by_adapter_user_text() {
        let mut test = test_hub(
            "hub-nodup",
            make_test_registry(),
            json!({ "noduplicates": { "setting": true } }),
        )
        .await;
        let count = count_after(
            &mut test,
            &[
                chat("user1", "same text"),
                chat("user1", "same text"),
                chat("user2", "same text"),
            ],
        )
        .await;
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn reply_reaches_the_source_and_its_reflection_is_dropped() {
        let twitch = adapter("twitch", vec!["twitch"], 500);
        let mut registry = Registry::new();
        registry.register(twitch.clone());
        let mut test = test_hub("hub-reflection", Arc::new(registry), json!({})).await;
        let id = test
            .hub
            .start_source(
                "twitch",
                SourceMode::Website,
                SourceInput::Username("x".into()),
            )
            .await
            .unwrap();
        assert_eq!(id, SourceId(71));

        test.hub
            .frame(json!({ "dockInput": true, "response": "my reply", "tid": 71 }))
            .await
            .unwrap();
        let echoes = published(&mut test.events).await;
        assert_eq!(echoes.len(), 1);
        assert_eq!(echoes[0]["host"], json!(true));
        assert_eq!(echoes[0]["chatname"], json!("Host"));
        assert_eq!(echoes[0]["adapter"], json!("twitch"));
        assert_eq!(
            twitch.sends.lock().unwrap().clone(),
            vec![(71, "my reply".to_string(), false)]
        );

        let mut reflection = chat("Host", "my reply");
        reflection["tid"] = json!(71);
        test.hub.inject_capture(reflection).unwrap();
        assert!(published(&mut test.events).await.is_empty());
    }

    #[tokio::test]
    async fn publish_uses_the_resolved_adapter_and_discards_unowned_claims() {
        let mut test = test_hub("hub-adapter-field", make_test_registry(), json!({})).await;
        let mut known = chat("viewer", "known adapter");
        known["adapter"] = json!("claimed");
        let mut unknown = chat("viewer", "unowned adapter");
        unknown["type"] = json!("unregistered");
        unknown["adapter"] = json!("claimed");
        test.hub.inject_capture(known).unwrap();
        test.hub.inject_capture(unknown).unwrap();

        let messages = published(&mut test.events).await;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["adapter"], json!("twitch"));
        assert!(messages[1].get("adapter").is_none());
    }

    #[tokio::test]
    async fn publish_prefers_the_ingest_source_without_changing_the_duplicate_key() {
        let adapter = Arc::new(crate::testkit::TestAdapter::default());
        let mut registry = Registry::new();
        registry.register(make_test_registry().get("twitch").unwrap());
        registry.register(adapter.clone());
        let mut test = test_hub(
            "hub-ingest-adapter",
            Arc::new(registry),
            json!({ "noduplicates": { "setting": true } }),
        )
        .await;
        let id = test
            .hub
            .start_source("test", SourceMode::Api, SourceInput::Username("x".into()))
            .await
            .unwrap();
        let mut conflict = chat("viewer", "duplicate sample");
        conflict["adapter"] = json!("twitch");
        adapter.capture(conflict).unwrap();
        let messages = published(&mut test.events).await;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["type"], json!("twitch"));
        assert_eq!(messages[0]["tid"], json!(id.0));
        assert_eq!(messages[0]["adapter"], json!("test"));

        test.hub
            .inject_capture(chat("viewer", "duplicate sample"))
            .unwrap();
        assert!(published(&mut test.events).await.is_empty());

        let mut fake = chat("viewer", "second sample");
        fake["tid"] = json!(id.0);
        test.hub
            .frame(json!({ "cmd": "fakemsg", "value": fake }))
            .await
            .unwrap();
        let messages = published(&mut test.events).await;
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0]["adapter"], json!("twitch"));
    }

    #[tokio::test]
    async fn hub_commands_do_not_republish_core_only_frames() {
        let mut test = test_hub("hub-reserved-frames", make_test_registry(), json!({})).await;
        let settings = json!({ crate::overlay::SETTINGS_CHANGED: { "widget_id": null } });
        for frame in [
            json!({ "cmd": "testAlert", "payload": settings }),
            json!({ "cmd": "fakemsg", "value": settings }),
        ] {
            test.hub.frame(frame).await.unwrap();
        }
        assert!(published(&mut test.events).await.is_empty());

        // An ordinary alert still goes out.
        test.hub
            .frame(json!({ "cmd": "testAlert", "payload": { "event": "follow" } }))
            .await
            .unwrap();
        assert_eq!(published(&mut test.events).await.len(), 1);
    }

    /// A hub with one running source (id 71) and the replies already sent
    /// from the window; the echoes are drained.
    async fn hub_after_replies(name: &str, replies: &[&str]) -> TestHub {
        hub_with_account(name, None, replies).await
    }

    async fn hub_with_account(
        name: &str,
        account: Option<crate::adapter::PostingAccount>,
        replies: &[&str],
    ) -> TestHub {
        let mut chat = adapter("chat", vec!["chat"], 500);
        Arc::get_mut(&mut chat).unwrap().account = account;
        let mut registry = Registry::new();
        registry.register(chat);
        let mut test = test_hub(name, Arc::new(registry), json!({})).await;
        test.hub
            .start_source(
                "chat",
                SourceMode::Website,
                SourceInput::Username("x".into()),
            )
            .await
            .unwrap();
        for reply in replies {
            test.hub
                .frame(json!({ "dockInput": true, "response": reply, "tid": 71 }))
                .await
                .unwrap();
        }
        published(&mut test.events).await;
        test
    }

    /// Captured messages from source 71 that reach the dock.
    async fn shown(test: &mut TestHub, copies: &[Value]) -> Vec<String> {
        for copy in copies {
            let mut copy = copy.clone();
            copy["tid"] = json!(71);
            test.hub.inject_capture(copy).unwrap();
        }
        published(&mut test.events)
            .await
            .iter()
            .map(|payload| payload["chatmessage"].as_str().unwrap_or("").to_string())
            .collect()
    }

    fn html(name: &str, text: &str) -> Value {
        json!({ "type": "chat", "chatmessage": text, "chatname": name })
    }

    #[tokio::test]
    async fn every_reply_of_the_last_ten_seconds_hides_its_copy() {
        let mut test = hub_after_replies("hub-copy-two", &["a", "b"]).await;
        let copies = [chat("Host", "a"), chat("Host", "b")];
        assert!(shown(&mut test, &copies).await.is_empty());
    }

    #[tokio::test]
    async fn one_reply_hides_one_copy() {
        let mut test = hub_after_replies("hub-copy-once", &["gg"]).await;
        let copies = [chat("Host", "gg"), chat("viewer", "gg")];
        assert_eq!(shown(&mut test, &copies).await, vec!["gg"]);
    }

    #[tokio::test]
    async fn copies_compare_as_the_engine_normalizes_them() {
        let mut test = hub_after_replies("hub-copy-form", &["Hello  there", "hello"]).await;
        let copies = [
            html("Host", "<b>Hello</b> there"),
            html("viewer", "HELLO"),
            html("Host", "hello"),
        ];
        assert_eq!(shown(&mut test, &copies).await, vec!["HELLO"]);
    }

    #[tokio::test]
    async fn an_emote_compares_as_its_alt_text() {
        let mut test = hub_after_replies("hub-copy-emote", &["nice Kappa!"]).await;
        let copies = [html("Host", "nice <img src=\"/e.png\" alt=\"Kappa\"> !")];
        assert!(shown(&mut test, &copies).await.is_empty());
    }

    #[tokio::test]
    async fn a_copy_from_another_sender_is_shown() {
        let account = crate::adapter::PostingAccount::new("100", "@Streamer");
        let mut test =
            hub_with_account("hub-copy-sender", Some(account), &["hi", "hi", "hi"]).await;
        let copies = [
            json!({ "type": "chat", "chatmessage": "hi", "textonly": true, "userid": "200" }),
            json!({ "type": "chat", "chatmessage": "hi", "textonly": true, "username": "viewer" }),
            json!({ "type": "chat", "chatmessage": "hi", "textonly": true, "userid": 100 }),
            json!({ "type": "chat", "chatmessage": "hi", "textonly": true, "username": "streamer" }),
            json!({ "type": "chat", "chatmessage": "hi", "textonly": true }),
        ];
        // Another account is shown; the own account and an unnamed sender each
        // hide one reply.
        assert_eq!(shown(&mut test, &copies).await, vec!["hi", "hi"]);
    }

    #[tokio::test]
    async fn an_empty_alt_compares_as_the_title() {
        let mut test = hub_after_replies("hub-copy-title", &["Kappa"]).await;
        let copies = [html(
            "Host",
            "<img src=\"/e.png\" alt=\"\" title=\"Kappa\">",
        )];
        assert!(shown(&mut test, &copies).await.is_empty());
    }

    #[tokio::test]
    async fn a_donation_or_an_event_is_never_a_copy() {
        let mut test = hub_after_replies("hub-copy-flags", &["thanks!", "thanks!"]).await;
        let copies = [
            json!({ "type": "chat", "chatmessage": "thanks!", "textonly": true, "hasDonation": "$5.00" }),
            json!({ "type": "chat", "chatmessage": "thanks!", "textonly": true, "event": true }),
        ];
        assert_eq!(shown(&mut test, &copies).await, vec!["thanks!", "thanks!"]);
    }

    #[test]
    fn old_replies_are_dropped_when_a_reply_is_recorded() {
        let mut replies = OwnReplies::new();
        let old = Instant::now() - Duration::from_millis(DUPLICATE_WINDOW_MS + 1_000);
        replies
            .entries
            .insert(7, vec![("a".into(), old), ("b".into(), old)]);
        replies.record(7, "c");
        assert_eq!(replies.entries[&7].len(), 1);
        replies.forget(7);
        assert!(replies.entries.is_empty());
    }

    #[tokio::test]
    async fn a_reply_not_shown_in_the_dock_hides_no_copy() {
        let mut test = hub_after_replies("hub-copy-hidden", &[]).await;
        test.settings
            .set("showdocksentmessages", json!({ "setting": false }))
            .unwrap();
        test.hub
            .frame(json!({ "dockInput": true, "response": "quiet", "tid": 71 }))
            .await
            .unwrap();
        test.settings
            .set("showdocksentmessages", json!({ "setting": true }))
            .unwrap();
        assert_eq!(
            shown(&mut test, &[chat("Host", "quiet")]).await,
            vec!["quiet"]
        );
    }

    #[tokio::test]
    async fn reply_targets_number_array_and_all() {
        let twitch = adapter("twitch", vec!["twitch"], 5);
        let mut registry = Registry::new();
        registry.register(twitch.clone());
        let test = test_hub("hub-targets", Arc::new(registry), json!({})).await;
        let mut refused = test.hub.subscribe();
        for _ in 0..2 {
            test.hub
                .start_source("twitch", SourceMode::Api, SourceInput::Username("x".into()))
                .await
                .unwrap();
        }
        for (tid, text) in [
            (json!(72), "one"),
            (json!([71, 99]), "array"),
            (json!("all"), "everyone"),
        ] {
            test.hub
                .frame(json!({ "response": text, "tid": tid, "bot": true }))
                .await
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut sends = twitch.sends.lock().unwrap().clone();
        sends.sort();
        assert_eq!(
            sends,
            vec![
                (71, "array".to_string(), true),
                (71, "every".to_string(), true),
                (72, "every".to_string(), true),
                (72, "one".to_string(), true),
            ]
        );
        let mut missing = false;
        while let Ok(event) = refused.try_recv() {
            if let HubEvent::SendRefused {
                source_id: 99,
                code,
            } = event
            {
                missing = code == CoreErrorCode::SourceMissing;
            }
        }
        assert!(missing);
    }

    #[tokio::test]
    async fn requests_answer_like_the_engine() {
        let test = test_hub("hub-requests", make_test_registry(), json!({})).await;
        let state = test
            .hub
            .frame(json!({ "cmd": "getOnOffState" }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state["state"], json!(true));
        assert_eq!(state["streamID"], json!("test-room"));

        let off = test
            .hub
            .frame(json!({ "cmd": "setOnOffState", "data": { "value": false } }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(off["state"], json!(false));

        let saved = test
            .hub
            .frame(json!({ "cmd": "saveSetting", "type": "setting", "setting": "flag", "value": true }))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved, json!({ "state": false, "saved": true }));
        assert_eq!(test.settings.get("flag"), json!({ "setting": true }));

        test.hub
            .frame(json!({ "cmd": "saveSetting", "type": "setting", "setting": "flag", "value": false }))
            .await
            .unwrap();
        assert_eq!(test.settings.get("flag"), Value::Null);

        let settings = test
            .hub
            .frame(json!({ "getSettings": true }))
            .await
            .unwrap()
            .unwrap();
        assert!(settings["settings"].get("state").is_none());
    }

    #[test]
    fn save_setting_keeps_other_fields_and_parses_json() {
        let dir = temp_profile("hub-save-setting");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SettingsStore::open(&dir).unwrap();
        let save = |kind: &str, value: Value| {
            save_setting(
                &store,
                &json!({ "setting": "key", "type": kind, "value": value }),
            )
            .unwrap()
        };
        save("setting", json!(true));
        save("textparam1", json!("abc"));
        assert_eq!(
            store.get("key"),
            json!({ "setting": true, "textparam1": "abc" })
        );
        save("setting", json!(false));
        assert_eq!(store.get("key"), json!({ "textparam1": "abc" }));
        save("json", json!("{\"a\":1}"));
        assert_eq!(store.get("key")["object"], json!({ "a": 1 }));
        save("json", json!(""));
        assert_eq!(store.get("key"), json!({ "textparam1": "abc" }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_readers_follow_the_engine() {
        let settings = json!({
            "plain": true,
            "object": { "setting": true },
            "off": { "setting": false },
            "text": { "textsetting": " a,b " },
            "param": { "textparam1": "c" }
        });
        assert!(setting_flag(&settings, "plain"));
        assert!(setting_flag(&settings, "object"));
        assert!(!setting_flag(&settings, "off"));
        assert!(!setting_flag(&settings, "missing"));
        assert_eq!(setting_text(&settings, "text"), "a,b");
        assert_eq!(setting_text(&settings, "param"), "c");
        assert!(show_own_replies(&json!({})));
        assert!(!show_own_replies(&json!({ "showdocksentmessages": false })));
    }

    #[tokio::test]
    async fn hide_bots_filter() {
        let mut test = test_hub(
            "hub-hide-bots",
            make_test_registry(),
            json!({ "gdvhidebots": { "setting": true } }),
        )
        .await;
        let mut bot = chat("bot", "bot text");
        bot["bot"] = json!(true);
        assert_eq!(
            count_after(&mut test, &[bot, chat("user", "human")]).await,
            1
        );
    }

    #[tokio::test]
    async fn hide_commands_only_filters_viewer_commands_when_enabled() {
        let mut test = test_hub("hub-commands", make_test_registry(), json!({})).await;
        assert_eq!(count_after(&mut test, &[chat("user", "!play")]).await, 1);
        test.settings.set("gdvhidecommands", json!(true)).unwrap();
        let mut host = chat("host", "!hello");
        host["host"] = json!(true);
        let mut donation = chat("user", "!gift");
        donation["hasDonation"] = json!(true);
        let rows = [
            chat("user", "!play"),
            chat("user", "try !play"),
            host,
            donation,
        ];
        assert_eq!(count_after(&mut test, &rows).await, 3);
    }

    #[tokio::test]
    async fn blocked_words_filter() {
        let mut test = test_hub(
            "hub-blocked-words",
            make_test_registry(),
            json!({ "gdvblockedwords": { "textsetting": "bad,word" } }),
        )
        .await;
        let count = count_after(
            &mut test,
            &[chat("user", "this is bad"), chat("user", "this is good")],
        )
        .await;
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn a_donation_with_an_amount_is_never_filtered() {
        let mut test = test_hub(
            "hub-blocked-donation",
            make_test_registry(),
            json!({ "gdvblockedwords": { "textsetting": "bad" } }),
        )
        .await;
        let mut donation = chat("user", "bad");
        donation["hasDonation"] = json!("$2.00");
        let count = count_after(&mut test, &[donation, chat("user", "bad")]).await;
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn muted_users_filter_unicode_lowercase() {
        let mut test = test_hub(
            "hub-muted-users",
            make_test_registry(),
            json!({ "gdvmutedusers": "BADUSER" }),
        )
        .await;
        let count = count_after(
            &mut test,
            &[chat("baduser", "hello"), chat("gooduser", "hello")],
        )
        .await;
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn stream_filters_keep_messages_from_overlays_but_not_from_stream() {
        use futures_util::StreamExt;
        let mut test = test_hub("hub-stream-filters", make_test_registry(), json!({})).await;
        let port = test.relay.status().await.port;
        let (mut overlay, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/join/test-room/4/3"))
                .await
                .unwrap();
        while test.relay.status().await.clients == 0 {
            tokio::task::yield_now().await;
        }
        let rule = |condition: Value, overlay: bool| json!([{ "condition": condition, "chat": true, "overlay": overlay }]);
        // Each step: the rules, then one message. Lifting a rule never sends
        // a message that it held back.
        let steps = [
            (Value::Null, "no rules"),
            (rule(json!("bots"), false), "held bot"),
            (rule(json!("bots"), true), "allowed bot"),
            (rule(json!({ "source": 71 }), false), "held source"),
            (rule(json!({ "source": 72 }), false), "other source"),
            (json!([]), "last"),
        ];
        let mut in_stream = Vec::new();
        for (rules, text) in &steps {
            test.settings
                .set(crate::stream_filters::KEY, rules.clone())
                .unwrap();
            let mut message = chat("viewer", text);
            message["bot"] = json!(true);
            message["tid"] = json!(71);
            test.hub.inject_capture(message).unwrap();
            for payload in published(&mut test.events).await {
                in_stream.push(payload["chatmessage"].clone());
            }
        }
        assert_eq!(json!(in_stream), json!(steps.each_ref().map(|step| step.1)));

        let mut on_overlay = Vec::new();
        while on_overlay.last() != Some(&json!("last")) {
            let frame = tokio::time::timeout(Duration::from_secs(5), overlay.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let frame: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            on_overlay.push(frame["chatmessage"].clone());
        }
        assert_eq!(
            json!(on_overlay),
            json!(["no rules", "allowed bot", "other source", "last"])
        );
    }

    #[tokio::test]
    async fn donation_and_host_never_hidden() {
        let mut test = test_hub(
            "hub-donation-host",
            make_test_registry(),
            json!({ "gdvhidebots": true, "gdvblockedwords": "bad" }),
        )
        .await;
        let mut donation = chat("user", "this is bad");
        donation["hasDonation"] = json!(true);
        let mut host = chat("user", "this is bad");
        host["host"] = json!(true);
        let count = count_after(&mut test, &[donation, host, chat("user", "this is bad")]).await;
        assert_eq!(count, 2);
    }

    #[tokio::test]
    async fn empty_text_not_hidden() {
        let mut test = test_hub("hub-empty-text", make_test_registry(), json!({})).await;
        assert_eq!(count_after(&mut test, &[chat("user", "")]).await, 1);
    }

    #[tokio::test]
    async fn send_cut_utf16_surrogate_pairs() {
        // Test UTF-16 limit with emoji (surrogate pair)
        let emoji = "😀"; // 2 UTF-16 code units
        let result = limit_string_utf16(&emoji.repeat(10), 5); // 5 UTF-16 units = 2 emoji + 1 truncated
        assert_eq!(result.chars().count(), 2); // 2 full emoji (4 units) + 1 truncated = 2 chars

        // Test with mixed ASCII and emoji
        let mixed = "a😀b😀c";
        let result = limit_string_utf16(mixed, 5); // a(1) + 😀(2) + b(1) = 4, next 😀 would be 6 > 5
        assert_eq!(result, "a😀b");

        // Test exact fit
        let result = limit_string_utf16("abc", 3);
        assert_eq!(result, "abc");
    }

    #[tokio::test]
    async fn limit_string_utf16_matches_js() {
        // Node.js limitString behavior: counts UTF-16 code units, keeps surrogate pairs together
        // "😀" is 2 UTF-16 units (surrogate pair)
        let s = "😀😀😀";
        let result = limit_string_utf16(s, 4); // 2 emoji = 4 units
        assert_eq!(result, "😀😀");
    }
}
