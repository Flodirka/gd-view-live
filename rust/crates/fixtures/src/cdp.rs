//! Minimal synchronous Chrome DevTools Protocol client over one WebSocket.
//!
//! The fixture runner is black-box: it reaches the Electron engine only through
//! this protocol (`--remote-debugging-port`), as T146 prescribes. The hub runs
//! as an iframe (frame2) of the main window, so its context is located through
//! the page target's frame tree and execution contexts, not the target list.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message as WsMessage, WebSocket};

type CdpSocket = WebSocket<MaybeTlsStream<TcpStream>>;

fn set_socket_timeout(socket: &CdpSocket, timeout: Duration) {
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        let _ = stream.set_read_timeout(Some(timeout));
    }
}

pub struct Cdp {
    ws: CdpSocket,
    next_id: u64,
    pending: BTreeMap<u64, Value>,
    events: Vec<(String, Option<String>, Value)>,
}

fn fail<E: std::fmt::Display>(context: &str, error: E) -> String {
    format!("CDP {context}: {error}")
}

impl Cdp {
    /// Connect to the browser-level endpoint (`/json/version`).
    pub fn connect(port: u16) -> Result<Cdp, String> {
        let body = http_get(&format!("http://127.0.0.1:{port}/json/version"))?;
        let parsed: Value =
            serde_json::from_str(&body).map_err(|e| fail("/json/version parse", e))?;
        let ws_url = parsed
            .get("webSocketDebuggerUrl")
            .and_then(Value::as_str)
            .ok_or_else(|| "CDP /json/version: no webSocketDebuggerUrl".to_string())?
            .replacen("localhost", "127.0.0.1", 1);
        let (ws, _response) =
            tungstenite::connect(&ws_url).map_err(|e| fail("browser websocket connect", e))?;
        set_socket_timeout(&ws, Duration::from_millis(25));
        Ok(Cdp {
            ws,
            next_id: 0,
            pending: BTreeMap::new(),
            events: Vec::new(),
        })
    }

    /// Read frames with the current socket timeout, recording them.
    fn read_once(&mut self) -> Result<bool, String> {
        match self.ws.read() {
            Ok(WsMessage::Text(text)) => {
                self.record(&text)?;
                Ok(true)
            }
            Ok(WsMessage::Binary(data)) => {
                self.record(&String::from_utf8_lossy(&data))?;
                Ok(true)
            }
            Ok(_) => Ok(true),
            Err(tungstenite::Error::Io(e))
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                Ok(false)
            }
            Err(e) => Err(fail("read", e)),
        }
    }

    fn record(&mut self, text: &str) -> Result<(), String> {
        let value: Value = serde_json::from_str(text).map_err(|e| fail("parse frame", e))?;
        if let Some(id) = value.get("id").and_then(Value::as_u64) {
            self.pending.insert(id, value.clone());
        } else if let Some(method) = value.get("method").and_then(Value::as_str) {
            let session = value
                .get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.events.push((
                method.to_string(),
                session,
                value.get("params").cloned().unwrap_or(Value::Null),
            ));
        }
        Ok(())
    }

    /// Send one command and wait up to 30 s for its result. `session` selects
    /// a flattened session id when given.
    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, String> {
        self.call_with_timeout(method, params, session, Duration::from_secs(30))
    }

    /// `call` with an explicit wait for the result.
    pub fn call_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let mut payload = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            payload["sessionId"] = json!(s);
        }
        let text = serde_json::to_string(&payload).map_err(|e| fail("serialize", e))?;
        self.ws
            .send(WsMessage::Text(text.into()))
            .map_err(|e| fail("send", e))?;
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() > deadline {
                return Err(format!(
                    "CDP timeout waiting for {method} after {timeout:?}"
                ));
            }
            if let Some(response) = self.pending.remove(&id) {
                if let Some(error) = response.get("error") {
                    return Err(format!("CDP {method} error: {error}"));
                }
                return Ok(response.get("result").cloned().unwrap_or(Value::Null));
            }
            self.read_once()?;
        }
    }

    /// Poll buffered socket traffic for a short while and return new events.
    pub fn poll_events(&mut self) -> Result<Vec<(String, Option<String>, Value)>, String> {
        set_socket_timeout(&self.ws, Duration::from_millis(5));
        let mut received = true;
        while received {
            received = self.read_once()?;
        }
        set_socket_timeout(&self.ws, Duration::from_millis(25));
        Ok(std::mem::take(&mut self.events))
    }
}

/// Plain HTTP GET returning the body as text (for the CDP HTTP endpoints).
pub fn http_get(url: &str) -> Result<String, String> {
    let authority = url
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("127.0.0.1:9223")
        .replacen("localhost", "127.0.0.1", 1);
    let path = url.splitn(4, '/').nth(3).unwrap_or("").to_string();
    let mut stream = TcpStream::connect(&authority).map_err(|e| fail("tcp connect", e))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| fail("set read timeout", e))?;
    let request = format!(
        "GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nAccept: */*\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| fail("send request", e))?;
    // Chrome keeps the connection open after the response, so read the header
    // block and then exactly Content-Length bytes instead of waiting for EOF.
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(index) = raw.windows(4).position(|part| part == b"\r\n\r\n") {
            break index + 4;
        }
        let read = stream
            .read(&mut chunk)
            .map_err(|e| fail("read response header", e))?;
        if read == 0 {
            break raw.len();
        }
        raw.extend_from_slice(&chunk[..read]);
    };
    let headers = String::from_utf8_lossy(&raw[..header_end]).to_ascii_lowercase();
    let content_length = headers
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok());
    if let Some(length) = content_length {
        while raw.len() < header_end + length {
            let read = stream
                .read(&mut chunk)
                .map_err(|e| fail("read response body", e))?;
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
        }
    } else {
        loop {
            let read = stream
                .read(&mut chunk)
                .map_err(|e| fail("read response body", e))?;
            if read == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..read]);
        }
    }
    let body_start = header_end.min(raw.len());
    Ok(String::from_utf8_lossy(&raw[body_start..]).into_owned())
}
