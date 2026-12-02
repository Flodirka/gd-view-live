//! Local relay WebSocket (boundary B1).
//!
//! Ported from `WebSocketServer` in `desktop/main.js:7608-7840`. Text frames are
//! forwarded byte for byte: the parsed value is used only to read `join`,
//! `out` and `callback`, never to rebuild the frame.

use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, RelayStatus};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, oneshot, Mutex};
use tokio_tungstenite::tungstenite::http::Request;
use tokio_tungstenite::tungstenite::Message;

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

fn lookup<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
    let mut current = data;
    for part in key.split('.') {
        current = current.get(part)?;
    }
    Some(current)
}

/// A channel value. The JS relay uses loose equality (`client.inn == outChannel`),
/// so numeric strings and numbers compare equal.
#[derive(Debug, Clone, PartialEq)]
enum Channel {
    Num(i64),
    Str(String),
}

impl Channel {
    fn from_value(value: &Value) -> Self {
        match value {
            Value::Number(number) => number
                .as_i64()
                .map(Self::Num)
                .unwrap_or_else(|| Self::Str(number.to_string())),
            Value::Bool(true) => Self::Num(1),
            Value::Bool(false) => Self::Num(0),
            Value::String(text) => Self::Str(text.clone()),
            other => Self::Str(other.to_string()),
        }
    }

    /// JavaScript truthiness of `msg.out || sender.out`.
    fn truthy(value: &Value) -> bool {
        match value {
            Value::Null | Value::Bool(false) => false,
            Value::Number(number) => number.as_f64().unwrap_or(0.0) != 0.0,
            Value::String(text) => !text.is_empty(),
            _ => true,
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Num(a), Self::Str(b)) | (Self::Str(b), Self::Num(a)) => {
                b.parse::<i64>().map(|n| n == *a).unwrap_or(false)
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct JoinInfo {
    room: Option<String>,
    inn: Option<Channel>,
    out: Option<Channel>,
}

struct Client {
    join: JoinInfo,
    tx: mpsc::UnboundedSender<Message>,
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
    Disconnected {
        id: u64,
    },
    Status {
        reply: oneshot::Sender<RelayStatus>,
    },
    Shutdown,
}

/// A running relay. Dropping it stops accepting and disconnects clients.
#[derive(Debug, Clone)]
pub struct RelayHandle {
    input: mpsc::UnboundedSender<Input>,
}

impl RelayHandle {
    pub async fn status(&self) -> RelayStatus {
        let (reply, receiver) = oneshot::channel();
        if self.input.send(Input::Status { reply }).is_err() {
            return RelayStatus {
                running: false,
                host: DEFAULT_HOST.to_string(),
                port: 0,
                clients: 0,
            };
        }
        receiver.await.unwrap_or(RelayStatus {
            running: false,
            host: DEFAULT_HOST.to_string(),
            port: 0,
            clients: 0,
        })
    }

    pub fn stop(&self) {
        let _ = self.input.send(Input::Shutdown);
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
            let mapped = CoreError::from(error);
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
    let clients: Arc<Mutex<HashMap<u64, Client>>> = Arc::new(Mutex::new(HashMap::new()));
    let config = config.clone();

    tokio::spawn({
        let clients = Arc::clone(&clients);
        async move {
            let mut next_id = 1u64;
            loop {
                let (socket, _peer) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(_) => break,
                };
                let id = next_id;
                next_id += 1;
                let connection_input = input.clone();
                let connection_clients = Arc::clone(&clients);
                tokio::spawn(async move {
                    on_connection(socket, id, connection_input, connection_clients).await;
                });
            }
        }
    });

    tokio::spawn({
        let clients = Arc::clone(&clients);
        async move {
            let mut pending_callbacks: HashMap<String, oneshot::Sender<String>> = HashMap::new();
            let mut receiver = receiver;
            while let Some(input) = receiver.recv().await {
                match input {
                    Input::Connected { id, join, tx } => {
                        clients.lock().await.insert(id, Client { join, tx });
                    }
                    Input::Disconnected { id } => {
                        clients.lock().await.remove(&id);
                    }
                    Input::Frame { id, text } => {
                        route(&clients, id, &text, &mut pending_callbacks).await;
                    }
                    Input::Status { reply } => {
                        let _ = reply.send(RelayStatus {
                            running: true,
                            host: config.host.to_string(),
                            port: config.port,
                            clients: clients.lock().await.len(),
                        });
                    }
                    Input::Shutdown => break,
                }
            }
            let mut map = clients.lock().await;
            map.clear();
        }
    });

    Ok(handle)
}

/// Parse `/join/<room>/<in>/<out>` from a WebSocket upgrade request.
fn path_join(path: &str) -> Option<JoinInfo> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() < 2 || parts[0] != "join" || parts[1].is_empty() {
        return None;
    }
    let mut join = JoinInfo {
        room: Some(parts[1].to_string()),
        ..JoinInfo::default()
    };
    if parts.len() >= 3 {
        join.inn = parts[2].parse::<i64>().ok().map(Channel::Num);
    }
    if parts.len() >= 4 {
        join.out = parts[3].parse::<i64>().ok().map(Channel::Num);
    }
    Some(join)
}

/// Accept one client, then split it into a reader and a writer task.
#[allow(clippy::result_large_err)]
async fn on_connection(
    socket: TcpStream,
    id: u64,
    input: mpsc::UnboundedSender<Input>,
    clients: Arc<Mutex<HashMap<u64, Client>>>,
) {
    let mut upgrade_join: Option<JoinInfo> = None;
    let handshake = tokio_tungstenite::accept_hdr_async(
        socket,
        |request: &Request<()>, response: tokio_tungstenite::tungstenite::http::Response<()>| {
            upgrade_join = path_join(request.uri().path());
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
    let reader_clients = Arc::clone(&clients);
    tokio::spawn(async move {
        while let Some(Ok(message)) = source.next().await {
            match message {
                Message::Text(text) => {
                    let text = text.to_string();
                    // A client without a room sends its join frame here.
                    let needs_join = reader_clients
                        .lock()
                        .await
                        .get(&id)
                        .map(|client| client.join.room.is_none())
                        .unwrap_or(false);
                    if needs_join {
                        if let Some(join) = parse_join(&text) {
                            if let Some(client) = reader_clients.lock().await.get_mut(&id) {
                                client.join = join;
                            }
                            continue;
                        }
                        // JS returns on a parse failure before routing.
                        continue;
                    }
                    if serde_json::from_str::<Value>(&text).is_err() {
                        continue;
                    }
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

fn parse_join(text: &str) -> Option<JoinInfo> {
    let value: Value = serde_json::from_str(text).ok()?;
    let room = value.get("join")?;
    Some(JoinInfo {
        room: Some(match room {
            Value::String(name) => name.clone(),
            Value::Null => "null".into(),
            Value::Bool(flag) => flag.to_string(),
            Value::Number(number) => number.to_string(),
            other => other.to_string(),
        }),
        out: value.get("out").map(Channel::from_value),
        inn: value.get("in").map(Channel::from_value),
    })
}

/// Apply the three delivery cases of `desktop/main.js:7699-7710`.
async fn route(
    clients: &Arc<Mutex<HashMap<u64, Client>>>,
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

    let sender_out = clients
        .lock()
        .await
        .get(&sender_id)
        .and_then(|c| c.join.out.clone());
    let out_channel = value
        .get("out")
        .filter(|value| Channel::truthy(value))
        .map(Channel::from_value)
        .or(sender_out);

    let mut targets = Vec::new();
    {
        let map = clients.lock().await;
        let Some(sender) = map.get(&sender_id) else {
            return;
        };
        let Some(room) = sender.join.room.as_ref() else {
            return;
        };
        for (id, client) in map.iter() {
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

    async fn free_port() -> u16 {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.local_addr().unwrap().port()
    }

    async fn connect(port: u16, join: &Value) -> tokio_tungstenite::WebSocketStream<TcpStream> {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (ws, _) = client_async(format!("ws://127.0.0.1:{port}"), stream)
            .await
            .unwrap();
        let mut ws = ws;
        ws.send(WsMessage::Text(join.to_string().into()))
            .await
            .unwrap();
        ws
    }

    async fn next_text(ws: &mut tokio_tungstenite::WebSocketStream<TcpStream>) -> String {
        loop {
            if let WsMessage::Text(text) = ws.next().await.unwrap().unwrap() {
                return text.to_string();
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

    #[tokio::test]
    async fn routing_table_matches_the_three_js_cases() {
        assert!(Channel::Num(4).same(&Channel::Str("4".into())));
        assert!(!Channel::Num(4).same(&Channel::Num(3)));
        assert!(Channel::truthy(&serde_json::json!(99)));
        assert!(!Channel::truthy(&serde_json::json!(0)));
    }

    #[tokio::test]
    async fn text_frame_is_forwarded_byte_for_byte() {
        let port = free_port().await;
        let (events, _) = broadcast::channel(8);
        let _relay = start(
            &RelayConfig {
                host: DEFAULT_HOST,
                port,
            },
            events,
        )
        .await
        .unwrap();

        let room = "byte-room";
        let mut sender = connect(port, &serde_json::json!({ "join": room, "out": 4 })).await;
        let mut receiver = connect(port, &serde_json::json!({ "join": room, "in": 4 })).await;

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
    async fn second_bind_reports_port_in_use() {
        let port = free_port().await;
        let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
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
        let port = free_port().await;
        let (events, _) = broadcast::channel(8);
        let _relay = start(
            &RelayConfig {
                host: DEFAULT_HOST,
                port,
            },
            events,
        )
        .await
        .unwrap();

        // This socket completes TCP but never sends a WebSocket handshake.
        let _idle = TcpStream::connect(("127.0.0.1", port)).await.unwrap();

        let mut sender = connect(port, &serde_json::json!({ "join": "idle-room", "out": 4 })).await;
        let mut receiver =
            connect(port, &serde_json::json!({ "join": "idle-room", "in": 4 })).await;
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

    #[test]
    fn path_join_parses_in_and_out() {
        let join = path_join("/join/abc/4/3").unwrap();
        assert_eq!(join.room.as_deref(), Some("abc"));
        assert_eq!(join.inn, Some(Channel::Num(4)));
        assert_eq!(join.out, Some(Channel::Num(3)));
        assert!(path_join("/other/abc").is_none());
    }
}
