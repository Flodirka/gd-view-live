//! The EventSub connection, as 0.2.7 runs it (`app/sources/websocket/twitch.js`
//! 4536-4835): the welcome must come within 15 s; any message re-arms the
//! keepalive watchdog (`keepalive_timeout_seconds` + 5 s); `session_reconnect`
//! opens the given address and drops the old socket after the new welcome,
//! with no new subscriptions; a lost socket reconnects after 1 s doubling up
//! to 30 s. Subscriptions follow the account's permissions
//! (`createEventSubSubscriptions` 4835-5024): 409 counts as active, a type
//! that got 403 is not asked again while the source runs.
//!
//! Beyond 0.2.7, as the Twitch EventSub guide asks: a `revocation` ends the
//! subscription, so the chat shows the IRC copy of its events again, and a
//! notification Twitch sends twice (same `message_id`) is passed on once.

use crate::directory::Bounded;
use crate::helix::{Helix, Validated};
use crate::source::{CaptureQueue, Incoming};
use futures_util::StreamExt;
use gdv_core::transport::{ws, Backoff, WsStream};
use gdv_core::{CoreError, CoreErrorCode, SourceSink};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

const WELCOME_TIMEOUT: Duration = Duration::from_secs(15);
const KEEPALIVE_GRACE: Duration = Duration::from_secs(5);
/// Notification ids kept for the duplicate check.
const SEEN_LIMIT: usize = 1_000;

/// What the account may read on the channel (`checkUserPermissions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Permissions {
    pub is_broadcaster: bool,
    pub is_moderator: bool,
    /// Partner or affiliate.
    pub subscription_program: bool,
    pub scopes: HashSet<String>,
}

impl Permissions {
    fn scope(&self, name: &str) -> bool {
        self.scopes.contains(name)
    }

    /// Read them through Helix for `account` on `channel_id`.
    /// `broadcaster_type` comes from the channel's user record (Helix Get
    /// Users): the channel record of 0.2.7's `getBroadcasterStatus` has no
    /// such field, so 0.2.7 never asked for subscription events.
    pub async fn read(
        helix: &Helix,
        channel_id: &str,
        broadcaster_type: &str,
        account: &Validated,
    ) -> Self {
        Self {
            is_broadcaster: channel_id == account.user_id,
            is_moderator: helix.is_moderator(channel_id, &account.user_id).await,
            subscription_program: matches!(broadcaster_type, "affiliate" | "partner"),
            scopes: account.scopes.iter().cloned().collect(),
        }
    }
}

/// The subscriptions 0.2.7 asks for, in its order, minus the active ones.
pub fn wanted(
    channel_id: &str,
    user_id: &str,
    permissions: &Permissions,
    active: &HashSet<String>,
) -> Vec<Value> {
    let p = permissions;
    let staff = p.is_broadcaster || p.is_moderator;
    let subscribers = p.is_broadcaster && p.scope("channel:read:subscriptions");
    let owner = json!({ "broadcaster_user_id": channel_id });
    let mut list: Vec<(&str, &str, Value)> = Vec::new();
    if staff && p.scope("moderator:read:followers") {
        list.push((
            "channel.follow",
            "2",
            json!({ "broadcaster_user_id": channel_id, "moderator_user_id": user_id }),
        ));
    }
    if subscribers && p.subscription_program {
        list.push(("channel.subscribe", "1", owner.clone()));
        list.push(("channel.subscription.gift", "1", owner.clone()));
        list.push(("channel.subscription.message", "1", owner.clone()));
    }
    if p.is_broadcaster && p.scope("bits:read") {
        list.push(("channel.bits.use", "1", owner.clone()));
    }
    if staff && p.scope("channel:moderate") {
        list.push(("channel.ban", "1", owner.clone()));
    }
    if p.is_broadcaster && p.scope("channel:read:redemptions") {
        list.push((
            "channel.channel_points_custom_reward_redemption.add",
            "1",
            owner.clone(),
        ));
    }
    list.push((
        "channel.raid",
        "1",
        json!({ "to_broadcaster_user_id": channel_id }),
    ));
    list.push(("stream.online", "1", owner.clone()));
    list.push(("stream.offline", "1", owner.clone()));
    if p.is_broadcaster && (p.scope("channel:read:ads") || p.scope("channel:manage:ads")) {
        list.push(("channel.ad_break.begin", "1", owner.clone()));
    }
    if p.is_broadcaster && p.scope("channel:read:hype_train") {
        for kind in [
            "channel.hype_train.begin",
            "channel.hype_train.progress",
            "channel.hype_train.end",
        ] {
            list.push((kind, "2", owner.clone()));
        }
    }
    list.into_iter()
        .filter(|(kind, _, _)| !active.contains(*kind))
        .map(|(kind, version, condition)| {
            json!({ "type": kind, "version": version, "condition": condition })
        })
        .collect()
}

/// The EventSub connection of a signed-in source.
pub struct EventSocket {
    pub url: String,
    pub helix: Helix,
    pub channel_id: String,
    /// `broadcaster_type` of the channel's user record.
    pub broadcaster_type: String,
    pub account: Validated,
    /// Subscription types that are active; the chat mapping skips the IRC
    /// copy of their events.
    pub active: Arc<Mutex<HashSet<String>>>,
    pub out: CaptureQueue,
    pub sink: SourceSink,
}

type Replacement = Pin<Box<dyn Future<Output = Result<(WsStream, Value), CoreError>> + Send>>;

/// Open a socket and read up to its welcome.
async fn open(url: String) -> Result<(WsStream, Value), CoreError> {
    let mut socket = ws::open(&url, &[]).await?;
    let welcome = tokio::time::timeout(WELCOME_TIMEOUT, async {
        loop {
            match read(&mut socket).await? {
                Some(frame) if kind(&frame) == "session_welcome" => {
                    return Ok::<_, CoreError>(frame)
                }
                _ => continue,
            }
        }
    })
    .await
    .map_err(|_| CoreError::new(CoreErrorCode::ProtocolError))??;
    Ok((socket, welcome))
}

/// The next JSON frame; `None` for a frame that is not JSON text.
async fn read(socket: &mut WsStream) -> Result<Option<Value>, CoreError> {
    match socket.next().await {
        Some(Ok(Message::Text(text))) => Ok(serde_json::from_str(text.as_str()).ok()),
        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
            Err(CoreError::new(CoreErrorCode::ConnectionLost))
        }
        Some(Ok(_)) => Ok(None),
    }
}

fn kind(frame: &Value) -> &str {
    frame
        .pointer("/metadata/message_type")
        .and_then(Value::as_str)
        .unwrap_or("")
}

/// The keepalive time a welcome gives, with the 0.2.7 grace.
fn keepalive(welcome: &Value) -> Option<Duration> {
    let seconds = welcome
        .pointer("/payload/session/keepalive_timeout_seconds")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)?;
    Some(Duration::from_secs_f64(seconds) + KEEPALIVE_GRACE)
}

/// What one wait of a session gave.
enum Step {
    Frame(Result<Option<Value>, CoreError>),
    Replaced(Box<Result<(WsStream, Value), CoreError>>),
    Silent,
}

impl EventSocket {
    pub async fn run(self, mut stop: watch::Receiver<()>) {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(30));
        let mut refused: HashSet<String> = HashSet::new();
        // Kept across sessions: Twitch may send a notification again on the
        // next socket.
        let mut seen = Bounded::new(SEEN_LIMIT);
        let mut available = None;
        loop {
            self.set_active(HashSet::new());
            let error = tokio::select! {
                _ = stop.changed() => return,
                result = self.session(&mut backoff, &mut refused, &mut seen, &mut available) => result,
            };
            self.set_active(HashSet::new());
            self.report_connection(&mut available, false);
            log::warn!(
                "code={} part=events attempt={}",
                error.code.as_str(),
                backoff.attempts() + 1
            );
            tokio::select! {
                _ = stop.changed() => return,
                _ = backoff.wait() => {}
            }
        }
    }

    fn set_active(&self, active: HashSet<String>) {
        if let Ok(mut slot) = self.active.lock() {
            *slot = active;
        }
    }

    fn report_connection(&self, previous: &mut Option<bool>, available: bool) {
        if *previous != Some(available) {
            *previous = Some(available);
            self.sink.connection("eventsub", available);
        }
    }

    /// One session from its first welcome until the socket is lost.
    async fn session(
        &self,
        backoff: &mut Backoff,
        refused: &mut HashSet<String>,
        seen: &mut Bounded<()>,
        available: &mut Option<bool>,
    ) -> CoreError {
        let (mut socket, welcome) = match open(self.url.clone()).await {
            Ok(opened) => opened,
            Err(error) => return error,
        };
        backoff.reset();
        let session_id = welcome
            .pointer("/payload/session/id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        self.subscribe(&session_id, refused).await;
        self.report_connection(available, true);
        let mut quiet = keepalive(&welcome);
        let mut deadline = quiet.map(|q| Instant::now() + q);
        let mut replacement: Option<Replacement> = None;
        loop {
            // The watchdog rests while a replacement socket opens (0.2.7
            // clears it on `session_reconnect`).
            let watch_until = deadline.filter(|_| replacement.is_none());
            let step = tokio::select! {
                frame = read(&mut socket) => Step::Frame(frame),
                swapped = async {
                    match replacement.as_mut() {
                        Some(pending) => pending.await,
                        None => std::future::pending().await,
                    }
                } => Step::Replaced(Box::new(swapped)),
                _ = async {
                    match watch_until {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                } => Step::Silent,
            };
            match step {
                Step::Silent => return CoreError::new(CoreErrorCode::ConnectionLost),
                Step::Replaced(swapped) => {
                    replacement = None;
                    // A replacement that fails keeps the old socket.
                    if let Ok((new_socket, new_welcome)) = *swapped {
                        socket = new_socket;
                        quiet = keepalive(&new_welcome).or(quiet);
                    }
                    deadline = quiet.map(|q| Instant::now() + q);
                }
                Step::Frame(Err(error)) => {
                    // The old socket closed first: wait for the new one.
                    let Some(pending) = replacement.take() else {
                        return error;
                    };
                    match pending.await {
                        Ok((new_socket, new_welcome)) => {
                            socket = new_socket;
                            quiet = keepalive(&new_welcome).or(quiet);
                            deadline = quiet.map(|q| Instant::now() + q);
                        }
                        Err(error) => return error,
                    }
                }
                Step::Frame(Ok(None)) => {}
                Step::Frame(Ok(Some(frame))) => {
                    deadline = quiet.map(|q| Instant::now() + q);
                    match kind(&frame) {
                        "notification" => {
                            let id = frame
                                .pointer("/metadata/message_id")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            if !id.is_empty() && seen.contains(id) {
                                continue;
                            }
                            if !id.is_empty() {
                                seen.insert(id, ());
                            }
                            self.out
                                .push(Incoming::EventSub(frame["payload"].clone()))
                                .await;
                        }
                        "revocation" => {
                            let kind = frame
                                .pointer("/payload/subscription/type")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let status = frame
                                .pointer("/payload/subscription/status")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            log::warn!("code=subscription_revoked part=events subscription={kind} status={status}");
                            if let Ok(mut active) = self.active.lock() {
                                active.remove(kind);
                            }
                        }
                        "session_reconnect" if replacement.is_none() => {
                            if let Some(url) = frame
                                .pointer("/payload/session/reconnect_url")
                                .and_then(Value::as_str)
                            {
                                replacement = Some(Box::pin(open(url.to_string())));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Ask for the wanted subscriptions on a new session.
    async fn subscribe(&self, session_id: &str, refused: &mut HashSet<String>) {
        let permissions = Permissions::read(
            &self.helix,
            &self.channel_id,
            &self.broadcaster_type,
            &self.account,
        )
        .await;
        let active = self.active.lock().map(|a| a.clone()).unwrap_or_default();
        let mut now_active = active.clone();
        for subscription in wanted(
            &self.channel_id,
            &self.account.user_id,
            &permissions,
            &active,
        ) {
            let kind = subscription["type"].as_str().unwrap_or("").to_string();
            if refused.contains(&kind) {
                continue;
            }
            match self.helix.subscribe(&subscription, session_id).await {
                Ok(status) if (200..300).contains(&status) || status == 409 => {
                    now_active.insert(kind);
                }
                Ok(403) => {
                    refused.insert(kind.clone());
                    log::warn!("code=http_status status=403 part=events subscription={kind}");
                }
                Ok(status) => {
                    log::warn!("code=http_status status={status} part=events subscription={kind}")
                }
                Err(error) => {
                    log::warn!(
                        "code={} part=events subscription={kind}",
                        error.code.as_str()
                    )
                }
            }
        }
        self.set_active(now_active);
    }
}
