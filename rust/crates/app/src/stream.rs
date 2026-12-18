//! State and CoreHandle commands for Stream and Current stream.

use gdv_core::htmltag::{get_attrs, parse_attr, scan, TagSink};
use gdv_core::{
    CoreError, CoreErrorCode, CoreEvent, CoreHandle, SendResult, SourceId, SourceInfo, SourceState,
    StreamEdit, StreamEditField, StreamSnapshot, StreamSource, StreamSubscription,
};
use serde_json::Value;
use std::collections::VecDeque;
use tokio::sync::broadcast::error::RecvError;

const HISTORY_LIMIT: usize = 1_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MessageId(pub u64);

#[derive(Debug)]
pub struct ChatMessage {
    pub id: MessageId,
    pub source: Option<SourceId>,
    pub author: String,
    /// Plain content for copying and search. The dock payload retains rich content.
    pub text: String,
    /// Text and image parts when the content holds an image, else empty.
    pub parts: Vec<ContentPart>,
    pub payload: Value,
    pub received_at: std::time::SystemTime,
    pub pinned: bool,
    search_text: String,
}

#[derive(Debug)]
pub enum ChatRow {
    Message(ChatMessage),
    /// Lost entries in the shared event ring. Their types are unknown.
    Skipped(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    All,
    One(SourceId),
}

#[derive(Debug)]
pub struct Reply {
    pub message: MessageId,
    pub mention: String,
    pub source: SourceId,
    pub quote: String,
    parent: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComposeError {
    Empty,
    NoWritableSource,
}

pub struct SendRequest {
    sources: Vec<SourceId>,
    text: String,
    parent: Option<String>,
}

impl SendRequest {
    pub async fn send(self, core: &CoreHandle) -> Vec<(SourceId, Result<SendResult, CoreError>)> {
        core.send_to_channels(&self.sources, &self.text, self.parent)
            .await
    }
}

pub struct EditRequest {
    source: SourceId,
    edit: StreamEdit,
}

impl EditRequest {
    /// The displayed fields still come from the core's confirmed snapshot.
    pub async fn save(self, core: &CoreHandle) -> Result<(), CoreError> {
        core.stream_edit(self.source, self.edit).await
    }
}

pub struct StreamModel {
    history: VecDeque<ChatRow>,
    history_limit: usize,
    pub filters: Vec<gdv_core::stream_filters::Rule>,
    next_id: u64,
    search: String,
    follow: bool,
    new_messages: u64,
    reply: Option<Reply>,
    sources: Vec<SourceInfo>,
    snapshot: Option<StreamSnapshot>,
}

impl Default for StreamModel {
    fn default() -> Self {
        Self::new(HISTORY_LIMIT)
    }
}

impl StreamModel {
    pub fn new(history_limit: usize) -> Self {
        Self {
            history: VecDeque::new(),
            history_limit: history_limit.max(1),
            filters: Vec::new(),
            next_id: 0,
            search: String::new(),
            follow: true,
            new_messages: 0,
            reply: None,
            sources: Vec::new(),
            snapshot: None,
        }
    }

    /// Pinned messages first, then the remaining rows in arrival order.
    /// Search preserves message identities and does not change retained history.
    pub fn rows(&self) -> impl Iterator<Item = &ChatRow> {
        let matches = |row: &&ChatRow| match row {
            ChatRow::Message(message) => {
                message.search_text.contains(&self.search)
                    && gdv_core::stream_filters::visible(
                        &self.filters,
                        message.source.map(|id| id.0),
                        &message.payload,
                        false,
                    )
            }
            ChatRow::Skipped(_) => true,
        };
        self.history
            .iter()
            .filter(|row| matches!(row, ChatRow::Message(message) if message.pinned))
            .chain(
                self.history
                    .iter()
                    .filter(|row| !matches!(row, ChatRow::Message(message) if message.pinned)),
            )
            .filter(matches)
    }

    pub fn clear_chat(&mut self) {
        self.history.clear();
        self.new_messages = 0;
    }

    pub fn set_search(&mut self, query: &str) {
        self.search = query.trim().to_lowercase();
    }

    pub fn toggle_pin(&mut self, id: MessageId) -> bool {
        let Some(message) = self.history.iter_mut().find_map(|row| match row {
            ChatRow::Message(message) if message.id == id => Some(message),
            _ => None,
        }) else {
            return false;
        };
        message.pinned = !message.pinned;
        true
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    pub fn set_follow(&mut self, follow: bool) {
        self.follow = follow;
        if follow {
            self.new_messages = 0;
        }
    }

    pub fn new_messages(&self) -> u64 {
        self.new_messages
    }

    pub fn sources(&self) -> &[SourceInfo] {
        &self.sources
    }

    pub fn writable_sources(&self) -> impl Iterator<Item = SourceId> + '_ {
        self.sources
            .iter()
            .filter(|source| source.can_send)
            .map(|source| source.id)
    }

    pub fn snapshot(&self) -> Option<&StreamSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn current_stream(&self, source: SourceId) -> Option<&StreamSource> {
        self.snapshot()?
            .sources
            .iter()
            .find(|row| row.source_id == source)
    }

    pub fn reply(&self) -> Option<&Reply> {
        self.reply.as_ref()
    }

    pub fn begin_reply(&mut self, id: MessageId) -> Option<Target> {
        let message = self.history.iter().find_map(|row| match row {
            ChatRow::Message(message) if message.id == id => Some(message),
            _ => None,
        })?;
        let mention = field(&message.payload, "username").trim();
        let mention = if mention.is_empty() {
            message.author.trim()
        } else {
            mention
        };
        let mention = mention.trim_start_matches('@');
        if mention.is_empty() {
            return None;
        }
        let source = message.source?;
        let target = Target::One(source);
        self.reply = Some(Reply {
            message: id,
            source,
            parent: gdv_core::runner::platform_message_id(&message.payload).or_else(|| {
                message.payload["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            }),
            quote: message.text.chars().take(100).collect(),
            mention: mention.to_owned(),
        });
        Some(target)
    }

    pub fn cancel_reply(&mut self) {
        self.reply = None;
    }

    pub fn prepare_send(&self, target: Target, text: &str) -> Result<SendRequest, ComposeError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ComposeError::Empty);
        }
        let target = self
            .reply()
            .map_or(target, |reply| Target::One(reply.source));
        let sources: Vec<_> = self
            .writable_sources()
            .filter(|id| match target {
                Target::All => true,
                Target::One(target) => *id == target,
            })
            .collect();
        if sources.is_empty() {
            return Err(ComposeError::NoWritableSource);
        }
        let text = self.reply().map_or_else(
            || text.to_owned(),
            |reply| format!("@{} {text}", reply.mention),
        );
        Ok(SendRequest {
            sources,
            text,
            parent: self.reply().and_then(|r| r.parent.clone()),
        })
    }

    pub fn prepare_edit(
        &self,
        source: SourceId,
        edit: StreamEdit,
    ) -> Result<EditRequest, CoreError> {
        let source_info = self
            .sources
            .iter()
            .find(|info| info.id == source)
            .ok_or_else(|| CoreError::new(CoreErrorCode::SourceMissing))?;
        let allowed = self
            .current_stream(source)
            .map(|row| row.stream.edit.as_slice());
        if source_info.state != SourceState::Connected
            || !allowed.is_some_and(|fields| {
                (edit.title.is_some() || edit.category.is_some())
                    && (edit.title.is_none() || fields.contains(&StreamEditField::Title))
                    && (edit.category.is_none() || fields.contains(&StreamEditField::Category))
            })
        {
            return Err(CoreError::new(CoreErrorCode::StreamEditRefused));
        }
        Ok(EditRequest { source, edit })
    }

    fn set_snapshot(&mut self, snapshot: StreamSnapshot) -> bool {
        if self
            .snapshot()
            .is_some_and(|current| current.revision >= snapshot.revision)
        {
            return false;
        }
        self.snapshot = Some(snapshot);
        true
    }

    fn push(&mut self, row: ChatRow) {
        if self.history.len() == self.history_limit {
            self.history.pop_front();
        }
        self.history.push_back(row);
    }

    pub fn apply(&mut self, update: StreamUpdate) -> Option<Change> {
        match update {
            StreamUpdate::Message { source, payload } => {
                let content = field(&payload, "chatmessage");
                let has_event = payload["event"].as_bool() == Some(true)
                    || !field(&payload, "event").is_empty();
                if content.is_empty() && field(&payload, "contentimg").is_empty() && !has_event {
                    return None;
                }
                let (text, parts) = if payload["textonly"].as_bool() == Some(true) {
                    (content.to_owned(), Vec::new())
                } else {
                    let parts = content_parts(content);
                    let text = plain_text(&parts);
                    let images = parts
                        .iter()
                        .any(|part| matches!(part, ContentPart::Image { .. }));
                    (text, if images { parts } else { Vec::new() })
                };
                let author = field(&payload, "chatname").to_owned();
                let search_text = format!("{author} {text}").to_lowercase();
                let id = MessageId(self.next_id);
                self.next_id += 1;
                self.push(ChatRow::Message(ChatMessage {
                    id,
                    source,
                    author,
                    text,
                    parts,
                    payload,
                    pinned: false,
                    search_text,
                    received_at: std::time::SystemTime::now(),
                }));
                if !self.follow {
                    self.new_messages = self.new_messages.saturating_add(1);
                }
                Some(Change::Chat)
            }
            StreamUpdate::Sources(sources) => {
                self.sources = sources;
                Some(Change::Sources)
            }
            StreamUpdate::Snapshot(snapshot) => {
                self.set_snapshot(snapshot).then_some(Change::Stream)
            }
            StreamUpdate::Resync {
                sources,
                snapshot,
                skipped,
            } => {
                if skipped > 0 {
                    self.push(ChatRow::Skipped(skipped));
                }
                self.sources = sources;
                self.set_snapshot(snapshot);
                Some(Change::Resynced)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Change {
    Chat,
    Sources,
    Stream,
    Resynced,
}

pub enum StreamUpdate {
    Message {
        source: Option<SourceId>,
        payload: Value,
    },
    Sources(Vec<SourceInfo>),
    Snapshot(StreamSnapshot),
    Resync {
        sources: Vec<SourceInfo>,
        snapshot: StreamSnapshot,
        skipped: u64,
    },
}

pub struct StreamFeed {
    core: CoreHandle,
    events: StreamSubscription,
}

impl StreamFeed {
    /// Keep a feed while Stream consumes core state. Dropping it releases polling demand.
    pub async fn attach(core: CoreHandle) -> Result<(Self, StreamUpdate), CoreError> {
        let events = core.subscribe_stream();
        let feed = Self { core, events };
        let initial = feed.resync(0).await?;
        Ok((feed, initial))
    }

    /// The caller can await an update without borrowing the model.
    pub async fn next(&mut self) -> Result<Option<StreamUpdate>, CoreError> {
        loop {
            let update = match self.events.recv().await {
                Ok(CoreEvent::Message { source_id, payload }) => StreamUpdate::Message {
                    source: source_id.map(SourceId),
                    payload,
                },
                Ok(CoreEvent::SourcesChanged | CoreEvent::SourceState { .. }) => {
                    // These events have no revision. The current list also handles
                    // queued state events from before a resync.
                    StreamUpdate::Sources(self.core.sources().await?)
                }
                Ok(CoreEvent::StreamSnapshot { snapshot }) => StreamUpdate::Snapshot(snapshot),
                Ok(_) => continue,
                Err(RecvError::Lagged(count)) => self.resync(count).await?,
                Err(RecvError::Closed) => return Ok(None),
            };
            return Ok(Some(update));
        }
    }

    async fn resync(&self, skipped: u64) -> Result<StreamUpdate, CoreError> {
        let sources = self.core.sources().await?;
        let snapshot = self.core.stream_snapshot().await?;
        Ok(StreamUpdate::Resync {
            sources,
            snapshot,
            skipped,
        })
    }
}

fn field<'a>(payload: &'a Value, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// A piece of rich chat content: text, or an image with its text label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentPart {
    Text(String),
    Image { source: String, label: String },
}

/// The text and image parts of rich content, in order. Entities are decoded;
/// `<br>` is a line break; other tags keep only their text.
fn content_parts(html: &str) -> Vec<ContentPart> {
    #[derive(Default)]
    struct Parts(Vec<ContentPart>);

    impl Parts {
        fn push_text(&mut self, text: &str) {
            match self.0.last_mut() {
                Some(ContentPart::Text(last)) => last.push_str(text),
                _ => self.0.push(ContentPart::Text(text.to_owned())),
            }
        }
    }

    impl TagSink for Parts {
        fn text(&mut self, text: &str) {
            self.push_text(&decode_entities(text));
        }

        fn tag(&mut self, name: &str, html: &str, closing: bool) {
            if closing {
                return;
            }
            match name {
                "br" => self.push_text("\n"),
                "img" => {
                    let attrs = parse_attr(&get_attrs(html).0);
                    let value = |attr: &str| {
                        attrs
                            .iter()
                            .find(|(name, value)| name == attr && !value.is_empty())
                            .map(|(_, value)| decode_entities(value))
                    };
                    self.0.push(ContentPart::Image {
                        source: value("src").unwrap_or_default(),
                        label: value("alt").or_else(|| value("title")).unwrap_or_default(),
                    });
                }
                _ => {}
            }
        }
    }

    let mut parts = Parts::default();
    scan(html, &mut parts);
    parts.0
}

/// The text of content parts, with each image as its label.
fn plain_text(parts: &[ContentPart]) -> String {
    parts
        .iter()
        .map(|part| match part {
            ContentPart::Text(text) => text.as_str(),
            ContentPart::Image { label, .. } => label.as_str(),
        })
        .collect()
}

fn decode_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut chunks = text.split('&');
    decoded.push_str(chunks.next().unwrap_or_default());
    for chunk in chunks {
        if let Some((entity, rest)) = chunk.split_once(';') {
            if let Some(ch) = decode_entity(entity) {
                decoded.push(ch);
                decoded.push_str(rest);
                continue;
            }
        }
        decoded.push('&');
        decoded.push_str(chunk);
    }
    decoded
}

fn decode_entity(entity: &str) -> Option<char> {
    Some(match entity {
        "amp" => '&',
        "apos" | "#39" => '\'',
        "quot" => '"',
        "lt" => '<',
        "gt" => '>',
        "nbsp" => '\u{a0}',
        _ => {
            let numeric = entity.strip_prefix('#')?;
            let number = match numeric.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => numeric.parse().ok()?,
            };
            char::from_u32(number)?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::{CoreCommand, SourceInput, SourceMode, StreamCapabilities, StreamFields};
    use serde_json::json;
    use tokio::sync::{broadcast, mpsc};

    fn source(id: u64, connected: bool) -> SourceInfo {
        SourceInfo {
            id: SourceId(id),
            label: String::new(),
            adapter_id: "fixture".into(),
            mode: SourceMode::Api,
            engine: None,
            input: SourceInput::Username("fixture".into()),
            state: if connected {
                SourceState::Connected
            } else {
                SourceState::Stopped
            },
            enabled: true,
            send: true,
            can_send: connected,
        }
    }

    fn snapshot(revision: u64, can_edit: bool) -> StreamSnapshot {
        StreamSnapshot {
            revision,
            viewers_total: 0,
            partial: true,
            sources: vec![StreamSource {
                source_id: SourceId(1),
                adapter_id: "fixture".into(),
                stream: StreamCapabilities {
                    edit: if can_edit {
                        vec![StreamEditField::Title]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                },
                fields: StreamFields {
                    viewers: Some(0),
                    ..Default::default()
                },
            }],
        }
    }

    fn message(text: &str) -> StreamUpdate {
        StreamUpdate::Message {
            source: Some(SourceId(1)),
            payload: json!({
                "adapter": "fixture",
                "chatname": "Viewer",
                "username": "viewer_login",
                "meta": {"messageId":"parent-a"},
                "chatmessage": text,
                "nameColor": "#123456",
                "chatbadges": [{"type":"img", "src":"https://example.test/badge.png"}],
                "event": "test_event"
            }),
        }
    }

    #[test]
    fn chat_preserves_metadata_searches_rendered_text_and_keeps_history_bounded() {
        let mut model = StreamModel::new(3);
        model.apply(message("one"));
        model.apply(message(
            "two <img alt='Wave' src='https://example.test/emote.png'> &amp; more",
        ));
        let row_id = match model.rows().last().unwrap() {
            ChatRow::Message(message) => {
                assert_eq!(message.text, "two Wave & more");
                assert_eq!(
                    message.parts,
                    [
                        ContentPart::Text("two ".into()),
                        ContentPart::Image {
                            source: "https://example.test/emote.png".into(),
                            label: "Wave".into(),
                        },
                        ContentPart::Text(" & more".into()),
                    ]
                );
                assert_eq!(message.source, Some(SourceId(1)));
                assert_eq!(message.payload["adapter"], "fixture");
                assert_eq!(message.payload["event"], "test_event");
                assert_eq!(message.payload["nameColor"], "#123456");
                assert_eq!(message.payload["chatbadges"][0]["type"], "img");
                message.id
            }
            _ => panic!("expected message"),
        };

        assert!(model.toggle_pin(row_id));
        model.apply(message("three"));
        assert!(matches!(model.rows().next(), Some(ChatRow::Message(row)) if row.id == row_id));

        model.set_follow(false);
        model.set_search("wAVE &");
        model.apply(message("four"));
        assert_eq!(model.new_messages(), 1);
        assert!(matches!(model.rows().next(), Some(ChatRow::Message(row)) if row.id == row_id));
        assert_eq!(model.rows().count(), 1);
        model.set_search("");
        assert_eq!(model.rows().count(), 3);
        assert!(model
            .rows()
            .all(|row| !matches!(row, ChatRow::Message(row) if row.text == "one")));
        model.set_follow(true);
        assert_eq!(model.new_messages(), 0);

        assert_eq!(
            model.apply(StreamUpdate::Message {
                source: None,
                payload: json!({"delete": {"id": 8}, "out": 4}),
            }),
            None
        );
        model.apply(StreamUpdate::Message {
            source: None,
            payload: json!({"chatmessage": "1 < 2", "textonly": true}),
        });
        assert!(model
            .rows()
            .any(|row| matches!(row, ChatRow::Message(row) if row.text == "1 < 2")));
    }

    #[test]
    fn reply_prefers_its_source_and_validation_uses_current_capabilities() {
        let mut model = StreamModel::new(8);
        model.sources = vec![source(1, true), source(2, true), source(3, false)];
        model.apply(message("hello"));
        let ChatRow::Message(row) = model.rows().next().unwrap() else {
            panic!("expected message")
        };
        assert_eq!(model.begin_reply(row.id), Some(Target::One(SourceId(1))));
        assert_eq!(model.reply().unwrap().mention, "viewer_login");

        assert_eq!(
            model.prepare_send(Target::All, "   ").err(),
            Some(ComposeError::Empty)
        );
        assert_eq!(model.reply().unwrap().quote, "hello");
        let send = model.prepare_send(Target::All, "  hello ").unwrap();
        assert_eq!(send.sources, [SourceId(1)]);
        assert_eq!(
            model
                .prepare_send(Target::One(SourceId(2)), "hello")
                .unwrap()
                .sources,
            [SourceId(1)]
        );
        assert_eq!(send.text, "@viewer_login hello");
        assert_eq!(send.parent.as_deref(), Some("parent-a"));
        model.cancel_reply();
        assert_eq!(
            model.prepare_send(Target::One(SourceId(3)), "hello").err(),
            Some(ComposeError::NoWritableSource)
        );
        assert_eq!(
            model.prepare_send(Target::All, "hello").unwrap().sources,
            [SourceId(1), SourceId(2)]
        );
        assert_eq!(
            model.prepare_send(Target::All, "hello").unwrap().text,
            "hello"
        );

        model.apply(StreamUpdate::Snapshot(snapshot(2, true)));
        model.apply(StreamUpdate::Snapshot(snapshot(1, false)));
        let stream = model.current_stream(SourceId(1)).unwrap();
        assert_eq!(stream.fields.viewers, Some(0));
        assert!(model.snapshot().unwrap().partial);
        assert!(model
            .prepare_edit(
                SourceId(1),
                StreamEdit {
                    title: Some("new".into()),
                    category: None
                }
            )
            .is_ok());
        assert_eq!(
            model
                .prepare_edit(
                    SourceId(1),
                    StreamEdit {
                        title: Some("new".into()),
                        category: Some("blocked".into())
                    }
                )
                .err()
                .unwrap()
                .code,
            CoreErrorCode::StreamEditRefused
        );
        model.apply(StreamUpdate::Snapshot(snapshot(3, false)));
        assert_eq!(
            model
                .prepare_edit(
                    SourceId(1),
                    StreamEdit {
                        title: Some("blocked".into()),
                        category: None
                    }
                )
                .err()
                .unwrap()
                .code,
            CoreErrorCode::StreamEditRefused
        );
    }

    fn fake(capacity: usize) -> (CoreHandle, mpsc::UnboundedReceiver<CoreCommand>) {
        let (events, _) = broadcast::channel(capacity);
        CoreHandle::new(events)
    }

    async fn read_views(commands: &mut mpsc::UnboundedReceiver<CoreCommand>, revision: u64) {
        let Some(CoreCommand::Sources { reply }) = commands.recv().await else {
            panic!("expected list sources")
        };
        reply
            .send(Ok(vec![source(1, true), source(2, true)]))
            .unwrap();
        let Some(CoreCommand::StreamSnapshot { reply }) = commands.recv().await else {
            panic!("expected stream snapshot")
        };
        reply.send(Ok(snapshot(revision, true))).unwrap();
    }

    #[tokio::test]
    async fn attachment_and_lag_resync_read_the_core_and_drop_stale_snapshots() {
        let (core, mut commands) = fake(2);
        let mut model = StreamModel::new(8);
        let (feed, ()) = tokio::join!(
            StreamFeed::attach(core.clone()),
            read_views(&mut commands, 4)
        );
        let (mut feed, initial) = feed.unwrap();
        model.apply(initial);

        core.emit(CoreEvent::Message {
            source_id: Some(1),
            payload: json!({"chatmessage": "missed"}),
        });
        core.emit(CoreEvent::StreamSnapshot {
            snapshot: snapshot(3, false),
        });
        core.emit(CoreEvent::Message {
            source_id: Some(1),
            payload: json!({"chatmessage": "retained"}),
        });
        let (change, ()) = tokio::join!(feed.next(), read_views(&mut commands, 5));
        assert_eq!(
            model.apply(change.unwrap().unwrap()),
            Some(Change::Resynced)
        );
        assert_eq!(model.snapshot().unwrap().revision, 5);
        assert!(matches!(model.rows().next(), Some(ChatRow::Skipped(1))));
        assert_eq!(model.apply(feed.next().await.unwrap().unwrap()), None);
        assert_eq!(
            model.apply(feed.next().await.unwrap().unwrap()),
            Some(Change::Chat)
        );
        assert_eq!(model.rows().count(), 2);
        assert!(
            matches!(model.rows().last(), Some(ChatRow::Message(row)) if row.text == "retained")
        );
    }

    #[tokio::test]
    async fn requests_preserve_send_results_and_only_request_the_authorized_edit() {
        let (core, mut commands) = fake(8);
        let mut model = StreamModel::new(8);
        model.sources = vec![source(1, true), source(2, true)];
        let request = model.prepare_send(Target::All, "test").unwrap();
        let (results, ()) = tokio::join!(request.send(&core), async {
            for id in [SourceId(1), SourceId(2)] {
                let Some(CoreCommand::Send {
                    source_id,
                    text,
                    flags,
                    reply,
                }) = commands.recv().await
                else {
                    panic!("expected send")
                };
                assert_eq!(flags.reply_parent, None);
                assert_eq!((source_id, text.as_str(), flags.bot), (id, "test", false));
                let outcome = if id == SourceId(1) {
                    Ok(SendResult {
                        accepted_parts: 1,
                        total_parts: 1,
                        remaining_text: String::new(),
                    })
                } else {
                    Err(CoreError::new(CoreErrorCode::ConnectionLost))
                };
                reply.send(outcome).unwrap();
            }
        });
        assert_eq!(results[0].1.as_ref().unwrap().accepted_parts, 1);
        assert_eq!(
            results[1].1.as_ref().unwrap_err().code,
            CoreErrorCode::ConnectionLost
        );

        model.apply(StreamUpdate::Snapshot(snapshot(1, true)));
        let changes = StreamEdit {
            title: Some("new".into()),
            category: None,
        };
        let request = model.prepare_edit(SourceId(1), changes.clone()).unwrap();
        let (result, ()) = tokio::join!(request.save(&core), async {
            let Some(CoreCommand::StreamEdit { id, edit, reply }) = commands.recv().await else {
                panic!("expected stream edit")
            };
            assert_eq!(id, SourceId(1));
            assert_eq!(edit, changes);
            reply.send(Ok(())).unwrap();
        });
        result.unwrap();
        assert_eq!(
            model.current_stream(SourceId(1)).unwrap().fields.title,
            None
        );
    }
}
