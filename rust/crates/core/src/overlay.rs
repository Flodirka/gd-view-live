//! Overlay file server (boundary B6).
//!
//! URL shape stays byte-compatible with `widgetUrl` (`desktop/app.js:834`):
//! `http://127.0.0.1:17831/<token>/<page>?...`. Files are read from `app/` in
//! development and from `overlays/` beside the executable in a build. Nothing
//! is embedded in the binary.

use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, OverlayStatus};
use crate::js::js_parse_int;
use crate::media::{self, StoredMedia};
use crate::settings::{SettingsStore, WIDGET_SETTINGS_KEY};
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::header::{
    HeaderValue, ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_SECURITY_POLICY,
    CONTENT_TYPE, RANGE,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rand::RngCore;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::io::{self, SeekFrom};
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};

pub const DEFAULT_PORT: u16 = 17831;
pub const DEFAULT_HOST: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const TOKEN_BYTES: usize = 32;
const TOKEN_KEY: &str = "localMediaLibrary.token";
const PORT_KEY: &str = "localMediaLibrary.port";
const MAX_RANGE_SIZE: u64 = 64 * 1024 * 1024;
const MEDIA_CHUNK_SIZE: u64 = 64 * 1024;
pub(crate) const SETTINGS_CHANGED: &str = "overlay_settings_changed";

type OverlayBody = UnsyncBoxBody<Bytes, io::Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayConfig {
    pub host: IpAddr,
    pub port: u16,
    pub root: PathBuf,
}

impl OverlayConfig {
    /// Development reads `app/`; a build reads `overlays/` beside the exe.
    /// `GDV_OVERLAY_ROOT` overrides both for tests and development runs.
    pub fn default_root() -> PathBuf {
        if let Some(root) = std::env::var_os("GDV_OVERLAY_ROOT") {
            if !root.is_empty() {
                return PathBuf::from(root);
            }
        }
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        let beside = exe_dir.join("overlays");
        if beside.is_dir() {
            return beside;
        }
        #[cfg(debug_assertions)]
        {
            let from_source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("app");
            if from_source.is_dir() {
                return from_source;
            }
        }
        exe_dir.join("app")
    }
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            host: DEFAULT_HOST,
            port: DEFAULT_PORT,
            root: Self::default_root(),
        }
    }
}

/// `normalizePort` in `electron-local-media-server.js:61-64`: parse a leading
/// decimal integer and keep it only for an available service port.
pub fn normalize_port(value: &Value) -> u16 {
    let parsed = match value {
        Value::Number(number) => number.as_f64().map(f64::trunc),
        Value::String(text) => js_parse_int(text),
        _ => None,
    };
    match parsed {
        Some(port)
            if (1024.0..=65535.0).contains(&port) && !crate::relay::reserved_port(port as u16) =>
        {
            port as u16
        }
        _ => DEFAULT_PORT,
    }
}

/// Stored port from `localMediaLibrary.port`. Environment and CLI ports are
/// resolved before this and are not passed to this function.
pub fn port_from_settings(settings: &SettingsStore) -> u16 {
    normalize_port(&settings.get(PORT_KEY))
}

struct Shared {
    token: RwLock<String>,
    root: PathBuf,
    host: IpAddr,
    port: u16,
    settings: Arc<SettingsStore>,
}

/// A running overlay server.
#[derive(Clone)]
pub struct OverlayHandle {
    control: mpsc::UnboundedSender<()>,
    shared: Arc<Shared>,
}

impl OverlayHandle {
    pub async fn status(&self) -> OverlayStatus {
        status_of(&self.shared)
    }

    pub async fn rotate_token(&self, settings: &SettingsStore) -> Result<OverlayStatus, CoreError> {
        let token = new_token();
        settings.set(TOKEN_KEY, json!(token))?;
        *self.shared.token.write().expect("token lock poisoned") = token;
        Ok(status_of(&self.shared))
    }

    pub fn stop(&self) {
        let _ = self.control.send(());
    }
}

fn status_of(shared: &Shared) -> OverlayStatus {
    OverlayStatus {
        running: true,
        host: shared.host.to_string(),
        port: shared.port,
        has_token: !shared.token.read().expect("token lock poisoned").is_empty(),
    }
}

fn new_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    rand::rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Constant-time comparison, matching `safeEqual` in
/// `electron-local-media-server.js:133-137`. The loop covers the expected
/// length regardless of where a candidate differs.
fn token_matches(candidate: &str, expected: &str) -> bool {
    let left = candidate.as_bytes();
    let right = expected.as_bytes();
    let mut difference = left.len() ^ right.len();
    for (index, expected) in right.iter().enumerate() {
        let byte = left.get(index).copied().unwrap_or_default();
        difference |= (byte ^ *expected) as usize;
    }
    difference == 0
}

/// Start the file server. The token comes from settings; a new one is created
/// and persisted on first run.
pub async fn start(
    config: &OverlayConfig,
    settings: &Arc<SettingsStore>,
    events: broadcast::Sender<CoreEvent>,
) -> Result<OverlayHandle, CoreError> {
    if !config.root.is_dir() {
        let error = CoreError::with_data(
            CoreErrorCode::NotRunning,
            json!({ "reason": "overlay_root_missing" }),
        );
        let _ = events.send(CoreEvent::OverlayError {
            code: CoreErrorCode::NotRunning,
            port: config.port,
        });
        return Err(error);
    }
    let token = {
        let existing = settings
            .get(TOKEN_KEY)
            .as_str()
            .unwrap_or_default()
            .to_string();
        // JS replaces a stored token shorter than 32 characters
        // (`electron-local-media-server.js:159-162`).
        if existing.len() < TOKEN_BYTES {
            let token = new_token();
            settings.set(TOKEN_KEY, json!(token))?;
            token
        } else {
            existing
        }
    };
    let listener = TcpListener::bind((config.host, config.port))
        .await
        .map_err(|error| {
            let mapped = CoreError::from(error);
            if mapped.is_port_in_use() {
                let _ = events.send(CoreEvent::OverlayError {
                    code: CoreErrorCode::PortInUse,
                    port: config.port,
                });
            }
            mapped
        })?;
    let shared = Arc::new(Shared {
        token: RwLock::new(token),
        root: config.root.clone(),
        host: config.host,
        // Port 0 asks the system for a free port; the status reports the bound one.
        port: listener.local_addr().map_err(CoreError::from)?.port(),
        settings: Arc::clone(settings),
    });
    let (control, mut receiver) = mpsc::unbounded_channel::<()>();
    let handle = OverlayHandle {
        control,
        shared: Arc::clone(&shared),
    };

    tokio::spawn({
        let shared = Arc::clone(&shared);
        async move {
            let status = status_of(&shared);
            let _ = events.send(CoreEvent::OverlayStatus {
                status: status.clone(),
            });
            loop {
                let (socket, _peer) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(_) => break,
                };
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<Incoming>| {
                        let shared = Arc::clone(&shared);
                        async move {
                            Ok::<Response<OverlayBody>, Infallible>(serve(request, shared).await)
                        }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(socket), service)
                        .await;
                });
            }
        }
    });

    tokio::spawn(async move {
        let _ = receiver.recv().await;
    });

    Ok(handle)
}

/// Percent-decode one path segment. Reject invalid escapes instead of serving
/// a different file than the URL names.
fn decode_segment(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn content_type(path: &Path) -> &'static str {
    if let Some((_, mime_type)) = media::format(path) {
        return mime_type;
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn full(bytes: Bytes) -> OverlayBody {
    Full::new(bytes)
        .map_err(|never| match never {})
        .boxed_unsync()
}

fn text(status: StatusCode, body: &str) -> Response<OverlayBody> {
    let bytes = Bytes::from(body.to_string());
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(CONTENT_LENGTH, bytes.len())
        .body(full(bytes))
        .expect("static response")
}

fn json_response(value: Value, head: bool) -> Response<OverlayBody> {
    let bytes = Bytes::from(value.to_string());
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, "application/json; charset=utf-8")
        .header(CONTENT_LENGTH, bytes.len())
        .body(full(if head { Bytes::new() } else { bytes }))
        .expect("overlay JSON response")
}

pub fn is_widget_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn widget_settings_changed(key: &str) -> Option<Value> {
    let widget = if key == WIDGET_SETTINGS_KEY {
        None
    } else {
        let nested = key.strip_prefix(WIDGET_SETTINGS_KEY)?.strip_prefix('.')?;
        let widget = nested.split('.').next().filter(|id| is_widget_id(id))?;
        Some(widget)
    };
    // The frame has no `event` or chat field: legacy `in:4` pages drop a frame that
    // carries none of them, so only the overlay page reads this key.
    Some(json!({ SETTINGS_CHANGED: { "widget_id": widget }, "out": 4 }))
}

async fn serve(request: Request<Incoming>, shared: Arc<Shared>) -> Response<OverlayBody> {
    if request.method() != Method::GET && request.method() != Method::HEAD {
        let mut response = text(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed.");
        response
            .headers_mut()
            .insert("Allow", HeaderValue::from_static("GET, HEAD"));
        return with_common_headers(response);
    }

    let path = request.uri().path().to_string();
    let segments: Vec<String> = match path
        .split('/')
        .filter(|part| !part.is_empty())
        .map(decode_segment)
        .collect::<Option<Vec<String>>>()
    {
        Some(segments) => segments,
        None => return with_common_headers(text(StatusCode::NOT_FOUND, "Not found.")),
    };
    let token = shared.token.read().expect("token lock poisoned").clone();
    let mut segments = segments;
    if segments.is_empty() || !token_matches(&segments.remove(0), &token) {
        return with_common_headers(text(StatusCode::NOT_FOUND, "Not found."));
    }

    if segments == ["health"] {
        let body = json!({
            "running": true,
            "host": shared.host.to_string(),
            "port": shared.port,
            "has_token": true,
        });
        return with_common_headers(json_response(body, request.method() == Method::HEAD));
    }

    if let [category, id] = segments.as_slice() {
        if category == "settings" {
            if is_widget_id(id) {
                let value = shared.settings.get(&format!("{WIDGET_SETTINGS_KEY}.{id}"));
                if value.is_object() {
                    return with_common_headers(json_response(
                        value,
                        request.method() == Method::HEAD,
                    ));
                }
            }
            return with_common_headers(text(StatusCode::NOT_FOUND, "Not found."));
        }
        if category == "media" && id.starts_with(media::ID_PREFIX) {
            let response = match media::get(&shared.settings, id) {
                Some(record) => {
                    serve_media(request.method() == Method::HEAD, request.headers(), &record).await
                }
                None => None,
            };
            return with_common_headers(
                response.unwrap_or_else(|| text(StatusCode::NOT_FOUND, "Not found.")),
            );
        }
    }

    if segments.iter().any(|part| {
        part.is_empty()
            || part == "."
            || part == ".."
            || part.contains('\\')
            || matches!(
                Path::new(part).components().next(),
                Some(Component::RootDir | Component::Prefix(_))
            )
    }) {
        return with_common_headers(text(StatusCode::NOT_FOUND, "Not found."));
    }

    if segments
        .last()
        .map(|s| s.eq_ignore_ascii_case("actions.html"))
        .unwrap_or(false)
        && request
            .uri()
            .query()
            .unwrap_or_default()
            .split('&')
            .any(|pair| pair.split('=').next().unwrap_or_default() == "js")
    {
        // HTTP body kept for compatibility with the Electron local media server.
        return with_common_headers(text(
            StatusCode::BAD_REQUEST,
            "Custom JavaScript is disabled on Local Flow Actions.",
        ));
    }

    let candidate = segments
        .iter()
        .fold(shared.root.clone(), |path, part| path.join(part));
    let root_canonical = match shared.root.canonicalize() {
        Ok(path) => path,
        Err(_) => return with_common_headers(text(StatusCode::NOT_FOUND, "Not found.")),
    };
    let real = match candidate.canonicalize() {
        Ok(path) if path.starts_with(&root_canonical) && path.is_file() => path,
        _ => return with_common_headers(text(StatusCode::NOT_FOUND, "Not found.")),
    };
    let bytes = match tokio::fs::read(&real).await {
        Ok(bytes) => Bytes::from(bytes),
        Err(_) => return with_common_headers(text(StatusCode::NOT_FOUND, "Not found.")),
    };
    let content_type = content_type(&real);
    let response = Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, content_type)
        .header(CONTENT_LENGTH, bytes.len())
        .body(if request.method() == Method::HEAD {
            full(Bytes::new())
        } else {
            full(bytes)
        })
        .expect("static file response");
    // No token and no request path in logs: only the status code.
    log::info!("overlay status={}", response.status().as_u16());
    with_common_headers(response)
}

/// Resolve one inclusive byte range, including open-ended and suffix ranges.
fn media_range(header: &HeaderValue, size: u64) -> Option<(u64, u64)> {
    let (unit, bytes) = header.to_str().ok()?.trim().split_once('=')?;
    if size == 0 || !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, last) = bytes.split_once('-')?;
    let number = |value: &str| {
        if !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.parse::<u64>().ok()
    };
    let (start, end) = if first.is_empty() {
        let suffix = number(last)?;
        (size.saturating_sub(suffix), size - 1)
    } else {
        let start = number(first)?;
        let end = if last.is_empty() {
            size - 1
        } else {
            number(last)?
        };
        (start, end)
    };
    (start < size && end >= start).then(|| {
        (
            start,
            end.min(size - 1)
                .min(start.saturating_add(MAX_RANGE_SIZE - 1)),
        )
    })
}

async fn serve_media(
    head: bool,
    headers: &hyper::HeaderMap,
    record: &StoredMedia,
) -> Option<Response<OverlayBody>> {
    let path = record.checked_path().await?;
    let mut file = tokio::fs::File::open(path).await.ok()?;
    let metadata = file.metadata().await.ok()?;
    if !metadata.is_file() {
        return None;
    }
    let size = metadata.len();
    let mut response = Response::builder()
        .header(CONTENT_TYPE, &record.mime_type)
        .header(CONTENT_SECURITY_POLICY, "sandbox");
    let mut start = 0;
    let mut length = size;
    response = response.header(ACCEPT_RANGES, "bytes");
    let mut ranges = headers.get_all(RANGE).iter();
    if let Some(header) = ranges.next() {
        if let Some((first, last)) = media_range(header, size).filter(|_| ranges.next().is_none()) {
            start = first;
            length = last - first + 1;
            response = response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(CONTENT_RANGE, format!("bytes {first}-{last}/{size}"));
        } else {
            return response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(CONTENT_RANGE, format!("bytes */{size}"))
                .header(CONTENT_LENGTH, 0)
                .body(full(Bytes::new()))
                .ok();
        }
    }
    let body = if head || length == 0 {
        full(Bytes::new())
    } else {
        if start != 0 {
            file.seek(SeekFrom::Start(start)).await.ok()?;
        }
        let stream =
            futures_util::stream::try_unfold((file, length), |(mut file, remaining)| async move {
                if remaining == 0 {
                    return Ok(None);
                }
                let mut chunk = vec![0; remaining.min(MEDIA_CHUNK_SIZE) as usize];
                file.read_exact(&mut chunk).await?;
                let remaining = remaining - chunk.len() as u64;
                Ok(Some((Frame::data(Bytes::from(chunk)), (file, remaining))))
            });
        StreamBody::new(stream).boxed_unsync()
    };
    response.header(CONTENT_LENGTH, length).body(body).ok()
}

fn with_common_headers(mut response: Response<OverlayBody>) -> Response<OverlayBody> {
    let headers = response.headers_mut();
    let _ = headers.insert("Cache-Control", HeaderValue::from_static("no-store"));
    let _ = headers.insert("Referrer-Policy", HeaderValue::from_static("no-referrer"));
    let _ = headers.insert(
        "X-Content-Type-Options",
        HeaderValue::from_static("nosniff"),
    );
    let _ = headers.insert(
        "Cross-Origin-Resource-Policy",
        HeaderValue::from_static("same-origin"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MediaKind;
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn get(port: u16, path: &str) -> (StatusCode, String) {
        let (status, _, body) = request(port, "GET", path, "").await;
        (status, String::from_utf8(body).unwrap())
    }

    async fn request(
        port: u16,
        method: &str,
        path: &str,
        extra_headers: &str,
    ) -> (StatusCode, String, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n{extra_headers}\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let split = response
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let headers = String::from_utf8(response[..split].to_vec())
            .unwrap()
            .to_ascii_lowercase();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, headers, response.split_off(split + 4))
    }

    const IMAGE: &[u8] =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1"/></svg>"#;
    const AUDIO: &[u8] = b"RIFF\x28\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x40\x1f\x00\x00\x01\x00\x08\x00data\x04\x00\x00\x00\x80\x81\x82\x83";

    /// The settings frame carries none of the top-level keys that the legacy `in:4`
    /// pages read. The page behavior itself is tested in `fixture-host/tests/overlay_legacy_frames.rs`.
    #[test]
    fn settings_frame_is_dropped_by_legacy_pages() {
        // Top-level keys that the legacy pages in app/ (events, dock, hype, battle, emotes,
        // games, featured, tipjar) read or act on. A frame with none of them is dropped.
        let legacy = [
            "chatname",
            "chatmessage",
            "chatimg",
            "hasDonation",
            "donation",
            "donationAmount",
            "donoValue",
            "membership",
            "hasMembership",
            "event",
            "contentimg",
            "subtitle",
            "meta",
            "content",
            "contents",
            "overlayNinja",
            "get",
            "callback",
            "action",
            "value",
            "target",
            "type",
            "id",
            "order",
            "mid",
            "pin",
            "unpin",
            "nextPinned",
            "queue",
            "queueInit",
            "queueme",
            "cmd",
            "tipjarCommand",
            "versusState",
            "ssnCloudDelivery",
            "deleteMessage",
            "delete",
            "clearAll",
            "forward",
            "html",
            "hype",
            "startgame",
            "chatbotChunk",
            "chatbotResponse",
            "ssnControl",
            "selectedGoal",
            "protocol",
            "protocolVersion",
            "replyFormat",
            "operatorRelay",
            "stripe",
            "kofi",
            "bmac",
            "fourthwall",
            "karma",
            "sentiment",
            "title",
            "visibility",
            "vipUser",
            "userHistory",
            "timeoutUser",
            "blockUser",
            "markUser",
            "tabsList",
            "streaming",
            "recording",
            "sourceActive",
            "skipTTS",
            "obsCommand",
        ];
        for key in [
            "overlay_widgets.w1",
            "overlay_widgets.w1.style",
            "overlay_widgets",
        ] {
            let frame = widget_settings_changed(key).unwrap();
            assert!(legacy.iter().all(|name| frame.get(name).is_none()), "{key}");
        }
        assert_eq!(
            widget_settings_changed("overlay_widgets").unwrap()[SETTINGS_CHANGED]["widget_id"],
            Value::Null
        );
        assert!(widget_settings_changed("other.key").is_none());
    }

    #[tokio::test]
    async fn widget_settings_are_scoped_and_changes_reach_the_overlay_feed() {
        let dir = crate::settings::temp_profile("overlay-widget-settings");
        let asset_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../app");
        let handle = crate::start(crate::CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(asset_root),
            test_control_port: None,
        })
        .unwrap();
        let overlay_port = handle.overlay_status().await.unwrap().port;
        let overlay_key = handle.settings_get(TOKEN_KEY).await.unwrap();
        let base = format!("/{}", overlay_key.as_str().unwrap());
        let settings_path = format!("{base}/settings/test-widget");
        assert_eq!(
            get(overlay_port, &format!("{base}/overlay.html")).await.0,
            StatusCode::OK
        );
        assert_eq!(
            get(overlay_port, &settings_path).await.0,
            StatusCode::NOT_FOUND
        );

        let relay_port = handle.relay_status().await.unwrap().port;
        let (mut viewer, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{relay_port}/join/test/4/3"))
                .await
                .unwrap();
        let invalid = handle.settings_set(PORT_KEY, json!(0)).await.unwrap_err();
        assert_eq!(invalid.code, CoreErrorCode::InvalidSetting);

        // Block the atomic rename. The first relay frame must still be for test-widget.
        let settings = dir.join(crate::settings::SETTINGS_FILE);
        let backup = dir.join("settings.backup");
        std::fs::rename(&settings, &backup).unwrap();
        std::fs::create_dir(&settings).unwrap();
        let failed = handle
            .settings_set("overlay_widgets.failed-widget", json!({}))
            .await;
        std::fs::remove_dir(&settings).unwrap();
        std::fs::rename(&backup, &settings).unwrap();
        assert_eq!(failed.unwrap_err().code, CoreErrorCode::SettingsIo);

        let visual = json!({ "style": { "foreground": "#faf1cc" } });
        handle
            .settings_set("overlay_widgets.test-widget", visual.clone())
            .await
            .unwrap();
        let update = tokio::time::timeout(std::time::Duration::from_secs(2), viewer.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(update.to_text().unwrap()).unwrap(),
            json!({ "overlay_settings_changed": { "widget_id": "test-widget" }, "out": 4 })
        );
        let (status, body) = get(overlay_port, &settings_path).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), visual);
        assert_eq!(
            get(overlay_port, "/settings/test-widget").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(overlay_port, &format!("{base}/settings/%2e%2e"))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn media_commands_persist_ids_and_serve_only_token_protected_files() {
        let dir = crate::settings::temp_profile("media-commands");
        let root = dir.join("overlays");
        std::fs::create_dir_all(root.join("media")).unwrap();
        std::fs::write(root.join("media/bundled.svg"), IMAGE).unwrap();
        let image_path = dir.join("image.SVG");
        let audio_path = dir.join("audio.wav");
        let unsupported = dir.join("unsupported.txt");
        std::fs::write(&image_path, IMAGE).unwrap();
        std::fs::write(&audio_path, AUDIO).unwrap();
        std::fs::write(&unsupported, IMAGE).unwrap();
        let config = crate::CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(root.clone()),
            test_control_port: None,
        };
        let handle = crate::start(config.clone()).unwrap();
        assert!(handle.media_list().await.unwrap().is_empty());
        assert_eq!(
            handle.media_add(&root).await.unwrap_err().code,
            CoreErrorCode::MediaInvalid
        );
        assert_eq!(
            handle.media_add(&unsupported).await.unwrap_err().code,
            CoreErrorCode::MediaUnsupported
        );
        let image = handle.media_add(&image_path).await.unwrap();
        let audio = handle.media_add(&audio_path).await.unwrap();
        assert_eq!(image.kind, MediaKind::Image);
        assert_eq!(audio.kind, MediaKind::Audio);
        assert_ne!(image.id, audio.id);
        assert_eq!(
            json!(image),
            json!({
                "id": image.id, "kind": "image", "mime_type": "image/svg+xml",
                "file_name": "image.SVG", "available": true,
            })
        );
        let reference = crate::media::MediaReference {
            id: image.id.clone(),
        };
        assert_eq!(json!(reference), json!({ "id": image.id }));
        handle.shutdown().await.unwrap();

        let handle = crate::start(config).unwrap();
        let assets = handle.media_list().await.unwrap();
        assert_eq!(assets.len(), 2);
        assert!(assets.contains(&image) && assets.contains(&audio));
        let port = handle.overlay_status().await.unwrap().port;
        let token = handle.settings_get(TOKEN_KEY).await.unwrap();
        let token = token.as_str().unwrap();
        let image_url = format!("/{token}/media/{}", image.id);
        let audio_url = format!("/{token}/media/{}", audio.id);

        let (status, headers, body) = request(port, "GET", &image_url, "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.contains("content-type: image/svg+xml"));
        assert!(headers.contains("content-security-policy: sandbox"));
        assert_eq!(body, IMAGE);
        let (status, headers, body) = request(port, "GET", &audio_url, "").await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.contains("content-type: audio/wav"));
        assert!(headers.contains("accept-ranges: bytes"));
        assert_eq!(body, AUDIO);
        assert_eq!(
            get(port, &format!("/media/{}", image.id)).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(port, &format!("/{token}/media/bundled.svg")).await.0,
            StatusCode::OK
        );

        let unknown = format!("{}/media/asset_{}", token, "0".repeat(32));
        assert_eq!(
            get(port, &format!("/{unknown}")).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, headers, body) =
            request(port, "GET", &audio_url, "Range: bytes=44-45\r\n").await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert!(headers.contains("content-range: bytes 44-45/48"));
        assert_eq!(body, AUDIO[44..46]);
        let (status, headers, body) =
            request(port, "HEAD", &audio_url, "Range: bytes=-1\r\n").await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert!(headers.contains("content-range: bytes 47-47/48"));
        assert!(headers.contains("content-length: 1"));
        assert!(body.is_empty());
        let (status, headers, _) = request(port, "GET", &audio_url, "Range: bytes=48-\r\n").await;
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert!(headers.contains("content-range: bytes */48"));
        let (status, headers, body) =
            request(port, "GET", &image_url, "Range: bytes=0-0\r\n").await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert!(headers.contains(&format!("content-range: bytes 0-0/{}", IMAGE.len())));
        assert_eq!(body, IMAGE[..1]);

        // The same endpoint also ranges video, independent of the media decoder.
        let video_path = dir.join("video.mp4");
        let video_mark = b"\x00\x00\x00\x18ftypisom";
        std::fs::write(&video_path, video_mark).unwrap();
        let video = handle.media_add(&video_path).await.unwrap();
        assert_eq!(video.kind, MediaKind::Video);
        let video_url = format!("/{token}/media/{}", video.id);
        let (status, headers, body) =
            request(port, "GET", &video_url, "Range: bytes=4-7\r\n").await;
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert!(headers.contains("content-type: video/mp4"));
        assert!(headers.contains("content-range: bytes 4-7/12"));
        assert_eq!(body, b"ftyp");

        assert_eq!(
            handle
                .media_relink(&image.id, &unsupported)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::MediaUnsupported
        );
        assert_eq!(request(port, "GET", &image_url, "").await.2, IMAGE);
        let relinked = handle.media_relink(&image.id, &audio_path).await.unwrap();
        assert_eq!(relinked.id, image.id);
        assert_eq!(relinked.kind, MediaKind::Audio);
        assert_eq!(request(port, "GET", &image_url, "").await.2, AUDIO);

        let settings_path = dir.join(crate::settings::SETTINGS_FILE);
        let saved = dir.join("saved-settings.json");
        std::fs::rename(&settings_path, &saved).unwrap();
        std::fs::create_dir(&settings_path).unwrap();
        assert_eq!(
            handle.media_remove(&image.id).await.unwrap_err().code,
            CoreErrorCode::SettingsIo
        );
        assert_eq!(request(port, "GET", &image_url, "").await.2, AUDIO);
        std::fs::remove_dir(&settings_path).unwrap();
        std::fs::rename(saved, settings_path).unwrap();

        assert!(handle.media_remove(&image.id).await.unwrap());
        assert!(!handle.media_remove(&image.id).await.unwrap());
        assert_eq!(
            handle
                .media_relink(&image.id, &image_path)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::MediaMissing
        );
        assert_eq!(get(port, &image_url).await.0, StatusCode::NOT_FOUND);
        assert!(image_path.is_file() && audio_path.is_file());
        handle.shutdown().await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn media_refuses_a_changed_canonical_target() {
        let dir = crate::settings::temp_profile("media-link");
        let first = dir.join("first");
        std::fs::create_dir_all(&first).unwrap();
        let path = first.join("image.svg");
        std::fs::write(&path, IMAGE).unwrap();
        let handle = crate::start(crate::CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(first.clone()),
            test_control_port: None,
        })
        .unwrap();
        let approved = handle.media_add(&path).await.unwrap();
        let port = handle.overlay_status().await.unwrap().port;
        let token = handle.settings_get(TOKEN_KEY).await.unwrap();
        let url = format!("/{}/media/{}", token.as_str().unwrap(), approved.id);
        assert_eq!(get(port, &url).await.0, StatusCode::OK);
        let before = path.canonicalize().unwrap();
        std::fs::rename(&path, first.join("IMAGE.svg")).unwrap();
        assert_ne!(before, path.canonicalize().unwrap());
        assert_eq!(get(port, &url).await.0, StatusCode::NOT_FOUND);
        assert!(!handle.media_list().await.unwrap()[0].available);
        assert_eq!(
            handle.media_relink(&approved.id, &path).await.unwrap().id,
            approved.id
        );
        assert_eq!(get(port, &url).await.0, StatusCode::OK);
        handle.shutdown().await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn media_range_keeps_one_bounded_range() {
        let range = |header| media_range(&HeaderValue::from_static(header), MAX_RANGE_SIZE + 10);
        assert_eq!(range("bytes=2-"), Some((2, MAX_RANGE_SIZE + 1)));
        assert_eq!(
            range("bytes=-2"),
            Some((MAX_RANGE_SIZE + 8, MAX_RANGE_SIZE + 9))
        );
        for header in [
            "bytes=-0",
            "bytes=-",
            "bytes=3-2",
            "bytes=0-1,4-5",
            "bytes=+1-",
            "items=0-",
        ] {
            assert_eq!(range(header), None, "{header}");
        }
    }

    #[tokio::test]
    async fn missing_root_returns_a_coded_not_running_error() {
        let dir = crate::settings::temp_profile("overlay-missing-root");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = Arc::new(SettingsStore::open(&dir).unwrap());
        let (events, mut rx) = broadcast::channel(8);
        let config = OverlayConfig {
            host: DEFAULT_HOST,
            port: 0,
            root: dir.join("absent"),
        };
        let error = match start(&config, &settings, events).await {
            Ok(_) => panic!("missing root must refuse to start"),
            Err(error) => error,
        };
        assert_eq!(error.code, CoreErrorCode::NotRunning);
        assert_eq!(error.data["reason"], json!("overlay_root_missing"));
        assert!(matches!(
            rx.try_recv(),
            Ok(CoreEvent::OverlayError {
                code: CoreErrorCode::NotRunning,
                ..
            })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_matches_checks_every_byte() {
        let expected = "a".repeat(64);
        let mut wrong = expected.clone();
        wrong.replace_range(0..1, "b");
        assert!(token_matches(&expected, &expected));
        assert!(!token_matches(&wrong, &expected));
        assert!(!token_matches("short", &expected));
        assert!(!token_matches(&expected, "short"));
    }

    #[tokio::test]
    async fn short_stored_token_is_replaced_and_persisted() {
        let dir = crate::settings::temp_profile("overlay-short-token");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            json!({ "schema_version": 1, "localMediaLibrary": { "token": "short" } }).to_string(),
        )
        .unwrap();
        std::fs::write(dir.join("probe.html"), b"<html>probe</html>").unwrap();
        let settings = Arc::new(SettingsStore::open(&dir).unwrap());
        let (events, _) = broadcast::channel(8);
        let config = OverlayConfig {
            host: DEFAULT_HOST,
            port: 0,
            root: dir.clone(),
        };
        let handle = start(&config, &settings, events).await.unwrap();
        let port = handle.status().await.port;
        let token = settings.get(TOKEN_KEY).as_str().unwrap().to_string();
        assert_eq!(token.len(), 64);
        assert_eq!(
            get(port, "/short/probe.html").await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(port, &format!("/{token}/probe.html")).await.0,
            StatusCode::OK
        );
        let reopened = SettingsStore::open(&dir).unwrap();
        assert_eq!(reopened.get(TOKEN_KEY), json!(token));
        handle.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stored_overlay_port_is_normalized() {
        let dir = crate::settings::temp_profile("overlay-port");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = SettingsStore::open(&dir).unwrap();
        assert_eq!(port_from_settings(&settings), DEFAULT_PORT);

        settings.set(PORT_KEY, json!("3045abc")).unwrap();
        assert_eq!(port_from_settings(&settings), 3045);
        settings.set(PORT_KEY, json!(999)).unwrap();
        assert_eq!(port_from_settings(&settings), DEFAULT_PORT);
        settings.set(PORT_KEY, json!(3055.9)).unwrap();
        assert_eq!(port_from_settings(&settings), 3055);
        settings.set(PORT_KEY, json!("not a port")).unwrap();
        assert_eq!(port_from_settings(&settings), DEFAULT_PORT);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn token_rotation_invalidates_the_old_url() {
        let dir = crate::settings::temp_profile("overlay-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("probe.html"), b"<html>probe</html>").unwrap();
        let settings = Arc::new(SettingsStore::open(&dir).unwrap());
        let (events, _) = broadcast::channel(8);
        let config = OverlayConfig {
            host: DEFAULT_HOST,
            port: 0,
            root: dir.clone(),
        };
        let handle = start(&config, &settings, events).await.unwrap();
        let port = handle.status().await.port;
        let token = settings.get(TOKEN_KEY).as_str().unwrap().to_string();
        assert_eq!(token.len(), 64);
        let (status, body) = get(port, &format!("/{token}/probe.html")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("probe"));

        let _ = handle.rotate_token(&settings).await.unwrap();
        let new_token = settings.get(TOKEN_KEY).as_str().unwrap().to_string();
        assert_ne!(token, new_token);
        assert_eq!(
            get(port, &format!("/{token}/probe.html")).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            get(port, &format!("/{new_token}/probe.html")).await.0,
            StatusCode::OK
        );
        handle.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
