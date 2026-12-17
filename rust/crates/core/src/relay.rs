//! Local relay WebSocket (boundary B1).
//!
//! Ported from `WebSocketServer` in `desktop/main.js:7608-7840`. Text frames are
//! forwarded byte for byte: the parsed value is used only to read `join`,
//! `out` and `callback`, never to rebuild the frame.

use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, RelayStatus};
use crate::js::{js_parse_int, js_to_string, lookup, truthy, JS_SPACE};
use crate::stream::{StreamConsumer, StreamSnapshot};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Mutex};
use tokio_tungstenite::tungstenite::http::Request;
use tokio_tungstenite::tungstenite::Message;

/// Type alias for the hub handler to reduce type complexity.
type HubHandler = Arc<Mutex<dyn Fn(&Value) -> bool + Send + Sync>>;

/// New-install default from `desktop/resources/local-websocket-config.js:7`.
pub const DEFAULT_PORT: u16 = 3003;
/// Legacy port for profiles that already had the local server enabled (`:8`).
pub const LEGACY_PORT: u16 = 3000;
pub const DEFAULT_HOST: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    pub host: IpAddr,
    pub port: u16,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST,
            port: DEFAULT_PORT,
        }
    }
}

/// Resolve the bind port. Explicit CLI/environment and stored settings win;
/// otherwise a profile that had the local server enabled keeps 3000.
/// Mirrors `migrateLegacyLocalServerPort` (`desktop/main.js:7850-7859`) and
/// `resolveLocalWebSocketPort` (`local-websocket-config.js:41-61`).
pub fn resolve_port(settings: &Value, env_port: Option<u16>) -> u16 {
    if let Some(port) = env_port {
        return port;
    }
    if let Some(port) = lookup(settings, "localWebSocket.port").and_then(Value::as_u64) {
        if (1024..=65535).contains(&port) {
            return port as u16;
        }
    }
    if lookup(settings, "localWebSocket.legacyEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return LEGACY_PORT;
    }
    DEFAULT_PORT
}

/// A channel value. The JS relay uses loose equality (`client.inn == outChannel`),
/// so numeric strings and numbers compare equal, including floats.
#[derive(Debug, Clone, PartialEq)]
enum Channel {
    Num(f64),
    Str(String),
}

impl Channel {
    /// JS falsy values are stored as no channel (`client.inn` and `out` in
    /// `desktop/main.js:7619-7660`). The comparison uses truthiness at
    /// `:7699`, so keeping a falsy value as `Some` would change routing.
    fn from_value(value: &Value) -> Option<Self> {
        if !truthy(value) {
            return None;
        }
        Some(match value {
            Value::Number(number) => Self::Num(number.as_f64().unwrap_or(0.0)),
            Value::Bool(true) => Self::Num(1.0),
            Value::String(text) => Self::Str(text.clone()),
            other => Self::Str(other.to_string()),
        })
    }

    /// `parseInt(part, 10)` from `desktop/main.js:7628-7637`, plus the JS
    /// falsy rule: a parsed zero is not stored as a channel.
    fn from_path(value: &str) -> Option<Self> {
        let number = js_parse_int(value)?;
        if number == 0.0 {
            return None;
        }
        Some(Self::Num(number))
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Num(a), Self::Str(b)) | (Self::Str(b), Self::Num(a)) => {
                // Loose `==` applies ToNumber, which trims JS white space:
                // `4 == " 4 "` is true (`desktop/main.js:7700`).
                b.trim_matches(JS_SPACE)
                    .parse::<f64>()
                    .map(|number| number == *a)
                    .unwrap_or(false)
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct JoinInfo {
    room: Option<String>,
    widget: Option<String>,
    inn: Option<Channel>,
    out: Option<Channel>,
}

struct Client {
    join: JoinInfo,
    tx: mpsc::UnboundedSender<Message>,
    stream: Option<StreamConsumer>,
}

enum Input {
    Connected {
        id: u64,
        join: JoinInfo,
        tx: mpsc::UnboundedSender<Message>,
    },
    Frame {
        id: u64,
        text: String,
    },
    /// Hub publishing a frame directly (sender_id = 0 for hub).
    HubPublish {
        text: String,
    },
    ConfigureStream {
        room: String,
        demand: watch::Sender<usize>,
    },
    StreamSnapshot {
        text: String,
    },
    Disconnected {
        id: u64,
    },
    Status {
        reply: oneshot::Sender<RelayStatus>,
    },
    Shutdown,
    /// Register a hub handler that receives frames before routing.
    RegisterHubHandler {
        handler: HubHandler,
    },
}

/// A handle to a running relay. `stop` sends a shutdown command; dropping the
/// handle does not close the listener. The background runtime owns the server.
#[derive(Debug, Clone)]
pub struct RelayHandle {
    input: mpsc::UnboundedSender<Input>,
}

impl RelayHandle {
    pub(crate) fn configure_stream(&self, room: String, demand: watch::Sender<usize>) {
        let _ = self.input.send(Input::ConfigureStream { room, demand });
    }

    pub(crate) fn publish_stream(&self, event: &CoreEvent) {
        if let Ok(text) = serde_json::to_string(event) {
            let _ = self.input.send(Input::StreamSnapshot { text });
        }
    }
    pub async fn status(&self) -> RelayStatus {
        let (reply, receiver) = oneshot::channel();
        if self.input.send(Input::Status { reply }).is_err() {
            return RelayStatus {
                running: false,
                host: DEFAULT_HOST.to_string(),
                port: 0,
                clients: 0,
                widgets: vec![],
            };
        }
        receiver.await.unwrap_or(RelayStatus {
            running: false,
            host: DEFAULT_HOST.to_string(),
            port: 0,
            clients: 0,
            widgets: vec![],
        })
    }

    pub fn stop(&self) {
        let _ = self.input.send(Input::Shutdown);
    }

    /// Publish a frame from the hub directly to the relay router.
    /// The frame is routed as if sent by sender_id = 0 (hub).
    pub fn publish(&self, text: String) -> Result<(), CoreError> {
        self.input.send(Input::HubPublish { text }).map_err(|_| {
            CoreError::with_data(
                CoreErrorCode::NotRunning,
                serde_json::json!({ "operation": "publish" }),
            )
        })
    }

    /// Register a handler that intercepts frames before routing.
    /// Used by the hub to process replies/bot messages.
    pub fn register_hub_handler(&self, handler: HubHandler) -> Result<(), CoreError> {
        self.input
            .send(Input::RegisterHubHandler { handler })
            .map_err(|_| {
                CoreError::with_data(
                    CoreErrorCode::NotRunning,
                    serde_json::json!({ "operation": "register_hub_handler" }),
                )
            })
    }
}

/// Bind the relay. A port already in use returns a typed error; the caller
/// emits a `RelayError` event and keeps the rest of the core running.
pub async fn start(
    config: &RelayConfig,
    events: broadcast::Sender<CoreEvent>,
) -> Result<RelayHandle, CoreError> {
    let listener = TcpListener::bind((config.host, config.port))
        .await
        .map_err(|error| {
            let mut mapped = CoreError::from(error);
            if let Some(object) = mapped.data.as_object_mut() {
                object.insert("port".into(), serde_json::json!(config.port));
            }
            if mapped.is_port_in_use() {
                let _ = events.send(CoreEvent::RelayError {
                    code: CoreErrorCode::PortInUse,
                    port: config.port,
                });
            }
            mapped
        })?;
    let (input, receiver) = mpsc::unbounded_channel();
    let handle = RelayHandle {
        input: input.clone(),
    };
    // Port 0 asks the system for a free port; the status reports the bound one.
    let mut config = config.clone();
    config.port = listener.local_addr().map_err(CoreError::from)?.port();

    tokio::spawn(async move {
        let mut next_id = 1u64;
        loop {
            let (socket, _peer) = match listener.accept().await {
                Ok(pair) => pair,
                Err(_) => break,
            };
            let id = next_id;
            next_id += 1;
            let connection_input = input.clone();
            tokio::spawn(async move {
                on_connection(socket, id, connection_input).await;
            });
        }
    });

    tokio::spawn(async move {
        // The router owns the clients. Only this task reads or writes them,
        // so a plain map needs no lock.
        let mut clients: HashMap<u64, Client> = HashMap::new();
        let mut pending_callbacks: HashMap<String, oneshot::Sender<String>> = HashMap::new();
        let mut hub_handler: Option<HubHandler> = None;
        let mut stream: Option<(String, watch::Sender<usize>)> = None;
        let mut stream_frame = serde_json::to_string(&CoreEvent::StreamSnapshot {
            snapshot: StreamSnapshot::default(),
        })
        .expect("stream snapshot serializes");
        let mut receiver = receiver;
        while let Some(input) = receiver.recv().await {
            match input {
                Input::Connected { id, join, tx } => {
                    clients.insert(
                        id,
                        Client {
                            join,
                            tx,
                            stream: None,
                        },
                    );
                    let _ = events.send(CoreEvent::RelayStatus {
                        status: status_from(
                            &config,
                            &clients,
                            stream.as_ref().map(|(room, _)| room.as_str()),
                        ),
                    });
                }
                Input::RegisterHubHandler { handler } => {
                    hub_handler = Some(handler);
                }
                Input::ConfigureStream { room, demand } => stream = Some((room, demand)),
                Input::StreamSnapshot { text } => {
                    stream_frame = text;
                    for client in clients.values().filter(|client| client.stream.is_some()) {
                        let _ = client.tx.send(Message::Text(stream_frame.clone().into()));
                    }
                }
                Input::Disconnected { id } => {
                    clients.remove(&id);
                    let _ = events.send(CoreEvent::RelayStatus {
                        status: status_from(
                            &config,
                            &clients,
                            stream.as_ref().map(|(room, _)| room.as_str()),
                        ),
                    });
                }
                Input::Frame { id, text } => {
                    // The router is the only writer of client state. A join
                    // frame sent right after the handshake follows Connected
                    // in this channel, so it cannot be lost.
                    let needs_join = clients
                        .get(&id)
                        .map(|client| client.join.room.is_none())
                        .unwrap_or(false);
                    if needs_join {
                        if let Some(join) = parse_join(&text) {
                            if let Some(client) = clients.get_mut(&id) {
                                client.join = join;
                            }
                            let _ = events.send(CoreEvent::RelayStatus {
                                status: status_from(
                                    &config,
                                    &clients,
                                    stream.as_ref().map(|(room, _)| room.as_str()),
                                ),
                            });
                        }
                        // JS returns after the first frame of an unjoined client.
                        continue;
                    }
                    // A client frame for the hub (a reply, a bot post, a hub
                    // request) goes to the hub instead of other clients.
                    if let Ok(value) = serde_json::from_str::<Value>(&text) {
                        if let Some(subscribe) = value.get("stream_subscribe") {
                            if let (Some((room, demand)), Some(client)) =
                                (&stream, clients.get_mut(&id))
                            {
                                if client.join.room.as_ref() == Some(room) {
                                    match subscribe.as_bool() {
                                        Some(true) if client.stream.is_none() => {
                                            if client
                                                .tx
                                                .send(Message::Text(stream_frame.clone().into()))
                                                .is_ok()
                                            {
                                                client.stream = Some(StreamConsumer::new(demand));
                                            }
                                        }
                                        Some(false) => client.stream = None,
                                        _ => {}
                                    }
                                }
                            }
                            continue;
                        }
                        if crate::stream::reserved_frame(&value) {
                            continue;
                        }
                        if let Some(handler) = &hub_handler {
                            if handler.lock().await(&value) {
                                continue;
                            }
                        }
                    }
                    route(&clients, id, &text, &mut pending_callbacks);
                }
                Input::HubPublish { text } => {
                    // Hub publishes with sender_id = 0. Route to clients with in:4.
                    route(&clients, 0, &text, &mut pending_callbacks);
                }
                Input::Status { reply } => {
                    let _ = reply.send(status_from(
                        &config,
                        &clients,
                        stream.as_ref().map(|(room, _)| room.as_str()),
                    ));
                }
                Input::Shutdown => break,
            }
        }
        clients.clear();
    });

    Ok(handle)
}

/// One place that builds a running relay status from the client count.
fn status_from(
    config: &RelayConfig,
    clients: &HashMap<u64, Client>,
    room: Option<&str>,
) -> RelayStatus {
    let mut widgets: Vec<_> = clients
        .values()
        .filter(|c| {
            room.is_some()
                && c.join.room.as_deref() == room
                && c.join.inn == Some(Channel::Num(4.0))
        })
        .filter_map(|c| c.join.widget.clone())
        .collect();
    widgets.sort_unstable();
    widgets.dedup();
    RelayStatus {
        running: true,
        host: config.host.to_string(),
        port: config.port,
        clients: clients.len(),
        widgets,
    }
}

/// Parse `/join/<room>/<in>/<out>` from a WebSocket upgrade request.
/// `desktop/main.js:7620-7639` splits without filtering, so empty segments
/// keep their positions: an empty room leaves the client unjoined, and an
/// empty channel is ignored while later positions are still read.
fn path_join(path: &str) -> Option<JoinInfo> {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() < 3 || parts[1] != "join" {
        return None;
    }
    let mut join = JoinInfo::default();
    if !parts[2].is_empty() {
        join.room = Some(parts[2].to_string());
    }
    if parts.len() >= 4 {
        join.inn = Channel::from_path(parts[3]);
    }
    if parts.len() >= 5 {
        join.out = Channel::from_path(parts[4]);
    }
    Some(join)
}

/// Accept one client, then split it into a reader and a writer task.
#[allow(clippy::result_large_err)]
async fn on_connection(socket: TcpStream, id: u64, input: mpsc::UnboundedSender<Input>) {
    let mut upgrade_join: Option<JoinInfo> = None;
    let handshake = tokio_tungstenite::accept_hdr_async(
        socket,
        |request: &Request<()>, response: tokio_tungstenite::tungstenite::http::Response<()>| {
            // JS reads `request.url`, which includes the query string.
            let target = request
                .uri()
                .path_and_query()
                .map(|value| value.as_str())
                .unwrap_or_else(|| request.uri().path());
            upgrade_join = path_join(target);
            Ok::<_, tokio_tungstenite::tungstenite::http::Response<Option<String>>>(response)
        },
    );
    let stream = match tokio::time::timeout(Duration::from_secs(10), handshake).await {
        Ok(Ok(stream)) => stream,
        _ => return,
    };
    let (mut sink, mut source) = stream.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();
    let _ = input.send(Input::Connected {
        id,
        join: upgrade_join.unwrap_or_default(),
        tx,
    });

    let reader_input = input.clone();
    tokio::spawn(async move {
        while let Some(Ok(message)) = source.next().await {
            match message {
                Message::Text(text) => {
                    let text = text.to_string();
                    if serde_json::from_str::<Value>(&text).is_err() {
                        continue;
                    }
                    if reader_input.send(Input::Frame { id, text }).is_err() {
                        break;
                    }
                }
                // `desktop/main.js:7642-7644` calls `message.toString()` on
                // every message, and the `ws` (8.x) `message` event hands
                // binary frames to the same handler, so a binary frame is
                // decoded as UTF-8 and handled as text. `ws` decodes with
                // `Buffer.toString()`, which replaces each invalid sequence
                // with U+FFFD instead of failing. A frame that is not JSON
                // after decoding is dropped, like a text frame.
                Message::Binary(bytes) => {
                    let text = match decoded_binary(&bytes) {
                        Some(text) => text,
                        None => continue,
                    };
                    if reader_input.send(Input::Frame { id, text }).is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = reader_input.send(Input::Disconnected { id });
    });

    tokio::spawn(async move {
        while let Some(message) = rx.recv().await {
            if sink.send(message).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
}

/// Decode a binary frame as JS does and keep it only if it is JSON.
///
/// `Buffer.toString("utf8")` never fails: each invalid sequence becomes
/// U+FFFD (the Node check for `{"a":"\u{ff}"}` gives `{"a":"�"}`). The relay
/// then handles the text exactly as it handles a text frame, so the check
/// is the same JSON parse.
fn decoded_binary(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes).into_owned();
    serde_json::from_str::<Value>(&text).ok()?;
    Some(text)
}

fn parse_join(text: &str) -> Option<JoinInfo> {
    let value: Value = serde_json::from_str(text).ok()?;
    let room = value.get("join")?;
    // `msg.join + ""` at `desktop/main.js:7650`.
    let name = js_to_string(room);
    // JS keeps an empty room falsy, so the next frame is another join attempt.
    // This is the only rule on top of the shared JS string conversion.
    if name.is_empty() {
        return None;
    }
    Some(JoinInfo {
        room: Some(name),
        widget: value
            .get("widget")
            .and_then(Value::as_str)
            .filter(|id| crate::overlay::is_widget_id(id))
            .map(str::to_owned),
        out: value.get("out").and_then(Channel::from_value),
        inn: value.get("in").and_then(Channel::from_value),
    })
}

/// Apply the three delivery cases of `desktop/main.js:7699-7710`. The map is
/// borrowed from the router task, which is its only owner.
fn route(
    clients: &HashMap<u64, Client>,
    sender_id: u64,
    text: &str,
    pending: &mut HashMap<String, oneshot::Sender<String>>,
) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => return,
    };

    // Pending relay callbacks are consumed here. The JS relay also has no
    // writer for `this.callback`; an unknown id falls through and is routed.
    if let Some(callback) = value.get("callback") {
        if let Some(get) = callback.get("get").and_then(Value::as_str) {
            if let Some(writer) = pending.remove(get) {
                let result = callback
                    .get("result")
                    .map(|r| match r {
                        Value::Object(_) | Value::Array(_) => r.to_string(),
                        other => other.as_str().unwrap_or(&other.to_string()).to_string(),
                    })
                    .unwrap_or_else(|| "null".into());
                let _ = writer.send(result);
                return;
            }
        }
    }

    let sender_out = clients.get(&sender_id).and_then(|c| c.join.out.clone());
    let out_channel = value
        .get("out")
        .and_then(Channel::from_value)
        .or(sender_out);

    let mut targets = Vec::new();

    // Special case: hub publishes (sender_id = 0) route to all clients
    // with matching in channel, regardless of room.
    if sender_id == 0 {
        for (_, client) in clients.iter() {
            match (&client.join.inn, &out_channel) {
                (Some(inn), Some(channel)) => {
                    if inn.same(channel) {
                        targets.push(client.tx.clone());
                    }
                }
                (Some(_), None) | (None, Some(_)) => {}
                (None, None) => targets.push(client.tx.clone()),
            }
        }
    } else {
        // Normal client: must be registered and in a room
        let Some(sender) = clients.get(&sender_id) else {
            return;
        };
        let Some(room) = sender.join.room.as_ref() else {
            return;
        };
        for (id, client) in clients.iter() {
            if *id == sender_id || client.join.room.as_ref() != Some(room) {
                continue;
            }
            match (&client.join.inn, &out_channel) {
                (Some(inn), Some(channel)) => {
                    if inn.same(channel) {
                        targets.push(client.tx.clone());
                    }
                }
                (Some(_), None) | (None, Some(_)) => {}
                (None, None) => targets.push(client.tx.clone()),
            }
        }
    }
    for tx in targets {
        // Text is forwarded as received. No parse/serialize round trip.
        let _ = tx.send(Message::Text(text.to_string().into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::{client_async, tungstenite::Message as WsMessage};

    /// A relay on a port the system picks, and that port. The port stays
    /// bound from the start, so parallel tests cannot take it.
    async fn running_relay(events: broadcast::Sender<CoreEvent>) -> (RelayHandle, u16) {
        let relay = start(
            &RelayConfig {
                host: DEFAULT_HOST,
                port: 0,
            },
            events,
        )
        .await
        .unwrap();
        let port = relay.status().await.port;
        (relay, port)
    }

    async fn connect_path(port: u16, path: &str) -> tokio_tungstenite::WebSocketStream<TcpStream> {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (ws, _) = client_async(format!("ws://127.0.0.1:{port}{path}"), stream)
            .await
            .unwrap();
        ws
    }

    async fn connect(port: u16, join: &Value) -> tokio_tungstenite::WebSocketStream<TcpStream> {
        let mut ws = connect_path(port, "").await;
        ws.send(WsMessage::Text(join.to_string().into()))
            .await
            .unwrap();
        ws
    }

    #[tokio::test]
    async fn setup_counts_only_connected_widgets_from_the_current_room() {
        let (events, mut rx) = broadcast::channel(32);
        let (relay, port) = running_relay(events).await;
        relay.configure_stream("local".into(), watch::channel(0).0);
        let _foreign = connect(
            port,
            &serde_json::json!({"join":"other","in":4,"widget":"other"}),
        )
        .await;
        let _unscoped = connect(port, &serde_json::json!({"join":"local","in":4})).await;
        let mut active = connect(
            port,
            &serde_json::json!({"join":"local","in":4,"widget":"chat-1"}),
        )
        .await;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let CoreEvent::RelayStatus { status } = rx.recv().await.unwrap() {
                    if status.widgets == ["chat-1"] {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(relay.status().await.widgets, ["chat-1"]);
        active.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !relay.status().await.widgets.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        relay.stop();
    }

    async fn next_text(ws: &mut tokio_tungstenite::WebSocketStream<TcpStream>) -> String {
        loop {
            if let WsMessage::Text(text) = ws.next().await.unwrap().unwrap() {
                return text.to_string();
            }
        }
    }

    async fn wait_for_client_count(events: &mut broadcast::Receiver<CoreEvent>, count: usize) {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .expect("relay status event did not arrive")
                .expect("relay status channel closed");
            if let CoreEvent::RelayStatus { status } = event {
                if status.clients == count {
                    return;
                }
            }
        }
    }

    #[tokio::test]
    async fn port_resolution_follows_the_legacy_rule() {
        assert_eq!(resolve_port(&serde_json::json!({}), None), 3003);
        assert_eq!(
            resolve_port(
                &serde_json::json!({ "localWebSocket": { "legacyEnabled": true } }),
                None
            ),
            3000
        );
        assert_eq!(
            resolve_port(
                &serde_json::json!({ "localWebSocket": { "legacyEnabled": true, "port": 3100 } }),
                None
            ),
            3100
        );
        assert_eq!(resolve_port(&serde_json::json!({}), Some(13003)), 13003);
    }

    #[test]
    fn loose_channel_equality_trims_js_space() {
        let four = Channel::Num(4.0);
        assert!(four.same(&Channel::Str(" 4 ".into())));
        assert!(four.same(&Channel::Str("\t4\n".into())));
        assert!(four.same(&Channel::Str("\u{00A0}4\u{3000}".into())));
        assert!(!four.same(&Channel::Str(" 5 ".into())));
        assert!(!four.same(&Channel::Str(" 4x".into())));
    }

    #[tokio::test]
    async fn routing_table_matches_the_three_js_cases() {
        assert!(Channel::Num(4.0).same(&Channel::Str("4".into())));
        assert!(!Channel::Num(4.0).same(&Channel::Num(3.0)));
        assert!(truthy(&serde_json::json!(99)));
        assert!(!truthy(&serde_json::json!(0)));
    }

    #[tokio::test]
    async fn text_frame_is_forwarded_byte_for_byte() {
        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;

        let mut sender = connect_path(port, "/join/byte-room/4/4").await;
        let mut receiver = connect_path(port, "/join/byte-room/4").await;

        // Unusual spacing, key order and Unicode. The relay must not rewrite it.
        let raw = "{\"z\"  :  \"😀 Привет\", \"a\":1,   \"spacing\" : \"  x  \"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        let received = next_text(&mut receiver).await;
        assert_eq!(received.as_bytes(), raw.as_bytes());
    }

    #[tokio::test]
    async fn binary_frame_is_handled_and_forwarded_as_text() {
        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;

        let mut sender = connect_path(port, "/join/bin-room/5/5").await;
        let mut receiver = connect_path(port, "/join/bin-room/5").await;

        // A binary frame carrying JSON, unusual spacing and Unicode.
        let raw = "{\"z\"  :  \"😀\", \"n\": 2 }";
        sender
            .send(WsMessage::Binary(raw.as_bytes().to_vec().into()))
            .await
            .unwrap();
        let received = next_text(&mut receiver).await;
        assert_eq!(received.as_bytes(), raw.as_bytes());

        // An invalid byte inside a JSON string: Node decodes the bytes to
        // `{"a":"�"}` and forwards it, so the receiver gets U+FFFD.
        let mut broken = b"{\"a\":\"".to_vec();
        broken.push(0xff);
        broken.extend_from_slice(b"\"}");
        sender.send(WsMessage::Binary(broken.into())).await.unwrap();
        assert_eq!(next_text(&mut receiver).await, "{\"a\":\"\u{FFFD}\"}");

        // A binary frame that is not JSON after decoding is dropped.
        sender
            .send(WsMessage::Binary(b"not json".to_vec().into()))
            .await
            .unwrap();

        let raw = "{\"after\":true}";
        sender
            .send(WsMessage::Binary(raw.as_bytes().to_vec().into()))
            .await
            .unwrap();
        let received = next_text(&mut receiver).await;
        assert_eq!(received.as_bytes(), raw.as_bytes());
    }

    #[test]
    fn decoded_binary_replaces_invalid_bytes_like_node() {
        // `Buffer.from([0x7b,0x22,0x61,0x22,0x3a,0x22,0xff,0x22,0x7d]).toString()`
        // gives `{"a":"�"}` in Node.
        let bytes = [0x7b, 0x22, 0x61, 0x22, 0x3a, 0x22, 0xff, 0x22, 0x7d];
        assert_eq!(
            decoded_binary(&bytes).as_deref(),
            Some("{\"a\":\"\u{FFFD}\"}")
        );
        assert_eq!(decoded_binary(&[0xff, 0xfe, 0x00]), None);
        assert_eq!(decoded_binary(b"not json"), None);
    }

    #[tokio::test]
    async fn join_room_follows_js_string_conversion() {
        assert_eq!(
            parse_join(r#"{"join":1.0}"#).unwrap().room.as_deref(),
            Some("1")
        );
        assert_eq!(
            parse_join(r#"{"join":[1,2]}"#).unwrap().room.as_deref(),
            Some("1,2")
        );
        assert_eq!(
            parse_join(r#"{"join":true}"#).unwrap().room.as_deref(),
            Some("true")
        );
        assert!(parse_join(r#"{"join":""}"#).is_none());
        // A null item inside an array joins as an empty string, so `[null]`
        // is an empty room and the client stays unjoined, as in JS.
        assert!(parse_join(r#"{"join":[null]}"#).is_none());
    }

    #[tokio::test]
    async fn second_bind_reports_port_in_use() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (events, mut rx) = broadcast::channel(8);
        let error = start(
            &RelayConfig {
                host: DEFAULT_HOST,
                port,
            },
            events,
        )
        .await
        .unwrap_err();
        assert!(error.is_port_in_use());
        assert!(matches!(
            rx.try_recv(),
            Ok(CoreEvent::RelayError {
                code: CoreErrorCode::PortInUse,
                ..
            })
        ));
        // The listener is still ours: the core did not crash or steal it.
        // A successful connect is enough; reading would wait for data.
        let _stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        drop(listener);
    }

    #[tokio::test]
    async fn idle_tcp_socket_does_not_block_a_second_ws_client() {
        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;

        // This socket completes TCP but never sends a WebSocket handshake.
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();

        let mut sender = connect_path(port, "/join/idle-room/4/4").await;
        let mut receiver = connect_path(port, "/join/idle-room/4").await;
        let raw = "{\"message\":\"routed despite idle socket\"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        let received = tokio::time::timeout(Duration::from_secs(2), next_text(&mut receiver))
            .await
            .expect("second client did not receive a routed frame");
        assert_eq!(received, raw);
    }

    #[tokio::test]
    async fn immediate_join_frame_is_joined_and_status_tracks_clients() {
        let (events, mut status_rx) = broadcast::channel(32);
        let (relay, port) = running_relay(events).await;

        let mut sender = connect(port, &serde_json::json!({ "join": "immediate", "out": 4 })).await;
        // First event follows the insert; the second follows the frame join.
        wait_for_client_count(&mut status_rx, 1).await;
        wait_for_client_count(&mut status_rx, 1).await;
        let mut receiver =
            connect(port, &serde_json::json!({ "join": "immediate", "in": 4 })).await;
        wait_for_client_count(&mut status_rx, 2).await;
        wait_for_client_count(&mut status_rx, 2).await;

        let raw = "{\"message\":\"joined immediately\"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_text(&mut receiver).await, raw);

        receiver.close(None).await.unwrap();
        wait_for_client_count(&mut status_rx, 1).await;
        drop(relay);
    }

    #[test]
    fn falsy_frame_channels_are_not_stored() {
        for value in [
            serde_json::json!(0),
            serde_json::json!(false),
            serde_json::json!(null),
            serde_json::json!(""),
        ] {
            let text = serde_json::json!({ "join": "r", "in": value, "out": value }).to_string();
            let join = parse_join(&text).unwrap();
            assert_eq!(join.inn, None, "{text}");
            assert_eq!(join.out, None, "{text}");
        }
    }

    #[tokio::test]
    async fn falsy_out_routes_to_client_without_in() {
        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;
        let mut sender = connect_path(port, "/join/falsy-out/0/0").await;
        let mut receiver = connect_path(port, "/join/falsy-out").await;
        let raw = "{\"message\":\"falsy out\"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_text(&mut receiver).await, raw);
    }

    #[tokio::test]
    async fn falsy_in_routes_as_a_client_without_in() {
        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;
        let mut sender = connect_path(port, "/join/falsy-in/4").await;
        let mut receiver = connect_path(port, "/join/falsy-in/0").await;
        let raw = "{\"message\":\"falsy in\"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_text(&mut receiver).await, raw);
    }

    #[tokio::test]
    async fn float_channel_equals_integer_channel() {
        let float = Channel::from_value(&serde_json::json!(4.0)).unwrap();
        let integer = Channel::from_value(&serde_json::json!(4)).unwrap();
        assert!(float.same(&integer));

        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;
        let mut sender = connect_path(port, "/join/float/4/4").await;
        let mut receiver = connect_path(port, "/join/float/4.0").await;
        let raw = "{\"message\":\"4.0 equals 4\"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_text(&mut receiver).await, raw);
    }

    #[tokio::test]
    async fn path_channel_uses_parse_int_and_request_url() {
        let join = path_join("/join/path-room/4abc?x=1/3").unwrap();
        assert_eq!(join.inn, Some(Channel::Num(4.0)));
        assert_eq!(join.out, Some(Channel::Num(3.0)));

        let (events, _) = broadcast::channel(8);
        let (_relay, port) = running_relay(events).await;
        let mut receiver = connect_path(port, "/join/path-room/4abc?x=1/3").await;
        let mut sender = connect_path(port, "/join/path-room/4/4").await;
        let raw = "{\"message\":\"path channel\"}";
        sender
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_text(&mut receiver).await, raw);
    }

    #[tokio::test]
    async fn empty_join_frame_leaves_client_unjoined() {
        let (events, mut status_rx) = broadcast::channel(32);
        let (_relay, port) = running_relay(events).await;
        let mut client = connect(port, &serde_json::json!({ "join": "" })).await;
        wait_for_client_count(&mut status_rx, 1).await;
        let mut receiver = connect_path(port, "/join/empty-room/4").await;
        wait_for_client_count(&mut status_rx, 2).await;
        client
            .send(WsMessage::Text(
                "{\"message\":\"not routed\"}".to_string().into(),
            ))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(200), receiver.next())
                .await
                .is_err()
        );

        client
            .send(WsMessage::Text(
                serde_json::json!({ "join": "empty-room", "out": 4 })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        wait_for_client_count(&mut status_rx, 2).await;
        let raw = "{\"message\":\"joined on the next frame\"}";
        client
            .send(WsMessage::Text(raw.to_string().into()))
            .await
            .unwrap();
        assert_eq!(next_text(&mut receiver).await, raw);
    }

    #[test]
    fn path_join_parses_in_and_out() {
        let join = path_join("/join/abc/4/3").unwrap();
        assert_eq!(join.room.as_deref(), Some("abc"));
        assert_eq!(join.inn, Some(Channel::Num(4.0)));
        assert_eq!(join.out, Some(Channel::Num(3.0)));
        assert!(path_join("/other/abc").is_none());
    }

    #[test]
    fn empty_path_segments_keep_their_positions() {
        let join = path_join("/join//4/3").unwrap();
        assert_eq!(join.room, None);
        assert_eq!(join.inn, Some(Channel::Num(4.0)));
        assert_eq!(join.out, Some(Channel::Num(3.0)));

        let join = path_join("/join/room//3").unwrap();
        assert_eq!(join.room.as_deref(), Some("room"));
        assert_eq!(join.inn, None);
        assert_eq!(join.out, Some(Channel::Num(3.0)));
    }
}
