//! Relay WebSocket listeners for the fixture runner (boundary B1).
//!
//! A listener is one relay client the runner owns: it joins a room, sends
//! frames on demand and buffers everything it receives. The join may be by
//! first frame (`{"join":...}`) or by path (`/join/<room>/<in>/<out>`),
//! exactly like the real clients.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::TcpStream;
use std::time::Duration;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message as WsMessage, WebSocket};

type RelaySocket = WebSocket<MaybeTlsStream<TcpStream>>;

fn set_socket_timeout(socket: &RelaySocket, timeout: Duration) {
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        let _ = stream.set_read_timeout(Some(timeout));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListenerSpec {
    pub id: String,
    /// Room, with `$room` placeholders already resolved.
    pub room: String,
    pub out: Option<i64>,
    pub inn: Option<i64>,
    /// Join by URL path instead of the first frame.
    pub by_path: bool,
}

#[derive(Debug, Clone)]
pub struct FrameRecord {
    /// Raw text exactly as the relay delivered it.
    pub text: String,
    /// Parsed frame when the text is JSON.
    pub parsed: Option<Value>,
}

pub struct Listener {
    pub spec: ListenerSpec,
    ws: RelaySocket,
    pub frames: Vec<FrameRecord>,
}

fn fail<E: std::fmt::Display>(context: &str, error: E) -> String {
    format!("relay {context}: {error}")
}

impl Listener {
    pub fn connect(port: u16, spec: ListenerSpec) -> Result<Listener, String> {
        let url = if spec.by_path {
            // Path join: /join/<room>/<in>/<out>; empty channels stay empty.
            let mut path = format!("/join/{}", spec.room);
            if let Some(inn) = spec.inn {
                path.push_str(&format!("/{inn}"));
                if let Some(out) = spec.out {
                    path.push_str(&format!("/{out}"));
                }
            } else if spec.out.is_some() {
                // The relay only reads out after in; a lone out is not expressible
                // by path, so fall back to the frame join below.
                path.clear();
            }
            if path.is_empty() {
                return Listener::connect_by_frame(port, spec);
            }
            format!("ws://127.0.0.1:{port}{path}")
        } else {
            format!("ws://127.0.0.1:{port}")
        };
        let (ws, _response) = tungstenite::connect(url.as_str()).map_err(|e| fail("connect", e))?;
        set_socket_timeout(&ws, Duration::from_millis(15));
        let mut listener = Listener {
            spec,
            ws,
            frames: Vec::new(),
        };
        if !listener.spec.by_path {
            let join = json!({
                "join": listener.spec.room,
                "out": listener.spec.out,
                "in": listener.spec.inn,
            });
            listener.send(&join.to_string())?;
        }
        Ok(listener)
    }

    fn connect_by_frame(port: u16, spec: ListenerSpec) -> Result<Listener, String> {
        let (ws, _response) = tungstenite::connect(format!("ws://127.0.0.1:{port}"))
            .map_err(|e| fail("connect", e))?;
        set_socket_timeout(&ws, Duration::from_millis(15));
        let join = json!({
            "join": spec.room,
            "out": spec.out,
            "in": spec.inn,
        });
        let mut listener = Listener {
            ws,
            spec,
            frames: Vec::new(),
        };
        listener.send(&join.to_string())?;
        Ok(listener)
    }

    /// Send a raw text frame.
    pub fn send(&mut self, text: &str) -> Result<(), String> {
        self.ws
            .send(WsMessage::Text(text.into()))
            .map_err(|e| fail("send", e))
    }

    /// Send a JSON frame.
    pub fn send_json(&mut self, value: &Value) -> Result<(), String> {
        self.send(&value.to_string())
    }

    /// Collect any frames that arrived since the last poll. Kept in `frames`.
    pub fn poll(&mut self) -> Result<usize, String> {
        let mut collected = 0;
        loop {
            match self.ws.read() {
                Ok(WsMessage::Text(text)) => {
                    let text = text.to_string();
                    let parsed = serde_json::from_str::<Value>(&text).ok();
                    self.frames.push(FrameRecord { text, parsed });
                    collected += 1;
                }
                Ok(WsMessage::Binary(data)) => {
                    let text = String::from_utf8_lossy(&data).to_string();
                    let parsed = serde_json::from_str::<Value>(&text).ok();
                    self.frames.push(FrameRecord { text, parsed });
                    collected += 1;
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return Ok(collected)
                }
                Err(e) => return Err(fail("read", e)),
            }
        }
    }
}
