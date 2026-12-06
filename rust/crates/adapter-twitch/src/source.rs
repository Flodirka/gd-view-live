//! A running Twitch API source: the account check, the chat and EventSub
//! connections, the mapping of what they read, and the send.
//!
//! Start-up follows `connect` of 0.2.7 (`twitch.js` 2189-2275): validate the
//! main token, read the channel and its badges, join the chat, then open
//! EventSub. Without a main token the chat is read anonymously and EventSub
//! stays closed. Every task of the source ends when the core drops it.

use crate::chat::{Chat, ChatSettings, Context, Out};
use crate::chat_socket::{ChatSocket, Login};
use crate::directory::{badge_set, Directory};
use crate::event_socket::EventSocket;
use crate::helix::{self, Endpoints, Helix, Validated};
use crate::irc::IrcMessage;
use crate::{chat, eventsub, ADAPTER_ID};
use gdv_core::adapter::{
    AccountRole, Engine, PostingAccount, SendFlags, Source, SourceHandle, SourceInput, SourceMode,
    SourceSink,
};
use gdv_core::credentials::{AccountName, ApiToken};
use gdv_core::{CoreError, CoreErrorCode, Kit};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, watch};

/// What the connections hand the mapping, in arrival order.
pub enum Incoming {
    Irc(IrcMessage),
    /// The `payload` of an EventSub notification.
    EventSub(Value),
    /// The chat joined the channel.
    Connected,
    /// A failure the source cannot recover from.
    Failed(CoreError),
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
/// names it.
pub async fn signed_in_account(
    kit: &Kit,
    endpoints: &Endpoints,
    role: AccountRole,
) -> Result<Option<(ApiToken, Validated)>, CoreError> {
    let Some(mut token) = kit.credentials.api_token(ADAPTER_ID, role)? else {
        return Ok(None);
    };
    let Some(account) = helix::validate(endpoints, &token.access_token).await? else {
        return Ok(None);
    };
    let name = AccountName {
        id: account.user_id.clone(),
        name: account.login.clone(),
    };
    if token.account.as_ref() != Some(&name) {
        token.account = Some(name);
        kit.credentials.set_api_token(ADAPTER_ID, role, &token)?;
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
    let run = Run {
        kit,
        endpoints,
        sink,
        handle: handle.clone(),
    };
    tokio::spawn(run.main(input.value().to_string(), send_rx));
    Box::new(handle)
}

type SendRequest = (String, SendFlags, oneshot::Sender<Result<(), CoreError>>);

struct Run {
    kit: Kit,
    endpoints: Endpoints,
    sink: SourceSink,
    handle: SourceHandle,
}

/// The main account as the send reads it.
struct Main {
    helix: Helix,
    account: Validated,
}

/// What a send needs; shared by the send tasks.
struct Sender {
    kit: Kit,
    endpoints: Endpoints,
    main: Option<Main>,
    channel_id: Option<String>,
    joined: Arc<AtomicBool>,
    /// The bot account, read at its first use: `Some(None)` when no bot
    /// token is stored or Twitch refused it.
    bot: tokio::sync::Mutex<Option<Option<Main>>>,
}

impl Run {
    async fn main(self, channel: String, mut send_rx: mpsc::UnboundedReceiver<SendRequest>) {
        let (stop_tx, stop_rx) = watch::channel(());
        let (in_tx, mut in_rx) = mpsc::unbounded_channel();
        let setup = tokio::select! {
            setup = self.setup(channel, in_tx, stop_rx) => setup,
            // The core dropped the source while it started.
            _ = wait_closed(&mut send_rx) => return,
        };
        let Some((mut mapping, sender)) = setup else {
            return;
        };
        let sender = Arc::new(sender);
        loop {
            tokio::select! {
                request = send_rx.recv() => match request {
                    Some((text, flags, reply)) => {
                        let sender = Arc::clone(&sender);
                        tokio::spawn(async move {
                            let _ = reply.send(sender.send(&text, flags).await);
                        });
                    }
                    None => break,
                },
                Some(incoming) = in_rx.recv() => mapping.take(incoming, &self.sink).await,
            }
        }
        drop(stop_tx);
    }

    /// Check the account, find the channel, open the connections. `None`
    /// when the source failed (the sink has the reason).
    async fn setup(
        &self,
        channel: String,
        in_tx: mpsc::UnboundedSender<Incoming>,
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
        let channel = match (&main, crate::normalize_channel(&channel)) {
            (_, Some(channel)) => channel,
            (Some((_, account)), None) if !account.login.is_empty() => account.login.clone(),
            _ => return self.fail(crate::not_a_channel()),
        };
        let mut directory = Directory::default();
        let mut channel_id = None;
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
            let user = match main
                .helix
                .users(std::slice::from_ref(&channel), false)
                .await
            {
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
            out: in_tx.clone(),
            joined: Arc::clone(&joined),
        };
        tokio::spawn(chat_socket.run(stop.clone()));
        if let (Some(main), Some(channel_id)) = (&main, &channel_id) {
            let events = EventSocket {
                url: self.endpoints.eventsub.clone(),
                helix: main.helix.clone(),
                channel_id: channel_id.clone(),
                account: main.account.clone(),
                active: Arc::clone(&active),
                out: in_tx,
            };
            tokio::spawn(events.run(stop));
        }
        let mapping = Mapping {
            kit: self.kit.clone(),
            helix: main.as_ref().map(|main| main.helix.clone()),
            chat: Chat::default(),
            directory,
            active,
        };
        let sender = Sender {
            kit: self.kit.clone(),
            endpoints: self.endpoints.clone(),
            main,
            channel_id,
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
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

impl Mapping {
    async fn take(&mut self, incoming: Incoming, sink: &SourceSink) {
        let out = match incoming {
            Incoming::Connected => return sink.connected(),
            Incoming::Failed(error) => {
                log::warn!("code={} part=chat", error.code.as_str());
                return sink.failed(error);
            }
            Incoming::Irc(message) => {
                let (logins, ids) = chat::lookups(&message);
                self.look_up(logins, ids).await;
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
                self.look_up(eventsub::lookups(&payload), Vec::new()).await;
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

    /// Ask Helix for the users the mapping reads and does not know yet.
    async fn look_up(&mut self, logins: Vec<String>, ids: Vec<String>) {
        let Some(helix) = &self.helix else {
            return;
        };
        let logins: Vec<String> = logins
            .into_iter()
            .filter(|login| !login.is_empty() && !self.directory.knows_login(login))
            .collect();
        if !logins.is_empty() {
            if let Ok(found) = helix.users(&logins, false).await {
                for (login, user) in found {
                    self.directory.add_login(&login, user);
                }
            }
        }
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|id| !id.is_empty() && !self.directory.knows_id(id))
            .collect();
        if !ids.is_empty() {
            if let Ok(found) = helix.users(&ids, true).await {
                for (id, user) in found {
                    self.directory.add_id(&id, user);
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
                let result = account
                    .helix
                    .send_chat(channel_id, &account.account.user_id, text)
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
        main.helix
            .send_chat(channel_id, &main.account.user_id, text)
            .await
    }
}
