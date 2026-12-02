//! Overlay file server (boundary B6).
//!
//! URL shape stays byte-compatible with `widgetUrl` (`desktop/app.js:834`):
//! `http://127.0.0.1:3001/<token>/<page>?...`. Files are read from `app/` in
//! development and from `overlays/` beside the executable in a build. Nothing
//! is embedded in the binary.

use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, OverlayStatus};
use crate::settings::SettingsStore;
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{HeaderValue, CONTENT_LENGTH, CONTENT_TYPE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use rand::RngCore;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};

pub const DEFAULT_PORT: u16 = 3001;
pub const DEFAULT_HOST: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
const TOKEN_BYTES: usize = 32;
const TOKEN_KEY: &str = "localMediaLibrary.token";
const PORT_KEY: &str = "localMediaLibrary.port";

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
/// decimal integer, keep it only in 1024..=65535, otherwise use 3001.
pub fn normalize_port(value: &Value) -> u16 {
    let parsed = match value {
        Value::Number(number) => number.as_f64().map(f64::trunc),
        Value::String(text) => parse_leading_int(text),
        _ => None,
    };
    match parsed {
        Some(port) if (1024.0..=65535.0).contains(&port) => port as u16,
        _ => DEFAULT_PORT,
    }
}

fn parse_leading_int(text: &str) -> Option<f64> {
    let text = text.trim_start();
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'+') => (1.0, &text[1..]),
        Some(b'-') => (-1.0, &text[1..]),
        _ => (1.0, text),
    };
    let length = digits
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if length == 0 {
        return None;
    }
    digits[..length]
        .parse::<f64>()
        .ok()
        .map(|value| value * sign)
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
}

/// A running overlay server.
#[derive(Clone)]
pub struct OverlayHandle {
    control: tokio::sync::mpsc::UnboundedSender<Control>,
    shared: Arc<Shared>,
}

enum Control {
    Rotate {
        reply: oneshot::Sender<Result<OverlayStatus, CoreError>>,
    },
    Stop,
}

impl OverlayHandle {
    pub async fn status(&self) -> OverlayStatus {
        status_of(&self.shared)
    }

    pub async fn rotate_token(&self, settings: &SettingsStore) -> Result<OverlayStatus, CoreError> {
        let token = new_token();
        settings.set(TOKEN_KEY, json!(token))?;
        *self.shared.token.write().expect("token lock poisoned") = token;
        let status = status_of(&self.shared);
        let (reply, receiver) = oneshot::channel();
        let _ = self.control.send(Control::Rotate { reply });
        if let Ok(Ok(status)) = receiver.await {
            return Ok(status);
        }
        Ok(status)
    }

    pub fn stop(&self) {
        let _ = self.control.send(Control::Stop);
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
    settings: &SettingsStore,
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
        port: config.port,
    });
    let (control, mut receiver) = tokio::sync::mpsc::unbounded_channel::<Control>();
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
                            Ok::<Response<Full<Bytes>>, Infallible>(serve(request, shared).await)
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
        while let Some(message) = receiver.recv().await {
            match message {
                Control::Rotate { reply } => {
                    let _ = reply.send(Ok(status_of(&shared)));
                }
                Control::Stop => break,
            }
        }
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
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

fn text(status: StatusCode, body: &str) -> Response<Full<Bytes>> {
    let bytes = Bytes::from(body.to_string());
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(CONTENT_LENGTH, bytes.len())
        .body(Full::new(bytes))
        .unwrap_or_default()
}

async fn serve(request: Request<Incoming>, shared: Arc<Shared>) -> Response<Full<Bytes>> {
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
        })
        .to_string();
        let bytes = Bytes::from(body);
        let response = Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/json; charset=utf-8")
            .header(CONTENT_LENGTH, bytes.len())
            .body(if request.method() == Method::HEAD {
                Full::new(Bytes::new())
            } else {
                Full::new(bytes)
            })
            .unwrap_or_default();
        return with_common_headers(response);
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
            Full::new(Bytes::new())
        } else {
            Full::new(bytes)
        })
        .unwrap_or_default();
    // No token and no request path in logs: only the status code.
    log::info!("overlay status={}", response.status().as_u16());
    with_common_headers(response)
}

fn with_common_headers(mut response: Response<Full<Bytes>>) -> Response<Full<Bytes>> {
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
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    async fn free_port() -> u16 {
        std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    async fn get(port: u16, path: &str) -> (StatusCode, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8_lossy(&response).to_string();
        let status = text
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .map(StatusCode::from_u16)
            .and_then(Result::ok)
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let body = text
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_default()
            .to_string();
        (status, body)
    }

    #[tokio::test]
    async fn missing_root_returns_a_coded_not_running_error() {
        let dir = crate::settings::temp_profile("overlay-missing-root");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = SettingsStore::open(&dir).unwrap();
        let (events, mut rx) = broadcast::channel(8);
        let config = OverlayConfig {
            host: DEFAULT_HOST,
            port: free_port().await,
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
        let settings = SettingsStore::open(&dir).unwrap();
        let port = free_port().await;
        let (events, _) = broadcast::channel(8);
        let config = OverlayConfig {
            host: DEFAULT_HOST,
            port,
            root: dir.clone(),
        };
        let handle = start(&config, &settings, events).await.unwrap();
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
        let settings = SettingsStore::open(&dir).unwrap();
        let port = free_port().await;
        let (events, _) = broadcast::channel(8);
        let config = OverlayConfig {
            host: DEFAULT_HOST,
            port,
            root: dir.clone(),
        };
        let handle = start(&config, &settings, events).await.unwrap();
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
