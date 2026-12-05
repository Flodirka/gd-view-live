//! OAuth loopback sign-in kit for API modes: authorization code with PKCE
//! (S256), the system browser, and a one-shot listener on 127.0.0.1 that
//! receives the redirect. The platform supplies data only ([`ApiSignin`]).

use super::ApiToken;
use crate::adapter::ApiSignin;
use crate::error::{CoreError, CoreErrorCode};
use crate::transport::http::{self, HttpRequest};
use base64::Engine as _;
use rand::RngCore;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// How long the kit waits for the user to finish in the browser.
pub const SIGNIN_TIMEOUT: Duration = Duration::from_secs(300);
const CALLBACK_PATH: &str = "/callback";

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

/// A sign-in that waits for the browser to come back to the loopback port.
pub struct PendingSignin {
    signin: ApiSignin,
    listener: TcpListener,
    redirect_uri: String,
    state: String,
    verifier: String,
    /// The address to open in the system browser.
    pub authorize_url: String,
}

/// Bind the loopback port and build the authorize address.
pub async fn begin(signin: ApiSignin) -> Result<PendingSignin, CoreError> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(CoreError::from)?;
    let port = listener.local_addr().map_err(CoreError::from)?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let state = random_text();
    let verifier = random_text();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    let mut url = url::Url::parse(signin.authorize_address)
        .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", signin.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", &signin.scopes.join(" "))
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    Ok(PendingSignin {
        signin,
        listener,
        redirect_uri,
        state,
        verifier,
        authorize_url: url.to_string(),
    })
}

impl PendingSignin {
    /// Wait for the redirect, check its state, and trade the code for a
    /// token. A timeout answers `signin_cancelled`; an error the provider
    /// sends back answers `signin_refused`.
    pub async fn finish(self) -> Result<ApiToken, CoreError> {
        let code = tokio::time::timeout(SIGNIN_TIMEOUT, self.receive_code())
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::SigninCancelled))??;
        let response = http::request(HttpRequest::form(
            self.signin.token_address,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &self.redirect_uri),
                ("client_id", self.signin.client_id),
                ("code_verifier", &self.verifier),
            ],
        ))
        .await?
        .success()?;
        token_from(&response.json()?, None)
    }

    /// Accept connections until one carries the redirect. Other requests (a
    /// browser asking for an icon) get an empty answer.
    async fn receive_code(&self) -> Result<String, CoreError> {
        loop {
            let (mut socket, _) = self.listener.accept().await.map_err(CoreError::from)?;
            let mut buffer = vec![0u8; 8192];
            let read = socket.read(&mut buffer).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buffer[..read]).to_string();
            // The page the browser shows is empty: the window shows the result.
            let _ = socket
                .write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n")
                .await;
            let Some(target) = head
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("GET "))
                .and_then(|rest| rest.split(' ').next())
            else {
                continue;
            };
            let Ok(url) = url::Url::parse(&format!("http://127.0.0.1{target}")) else {
                continue;
            };
            if url.path() != CALLBACK_PATH {
                continue;
            }
            let field = |key: &str| {
                url.query_pairs()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.into_owned())
            };
            if field("state").as_deref() != Some(self.state.as_str()) {
                return Err(refused("state"));
            }
            if let Some(error) = field("error") {
                return Err(refused(if error == "access_denied" {
                    "access_denied"
                } else {
                    "provider_error"
                }));
            }
            return field("code").ok_or_else(|| refused("no_code"));
        }
    }
}

/// Renew a token with its refresh token. The new answer may omit the
/// refresh token; the old one is kept then.
pub async fn refresh(signin: ApiSignin, token: &ApiToken) -> Result<ApiToken, CoreError> {
    let refresh_token = token
        .refresh_token
        .as_deref()
        .ok_or_else(|| CoreError::new(CoreErrorCode::SessionExpired))?;
    let response = http::request(HttpRequest::form(
        signin.token_address,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", signin.client_id),
        ],
    ))
    .await?
    .success()?;
    let mut renewed = token_from(&response.json()?, Some(token))?;
    if renewed.account.is_none() {
        renewed.account = token.account.clone();
    }
    Ok(renewed)
}

/// Read a token answer (RFC 6749, 5.1). `scope` may be a string or a list.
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
        Some(Value::String(text)) => text.split_whitespace().map(str::to_string).collect(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => previous
            .map(|token| token.scopes.clone())
            .unwrap_or_default(),
    };
    Ok(ApiToken {
        access_token,
        refresh_token: answer
            .get("refresh_token")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| previous.and_then(|token| token.refresh_token.clone())),
        expires_at: answer
            .get("expires_in")
            .and_then(Value::as_u64)
            .map(|seconds| now + seconds),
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
    use crate::transport::http::tests::one_shot;

    fn signin_with(token_address: &'static str) -> ApiSignin {
        ApiSignin {
            client_id: "test-client",
            authorize_address: "https://auth.test.invalid/authorize",
            token_address,
            scopes: &["chat:read", "chat:write"],
        }
    }

    fn leak(text: String) -> &'static str {
        Box::leak(text.into_boxed_str())
    }

    #[tokio::test]
    async fn the_loopback_flow_trades_the_code_for_a_token() {
        let (port, token_server) = one_shot(
            "HTTP/1.1 200 OK\r\ncontent-length: 82\r\n\r\n{\"access_token\":\"a1\",\"refresh_token\":\"r1\",\"expires_in\":3600,\"scope\":[\"chat:read\"]}",
        )
        .await;
        let pending = begin(signin_with(leak(format!("http://127.0.0.1:{port}/token"))))
            .await
            .unwrap();
        let authorize = url::Url::parse(&pending.authorize_url).unwrap();
        let query: std::collections::HashMap<_, _> = authorize.query_pairs().into_owned().collect();
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["scope"], "chat:read chat:write");
        assert_eq!(query["client_id"], "test-client");
        let redirect = format!(
            "{}?code=c0de&state={}",
            query["redirect_uri"], query["state"]
        );

        // The browser follows the redirect while the kit waits.
        let browser = tokio::spawn(async move {
            crate::transport::http::request(HttpRequest::get(&redirect)).await
        });
        let token = pending.finish().await.unwrap();
        assert_eq!(browser.await.unwrap().unwrap().status, 204);
        assert_eq!(token.access_token, "a1");
        assert_eq!(token.refresh_token.as_deref(), Some("r1"));
        assert_eq!(token.scopes, vec!["chat:read".to_string()]);
        assert!(token.expires_at.is_some());

        let request = token_server.await.unwrap();
        assert!(request.contains("grant_type=authorization_code"));
        assert!(request.contains("code=c0de"));
        assert!(request.contains("code_verifier="));
    }

    #[tokio::test]
    async fn a_wrong_state_or_a_denial_is_refused() {
        let pending = begin(signin_with("http://127.0.0.1:1/token"))
            .await
            .unwrap();
        let authorize = url::Url::parse(&pending.authorize_url).unwrap();
        let query: std::collections::HashMap<_, _> = authorize.query_pairs().into_owned().collect();
        let redirect = format!("{}?code=x&state=forged", query["redirect_uri"]);
        tokio::spawn(async move { http::request(HttpRequest::get(&redirect)).await });
        let error = pending.finish().await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninRefused);
        assert_eq!(error.data["reason"], "state");

        let pending = begin(signin_with("http://127.0.0.1:1/token"))
            .await
            .unwrap();
        let authorize = url::Url::parse(&pending.authorize_url).unwrap();
        let query: std::collections::HashMap<_, _> = authorize.query_pairs().into_owned().collect();
        let redirect = format!(
            "{}?error=access_denied&state={}",
            query["redirect_uri"], query["state"]
        );
        tokio::spawn(async move { http::request(HttpRequest::get(&redirect)).await });
        let error = pending.finish().await.unwrap_err();
        assert_eq!(error.data["reason"], "access_denied");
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
