//! OAuth loopback sign-in kit for API modes. The system browser opens the
//! provider's consent page for the client the user stored in the vault; the
//! answer returns to a one-shot listener on 127.0.0.1. The adapter declares
//! the grant, the loopback address and the provider addresses as data
//! ([`ApiSignin`]); the client id and secret are never in code.
//!
//! - Authorization code with PKCE (S256): the redirect carries the code in
//!   its query; the kit trades it for a token and sends the client secret
//!   when the vault holds one.
//! - Implicit: the token comes back in the URL fragment, which a browser
//!   never sends. The listener serves one page that reads the fragment and
//!   posts it to the same path as JSON, so the token never travels in a query.
//!
//! A request with a wrong or missing `state` gets an answer, and the
//! listener keeps waiting until [`SIGNIN_TIMEOUT`].

use super::{ApiToken, OAuthClient};
use crate::adapter::{ApiSignin, OAuthGrant};
use crate::error::{CoreError, CoreErrorCode};
use crate::transport::http::{self, HttpRequest};
use base64::Engine as _;
use rand::RngCore;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// How long the kit waits for the user to finish in the browser.
pub const SIGNIN_TIMEOUT: Duration = Duration::from_secs(300);
/// The largest request the listener reads: the head and the posted token.
const REQUEST_LIMIT: usize = 64 * 1024;
/// How long the listener waits for the full request on one connection. A
/// connection that sends nothing (a browser's speculative connection, another
/// local program) is closed after it, and the listener accepts the next one.
const READ_LIMIT: Duration = Duration::from_secs(3);

/// The two texts the browser shows when the sign-in ends, in the interface
/// language. The app sets them; the core holds no interface text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SigninTexts {
    pub done: String,
    pub failed: String,
}

fn random_text() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn refused(reason: &str) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::SigninRefused,
        serde_json::json!({ "reason": reason }),
    )
}

/// The reason of a provider error: a denial by the user or any other error.
fn provider_refusal(error: &str) -> CoreError {
    refused(if error == "access_denied" {
        "access_denied"
    } else {
        "provider_error"
    })
}

// Never copy an OAuth response or its free-form description into the log.
fn provider_code(body: &Value) -> &'static str {
    if body["error"] == "invalid_request"
        && matches!(
            body["error_description"].as_str(),
            Some("client_secret is missing." | "client_secret is missing")
        )
    {
        return "missing_client_secret";
    }
    match body["error"].as_str() {
        Some("invalid_client") => "invalid_client",
        Some("invalid_grant") => "invalid_grant",
        Some("invalid_request") => "invalid_request",
        Some("unauthorized_client") => "unauthorized_client",
        Some("invalid_scope") => "invalid_scope",
        Some("access_denied") => "access_denied",
        Some("temporarily_unavailable") => "temporarily_unavailable",
        Some("not_configured") => "not_configured",
        _ => "other",
    }
}

async fn token_request(
    step: &'static str,
    client: &OAuthClient,
    request: HttpRequest,
) -> Result<http::HttpResponse, CoreError> {
    let route = if client.token_service.is_some() {
        "service"
    } else {
        "direct"
    };
    let started = std::time::Instant::now();
    let result = http::request(request).await;
    let status = result.as_ref().map_or(0, |response| response.status);
    log::info!(
        "code=oauth_request step={step} route={route} status={status} elapsed_ms={}",
        started.elapsed().as_millis()
    );
    let response = result?;
    if !(200..300).contains(&response.status) {
        let body = response.json().unwrap_or(Value::Null);
        log::warn!(
            "code=oauth_refused step={step} status={} reason={}",
            response.status,
            provider_code(&body)
        );
    }
    Ok(response)
}

/// A sign-in that waits for the browser to come back to the loopback port.
pub struct PendingSignin {
    signin: ApiSignin,
    client: OAuthClient,
    texts: SigninTexts,
    listener: TcpListener,
    redirect_uri: String,
    state: String,
    verifier: String,
    limit: Duration,
    /// The address to open in the system browser.
    pub authorize_url: String,
}

/// Check the client, bind the loopback port and build the authorize address.
/// A client with no id answers `client_id_missing`.
pub async fn begin(
    signin: ApiSignin,
    client: OAuthClient,
    texts: SigninTexts,
) -> Result<PendingSignin, CoreError> {
    if client.client_id.trim().is_empty() {
        return Err(CoreError::new(CoreErrorCode::ClientIdMissing));
    }
    let loopback = signin.loopback;
    let listener = TcpListener::bind(("127.0.0.1", loopback.port))
        .await
        .map_err(CoreError::from)?;
    let port = listener.local_addr().map_err(CoreError::from)?.port();
    let redirect_uri = loopback.redirect_address(port);
    let state = random_text();
    let verifier = random_text();
    let mut url = url::Url::parse(signin.authorize_address)
        .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", &signin.scopes.join(" "))
            .append_pair("state", &state);
        match signin.grant {
            OAuthGrant::Implicit => {
                query.append_pair("response_type", "token");
            }
            OAuthGrant::CodePkce => {
                let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(Sha256::digest(verifier.as_bytes()));
                query
                    .append_pair("response_type", "code")
                    .append_pair("code_challenge", &challenge)
                    .append_pair("code_challenge_method", "S256");
            }
        }
        for (name, value) in signin.authorize_params {
            query.append_pair(name, value);
        }
    }
    Ok(PendingSignin {
        signin,
        client,
        texts,
        listener,
        redirect_uri,
        state,
        verifier,
        limit: SIGNIN_TIMEOUT,
        authorize_url: url.to_string(),
    })
}

/// One request the listener read.
struct Request {
    method: String,
    url: url::Url,
    body: Vec<u8>,
}

impl Request {
    fn field(&self, key: &str) -> Option<String> {
        self.url
            .query_pairs()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.into_owned())
    }
}

/// What the browser brought back, with the socket that waits for the page.
enum Answer {
    Code(String),
    Token(Value),
}

impl PendingSignin {
    /// Wait for the answer, check its state and return the token. A timeout
    /// answers `signin_timeout`; an error the provider sends back answers
    /// `signin_refused`. The browser shows the done or the failed text.
    pub async fn finish(self) -> Result<ApiToken, CoreError> {
        log::info!("code=signin mode=api step=wait_callback");
        let (answer, socket) = tokio::time::timeout(self.limit, self.receive())
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::SigninTimeout))??;
        let result = match answer {
            Ok(Answer::Code(code)) => {
                log::info!("code=signin mode=api step=exchange");
                self.trade(&code).await
            }
            Ok(Answer::Token(fields)) => token_from(&fields, None),
            Err(error) => Err(error),
        };
        let mut socket = socket;
        let ok = result.is_ok();
        let text = if ok {
            &self.texts.done
        } else {
            &self.texts.failed
        };
        let response = match self.signin.grant {
            OAuthGrant::CodePkce => html_response(&result_page(text)),
            OAuthGrant::Implicit => json_response(&serde_json::json!({ "ok": ok }).to_string()),
        };
        let _ = socket.write_all(response.as_bytes()).await;
        result
    }

    /// Trade an authorization code for a token.
    async fn trade(&self, code: &str) -> Result<ApiToken, CoreError> {
        let mut fields = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("client_id", self.client.client_id.as_str()),
            ("code_verifier", self.verifier.as_str()),
        ];
        if let Some(secret) = self.client.secret() {
            fields.push(("client_secret", secret));
        }
        let token_address = self
            .client
            .token_service
            .or(self.signin.token_address)
            .ok_or_else(|| CoreError::new(CoreErrorCode::InvalidAddress))?;
        let response = token_request(
            "exchange",
            &self.client,
            HttpRequest::form(token_address, &fields),
        )
        .await?;
        let response = response.success()?;
        token_from(&response.json()?, None)
    }

    /// Accept requests until one carries the answer with our state. Every
    /// other request gets an answer and the listener keeps waiting. The
    /// socket of the answer is returned open, for the result page.
    async fn receive(&self) -> Result<(Result<Answer, CoreError>, TcpStream), CoreError> {
        let path = self.signin.loopback.path;
        loop {
            let (mut socket, _) = self.listener.accept().await.map_err(CoreError::from)?;
            // A connection that sends no full request in time is closed
            // without an answer.
            let Ok(read) = tokio::time::timeout(READ_LIMIT, read_request(&mut socket)).await else {
                continue;
            };
            let Some(request) = read else {
                let _ = socket.write_all(plain_response(400).as_bytes()).await;
                continue;
            };
            if request.url.path() != path {
                let _ = socket.write_all(plain_response(404).as_bytes()).await;
                continue;
            }
            match (self.signin.grant, request.method.as_str()) {
                (OAuthGrant::CodePkce, "GET") => {
                    if request.field("state").as_deref() != Some(self.state.as_str()) {
                        let page = result_page(&self.texts.failed);
                        let _ = socket.write_all(html_response(&page).as_bytes()).await;
                        continue;
                    }
                    if let Some(error) = request.field("error") {
                        return Ok((Err(provider_refusal(&error)), socket));
                    }
                    let answer = request
                        .field("code")
                        .map(Answer::Code)
                        .ok_or_else(|| refused("no_code"));
                    return Ok((answer, socket));
                }
                (OAuthGrant::Implicit, "GET") => {
                    let page = implicit_page(&self.texts);
                    let _ = socket.write_all(html_response(&page).as_bytes()).await;
                }
                (OAuthGrant::Implicit, "POST") => {
                    let fields: Value =
                        serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                    let text = |key: &str| fields.get(key).and_then(Value::as_str);
                    if text("state") != Some(self.state.as_str()) {
                        let answer = json_response(r#"{"ok":false}"#);
                        let _ = socket.write_all(answer.as_bytes()).await;
                        continue;
                    }
                    if let Some(error) = text("error").filter(|error| !error.is_empty()) {
                        return Ok((Err(provider_refusal(error)), socket));
                    }
                    return Ok((Ok(Answer::Token(fields)), socket));
                }
                _ => {
                    let _ = socket.write_all(plain_response(405).as_bytes()).await;
                }
            }
        }
    }

    /// Wait at most `limit` instead of [`SIGNIN_TIMEOUT`].
    #[cfg(test)]
    fn with_limit(mut self, limit: Duration) -> Self {
        self.limit = limit;
        self
    }
}

/// Read one HTTP/1 request: the request line, the head and a body of
/// `content-length` bytes. `None` for a request the listener cannot read.
async fn read_request(socket: &mut TcpStream) -> Option<Request> {
    let mut raw = Vec::new();
    let mut buffer = [0u8; 4096];
    let (head_end, length) = loop {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
        if raw.len() > REQUEST_LIMIT {
            return None;
        }
        if let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]);
            let length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if end + 4 + length > REQUEST_LIMIT {
                return None;
            }
            break (end, length);
        }
    };
    while raw.len() < head_end + 4 + length {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&buffer[..read]);
    }
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let mut words = head.lines().next()?.split(' ');
    let method = words.next()?.to_string();
    let url = url::Url::parse(&format!("http://127.0.0.1{}", words.next()?)).ok()?;
    let body = raw[head_end + 4..head_end + 4 + length].to_vec();
    Some(Request { method, url, body })
}

fn plain_response(status: u16) -> String {
    format!("HTTP/1.1 {status} \r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
}

fn html_response(page: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
        page.len()
    )
}

fn json_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Text for an HTML element: `&`, `<`, `>` and `"` escaped.
fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The page that shows one text.
fn result_page(text: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>GD View Live</title></head><body><p>{}</p></body></html>",
        escape_html(text)
    )
}

/// The implicit-grant page: it reads the fragment (and the query, where a
/// provider puts an error), posts the fields to the same path, and shows the
/// done or the failed text from the answer.
fn implicit_page(texts: &SigninTexts) -> String {
    // A JSON string in a script: `<` is escaped so no text ends the script.
    let json = |text: &str| Value::from(text).to_string().replace('<', "\\u003c");
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>GD View Live</title></head><body><p id=\"status\"></p><script>\
(function () {{\
var done = {done}, failed = {failed};\
var hash = new URLSearchParams(window.location.hash.substring(1));\
var query = new URLSearchParams(window.location.search);\
var pick = function (key) {{ return hash.get(key) || query.get(key) || ''; }};\
var data = {{ access_token: pick('access_token'), scope: pick('scope'), state: pick('state'), error: pick('error') }};\
var show = function (ok) {{ document.getElementById('status').textContent = ok ? done : failed; }};\
history.replaceState(null, '', window.location.pathname);\
fetch(window.location.pathname, {{ method: 'POST', headers: {{ 'content-type': 'application/json' }}, body: JSON.stringify(data) }})\
.then(function (r) {{ return r.json(); }}).then(function (r) {{ show(r.ok === true); }}).catch(function () {{ show(false); }});\
}})();</script></body></html>",
        done = json(&texts.done),
        failed = json(&texts.failed),
    )
}

/// How long before its expiry a token is renewed.
pub const RENEW_BEFORE: Duration = Duration::from_secs(120);

/// True when the token expires within [`RENEW_BEFORE`] and can be renewed.
pub fn needs_renewal(token: &ApiToken) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    token.refresh_token.is_some()
        && token
            .expires_at
            .is_some_and(|expires_at| expires_at <= now + RENEW_BEFORE.as_secs())
}

/// Renew a token with its refresh token, sending the client secret when the
/// vault holds one. The new answer may omit the refresh token; the old one
/// is kept then.
pub async fn refresh(
    signin: ApiSignin,
    client: &OAuthClient,
    token: &ApiToken,
) -> Result<ApiToken, CoreError> {
    let refresh_token = token
        .refresh_token
        .as_deref()
        .ok_or_else(|| CoreError::new(CoreErrorCode::SessionExpired))?;
    let token_address = client
        .token_service
        .or(signin.token_address)
        .ok_or_else(|| CoreError::new(CoreErrorCode::SessionExpired))?;
    let mut fields = vec![
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
        ("client_id", client.client_id.as_str()),
    ];
    if let Some(secret) = client.secret() {
        fields.push(("client_secret", secret));
    }
    let response =
        token_request("refresh", client, HttpRequest::form(token_address, &fields)).await?;
    // RFC 6749, 5.2: a refused refresh token answers 400 (`invalid_grant`).
    if response.status == 400 {
        return Err(CoreError::with_data(
            CoreErrorCode::SessionExpired,
            serde_json::json!({"status": 400}),
        ));
    }
    let response = response.success()?;
    let mut renewed = token_from(&response.json()?, Some(token))?;
    if renewed.account.is_none() {
        renewed.account = token.account.clone();
    }
    Ok(renewed)
}

/// Read a token answer (RFC 6749, 4.2.2 and 5.1). `scope` may be a string or
/// a list; `expires_in` a number or, from a fragment, a numeric string.
fn token_from(answer: &Value, previous: Option<&ApiToken>) -> Result<ApiToken, CoreError> {
    let access_token = answer
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| CoreError::new(CoreErrorCode::ProtocolError))?
        .to_string();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let scopes = match answer.get("scope") {
        Some(Value::String(text)) if !text.is_empty() => {
            text.split_whitespace().map(str::to_string).collect()
        }
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => previous
            .map(|token| token.scopes.clone())
            .unwrap_or_default(),
    };
    let expires_in = match answer.get("expires_in") {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse().ok(),
        _ => None,
    };
    Ok(ApiToken {
        access_token,
        refresh_token: answer
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .or_else(|| previous.and_then(|token| token.refresh_token.clone())),
        expires_at: expires_in.map(|seconds| now + seconds),
        scopes,
        account: None,
    })
}

/// Open an `http` or `https` address in the user's default browser.
pub fn open_in_browser(address: &str) -> Result<(), CoreError> {
    let url =
        url::Url::parse(address).map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(CoreError::new(CoreErrorCode::InvalidAddress));
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let verb = wide("open");
        let target = wide(url.as_str());
        // SAFETY: both strings are NUL-terminated UTF-16 that live for the
        // call; the other pointers may be null.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW returns a value above 32 on success.
        if result as usize > 32 {
            return Ok(());
        }
    }
    Err(CoreError::new(CoreErrorCode::Internal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::Loopback;
    use crate::transport::http::tests::one_shot;
    use std::collections::HashMap;

    const SHORT: Duration = Duration::from_millis(400);

    fn texts() -> SigninTexts {
        SigninTexts {
            done: "test-done".into(),
            failed: "test-failed".into(),
        }
    }

    fn client(secret: Option<&str>) -> OAuthClient {
        OAuthClient {
            client_id: "test-client".into(),
            client_secret: secret.map(str::to_string),
            token_service: None,
        }
    }

    fn signin(grant: OAuthGrant, token_address: Option<&'static str>) -> ApiSignin {
        ApiSignin {
            grant,
            loopback: Loopback {
                host: "localhost",
                port: 0,
                path: "/auth/test",
            },
            authorize_address: "https://auth.test.invalid/authorize",
            token_address,
            scopes: &["chat:read", "chat:write"],
            authorize_params: &[("prompt", "consent")],
        }
    }

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    fn query(pending: &PendingSignin) -> HashMap<String, String> {
        url::Url::parse(&pending.authorize_url)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect()
    }

    /// The loopback address the browser reaches: the redirect with its host
    /// replaced by 127.0.0.1, where the listener binds.
    fn callback(query: &HashMap<String, String>) -> String {
        query["redirect_uri"].replace("localhost", "127.0.0.1")
    }

    async fn browser_get(address: String) -> http::HttpResponse {
        http::request(HttpRequest::get(&address)).await.unwrap()
    }

    async fn browser_post(address: String, body: Value) -> http::HttpResponse {
        http::request(HttpRequest::json("POST", &address, &body))
            .await
            .unwrap()
    }

    fn body(response: &http::HttpResponse) -> String {
        String::from_utf8_lossy(&response.body).to_string()
    }

    // Authorization code with PKCE.

    #[tokio::test]
    async fn the_code_grant_trades_the_code_with_the_client_secret() {
        let (port, token_server) = one_shot(
            "HTTP/1.1 200 OK\r\ncontent-length: 82\r\n\r\n{\"access_token\":\"a1\",\"refresh_token\":\"r1\",\"expires_in\":3600,\"scope\":[\"chat:read\"]}",
        )
        .await;
        let token_address = leak(format!("http://127.0.0.1:{port}/token"));
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some(token_address)),
            client(Some("test-secret")),
            texts(),
        )
        .await
        .unwrap();
        let query = query(&pending);
        assert_eq!(query["response_type"], "code");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["scope"], "chat:read chat:write");
        assert_eq!(query["client_id"], "test-client");
        assert_eq!(query["prompt"], "consent");
        assert!(query["redirect_uri"].starts_with("http://localhost:"));
        assert!(query["redirect_uri"].ends_with("/auth/test"));
        assert!(!pending.authorize_url.contains("test-secret"));
        let redirect = format!("{}?code=c0de&state={}", callback(&query), query["state"]);

        let browser = tokio::spawn(browser_get(redirect));
        let token = pending.finish().await.unwrap();
        let page = browser.await.unwrap();
        assert_eq!(page.status, 200);
        assert!(body(&page).contains("test-done"));
        assert_eq!(token.access_token, "a1");
        assert_eq!(token.refresh_token.as_deref(), Some("r1"));
        assert_eq!(token.scopes, vec!["chat:read".to_string()]);
        assert!(token.expires_at.is_some());

        let request = token_server.await.unwrap();
        assert!(request.contains("grant_type=authorization_code"));
        assert!(request.contains("code=c0de"));
        assert!(request.contains("code_verifier="));
        assert!(request.contains("client_secret=test-secret"));
    }

    #[tokio::test]
    async fn the_code_grant_sends_no_secret_when_the_vault_holds_none() {
        let (port, token_server) =
            one_shot("HTTP/1.1 200 OK\r\ncontent-length: 21\r\n\r\n{\"access_token\":\"a1\"}")
                .await;
        let token_address = leak(format!("http://127.0.0.1:{port}/token"));
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some(token_address)),
            client(None),
            texts(),
        )
        .await
        .unwrap();
        let query = query(&pending);
        let redirect = format!("{}?code=c0de&state={}", callback(&query), query["state"]);
        tokio::spawn(browser_get(redirect));
        pending.finish().await.unwrap();
        assert!(!token_server.await.unwrap().contains("client_secret"));
    }

    #[tokio::test]
    async fn the_code_grant_answers_a_wrong_state_and_keeps_waiting() {
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some("http://127.0.0.1:1/token")),
            client(None),
            texts(),
        )
        .await
        .unwrap()
        .with_limit(SHORT);
        let query = query(&pending);
        let forged = format!("{}?code=x&state=forged", callback(&query));
        let browser = tokio::spawn(browser_get(forged));
        let error = pending.finish().await.unwrap_err();
        let page = browser.await.unwrap();
        assert!(body(&page).contains("test-failed"));
        assert_eq!(error.code, CoreErrorCode::SigninTimeout);
    }

    #[tokio::test]
    async fn the_code_grant_refuses_a_provider_error() {
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some("http://127.0.0.1:1/token")),
            client(None),
            texts(),
        )
        .await
        .unwrap();
        let query = query(&pending);
        let denied = format!(
            "{}?error=access_denied&state={}",
            callback(&query),
            query["state"]
        );
        let browser = tokio::spawn(browser_get(denied));
        let error = pending.finish().await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninRefused);
        assert_eq!(error.data["reason"], "access_denied");
        assert!(body(&browser.await.unwrap()).contains("test-failed"));
    }

    #[tokio::test]
    async fn the_code_grant_times_out() {
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some("http://127.0.0.1:1/token")),
            client(None),
            texts(),
        )
        .await
        .unwrap()
        .with_limit(SHORT);
        let error = pending.finish().await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninTimeout);
    }

    #[tokio::test]
    async fn a_missing_client_id_answers_its_code() {
        for grant in [OAuthGrant::CodePkce, OAuthGrant::Implicit] {
            let blank = OAuthClient {
                client_id: " ".into(),
                client_secret: None,
                token_service: None,
            };
            let result = begin(signin(grant, None), blank, texts()).await;
            assert_eq!(
                result.err().map(|error| error.code),
                Some(CoreErrorCode::ClientIdMissing)
            );
        }
    }

    // Implicit grant.

    #[tokio::test]
    async fn the_implicit_grant_takes_the_posted_fragment() {
        let pending = begin(signin(OAuthGrant::Implicit, None), client(None), texts())
            .await
            .unwrap();
        let query = query(&pending);
        assert_eq!(query["response_type"], "token");
        assert!(!query.contains_key("code_challenge"));
        let address = callback(&query);
        let state = query["state"].clone();
        let browser = tokio::spawn(async move {
            // The browser loads the page; its script posts the fragment.
            let page = browser_get(address.clone()).await;
            let answer = browser_post(
                address,
                serde_json::json!({
                    "access_token": "a1",
                    "scope": "chat:read chat:edit",
                    "state": state,
                    "error": "",
                }),
            )
            .await;
            (page, answer)
        });
        let token = pending.finish().await.unwrap();
        let (page, answer) = browser.await.unwrap();
        let page = body(&page);
        assert!(page.contains("location.hash"));
        assert!(page.contains("\"test-done\""));
        assert!(!page.contains("a1"));
        assert_eq!(body(&answer), r#"{"ok":true}"#);
        assert_eq!(token.access_token, "a1");
        assert_eq!(token.scopes, vec!["chat:read", "chat:edit"]);
        assert_eq!(token.refresh_token, None);
    }

    #[tokio::test]
    async fn the_implicit_grant_answers_a_wrong_state_and_keeps_waiting() {
        let pending = begin(signin(OAuthGrant::Implicit, None), client(None), texts())
            .await
            .unwrap()
            .with_limit(SHORT);
        let address = callback(&query(&pending));
        let browser = tokio::spawn(browser_post(
            address,
            serde_json::json!({ "access_token": "a1", "state": "forged" }),
        ));
        let error = pending.finish().await.unwrap_err();
        assert_eq!(body(&browser.await.unwrap()), r#"{"ok":false}"#);
        assert_eq!(error.code, CoreErrorCode::SigninTimeout);
    }

    #[tokio::test]
    async fn the_implicit_grant_refuses_a_provider_error() {
        let pending = begin(signin(OAuthGrant::Implicit, None), client(None), texts())
            .await
            .unwrap();
        let query = query(&pending);
        let browser = tokio::spawn(browser_post(
            callback(&query),
            serde_json::json!({ "error": "access_denied", "state": query["state"] }),
        ));
        let error = pending.finish().await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninRefused);
        assert_eq!(error.data["reason"], "access_denied");
        assert_eq!(body(&browser.await.unwrap()), r#"{"ok":false}"#);
    }

    #[tokio::test]
    async fn the_implicit_grant_times_out() {
        let pending = begin(signin(OAuthGrant::Implicit, None), client(None), texts())
            .await
            .unwrap()
            .with_limit(SHORT);
        let error = pending.finish().await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninTimeout);
    }

    /// A stray request (a prefetch, another local process) gets an answer;
    /// the real redirect after it still signs in.
    #[tokio::test]
    async fn a_stray_request_then_the_real_redirect_signs_in() {
        let (port, _token_server) =
            one_shot("HTTP/1.1 200 OK\r\ncontent-length: 21\r\n\r\n{\"access_token\":\"a1\"}")
                .await;
        let token_address = leak(format!("http://127.0.0.1:{port}/token"));
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some(token_address)),
            client(None),
            texts(),
        )
        .await
        .unwrap();
        let query = query(&pending);
        let address = callback(&query);
        let state = query["state"].clone();
        let browser = tokio::spawn(async move {
            let stray = browser_get(address.clone()).await;
            let other = browser_get(address.replace("/auth/test", "/favicon.ico")).await;
            let real = browser_get(format!("{address}?code=c0de&state={state}")).await;
            (stray, other, real)
        });
        let token = pending.finish().await.unwrap();
        let (stray, other, real) = browser.await.unwrap();
        assert_eq!(stray.status, 200);
        assert_eq!(other.status, 404);
        assert!(body(&real).contains("test-done"));
        assert_eq!(token.access_token, "a1");
    }

    /// A connection that sends nothing does not block the listener: it is
    /// closed after [`READ_LIMIT`] without an answer, and the real redirect
    /// signs in.
    #[tokio::test]
    async fn a_silent_connection_then_the_real_redirect_signs_in() {
        let (port, _token_server) = one_shot(
            "HTTP/1.1 200 OK
content-length: 21

{\"access_token\":\"a1\"}",
        )
        .await;
        let token_address = leak(format!("http://127.0.0.1:{port}/token"));
        let pending = begin(
            signin(OAuthGrant::CodePkce, Some(token_address)),
            client(None),
            texts(),
        )
        .await
        .unwrap();
        let query = query(&pending);
        let address = callback(&query);
        let loopback = url::Url::parse(&address).unwrap();
        let silent = TcpStream::connect(("127.0.0.1", loopback.port().unwrap()))
            .await
            .unwrap();
        let started = std::time::Instant::now();
        let browser = tokio::spawn(browser_get(format!(
            "{address}?code=c0de&state={}",
            query["state"]
        )));
        let token = pending.finish().await.unwrap();
        assert!(body(&browser.await.unwrap()).contains("test-done"));
        assert_eq!(token.access_token, "a1");
        assert!(started.elapsed() < READ_LIMIT + Duration::from_secs(2));
        let mut silent = silent;
        let mut answer = Vec::new();
        silent.read_to_end(&mut answer).await.unwrap();
        assert!(answer.is_empty(), "the silent connection gets no answer");
    }

    #[tokio::test]
    async fn a_refresh_sends_the_client_secret_when_the_vault_holds_one() {
        let (port, token_server) =
            one_shot("HTTP/1.1 200 OK\r\ncontent-length: 21\r\n\r\n{\"access_token\":\"a2\"}")
                .await;
        let token_address = leak(format!("http://127.0.0.1:{port}/token"));
        let token = ApiToken {
            access_token: "a1".into(),
            refresh_token: Some("r1".into()),
            ..ApiToken::default()
        };
        let renewed = refresh(
            signin(OAuthGrant::CodePkce, Some(token_address)),
            &client(Some("test-secret")),
            &token,
        )
        .await
        .unwrap();
        assert_eq!(renewed.access_token, "a2");
        assert_eq!(renewed.refresh_token.as_deref(), Some("r1"));
        let request = token_server.await.unwrap();
        assert!(request.contains("grant_type=refresh_token"));
        assert!(request.contains("client_secret=test-secret"));
    }

    #[test]
    fn only_known_oauth_error_codes_are_logged() {
        assert_eq!(
            provider_code(
                &serde_json::json!({"error":"invalid_request","error_description":"client_secret is missing."})
            ),
            "missing_client_secret"
        );
        assert_eq!(
            provider_code(
                &serde_json::json!({"error":"invalid_request","error_description":"private"})
            ),
            "invalid_request"
        );
        for (error, expected) in [
            ("invalid_client", "invalid_client"),
            ("invalid_grant", "invalid_grant"),
            ("not_configured", "not_configured"),
            ("temporarily_unavailable", "temporarily_unavailable"),
            ("private text", "other"),
        ] {
            assert_eq!(
                provider_code(&serde_json::json!({"error":error,"error_description":"private"})),
                expected
            );
        }
    }

    #[test]
    fn the_page_texts_are_escaped() {
        let page = result_page("<b>&\"");
        assert!(page.contains("&lt;b&gt;&amp;&quot;"));
        let page = implicit_page(&SigninTexts {
            done: "</script>".into(),
            failed: String::new(),
        });
        assert!(!page.contains("</script>\""));
    }

    #[test]
    fn a_refresh_answer_keeps_the_old_refresh_token() {
        let previous = ApiToken {
            access_token: "old".into(),
            refresh_token: Some("keep".into()),
            scopes: vec!["chat:read".into()],
            ..ApiToken::default()
        };
        let token = token_from(
            &serde_json::json!({ "access_token": "new" }),
            Some(&previous),
        )
        .unwrap();
        assert_eq!(token.refresh_token.as_deref(), Some("keep"));
        assert_eq!(token.scopes, previous.scopes);
        assert_eq!(
            token_from(&serde_json::json!({}), None).unwrap_err().code,
            CoreErrorCode::ProtocolError
        );
    }
}
