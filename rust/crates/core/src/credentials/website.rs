//! The website session after a sign-in, for every platform: the cookies of
//! the platform's cookie domain, the signed-in check and the account check
//! (`docs/PLATFORMS.md`, Website transport, Sign-in). The platform supplies
//! the data; nothing here names a platform.

use super::{AccountName, Cookie, WebsiteSession};
use crate::adapter::{AccountCheck, WebsiteSignin};
use crate::error::{CoreError, CoreErrorCode};
use crate::transport::http::{request, HttpRequest};

/// True when a cookie belongs to `domain` or one of its subdomains.
pub(crate) fn in_domain(cookie_domain: &str, domain: &str) -> bool {
    let cookie_domain = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    cookie_domain == domain || cookie_domain.ends_with(&format!(".{domain}"))
}

/// The session of a finished sign-in: the cookies of the cookie domain, named
/// with the account when the platform declares an account check. No session
/// cookie means the user closed the window before signing in:
/// `signin_cancelled`. An account check the website refuses answers
/// `signin_refused`.
pub(crate) async fn session_from(
    signin: WebsiteSignin,
    cookies: Vec<Cookie>,
) -> Result<WebsiteSession, CoreError> {
    let cookies: Vec<Cookie> = cookies
        .into_iter()
        .filter(|cookie| in_domain(&cookie.domain, signin.cookie_domain))
        .collect();
    if !cookies
        .iter()
        .any(|cookie| cookie.name == signin.session_cookie && !cookie.value.is_empty())
    {
        return Err(CoreError::new(CoreErrorCode::SigninCancelled));
    }
    let mut session = WebsiteSession {
        account: None,
        cookies,
    };
    if let Some(check) = signin.account_check {
        session.account = Some(check_account(check, &session).await.map_err(|error| {
            if error.code == CoreErrorCode::SessionExpired {
                CoreError::new(CoreErrorCode::SigninRefused)
            } else {
                error
            }
        })?);
    }
    Ok(session)
}

/// Ask the website who the session belongs to. A session without the auth
/// cookie, or one the website refuses (401, 403), answers `session_expired`;
/// the interface then asks for a new sign-in. An answer without the account
/// fields answers `protocol_error`.
pub async fn check_account(
    check: AccountCheck,
    session: &WebsiteSession,
) -> Result<AccountName, CoreError> {
    let expired = || CoreError::new(CoreErrorCode::SessionExpired);
    let token = session
        .cookies
        .iter()
        .find(|cookie| cookie.name == check.auth_cookie && !cookie.value.is_empty())
        .ok_or_else(expired)?;
    let response = request(HttpRequest::get(check.address).header(
        "authorization",
        &format!("{} {}", check.auth_scheme, token.value),
    ))
    .await?;
    if matches!(response.status, 401 | 403) {
        return Err(expired());
    }
    let body = response.success()?.json()?;
    let field = |pointer: &str| match body.pointer(pointer)? {
        serde_json::Value::String(text) if !text.is_empty() => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    };
    match (field(check.id), field(check.name)) {
        (Some(id), Some(name)) => Ok(AccountName { id, name }),
        _ => Err(CoreError::new(CoreErrorCode::ProtocolError)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::http::tests::one_shot;

    fn cookie(name: &str, domain: &str) -> Cookie {
        Cookie {
            name: name.into(),
            value: format!("{name}-value"),
            domain: domain.into(),
            path: "/".into(),
            expires: None,
            secure: true,
            http_only: true,
        }
    }

    fn signin(account_check: Option<AccountCheck>) -> WebsiteSignin {
        WebsiteSignin {
            signin_address: "https://chat.test.invalid/signin",
            cookie_domain: "test.invalid",
            session_cookie: "session",
            account_check,
        }
    }

    fn check(port: u16) -> AccountCheck {
        AccountCheck {
            address: Box::leak(format!("http://127.0.0.1:{port}/api/me").into_boxed_str()),
            auth_cookie: "session",
            auth_scheme: "Test",
            id: "/user/id",
            name: "/user/login",
        }
    }

    #[test]
    fn a_cookie_belongs_to_its_domain_and_subdomains_only() {
        assert!(in_domain(".test.invalid", "test.invalid"));
        assert!(in_domain("chat.TEST.invalid", "test.invalid"));
        assert!(!in_domain("othertest.invalid", "test.invalid"));
        assert!(!in_domain("test.invalid.example", "test.invalid"));
    }

    #[tokio::test]
    async fn the_session_keeps_only_cookie_domain_cookies_and_needs_the_session_cookie() {
        let session = session_from(
            signin(None),
            vec![
                cookie("session", ".test.invalid"),
                cookie("other", "other.invalid"),
                cookie("pref", "chat.test.invalid"),
            ],
        )
        .await
        .unwrap();
        let names: Vec<_> = session.cookies.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["session", "pref"]);
        assert_eq!(session.account, None);

        // The window closed before the user signed in.
        let error = session_from(signin(None), vec![cookie("pref", "test.invalid")])
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninCancelled);
        let error = session_from(signin(None), vec![cookie("session", "other.invalid")])
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninCancelled);
    }

    #[tokio::test]
    async fn the_account_check_names_the_account_with_the_auth_cookie() {
        let (port, server) = one_shot(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 42\r\n\r\n{\"user\":{\"id\":12345,\"login\":\"viewer_one\"}}",
        )
        .await;
        let session = session_from(
            signin(Some(check(port))),
            vec![cookie("session", "test.invalid")],
        )
        .await
        .unwrap();
        assert_eq!(
            session.account,
            Some(AccountName {
                id: "12345".into(),
                name: "viewer_one".into()
            })
        );
        let raw = server.await.unwrap();
        assert!(raw.starts_with("GET /api/me HTTP/1.1\r\n"), "{raw}");
        assert!(
            raw.contains("authorization: Test session-value\r\n"),
            "{raw}"
        );
    }

    #[tokio::test]
    async fn a_refused_session_has_expired() {
        for status in ["401 Unauthorized", "403 Forbidden"] {
            let answer: &'static str = Box::leak(
                format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\n\r\n").into_boxed_str(),
            );
            let (port, _server) = one_shot(answer).await;
            let session = WebsiteSession {
                account: None,
                cookies: vec![cookie("session", "test.invalid")],
            };
            let error = check_account(check(port), &session).await.unwrap_err();
            assert_eq!(error.code, CoreErrorCode::SessionExpired, "{status}");
        }
        // At sign-in the same refusal is a refused sign-in.
        let (port, _server) =
            one_shot("HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n").await;
        let error = session_from(
            signin(Some(check(port))),
            vec![cookie("session", "test.invalid")],
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SigninRefused);
        // A session without the auth cookie needs no request to expire.
        let error = check_account(
            check(1),
            &WebsiteSession {
                account: None,
                cookies: vec![],
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SessionExpired);
    }

    #[tokio::test]
    async fn an_answer_without_the_account_is_a_protocol_error() {
        let (port, _server) = one_shot(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\n\r\n{\"user\":{}}",
        )
        .await;
        let session = WebsiteSession {
            account: None,
            cookies: vec![cookie("session", "test.invalid")],
        };
        let error = check_account(check(port), &session).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::ProtocolError);
    }
}
