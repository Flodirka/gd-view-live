//! A running YouTube API source: the account check, the broadcast lookup,
//! the chat read, the mapping and the send.
//!
//! The lookup runs at each start. The source reads the channel the user gave
//! the app access to at the Google sign-in: it takes that channel from the
//! API, saves its name as the source's field and finds its live broadcast
//! and chat. Only a development build (feature `dev-read-other-channel`)
//! reads another channel, with no sending.
//!
//! The chat is read from the stream endpoint (`liveChatMessages.streamList`); when the
//! stream fails for another reason than the chat or the quota, the source
//! polls `liveChatMessages.list` for five minutes and then tries the stream
//! again, as 0.2.7 does (`youtube.html` 3740-4280). Polling waits at least
//! the interval the API asks for. The first answer is the chat's backlog:
//! it sets the start point and sends nothing but deletions.

use crate::api::{camel_keys, Api, Endpoints, OwnChannel};
use crate::chat::{self, ChatSettings, Context, NewItems, Out};
#[cfg(feature = "dev-read-other-channel")]
use crate::input;
use crate::jsonstream::JsonStream;
use crate::stickers::{self, Stickers};
use crate::stream::{StreamState, POLL_INTERVAL};
use crate::{ADAPTER_ID, WRITE_SCOPE};
use gdv_core::adapter::{
    AccountRole, ApiSignin, Engine, PostingAccount, SendFlags, Source, SourceHandle, SourceId,
    SourceInput, SourceMode, SourceSink,
};
use gdv_core::stream::{StreamEdit, StreamEditField, StreamFields, StreamOperation};
use gdv_core::transport::backoff::Backoff;
use gdv_core::{CoreError, CoreErrorCode, Kit};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// How long the source polls after the stream failed (`LIVE_CHAT_STREAM_RECHECK_MS`).
const STREAM_RECHECK: Duration = Duration::from_secs(5 * 60);
/// Wait before the stream opens again after it ended normally.
const STREAM_REOPEN: Duration = Duration::from_secs(2);
/// A stream that sends nothing this long is lost.
const STREAM_IDLE: Duration = Duration::from_secs(120);
/// Poll intervals while the chat is quiet (`QUIET_CHAT_*`, `youtube.html` 707-711).
const QUIET_MIN: Duration = Duration::from_millis(2500);
const QUIET_BACKOFF: Duration = Duration::from_secs(5);
const QUIET_IDLE: Duration = Duration::from_secs(8);
/// The poll interval when the API names none.
const DEFAULT_POLL: Duration = Duration::from_secs(5);
/// Back-off after a lost read, and after a used-up quota.
const RETRY_BASE: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);
const QUOTA_RETRY: Duration = Duration::from_secs(30 * 60);

type SendRequest = (String, SendFlags, oneshot::Sender<Result<(), CoreError>>);

/// Start a source. Its work runs in a task of the core runtime.
pub fn start(
    kit: Kit,
    endpoints: Endpoints,
    signin: ApiSignin,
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
    let stream = Arc::new(StreamState::new(kit.clone(), endpoints.clone(), signin));
    let source = YouTubeSource {
        handle: handle.clone(),
        sink: sink.clone(),
        stream: Arc::clone(&stream),
    };
    let run = Run {
        kit,
        endpoints,
        signin,
        sink,
        handle,
        stream,
    };
    tokio::spawn(run.main(input, send_rx));
    Box::new(source)
}

/// The source the core holds.
struct YouTubeSource {
    handle: SourceHandle,
    sink: SourceSink,
    stream: Arc<StreamState>,
}

impl Source for YouTubeSource {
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
    fn stream_poll_interval(&self) -> Option<Duration> {
        self.stream.readable().then_some(POLL_INTERVAL)
    }
    fn refresh_stream(&self) -> StreamOperation<StreamFields> {
        let stream = Arc::clone(&self.stream);
        Box::pin(async move { stream.refresh().await })
    }
    fn edit_stream(&self, edit: StreamEdit) -> StreamOperation<()> {
        let (stream, sink) = (Arc::clone(&self.stream), self.sink.clone());
        Box::pin(async move {
            sink.stream_state(stream.edit(edit).await?);
            Ok(())
        })
    }
}

struct Run {
    kit: Kit,
    endpoints: Endpoints,
    signin: ApiSignin,
    sink: SourceSink,
    handle: SourceHandle,
    stream: Arc<StreamState>,
}

/// The API with the main account's current token.
#[derive(Clone)]
struct Tokens {
    kit: Kit,
    endpoints: Endpoints,
    signin: ApiSignin,
}

impl Tokens {
    async fn api(&self) -> Result<(Api, Vec<String>), CoreError> {
        let token = self
            .kit
            .credentials
            .fresh_api_token(ADAPTER_ID, AccountRole::Main, self.signin)
            .await?
            .ok_or_else(|| CoreError::new(CoreErrorCode::SessionMissing))?;
        Ok((
            Api {
                endpoints: self.endpoints.clone(),
                token: token.access_token,
            },
            token.scopes,
        ))
    }
}

/// The broadcast a start found.
struct Live {
    video_id: String,
    chat_id: String,
    /// Another channel's chat, read in a development build: no sending.
    read_only: bool,
}

impl Run {
    async fn main(self, input: SourceInput, mut send_rx: mpsc::UnboundedReceiver<SendRequest>) {
        let stopped = self.handle.stopped();
        tokio::pin!(stopped);
        let tokens = Tokens {
            kit: self.kit.clone(),
            endpoints: self.endpoints.clone(),
            signin: self.signin,
        };
        let sticker_list = Arc::new(OnceLock::new());
        let download = self.kit.settings.flag(stickers::SETTING).then(|| {
            let (url, list) = (self.endpoints.stickers.clone(), Arc::clone(&sticker_list));
            tokio::spawn(async move {
                if let Some(found) = stickers::download(&url).await {
                    let _ = list.set(found);
                }
            })
        });
        let mut missing = Backoff::new(RETRY_BASE, RETRY_MAX);
        'session: loop {
            let live = tokio::select! {
                biased;
                _ = &mut stopped => break,
                live = self.wait_for_live(&tokens, &input) => match live {
                    Ok(live) => live,
                    Err(error) => {
                        self.sink.failed(error);
                        break;
                    }
                },
            };
            let (chat_id, read_only) = (live.chat_id.clone(), live.read_only);
            let reader = Reader {
                tokens: tokens.clone(),
                kit: self.kit.clone(),
                sink: self.sink.clone(),
                live,
                page: None,
                backlog: true,
                last: NewItems::default(),
                empty_polls: 0,
                stickers: Arc::clone(&sticker_list),
            };
            let reader = reader.run();
            tokio::pin!(reader);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut stopped => break 'session,
                    error = &mut reader => {
                        if error.code != CoreErrorCode::StreamNotLive {
                            self.sink.failed(error);
                            break 'session;
                        }
                        // A stale chat id requires a new broadcast lookup and fresh page cursor.
                        self.sink.lost(CoreError::new(CoreErrorCode::ChatNotReady));
                        tokio::select! {
                            _ = &mut stopped => break 'session,
                            _ = self.sink.wait_to_retry(missing.next_delay()) => break,
                        }
                    }
                    request = send_rx.recv() => match request {
                        Some((_, _, reply)) if read_only => {
                            let _ = reply.send(Err(CoreError::new(CoreErrorCode::ChannelMismatch)));
                        }
                        Some((text, _flags, reply)) => {
                            let (tokens, chat_id) = (tokens.clone(), chat_id.clone());
                            tokio::spawn(async move {
                                let _ = reply.send(send(&tokens, &chat_id, &text).await);
                            });
                        }
                        None => break 'session,
                    },
                }
            }
        }
        if let Some(download) = download {
            download.abort();
        }
    }

    /// A session owns its channel lookup. Never carry a video or chat into a new start.
    async fn wait_for_live(&self, tokens: &Tokens, input: &SourceInput) -> Result<Live, CoreError> {
        let mut retry = Backoff::new(RETRY_BASE, RETRY_MAX);
        let mut channel = None;
        loop {
            let error = match self.setup(tokens, input, &mut channel).await {
                Ok(live) => return Ok(live),
                Err(error) => error,
            };
            let wait = match error.code {
                CoreErrorCode::StreamNotLive
                | CoreErrorCode::ChatNotReady
                | CoreErrorCode::ConnectFailed
                | CoreErrorCode::ConnectionLost
                | CoreErrorCode::RateLimited => retry.next_delay(),
                CoreErrorCode::QuotaExceeded => QUOTA_RETRY,
                CoreErrorCode::HttpStatus
                    if matches!(error.data["status"].as_u64(), Some(408 | 429 | 500..=599)) =>
                {
                    retry.next_delay()
                }
                _ => return Err(error),
            };
            self.sink.lost(error);
            self.sink.wait_to_retry(wait).await;
        }
    }

    async fn setup(
        &self,
        tokens: &Tokens,
        input: &SourceInput,
        channel: &mut Option<OwnChannel>,
    ) -> Result<Live, CoreError> {
        self.sink.progress("credentials");
        let (api, _) = tokens
            .api()
            .await
            .inspect_err(|e| self.sink.step_failed("credentials", e))?;
        let own = if let Some(own) = channel.as_ref() {
            own
        } else {
            self.sink.progress("channel");
            let own = api
                .own_channel()
                .await
                .and_then(|item| item.ok_or_else(|| CoreError::new(CoreErrorCode::SessionExpired)))
                .inspect_err(|e| self.sink.step_failed("channel", e))?;
            self.handle
                .set_posting_account(Some(PostingAccount::new(&own.id, &own.title)));
            let name = SourceInput::Username(own.name());
            if *input != name && !cfg!(feature = "dev-read-other-channel") {
                self.sink.bound(name);
            }
            channel.insert(own)
        };
        #[cfg(feature = "dev-read-other-channel")]
        if let Some(other) = input::channel(input).ok().filter(|name| !own.is(name)) {
            return self.read_other(&api, &other, &own.id).await;
        }
        self.sink.progress("broadcast");
        let videos = api
            .own_live_videos(&self.sink)
            .await
            .inspect_err(|e| self.sink.step_failed("broadcast", e))?;
        if videos.is_empty() {
            return Err(CoreError::new(CoreErrorCode::StreamNotLive));
        }
        for video_id in videos {
            match self.live(&api, video_id, &own.id, false).await {
                Err(error)
                    if matches!(
                        error.code,
                        CoreErrorCode::StreamNotLive | CoreErrorCode::ChatNotReady
                    ) =>
                {
                    continue
                }
                result => return result,
            }
        }
        Err(CoreError::new(CoreErrorCode::ChatNotReady))
    }

    /// Development builds only: read the live chat of another channel than
    /// the signed-in one. Sending and the title edit are off.
    #[cfg(feature = "dev-read-other-channel")]
    async fn read_other(&self, api: &Api, name: &str, own_id: &str) -> Result<Live, CoreError> {
        let channel_id = api
            .channel_id(name)
            .await?
            .ok_or_else(gdv_core::adapter::not_a_channel)?;
        let video_id = api
            .live_video_of(&channel_id)
            .await?
            .ok_or_else(|| CoreError::new(CoreErrorCode::StreamNotLive))?;
        self.live(api, video_id, own_id, true).await
    }

    /// The broadcast's chat, and the stream access for its owner.
    async fn live(
        &self,
        api: &Api,
        video_id: String,
        own_id: &str,
        read_only: bool,
    ) -> Result<Live, CoreError> {
        self.sink.progress("video");
        let video = api
            .video(&video_id)
            .await
            .and_then(|item| item.ok_or_else(|| CoreError::new(CoreErrorCode::StreamNotLive)))
            .inspect_err(|e| self.sink.step_failed("video", e))?;
        let chat_id = video
            .pointer("/liveStreamingDetails/activeLiveChatId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| CoreError::new(CoreErrorCode::ChatNotReady))
            .inspect_err(|e| self.sink.step_failed("active_chat", e))?
            .to_string();
        let owner = !read_only
            && video.pointer("/snippet/channelId").and_then(Value::as_str) == Some(own_id);
        if !owner && !read_only {
            return Err(CoreError::new(CoreErrorCode::ChannelMismatch));
        }
        self.stream.set_access(video_id.clone(), owner);
        Ok(Live {
            video_id,
            chat_id,
            read_only,
        })
    }
}

/// Post one message to the broadcast's chat. A token without the write
/// scope answers `session_expired` with the scope it lacks.
async fn send(tokens: &Tokens, chat_id: &str, text: &str) -> Result<(), CoreError> {
    let (api, scopes) = tokens.api().await?;
    if !scopes.iter().any(|scope| scope == WRITE_SCOPE) {
        return Err(CoreError::with_data(
            CoreErrorCode::SessionExpired,
            json!({ "missing_scope": WRITE_SCOPE }),
        ));
    }
    api.insert(chat_id, text).await
}

/// What a chat read ended with.
enum Next {
    /// Read again after this wait.
    After(Duration),
    /// The source cannot go on.
    Stop(CoreError),
}

/// The chat read of one source.
struct Reader {
    tokens: Tokens,
    kit: Kit,
    sink: SourceSink,
    live: Live,
    page: Option<String>,
    /// The next answer is the chat's backlog.
    backlog: bool,
    /// The items taken so far.
    last: NewItems,
    empty_polls: u32,
    /// Super Sticker images, once the download ends.
    stickers: Arc<OnceLock<Stickers>>,
}

impl Reader {
    async fn run(mut self) -> CoreError {
        let mut poll_until: Option<Instant> = None;
        let mut lost = Backoff::new(RETRY_BASE, RETRY_MAX);
        let mut previous = None;
        let mut failure = None;
        loop {
            let polling = poll_until.is_some_and(|until| Instant::now() < until);
            let step = if polling { "chat_poll" } else { "chat_stream" };
            if previous != Some(step) {
                self.sink.progress(step);
                previous = Some(step);
            }
            let result = if polling {
                self.poll().await
            } else {
                poll_until = None;
                self.stream().await
            };
            let next = match result {
                Ok(wait) => {
                    failure = None;
                    lost.reset();
                    Next::After(wait)
                }
                Err(error) => {
                    if failure != Some((step, error.code)) {
                        self.sink.step_failed(step, &error);
                        failure = Some((step, error.code));
                    }
                    self.failed(error, polling, &mut poll_until, &mut lost)
                }
            };
            match next {
                Next::After(wait) if failure.is_some() => self.sink.wait_to_retry(wait).await,
                Next::After(wait) => tokio::time::sleep(wait).await,
                Next::Stop(error) => {
                    if error.code == CoreErrorCode::LiveChatEnded {
                        self.sink.stream_state(StreamFields {
                            live: Some(false),
                            ..StreamFields::default()
                        });
                    }
                    return error;
                }
            }
        }
    }

    /// What to do after a failed read.
    fn failed(
        &mut self,
        error: CoreError,
        polling: bool,
        poll_until: &mut Option<Instant>,
        lost: &mut Backoff,
    ) -> Next {
        match error.code {
            CoreErrorCode::LiveChatEnded
            | CoreErrorCode::SessionExpired
            | CoreErrorCode::SessionMissing
            | CoreErrorCode::ClientIdMissing => Next::Stop(error),
            CoreErrorCode::StreamNotLive => Next::Stop(error),
            CoreErrorCode::QuotaExceeded => {
                self.sink.lost(error);
                Next::After(QUOTA_RETRY)
            }
            CoreErrorCode::RateLimited => {
                let wait = error.data["retry_after"]
                    .as_u64()
                    .map(Duration::from_secs)
                    .unwrap_or_else(|| lost.next_delay());
                self.sink.lost(error);
                Next::After(wait)
            }
            _ => {
                self.sink.lost(error);
                if !polling {
                    // The stream failed: poll for a while, then try it again.
                    *poll_until = Some(Instant::now() + STREAM_RECHECK);
                }
                Next::After(lost.next_delay())
            }
        }
    }

    /// Read the chat stream until it ends.
    async fn stream(&mut self) -> Result<Duration, CoreError> {
        let (api, _) = self.tokens.api().await?;
        let mut body = api
            .chat_stream(&self.live.chat_id, self.page.as_deref())
            .await?;
        let mut answered = false;
        let mut parts = JsonStream::default();
        while let Some(part) = body.chunk(STREAM_IDLE).await? {
            let answers = parts
                .push(&part)
                .ok_or_else(|| CoreError::new(CoreErrorCode::ProtocolError))?;
            for answer in answers {
                if let Some(error) = answer.get("error") {
                    let status = error.get("code").and_then(Value::as_u64).unwrap_or(0);
                    return Err(crate::api::error_of(status as u16, &answer));
                }
                let answer = camel_keys(answer);
                if !answered && answer.get("offlineAt").is_none() {
                    self.sink.connected();
                    answered = true;
                }
                self.take(&answer);
                if answer.get("offlineAt").is_some() {
                    return Err(CoreError::new(CoreErrorCode::LiveChatEnded));
                }
            }
        }
        if !answered {
            return Err(CoreError::new(CoreErrorCode::ConnectionLost));
        }
        Ok(STREAM_REOPEN)
    }

    /// One poll; the wait before the next.
    async fn poll(&mut self) -> Result<Duration, CoreError> {
        let (api, _) = self.tokens.api().await?;
        let answer = api
            .chat_page(&self.live.chat_id, self.page.as_deref())
            .await?;
        if answer.get("offlineAt").is_none() {
            self.sink.connected();
        }
        let count = self.take(&answer);
        if answer.get("offlineAt").is_some() {
            return Err(CoreError::new(CoreErrorCode::LiveChatEnded));
        }
        self.empty_polls = if count == 0 { self.empty_polls + 1 } else { 0 };
        let asked = answer
            .get("pollingIntervalMillis")
            .and_then(Value::as_u64)
            .map(Duration::from_millis)
            .unwrap_or(DEFAULT_POLL);
        let floor = match self.empty_polls {
            0 => Duration::ZERO,
            1..=2 => QUIET_MIN,
            3..=9 => QUIET_BACKOFF,
            _ => QUIET_IDLE,
        };
        Ok(asked.max(floor))
    }

    /// Map the new items of one answer; the count of items it held.
    fn take(&mut self, answer: &Value) -> usize {
        self.sink.chat_response();
        if let Some(page) = answer.get("nextPageToken").and_then(Value::as_str) {
            self.page = Some(page.to_string());
        }
        let items = answer
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Any answer ends the backlog, an empty one too (`youtube.html`
        // 4811-4813: an answer with fewer items than a full page).
        let backlog = std::mem::replace(&mut self.backlog, false);
        if backlog {
            self.sink.progress("first_response");
        }
        if items.is_empty() {
            return 0;
        }
        let settings = ChatSettings::read(&self.kit.settings);
        let (texts, video_id) = (self.kit.payload_texts.clone(), self.live.video_id.clone());
        let (list, none) = (Arc::clone(&self.stickers), Stickers::new());
        let ctx = Context {
            settings: &settings,
            texts: &texts,
            // Shorts is a source setting of its own, not the saved field.
            shorts: false,
            video_id: &video_id,
            stickers: list.get().unwrap_or(&none),
        };
        for item in &items {
            for out in self.new_payloads(item, backlog, &ctx) {
                match out {
                    Out::Message(payload) => self.sink.push(payload),
                    Out::Delete(data) => self.sink.delete(data),
                }
            }
        }
        items.len()
    }

    /// The payloads of one item that were not sent yet. A deletion always
    /// goes out; the rest only for an item newer than the last one taken.
    fn new_payloads(&mut self, item: &Value, backlog: bool, ctx: &Context) -> Vec<Out> {
        let out = chat::map(item, ctx);
        if out.iter().all(|out| matches!(out, Out::Delete(_))) && !out.is_empty() {
            return out;
        }
        if !self.last.take(item) {
            return Vec::new();
        }
        // The backlog sets the start point and sends nothing.
        if backlog {
            return Vec::new();
        }
        out
    }
}
