//! A running Twitch API source: the account check, the chat and EventSub
//! connections, the mapping of what they read, and the send.
//!
//! Start-up follows `connect` of 0.2.7 (`twitch.js` 2189-2275): validate the
//! main token, bind its channel, read its badges, join the chat, then open
//! EventSub. Every task of the source ends when the core stops it.
//!
//! The mapping runs in a task of its own, so a slow Helix lookup never holds
//! a send. It takes what the connections queued as one batch: one bounded
//! Helix lookup for every user the batch names, then each item in arrival
//! order.

use crate::chat::{Chat, ChatSettings, Context, Out};
use crate::chat_socket::{ChatSocket, Login};
use crate::directory::{badge_set, Directory};
use crate::event_socket::EventSocket;
use crate::helix::{self, Endpoints, Helix, Validated};
use crate::irc::IrcMessage;
use crate::stream::{StreamState, POLL_INTERVAL};
use crate::{chat, eventsub, ADAPTER_ID};
use futures_util::{stream::FuturesUnordered, StreamExt};
use gdv_core::adapter::{
    AccountRole, Engine, PostingAccount, SendFlags, Source, SourceHandle, SourceId, SourceInput,
    SourceMode, SourceSink,
};
use gdv_core::credentials::{AccountName, ApiToken};
use gdv_core::stream::{StreamEdit, StreamEditField, StreamFields, StreamOperation};
use gdv_core::{CoreError, CoreErrorCode, Kit};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, watch, Notify};

/// Most items the mapping takes as one batch.
const BATCH_LIMIT: usize = 100;
/// Frames waiting behind the batch being mapped.
const QUEUE_LIMIT: usize = 100;
/// Longest wait of one batch for its Helix lookup. Past it the batch goes
/// out without the users it did not get; a later message asks again.
const LOOKUP_LIMIT: Duration = Duration::from_secs(1);

/// What the connections hand the mapping, in arrival order.
pub enum Incoming {
    Irc(IrcMessage),
    /// The `payload` of an EventSub notification.
    EventSub(Value),
}

#[derive(Clone)]
pub struct CaptureQueue {
    tx: mpsc::Sender<Incoming>,
    full: Arc<Notify>,
}

impl CaptureQueue {
    /// Cancel optional enrichment when the queue fills, so the mapper can
    /// make room for the waiting socket without dropping or reordering frames.
    pub async fn push(&self, frame: Incoming) {
        if let Err(mpsc::error::TrySendError::Full(frame)) = self.tx.try_send(frame) {
            self.full.notify_one();
            let _ = self.tx.send(frame).await;
        }
    }
}

/// The account check (`gdv:twitch-account` of 0.2.7, `desktop/main.js`
/// 1121): who a role's stored token belongs to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AccountStatus {
    pub signed_in: bool,
    pub name: String,
    pub id: String,
}

/// A role's token and who it belongs to. `Ok(None)`: no token, or Twitch
/// refused it. The account goes into the vault record, so the account list
/// names it, unless the user signed out or in again during the check.
pub async fn signed_in_account(
    kit: &Kit,
    endpoints: &Endpoints,
    role: AccountRole,
) -> Result<Option<(ApiToken, Validated)>, CoreError> {
    let signin = crate::api_signin(match role {
        AccountRole::Main => crate::MAIN_SCOPES,
        AccountRole::Bot => crate::BOT_SCOPES,
    });
    let Some(mut token) = kit
        .credentials
        .fresh_api_token(ADAPTER_ID, role, signin)
        .await?
    else {
        return Ok(None);
    };
    let Some(account) = helix::validate(endpoints, &token.access_token).await? else {
        return Ok(None);
    };
    let name = AccountName {
        id: account.user_id.clone(),
        name: account.login.clone(),
    };
    if token.account.as_ref() != Some(&name)
        && kit
            .credentials
            .name_api_account(ADAPTER_ID, role, &token.access_token, &name)?
    {
        token.account = Some(name);
    }
    Ok(Some((token, account)))
}

/// The account check of one role.
pub async fn check_account(
    kit: &Kit,
    endpoints: &Endpoints,
    role: AccountRole,
) -> Result<AccountStatus, CoreError> {
    Ok(match signed_in_account(kit, endpoints, role).await? {
        Some((_, account)) => AccountStatus {
            signed_in: true,
            name: account.login,
            id: account.user_id,
        },
        None => AccountStatus::default(),
    })
}

/// Helix with a role's token. The client id is the one the token was made
/// for (0.2.7 keeps it from the validation, `TWITCH_TOKEN_CLIENT_ID_KEY`).
fn helix_for(endpoints: &Endpoints, token: &ApiToken, account: &Validated) -> Helix {
    Helix {
        endpoints: endpoints.clone(),
        client_id: account.client_id.clone(),
        token: token.access_token.clone(),
    }
}

/// Start a source. Its work runs in a task of the core runtime.
pub fn start(
    kit: Kit,
    endpoints: Endpoints,
    input: SourceInput,
    sink: SourceSink,
) -> Box<dyn Source> {
    let (send_tx, send_rx) = mpsc::unbounded_channel();
    let handle = SourceHandle::new(
        sink.source_id(),
        ADAPTER_ID.into(),
        SourceMode::Api,
        Engine::Api,
        send_tx,
    );
    let stream = Arc::new(StreamState::default());
    let source = TwitchSource {
        handle: handle.clone(),
        kit: kit.clone(),
        sink: sink.clone(),
        stream: Arc::clone(&stream),
    };
    let run = Run {
        kit,
        endpoints,
        sink,
        handle,
        stream,
    };
    tokio::spawn(run.main(input, send_rx));
    Box::new(source)
}

/// The source the core holds: the handle for chat, the stream state for
/// the stream reads and edits.
struct TwitchSource {
    handle: SourceHandle,
    kit: Kit,
    sink: SourceSink,
    stream: Arc<StreamState>,
}

impl Source for TwitchSource {
    fn id(&self) -> SourceId {
        self.handle.id()
    }
    fn adapter_id(&self) -> &str {
        self.handle.adapter_id()
    }
    fn mode(&self) -> SourceMode {
        self.handle.mode()
    }
    fn engine(&self) -> Engine {
        Source::engine(&self.handle)
    }
    fn send(&self, text: &str, flags: SendFlags) -> StreamOperation<()> {
        self.handle.send(text, flags)
    }
    fn stop(&self) {
        self.handle.stop();
    }
    fn posting_account(&self) -> Option<PostingAccount> {
        self.handle.posting_account()
    }

    fn stream_edit_fields(&self) -> Vec<StreamEditField> {
        self.stream.edit_fields()
    }

    /// A guest source reads no stream state.
    fn stream_poll_interval(&self) -> Option<Duration> {
        self.stream.readable().then_some(POLL_INTERVAL)
    }

    fn refresh_stream(&self) -> StreamOperation<StreamFields> {
        let stream = Arc::clone(&self.stream);
        Box::pin(async move { stream.refresh().await })
    }

    fn edit_stream(&self, edit: StreamEdit) -> StreamOperation<()> {
        let (stream, kit, sink) = (
            Arc::clone(&self.stream),
            self.kit.clone(),
            self.sink.clone(),
        );
        Box::pin(async move {
            sink.stream_state(stream.edit(&kit, edit).await?);
            Ok(())
        })
    }
}

type SendRequest = (String, SendFlags, oneshot::Sender<Result<(), CoreError>>);

struct Run {
    kit: Kit,
    endpoints: Endpoints,
    sink: SourceSink,
    handle: SourceHandle,
    stream: Arc<StreamState>,
}

/// The main account as the send reads it.
struct Main {
    helix: Helix,
    account: Validated,
}

/// What a send needs; shared by the pending sends of this launch.
struct Sender {
    kit: Kit,
    endpoints: Endpoints,
    main: Option<Main>,
    channel_id: Option<String>,
    read_only: bool,
    joined: Arc<AtomicBool>,
    /// The bot account, read at its first use: `Some(None)` when no bot
    /// token is stored or Twitch refused it.
    bot: tokio::sync::Mutex<Option<Option<Main>>>,
}

impl Run {
    async fn main(self, input: SourceInput, mut send_rx: mpsc::UnboundedReceiver<SendRequest>) {
        let stopped = self.handle.stopped();
        tokio::pin!(stopped);
        // Dropping `stop_tx` ends the connections and their retries.
        let (stop_tx, stop_rx) = watch::channel(());
        let (tx, in_rx) = mpsc::channel(QUEUE_LIMIT);
        let full = Arc::new(Notify::new());
        let setup = tokio::select! {
            biased;
            _ = &mut stopped => return,
            setup = self.setup(input, CaptureQueue { tx, full: full.clone() }, stop_rx) => setup,
            // Sends while the source starts are refused.
            _ = wait_closed(&mut send_rx) => return,
        };
        let Some((mapping, sender)) = setup else {
            return;
        };
        let mapping = tokio::spawn(mapping.run(in_rx, self.sink, full));
        let mut pending = FuturesUnordered::new();
        loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break,
                _ = pending.next(), if !pending.is_empty() => {},
                request = send_rx.recv() => match request {
                    Some((text, flags, reply)) => {
                        let sender = &sender;
                        pending.push(async move {
                            let _ = reply.send(sender.send(&text, flags).await);
                        });
                    }
                    None => break,
                },
            }
        }
        drop(pending);
        drop(stop_tx);
        mapping.abort();
    }

    /// Check the account, find the channel, open the connections. `None`
    /// when the source failed (the sink has the reason).
    async fn setup(
        &self,
        input: SourceInput,
        captures: CaptureQueue,
        stop: watch::Receiver<()>,
    ) -> Option<(Mapping, Sender)> {
        let stored = self
            .kit
            .credentials
            .api_token(ADAPTER_ID, AccountRole::Main)
            .ok()
            .flatten()
            .is_some();
        let main = match signed_in_account(&self.kit, &self.endpoints, AccountRole::Main).await {
            Ok(main) => main,
            Err(error) => return self.fail(error),
        };
        if stored && main.is_none() {
            return self.fail(CoreError::new(CoreErrorCode::SessionExpired));
        }
        #[cfg(not(feature = "dev-read-other-channel"))]
        if main.is_none() {
            return self.fail(CoreError::new(CoreErrorCode::SessionMissing));
        }
        let account = main.as_ref().map(|(_, account)| account);
        #[cfg(feature = "dev-read-other-channel")]
        let other_channel = crate::normalize_channel(input.value()).filter(|channel| {
            account.is_none_or(|account| !channel.eq_ignore_ascii_case(&account.login))
        });
        #[cfg(not(feature = "dev-read-other-channel"))]
        let other_channel = None;
        let read_only = other_channel.is_some() && account.is_some();
        let (channel, own_id) = match (other_channel, account) {
            (Some(channel), _) => (channel, None),
            (None, Some(account))
                if crate::normalize_channel(&account.login).is_some()
                    && !account.user_id.is_empty() =>
            {
                let bound = SourceInput::Username(account.login.clone());
                if input != bound {
                    self.sink.bound(bound);
                }
                (account.login.clone(), Some(account.user_id.as_str()))
            }
            _ => return self.fail(crate::not_a_channel()),
        };
        let lookup = own_id.unwrap_or(&channel).to_string();
        let own = own_id.is_some();
        let mut directory = Directory::default();
        let mut channel_id = None;
        let mut broadcaster_type = String::new();
        let main = main.map(|(token, account)| Main {
            helix: helix_for(&self.endpoints, &token, &account),
            account,
        });
        if let Some(main) = &main {
            self.handle.set_posting_account(Some(PostingAccount::new(
                &main.account.user_id,
                &main.account.login,
            )));
            directory.signed_in = true;
            let user = match main.helix.users(std::slice::from_ref(&lookup), own).await {
                Ok(mut found) => found.pop().and_then(|(_, user)| user),
                Err(error) => return self.fail(error),
            };
            let Some(user) = user else {
                return self.fail(crate::not_a_channel());
            };
            directory.add_login(&channel, Some(user.clone()));
            if let Ok((global, own)) = main.helix.badges(&user.id).await {
                directory.badges = Some((badge_set(&global), badge_set(&own)));
            }
            broadcaster_type = user.broadcaster_type;
            self.stream
                .set_access(main.helix.clone(), user.id.clone(), &main.account, own);
            channel_id = Some(user.id);
        }
        let joined = Arc::new(AtomicBool::new(false));
        let active = Arc::new(Mutex::new(HashSet::new()));
        let chat_socket = ChatSocket {
            url: self.endpoints.irc.clone(),
            channel: channel.clone(),
            login: main.as_ref().map(|main| Login {
                login: main.account.login.clone(),
                token: main.helix.token.clone(),
            }),
            out: captures.clone(),
            sink: self.sink.clone(),
            joined: Arc::clone(&joined),
        };
        tokio::spawn(chat_socket.run(stop.clone()));
        if let (Some(main), Some(channel_id)) = (&main, &channel_id) {
            let events = EventSocket {
                url: self.endpoints.eventsub.clone(),
                helix: main.helix.clone(),
                channel_id: channel_id.clone(),
                broadcaster_type,
                account: main.account.clone(),
                active: Arc::clone(&active),
                out: captures,
                sink: self.sink.clone(),
            };
            tokio::spawn(events.run(stop));
        }
        let mapping = Mapping {
            kit: self.kit.clone(),
            helix: main.as_ref().map(|main| main.helix.clone()),
            chat: Chat::default(),
            directory,
            active,
            stream: Arc::clone(&self.stream),
        };
        let sender = Sender {
            kit: self.kit.clone(),
            endpoints: self.endpoints.clone(),
            main,
            channel_id,
            read_only,
            joined,
            bot: tokio::sync::Mutex::new(None),
        };
        Some((mapping, sender))
    }

    fn fail<T>(&self, error: CoreError) -> Option<T> {
        log::warn!("code={} part=start", error.code.as_str());
        self.sink.failed(error);
        None
    }
}

/// Wait until the core drops the source; requests that come meanwhile are
/// refused.
async fn wait_closed(send_rx: &mut mpsc::UnboundedReceiver<SendRequest>) {
    while let Some((_, _, reply)) = send_rx.recv().await {
        let _ = reply.send(Err(CoreError::new(CoreErrorCode::NotRunning)));
    }
}

/// The mapping state of a source.
struct Mapping {
    kit: Kit,
    helix: Option<Helix>,
    chat: Chat,
    directory: Directory,
    active: Arc<Mutex<HashSet<String>>>,
    stream: Arc<StreamState>,
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

impl Mapping {
    /// Map what the connections send until they end.
    async fn run(
        mut self,
        mut in_rx: mpsc::Receiver<Incoming>,
        sink: SourceSink,
        full: Arc<Notify>,
    ) {
        while let Some(first) = in_rx.recv().await {
            let mut batch = vec![first];
            while batch.len() < BATCH_LIMIT {
                match in_rx.try_recv() {
                    Ok(incoming) => batch.push(incoming),
                    Err(_) => break,
                }
            }
            self.take_batch(batch, &sink, &full).await;
        }
    }

    /// One bounded lookup for the whole batch, then every item in order.
    async fn take_batch(&mut self, batch: Vec<Incoming>, sink: &SourceSink, full: &Notify) {
        let mut logins = Vec::new();
        let mut ids = Vec::new();
        for incoming in &batch {
            match incoming {
                Incoming::Irc(message) => {
                    let (more_logins, more_ids) = chat::lookups(message);
                    logins.extend(more_logins);
                    ids.extend(more_ids);
                }
                Incoming::EventSub(payload) => logins.extend(eventsub::lookups(payload)),
            }
        }
        tokio::select! {
            biased;
            _ = full.notified() => {},
            _ = tokio::time::timeout(LOOKUP_LIMIT, self.look_up(logins, ids)) => {},
        }
        for incoming in batch {
            self.take(incoming, sink);
        }
    }

    fn take(&mut self, incoming: Incoming, sink: &SourceSink) {
        let out = match incoming {
            Incoming::Irc(message) => {
                let settings = ChatSettings::read(&self.kit.settings);
                let active = self.active.lock().map(|a| a.clone()).unwrap_or_default();
                let ctx = Context {
                    settings: &settings,
                    texts: &self.kit.payload_texts,
                    directory: &self.directory,
                    subscriptions: &active,
                    now_ms: now_ms(),
                };
                self.chat
                    .line(&message, &ctx)
                    .into_iter()
                    .collect::<Vec<_>>()
            }
            Incoming::EventSub(payload) => {
                self.stream_pushed(&payload, sink);
                let settings = ChatSettings::read(&self.kit.settings);
                let none = HashSet::new();
                let ctx = Context {
                    settings: &settings,
                    texts: &self.kit.payload_texts,
                    directory: &self.directory,
                    subscriptions: &none,
                    now_ms: now_ms(),
                };
                eventsub::notification(&payload, &ctx, &self.chat)
            }
        };
        for item in out {
            match item {
                Out::Message(payload) => sink.push(payload),
                Out::Delete(data) => sink.delete(data),
            }
        }
    }

    /// Report the stream state after an EventSub start or end, in a task of
    /// its own, so the Helix reads never hold the mapping.
    fn stream_pushed(&self, payload: &Value, sink: &SourceSink) {
        let online = match payload
            .pointer("/subscription/type")
            .and_then(Value::as_str)
        {
            Some("stream.online") => true,
            Some("stream.offline") => false,
            _ => return,
        };
        let (stream, sink, event) = (
            Arc::clone(&self.stream),
            sink.clone(),
            payload["event"].clone(),
        );
        tokio::spawn(async move {
            sink.stream_state(stream.pushed(online, &event).await);
        });
    }

    /// Ask Helix for the users the mapping reads and does not know yet,
    /// each once, logins and ids at the same time. Each answer lands as it
    /// comes, so a lookup cut by the batch limit keeps what arrived.
    async fn look_up(&mut self, logins: Vec<String>, ids: Vec<String>) {
        let Some(helix) = self.helix.clone() else {
            return;
        };
        let unknown = |keys: Vec<String>, known: &dyn Fn(&str) -> bool| {
            let mut keys: Vec<String> = keys
                .into_iter()
                .filter(|key| !key.is_empty() && !known(key))
                .collect();
            keys.sort();
            keys.dedup();
            keys
        };
        let logins = unknown(logins, &|login| self.directory.knows_login(login));
        let ids = unknown(ids, &|id| self.directory.knows_id(id));
        let by_login = async {
            if logins.is_empty() {
                return None;
            }
            helix.users(&logins, false).await.ok()
        };
        let by_id = async {
            if ids.is_empty() {
                return None;
            }
            helix.users(&ids, true).await.ok()
        };
        tokio::pin!(by_login, by_id);
        let (mut login_done, mut id_done) = (false, false);
        while !(login_done && id_done) {
            tokio::select! {
                found = &mut by_login, if !login_done => {
                    login_done = true;
                    for (login, user) in found.into_iter().flatten() {
                        self.directory.add_login(&login, user);
                    }
                }
                found = &mut by_id, if !id_done => {
                    id_done = true;
                    for (id, user) in found.into_iter().flatten() {
                        self.directory.add_id(&id, user);
                    }
                }
            }
        }
    }
}

impl Sender {
    /// Send one part: as the bot account when the flag asks for it and a bot
    /// token is stored, else as the main account (`sendMessage`,
    /// `twitch.js` 3196-3206).
    async fn send(&self, text: &str, flags: SendFlags) -> Result<(), CoreError> {
        if self.read_only {
            return Err(CoreError::new(CoreErrorCode::ChannelMismatch));
        }
        let channel_id = self
            .channel_id
            .as_deref()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
        if flags.bot {
            let mut bot = self.bot.lock().await;
            if bot.is_none() {
                let read = signed_in_account(&self.kit, &self.endpoints, AccountRole::Bot)
                    .await?
                    .map(|(token, account)| Main {
                        helix: helix_for(&self.endpoints, &token, &account),
                        account,
                    });
                *bot = Some(read);
            }
            if let Some(Some(account)) = bot.as_ref() {
                let result = self
                    .post(AccountRole::Bot, account, channel_id, text, None)
                    .await;
                if result
                    .as_ref()
                    .is_err_and(|e| e.code == CoreErrorCode::SessionExpired)
                {
                    // Read the bot token again at the next send.
                    *bot = None;
                }
                return result;
            }
        }
        let main = self
            .main
            .as_ref()
            .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
        if !self.joined.load(Ordering::SeqCst) {
            return Err(CoreError::new(CoreErrorCode::ConnectionLost));
        }
        if !main.account.has_scope("user:write:chat") {
            return Err(CoreError::with_data(
                CoreErrorCode::SessionExpired,
                json!({ "missing_scope": "user:write:chat" }),
            ));
        }
        self.post(
            AccountRole::Main,
            main,
            channel_id,
            text,
            flags.reply_parent.as_deref(),
        )
        .await
    }

    async fn post(
        &self,
        role: AccountRole,
        account: &Main,
        channel_id: &str,
        text: &str,
        parent: Option<&str>,
    ) -> Result<(), CoreError> {
        // The vault changes before the hub processes the restart request.
        // Refuse the old token even in that interval.
        let current = self.kit.credentials.api_token(ADAPTER_ID, role)?;
        if current.is_none_or(|token| token.access_token != account.helix.token) {
            return Err(CoreError::new(CoreErrorCode::NotRunning));
        }
        account
            .helix
            .send_chat(channel_id, &account.account.user_id, text, parent)
            .await
    }
}
