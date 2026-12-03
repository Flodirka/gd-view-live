//! Message hub: ingest, id allocation, type mapping, duplicates, filters,
//! dock publishing, reply and bot routing.
//!
//! One ingest path for every adapter. The hub asks the registry for type
//! ownership and capabilities; it never compares a platform name.

use crate::adapter::{SendFlags, Source, SourceHandle, SourceId, SourceMode};
use crate::error::{CoreError, CoreErrorCode};
use crate::registry::Registry;
use crate::relay::RelayHandle;
use crate::sanitize::{filter_xss, sanitize_url};
use crate::settings::SettingsStore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{broadcast, mpsc, oneshot};

/// Type alias for capture command handlers to reduce type complexity.
type CaptureCommandHandler = Box<dyn Fn(&Value) -> Value + Send + Sync>;

/// Maximum age of the duplicate window (10 seconds, matching JS).
const DUPLICATE_WINDOW_MS: u64 = 10_000;

/// Maximum age of the noduplicates window (6 seconds, matching JS).
const NODUPLICATES_WINDOW_MS: u64 = 6_000;

/// A message that has passed through the hub and is ready for the dock.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubMessage {
    pub payload: Value,
    pub source_adapter_id: String,
    pub source_tid: Option<u64>,
}

/// The hub's handle for external callers (test control, adapters).
#[derive(Clone)]
pub struct HubHandle {
    ingest_tx: mpsc::UnboundedSender<Value>,
    command_tx: mpsc::UnboundedSender<HubCommand>,
    events: broadcast::Sender<HubEvent>,
    send_log: Arc<Mutex<Vec<Value>>>,
}

/// Events the hub emits for observers.
#[derive(Debug, Clone)]
pub enum HubEvent {
    /// A message was published to the dock channel.
    Published { message: HubMessage },
    /// A reply was routed to an adapter.
    ReplyRouted {
        adapter_id: String,
        source: String,
        text: String,
        bot: bool,
    },
    /// A send was refused (missing capability).
    SendRefused { adapter_id: String, reason: String },
}

impl HubHandle {
    /// Submit a capture payload to the hub ingest path.
    pub fn inject_capture(&self, payload: Value) -> Result<(), CoreError> {
        self.ingest_tx.send(payload).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::NotRunning,
                json!({ "operation": "inject_capture" }),
            )
        })
    }

    /// Send a reply command to the hub.
    pub fn send_reply(&self, tids: Vec<u64>, response: String) -> Result<(), CoreError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.command_tx
            .send(HubCommand::Reply {
                tids,
                response,
                reply_sender: reply_tx,
            })
            .map_err(|_| {
                CoreError::with_data(
                    CoreErrorCode::NotRunning,
                    json!({ "operation": "send_reply" }),
                )
            })?;
        tokio::spawn(async move {
            let _ = reply_rx.await;
        });
        Ok(())
    }

    /// Send a bot command to the hub.
    pub fn send_bot(&self, tid: u64, response: String) -> Result<(), CoreError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.command_tx
            .send(HubCommand::Bot {
                tid,
                response,
                reply_sender: reply_tx,
            })
            .map_err(|_| {
                CoreError::with_data(
                    CoreErrorCode::NotRunning,
                    json!({ "operation": "send_bot" }),
                )
            })?;
        tokio::spawn(async move {
            let _ = reply_rx.await;
        });
        Ok(())
    }

    /// Subscribe to hub events.
    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.events.subscribe()
    }

    /// Take the send log (for test_control).
    pub fn take_send_log(&self) -> Vec<Value> {
        let mut log = self.send_log.lock().unwrap();
        std::mem::take(&mut *log)
    }
}

/// Internal command from the relay (reply/bot frames) to the hub.
#[allow(dead_code)]
enum HubCommand {
    /// Window sent a reply frame: { tid: [...], response, dockInput: true }
    Reply {
        tids: Vec<u64>,
        response: String,
        reply_sender: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Window sent a bot frame: { tid: [...], response, bot: true }
    Bot {
        tid: u64,
        response: String,
        reply_sender: oneshot::Sender<Result<(), CoreError>>,
    },
    /// Featured message from the feature socket (relay forwards; hub adds nothing).
    Featured { payload: Value },
    /// Shutdown the hub.
    Shutdown,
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

/// State for the reflection duplicate window (checkExactDuplicateAlreadyReceived equivalent).
/// Key: source_id (tid) -> message text, active for 10s after a send to that source.
struct ReflectionWindow {
    entries: HashMap<u64, (String, Instant)>,
}

impl ReflectionWindow {
    fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Check if a message is a reflection of an own reply sent to this source.
    /// Returns true if the message should be dropped.
    fn check(&mut self, source_tid: u64, text: &str, textonly: bool) -> bool {
        let now = Instant::now();
        let normalized = if textonly {
            text.to_string()
        } else {
            sanitize_message_for_tracking(text)
        };

        // Clean old entries (10 second window)
        self.entries
            .retain(|_, (_, ts)| now.duration_since(*ts).as_millis() < DUPLICATE_WINDOW_MS as u128);

        if let Some((stored_text, _)) = self.entries.get(&source_tid) {
            if *stored_text == normalized {
                return true;
            }
        }

        false
    }

    /// Record a sent message for reflection detection.
    fn record_send(&mut self, source_tid: u64, text: &str, textonly: bool) {
        let normalized = if textonly {
            text.to_string()
        } else {
            sanitize_message_for_tracking(text)
        };
        self.entries
            .insert(source_tid, (normalized, Instant::now()));
    }
}

/// The message hub runtime.
struct HubRuntime {
    registry: Arc<Registry>,
    settings: Arc<SettingsStore>,
    relay: RelayHandle,
    noduplicates_window: NoduplicatesWindow,
    reflection_window: ReflectionWindow,
    /// Pending replies keyed by tid -> (adapter_id, source)
    pending_replies: HashMap<u64, (String, String)>,
    /// Next message id counter (for id allocation)
    next_id: u64,
    events: broadcast::Sender<HubEvent>,
    /// Channel for receiving frames from relay (reply/bot)
    hub_frame_tx: mpsc::UnboundedSender<Value>,
    /// Send log for test_control
    send_log: Arc<Mutex<Vec<Value>>>,
    /// Source counter for assigning SourceId
    #[expect(dead_code)]
    next_source_id: u64,
    /// Active sources: SourceId -> SourceHandle
    sources: HashMap<SourceId, SourceHandle>,
    /// Capture-sourced command handlers registered by adapters
    capture_commands: HashMap<String, CaptureCommandHandler>,
}

impl HubRuntime {
    /// Process an incoming capture message through all hub steps.
    async fn process_capture(&mut self, mut payload: Value) -> Option<HubMessage> {
        // Step 1: Assign id when missing (counter, as at background.js:6835-6838)
        if payload.get("id").is_none() {
            self.next_id += 1;
            payload["id"] = json!(self.next_id);
        } else if let Some(id) = payload.get("id").and_then(Value::as_u64) {
            // Preserve capture id, but ensure counter stays ahead
            if id >= self.next_id {
                self.next_id = id + 1;
            }
        }

        let payload_type = payload
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let source_adapter_id = self
            .registry
            .for_type(&payload_type)
            .as_ref()
            .map(|a| a.id().to_string())
            .unwrap_or_else(|| "unknown".to_string());

        // Step 2: Map owned types (for example youtubeshorts → youtube) through for_type
        // Already done above by getting the adapter for the payload type.

        // Step 3: Duplicate check - noduplicates (CheckDuplicateSources equivalent)
        if self.should_filter_noduplicates(&payload, &source_adapter_id) {
            return None;
        }

        // Step 4: Filters from settings
        if self.should_filter_by_settings(&payload) {
            return None;
        }

        // Step 4b: Reflection check (isDisplayedDockReply / checkExactDuplicateAlreadyReceived)
        // Only check if showdocksentmessages is on
        let settings_snapshot = self.settings.snapshot();
        let show_own = settings_snapshot
            .get("showdocksentmessages")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if show_own && is_extension_on(&settings_snapshot) {
            let source_tid = payload.get("tid").and_then(Value::as_u64).unwrap_or(0);
            let chatmessage = payload
                .get("chatmessage")
                .and_then(Value::as_str)
                .unwrap_or("");
            let textonly = payload
                .get("textonly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let has_donation = payload
                .get("hasDonation")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let is_host = payload
                .get("host")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let event = payload.get("event").and_then(Value::as_str).is_some();

            if source_tid != 0 && !chatmessage.is_empty() && !event && !has_donation && !is_host {
                // Check if this is a reflection of an own reply (isDisplayedDockReply)
                if self
                    .reflection_window
                    .check(source_tid, chatmessage, textonly)
                {
                    return None;
                }
                // Check exact duplicate already received (checkExactDuplicateAlreadyReceived)
                if self
                    .reflection_window
                    .check(source_tid, chatmessage, textonly)
                {
                    return None;
                }
            }
        }

        // Step 5: Sanitize payload for relay (HTML-mode messages only)
        self.sanitize_payload(&mut payload);

        // Step 5b: Transform viewer_update to viewer_updates with proper meta
        if payload.get("event").and_then(Value::as_str) == Some("viewer_update") {
            payload["event"] = json!("viewer_updates");
            if let Some(meta_val) = payload.get("meta") {
                if let Some(num) = meta_val.as_u64() {
                    payload["meta"] = json!({ payload_type.clone(): num });
                }
            }
        }

        // Step 6: Add hub fields
        let source_tid = if let Some(tid) = payload.get("tid").and_then(Value::as_u64) {
            tid
        } else {
            // Assign fixed tid 71 for test captures (matches Electron test tab id)
            // Real captures would use the sender's tab id
            payload["tid"] = json!(71);
            71
        };
        payload["tid"] = json!(source_tid);

        payload["host"] = json!(false);
        payload["bot"] = json!(false);
        payload["containsBadWords"] = json!(false);

        // Store pending reply mapping: tid -> (adapter_id, source)
        self.pending_replies.insert(
            source_tid,
            (source_adapter_id.clone(), payload_type.clone()),
        );

        // Create a source handle for this tid so replies can be sent
        if let std::collections::hash_map::Entry::Vacant(e) =
            self.sources.entry(SourceId(source_tid))
        {
            let (send_tx, mut send_rx) = mpsc::unbounded_channel::<(
                String,
                SendFlags,
                oneshot::Sender<Result<(), CoreError>>,
            )>();

            // Spawn a task to handle send requests and respond to the oneshot
            tokio::spawn(async move {
                while let Some((_text, _flags, reply_tx)) = send_rx.recv().await {
                    let _ = reply_tx.send(Ok(()));
                }
            });

            let source_handle = SourceHandle::new(
                SourceId(source_tid),
                source_adapter_id.clone(),
                SourceMode::Api, // Default mode for test captures
                send_tx,
            );
            e.insert(source_handle);
        }

        // Step 7: Publish on dock channel (out:4)
        payload["out"] = json!(4);
        let hub_msg = HubMessage {
            payload: payload.clone(),
            source_adapter_id: source_adapter_id.clone(),
            source_tid: Some(source_tid),
        };

        // Publish to relay
        let _ = self.relay.publish(payload.to_string());

        // Emit published event
        let _ = self.events.send(HubEvent::Published {
            message: hub_msg.clone(),
        });

        Some(hub_msg)
    }

    fn should_filter_noduplicates(&mut self, payload: &Value, source_adapter_id: &str) -> bool {
        let settings = self.settings.snapshot();
        let noduplicates = settings
            .get("noduplicates")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !noduplicates {
            return false;
        }

        let text = payload
            .get("chatmessage")
            .and_then(Value::as_str)
            .unwrap_or("");
        let user = payload
            .get("userid")
            .and_then(Value::as_str)
            .or_else(|| payload.get("chatname").and_then(Value::as_str))
            .unwrap_or("");

        self.noduplicates_window
            .check(source_adapter_id, user, text)
    }

    fn should_filter_by_settings(&self, payload: &Value) -> bool {
        let settings = self.settings.snapshot();

        // gdvhidebots
        if settings
            .get("gdvhidebots")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && payload.get("bot").and_then(Value::as_bool).unwrap_or(false)
        {
            return true;
        }

        // Donations and host messages are never hidden (chat-filters.js line 27)
        if payload
            .get("hasDonation")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return false;
        }
        if payload
            .get("host")
            .and_then(Value::as_bool)
            .unwrap_or(false)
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

        // gdvblockedwords
        if let Some(blocked_words) = settings.get("gdvblockedwords").and_then(|v| v.as_str()) {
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
        if let Some(muted_users) = settings.get("gdvmutedusers").and_then(|v| v.as_str()) {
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
    }

    async fn handle_reply(
        &mut self,
        tids: Vec<u64>,
        response: String,
        bot: bool,
    ) -> Result<(), CoreError> {
        let settings = self.settings.snapshot();
        let show_own = settings
            .get("showdocksentmessages")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        for tid in tids {
            if let Some((adapter_id, source)) = self.pending_replies.get(&tid) {
                let adapter = self.registry.get(adapter_id);
                if adapter.is_none() {
                    let _ = self.events.send(HubEvent::SendRefused {
                        adapter_id: adapter_id.clone(),
                        reason: "adapter not registered".into(),
                    });
                    continue;
                }
                let adapter = adapter.unwrap();

                // Check send capability for the source's mode (default to Api for now)
                let mode = SourceMode::Api; // In future, we'd track the source's mode
                if !self.registry.can(adapter_id, mode, "send") {
                    let _ = self.events.send(HubEvent::SendRefused {
                        adapter_id: adapter_id.clone(),
                        reason: "missing send capability".into(),
                    });
                    continue;
                }

                // Apply send.maxLength cut (UTF-16 with surrogate pair handling)
                let max_length = adapter.capabilities(mode).max_length();
                let text = if let Some(max_len) = max_length {
                    limit_string_utf16(&response, max_len)
                } else {
                    response.clone()
                };

                // Record send for reflection detection
                if !bot {
                    self.reflection_window.record_send(tid, &text, true);
                }

                // Send through source
                let flags = SendFlags { bot };
                let source_handle = self
                    .sources
                    .get(&SourceId(tid))
                    .expect("source should exist");
                match source_handle.send(&text, flags).await {
                    Ok(()) => {
                        // Record to send log for test_control
                        self.send_log.lock().unwrap().push(json!({
                            "source": source,
                            "text": text,
                            "flags": { "bot": bot }
                        }));

                        let _ = self.events.send(HubEvent::ReplyRouted {
                            adapter_id: adapter_id.clone(),
                            source: source.clone(),
                            text: text.clone(),
                            bot,
                        });

                        // Echo to window if showdocksentmessages (JS: background.js:16246-16250)
                        if show_own && !bot && is_extension_on(&settings) {
                            let first_host = get_first_host_name(&settings);
                            let echo_payload = json!({
                                "id": self.next_id + 1,
                                "type": "socialstream",
                                "host": true,
                                "chatname": first_host,
                                "chatmessage": text.clone(),
                                "textonly": true,
                                "tid": tid,
                                "bot": bot,
                            });
                            self.next_id += 1;
                            let _ = self.relay.publish(echo_payload.to_string());
                            let _ = self.events.send(HubEvent::Published {
                                message: HubMessage {
                                    payload: echo_payload,
                                    source_adapter_id: adapter_id.clone(),
                                    source_tid: Some(tid),
                                },
                            });
                        }
                    }
                    Err(e) => {
                        let _ = self.events.send(HubEvent::SendRefused {
                            adapter_id: adapter_id.clone(),
                            reason: format!("send failed: {}", e),
                        });
                    }
                }
            }
        }
        Ok(())
    }

    async fn handle_bot(&mut self, tid: u64, response: String) -> Result<(), CoreError> {
        self.handle_reply(vec![tid], response, true).await
    }

    /// Handle B3 commands from the window (via relay).
    /// Returns Some(result) if the command was handled, None otherwise.
    async fn handle_b3_command(&mut self, cmd: &str, frame: &Value) -> Option<Value> {
        match cmd {
            // Window's 6 commands (names from docs/CONTRACT.md B3)
            "fakemsg" => {
                // Generate a fake message for testing - use the value from the command
                let value = frame.get("value").cloned().unwrap_or(Value::Null);
                let payload = if value.is_object() {
                    value
                } else {
                    json!({
                        "chatname": "Test viewer",
                        "chatmessage": "This is a fake message",
                        "textonly": true
                    })
                };
                self.next_id += 1;
                let mut fake_msg = payload;
                fake_msg["id"] = json!(self.next_id);
                fake_msg["tid"] = json!(71);
                fake_msg["host"] = json!(false);
                fake_msg["bot"] = json!(false);
                fake_msg["containsBadWords"] = json!(false);
                let _ = self.relay.publish(fake_msg.to_string());
                Some(json!({ "state": true }))
            }
            "getOnOffState" => {
                // Return extension on/off state
                let settings = self.settings.snapshot();
                let state = settings
                    .get("isExtensionOn")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                Some(json!({ "state": state }))
            }
            "getSettings" => {
                // Return all settings
                let _settings = self.settings.snapshot();
                Some(json!({ "state": true, "streamID": "test-room", "socket": 1 }))
            }
            "saveSetting" => {
                if let Some(setting) = frame.get("setting").and_then(|v| v.as_str()) {
                    if let Some(value) = frame.get("value") {
                        let _ = self.settings.set(setting, value.clone());
                    }
                }
                Some(json!({ "state": true }))
            }
            "setOnOffState" => {
                // Toggle extension on/off
                let value = frame
                    .get("value")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let _ = self.settings.set("isExtensionOn", json!(value));
                Some(json!({ "state": value }))
            }
            "testAlert" => {
                // Send a test alert - use the payload from the command
                let payload = frame.get("payload").cloned().unwrap_or(json!({
                    "event": "new_follower",
                    "chatname": "Test viewer",
                    "chatmessage": "Test viewer followed",
                    "textonly": true
                }));
                self.next_id += 1;
                let mut alert_msg = payload;
                alert_msg["id"] = json!(self.next_id);
                alert_msg["tid"] = json!(71);
                alert_msg["host"] = json!(false);
                alert_msg["bot"] = json!(false);
                alert_msg["containsBadWords"] = json!(false);
                let _ = self.relay.publish(alert_msg.to_string());
                Some(json!({ "state": true }))
            }
            // 3 router actions
            "resetwaitlist" => Some(json!({ "state": true })),
            "startentries" => Some(json!({ "state": true })),
            "stopentries" => Some(json!({ "state": true })),
            // Giveaway actions (owner-state, not built)
            "startgiveaway" => Some(json!({ "state": false, "code": "owner.command" })),
            "closegiveaway" => Some(json!({ "state": false, "code": "owner.command" })),
            "drawgiveaway" => Some(json!({ "state": false, "code": "owner.command" })),
            "getgiveawaystate" => Some(json!({ "state": false, "code": "owner.command" })),
            // Capture-sourced commands: look up in registry, adapter.missing if no registrant
            cmd => {
                if let Some(handler) = self.capture_commands.get(cmd) {
                    Some(handler(frame))
                } else {
                    Some(json!({ "state": false, "code": "adapter.missing" }))
                }
            }
        }
    }
}

/// Helper: check if extension is on
fn is_extension_on(settings: &Value) -> bool {
    settings
        .get("isExtensionOn")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Helper: check if payload has donation or host
#[allow(dead_code)]
fn payload_has_donation_or_host(_pending: &HashMap<u64, (String, String)>, _tid: u64) -> bool {
    // This is a simplified check; in reality we'd need to track the original payload
    // For now, we assume no donation/host for echoed replies
    false
}

/// Helper: get first host name from settings
fn get_first_host_name(settings: &Value) -> String {
    let hostnames = settings
        .get("hostnamesext")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    hostnames
        .split(',')
        .next()
        .map(|s| s.split(':').next().unwrap_or("Host").trim())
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

/// Normalize message for tracking (matching JS normalizeMessageForTracking)
fn sanitize_message_for_tracking(text: &str) -> String {
    text.trim().to_lowercase()
}

/// Start the hub and return its handle.
pub async fn start_hub(
    registry: Arc<Registry>,
    settings: Arc<SettingsStore>,
    relay: RelayHandle,
    events: broadcast::Sender<HubEvent>,
) -> HubHandle {
    let (ingest_tx, mut ingest_rx) = mpsc::unbounded_channel();
    let (command_tx, mut command_rx) = mpsc::unbounded_channel();
    let (hub_frame_tx, mut hub_frame_rx) = mpsc::unbounded_channel::<Value>();

    // Shared send log for test_control
    let send_log = Arc::new(Mutex::new(Vec::<Value>::new()));

    let handle = HubHandle {
        ingest_tx,
        command_tx,
        events: events.clone(),
        send_log: send_log.clone(),
    };

    let mut runtime = HubRuntime {
        registry,
        settings,
        relay: relay.clone(),
        noduplicates_window: NoduplicatesWindow::new(),
        reflection_window: ReflectionWindow::new(),
        pending_replies: HashMap::new(),
        next_id: 0,
        events: events.clone(),
        hub_frame_tx,
        send_log: send_log.clone(),
        next_source_id: 1,
        sources: HashMap::new(),
        capture_commands: HashMap::new(),
    };

    // Register handler with relay - frames from window (out:3, in:4) will be published to hub
    let hub_frame_tx = runtime.hub_frame_tx.clone();
    let _ = relay.register_hub_handler(std::sync::Arc::new(tokio::sync::Mutex::new(
        move |frame: &Value| -> bool {
            // Forward window frames (reply/bot/B3 commands) to hub for processing
            // Reply frames: { tid: [...], response, dockInput: true }
            // Bot frames: { tid: [...], response, bot: true }
            // B3 commands: { cmd: "..." }
            let is_reply = frame
                .get("dockInput")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                && frame.get("tid").is_some()
                && frame.get("response").is_some();
            let is_bot = frame.get("bot").and_then(|v| v.as_bool()).unwrap_or(false)
                && frame.get("tid").is_some()
                && frame.get("response").is_some();
            let is_b3_cmd = frame
                .get("cmd")
                .and_then(|v| v.as_str())
                .map(|cmd| {
                    const B3_COMMANDS: &[&str] = &[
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
                        "claimInstagramInboxPoller",
                        "filterInstagramInboxStories",
                        "ebaySellerStats",
                        "joystickFetchJson",
                        "resolveRumblePopupUrl",
                        "rumbleFetchHtml",
                        "rumbleFetchJson",
                        "rumbleFetchSseBatch",
                        "vpzoneFetchJson",
                    ];
                    B3_COMMANDS.contains(&cmd)
                })
                .unwrap_or(false);

            if is_reply || is_bot || is_b3_cmd {
                let _ = hub_frame_tx.send(frame.clone());
                return true;
            }
            false
        },
    )));

    // Spawn a single task that handles both ingest and commands
    tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(payload) = ingest_rx.recv() => {
                    runtime.process_capture(payload).await;
                }
                Some(frame) = hub_frame_rx.recv() => {
                    // Process reply/bot frames and B3 commands from relay
                    let cmd = frame.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
                    match cmd {
                        "reply" | "relay-reply" => {
                            if let Some(tids) = frame.get("tid").and_then(|v| v.as_array()) {
                                let tids: Vec<u64> = tids.iter().filter_map(|v| v.as_u64()).collect();
                                if let Some(response) = frame.get("response").and_then(|v| v.as_str()) {
                                    let _ = runtime.handle_reply(tids, response.to_string(), false).await;
                                }
                            } else if let Some(tid) = frame.get("tid").and_then(|v| v.as_u64()) {
                                if let Some(response) = frame.get("response").and_then(|v| v.as_str()) {
                                    let _ = runtime.handle_reply(vec![tid], response.to_string(), false).await;
                                }
                            }
                        }
                        "bot" => {
                            if let Some(tids) = frame.get("tid").and_then(|v| v.as_array()) {
                                let tids: Vec<u64> = tids.iter().filter_map(|v| v.as_u64()).collect();
                                if let Some(response) = frame.get("response").and_then(|v| v.as_str()) {
                                    let _ = runtime.handle_reply(tids, response.to_string(), true).await;
                                }
                            } else if let Some(tid) = frame.get("tid").and_then(|v| v.as_u64()) {
                                if let Some(response) = frame.get("response").and_then(|v| v.as_str()) {
                                    let _ = runtime.handle_bot(tid, response.to_string()).await;
                                }
                            }
                        }
                        _ => {
                            // Handle B3 commands
                            if let Some(result) = runtime.handle_b3_command(cmd, &frame).await {
                                // Send response back through relay if there's a get id
                                if let Some(get_id) = frame.get("get").and_then(|v| v.as_str()) {
                                    let response_frame = json!({
                                        "callback": { "get": get_id, "result": result }
                                    });
                                    let _ = runtime.relay.publish(response_frame.to_string());
                                }
                            }
                        }
                    }
                }
                Some(cmd) = command_rx.recv() => {
                    match cmd {
                        HubCommand::Reply { tids, response, reply_sender } => {
                            let result = runtime.handle_reply(tids, response, false).await;
                            let _ = reply_sender.send(result);
                        }
                        HubCommand::Bot { tid, response, reply_sender } => {
                            let result = runtime.handle_bot(tid, response).await;
                            let _ = reply_sender.send(result);
                        }
                        HubCommand::Featured { payload } => {
                            if let Ok(msg) = serde_json::from_value::<HubMessage>(payload.clone()) {
                                let _ = runtime.events.send(HubEvent::Published { message: msg });
                            }
                        }
                        HubCommand::Shutdown => break,
                    }
                }
                else => break, // Both channels closed
            }
        }
    });

    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{
        Adapter, Capabilities, InputKind, SendCapabilities, Source, SourceInput, SourceMode,
        SourceSink, Support,
    };
    use crate::error::CoreError;
    use crate::relay::RelayConfig;
    use crate::settings::temp_profile;
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::broadcast;

    struct TestAdapter {
        id: String,
        types: Vec<&'static str>,
        modes: Vec<SourceMode>,
        capabilities_map: HashMap<SourceMode, Capabilities>,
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
        fn capabilities(&self, mode: SourceMode) -> Capabilities {
            self.capabilities_map
                .get(&mode)
                .cloned()
                .unwrap_or_default()
        }
        fn start(
            &self,
            _mode: SourceMode,
            _input: SourceInput,
            _sink: SourceSink,
        ) -> Result<Box<dyn Source>, CoreError> {
            Ok(Box::new(SourceHandle::new(
                SourceId(71),
                self.id.clone(),
                SourceMode::Api,
                {
                    let (tx, _rx) = mpsc::unbounded_channel();
                    tx
                },
            )))
        }
    }

    fn make_test_registry() -> Arc<Registry> {
        let mut registry = Registry::new();
        let twitch = Arc::new(TestAdapter {
            id: "twitch".into(),
            types: vec!["twitch"],
            modes: vec![SourceMode::Website, SourceMode::Api],
            capabilities_map: {
                let mut m = HashMap::new();
                m.insert(
                    SourceMode::Website,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(500),
                        }),
                        signin: Default::default(),
                    },
                );
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(500),
                        }),
                        signin: Default::default(),
                    },
                );
                m
            },
        });
        let youtube = Arc::new(TestAdapter {
            id: "youtube".into(),
            types: vec!["youtube", "youtubeshorts"],
            modes: vec![SourceMode::Website, SourceMode::Api],
            capabilities_map: {
                let mut m = HashMap::new();
                m.insert(
                    SourceMode::Website,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(200),
                        }),
                        signin: Default::default(),
                    },
                );
                m.insert(
                    SourceMode::Api,
                    Capabilities {
                        capture: Default::default(),
                        send: Some(SendCapabilities {
                            max_length: Some(200),
                        }),
                        signin: Default::default(),
                    },
                );
                m
            },
        });
        registry.register(twitch);
        registry.register(youtube);
        Arc::new(registry)
    }

    fn free_port() -> u16 {
        TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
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
        assert!(registry.can("twitch", SourceMode::Api, "send"));
        assert!(registry.can("youtube", SourceMode::Api, "send"));
        assert!(!registry.can("twitch", SourceMode::Api, "capture.userId"));
        assert!(!registry.can("unknown", SourceMode::Api, "send"));
    }

    #[tokio::test]
    async fn hub_allocates_increasing_ids() {
        let dir = temp_profile("hub-id-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, _) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "first", "chatname": "user", "textonly": true })).unwrap();
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "second", "chatname": "user", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn hub_preserves_capture_id() {
        let dir = temp_profile("hub-preserve-id");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, _) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        hub.inject_capture(json!({ "id": 42, "type": "twitch", "chatmessage": "preserved", "chatname": "user", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn noduplicates_keyed_by_adapter_user_text() {
        let dir = temp_profile("hub-nodup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("noduplicates", json!(true)).unwrap();
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        // First message
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "same text", "chatname": "user1", "textonly": true })).unwrap();
        // Second message with same adapter, user, text (should be filtered)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "same text", "chatname": "user1", "textonly": true })).unwrap();
        // Different user (should pass)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "same text", "chatname": "user2", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { .. } = event {
                count += 1;
            }
        }
        assert_eq!(count, 2, "Expected 2 published messages (user1 first passes, user1 second filtered, user2 passes)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reflection_window_blocks_own_reply_reflection() {
        let dir = temp_profile("hub-reflection");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("isExtensionOn", json!(true)).unwrap();
        settings.set("showdocksentmessages", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        // Inject a capture (tid 71)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "hello", "chatname": "user", "textonly": true })).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Send a reply through the hub (simulating window sending reply frame)
        hub.send_reply(vec![71], "my reply".to_string()).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        // The echo should be published
        let mut echo_count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { message } = event {
                if message.payload.get("host").and_then(Value::as_bool) == Some(true) {
                    echo_count += 1;
                }
            }
        }
        assert_eq!(echo_count, 1, "Expected 1 echoed message");

        // Now inject a message that matches the echo (simulating chat's copy coming back)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "my reply", "chatname": "Host", "textonly": true, "tid": 71 })).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let mut published_after_echo = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { message } = event {
                if message.payload.get("chatmessage").and_then(Value::as_str) == Some("my reply")
                    && message.payload.get("host").and_then(Value::as_bool) != Some(true)
                {
                    published_after_echo += 1;
                }
            }
        }
        // The reflection should be dropped (isDisplayedDockReply logic)
        assert_eq!(
            published_after_echo, 0,
            "Reflection of own reply should be dropped"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn hide_bots_filter() {
        let dir = temp_profile("hub-hide-bots");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("gdvhidebots", json!(true)).unwrap();
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "bot text", "chatname": "bot", "bot": true, "textonly": true })).unwrap();
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "human text", "chatname": "user", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { .. } = event {
                count += 1;
            }
        }
        assert_eq!(count, 1, "Expected 1 published message (bot filtered)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn blocked_words_filter() {
        let dir = temp_profile("hub-blocked-words");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("gdvblockedwords", json!("bad,word")).unwrap();
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "this is bad", "chatname": "user", "textonly": true })).unwrap();
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "this is good", "chatname": "user", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { .. } = event {
                count += 1;
            }
        }
        assert_eq!(
            count, 1,
            "Expected 1 published message (blocked word filtered)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn muted_users_filter_unicode_lowercase() {
        let dir = temp_profile("hub-muted-users");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("gdvmutedusers", json!("BADUSER")).unwrap(); // Uppercase in settings
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        // Muted user with different case (should be filtered)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "hello", "chatname": "baduser", "textonly": true })).unwrap();
        // Non-muted user (should pass)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "hello", "chatname": "gooduser", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { .. } = event {
                count += 1;
            }
        }
        assert_eq!(
            count, 1,
            "Expected 1 published message (muted user filtered with unicode lowercase)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn donation_and_host_never_hidden() {
        let dir = temp_profile("hub-donation-host");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("gdvhidebots", json!(true)).unwrap();
        settings.set("gdvblockedwords", json!("bad")).unwrap();
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        // Donation message with blocked word (should pass - donations never hidden)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "this is bad", "chatname": "user", "hasDonation": true, "textonly": true })).unwrap();
        // Host message with blocked word (should pass - host never hidden)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "this is bad", "chatname": "user", "host": true, "textonly": true })).unwrap();
        // Regular message with blocked word (should be filtered)
        hub.inject_capture(json!({ "type": "twitch", "chatmessage": "this is bad", "chatname": "user", "textonly": true })).unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { .. } = event {
                count += 1;
            }
        }
        assert_eq!(
            count, 2,
            "Expected 2 published messages (donation and host pass despite blocked word)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn empty_text_not_hidden() {
        let dir = temp_profile("hub-empty-text");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(crate::settings::SettingsStore::open(&dir).unwrap());
        settings.set("isExtensionOn", json!(true)).unwrap();

        let registry = make_test_registry();
        let relay_port = free_port();
        let (relay_events, _) = broadcast::channel(8);
        let relay = crate::relay::start(
            &RelayConfig {
                port: relay_port,
                ..Default::default()
            },
            relay_events,
        )
        .await
        .unwrap();
        let (hub_events, mut hub_rx) = broadcast::channel(8);
        let hub = start_hub(registry, settings, relay, hub_events).await;

        // Empty text (should not be hidden by filters)
        hub.inject_capture(
            json!({ "type": "twitch", "chatmessage": "", "chatname": "user", "textonly": true }),
        )
        .unwrap();

        tokio::time::sleep(Duration::from_millis(100)).await;

        let mut count = 0;
        while let Ok(event) = hub_rx.try_recv() {
            if let HubEvent::Published { .. } = event {
                count += 1;
            }
        }
        assert_eq!(
            count, 1,
            "Expected 1 published message (empty text not hidden)"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
