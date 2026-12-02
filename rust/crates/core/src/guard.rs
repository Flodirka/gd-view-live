//! Upstream guard: the host list from `desktop/resources/gdv-upstream-guard.js`.
//!
//! Every outgoing HTTP client in Rust must call `check_request` with the
//! parsed URL before a request. `check_request_str` parses and then calls it,
//! for callers that only hold a string. No request to a blocked host is made
//! from core or fixtures.

use crate::error::{CoreError, CoreErrorCode};
use url::Url;

/// Hosts blocked by the Electron guard. Do not weaken this list.
pub const UPSTREAM_DOMAINS: [&str; 2] = ["socialstream.ninja", "vdo.ninja"];

/// Same rule as `isUpstreamUrl` in the JS guard: parse the host, lowercase it,
/// then match an exact domain or a subdomain of it.
pub fn is_upstream_host(host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    let host = host.strip_suffix('.').unwrap_or(&host);
    UPSTREAM_DOMAINS
        .iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")))
}

/// Host of a parsed URL. The guard and the HTTP client read the same value.
pub fn hostname_of(url: &Url) -> &str {
    url.host_str().unwrap_or_default()
}

/// True for a URL the guard refuses, for any scheme the JS guard filters.
/// Parsing uses the same WHATWG rules as `new URL` in the JS guard.
pub fn is_upstream_url(value: &str) -> bool {
    Url::parse(value)
        .map(|url| is_upstream_host(hostname_of(&url)))
        .unwrap_or(false)
}

/// The single check every HTTP client calls before a request.
pub fn check_request(url: &Url) -> Result<(), CoreError> {
    let host = hostname_of(url);
    if is_upstream_host(host) {
        Err(CoreError::with_data(
            CoreErrorCode::UpstreamBlocked,
            serde_json::json!({ "host": host }),
        ))
    } else {
        Ok(())
    }
}

/// Parse a string with the same parser and then apply `check_request`.
/// An unparsable string passes, as it does in the JS guard's try/catch.
pub fn check_request_str(value: &str) -> Result<(), CoreError> {
    match Url::parse(value) {
        Ok(url) => check_request(&url),
        Err(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_blocked_host_is_refused() {
        for url in [
            "https://socialstream.ninja/",
            "http://www.socialstream.ninja/x",
            "ws://vdo.ninja/socket",
            "wss://VDO.NINJA:443/socket",
            "https://sub.deep.vdo.ninja",
        ] {
            assert!(is_upstream_url(url), "{url}");
            assert_eq!(
                check_request_str(url).unwrap_err().code,
                CoreErrorCode::UpstreamBlocked
            );
        }
    }

    #[test]
    fn allowed_hosts_pass() {
        for url in [
            "http://127.0.0.1:3001/token/gdv-chat.html",
            "https://example.com/socialstream.ninja",
            "https://socialstream.ninja.example.com/",
            "not a url",
        ] {
            assert!(!is_upstream_url(url), "{url}");
            assert!(check_request_str(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn case_and_subdomain_variants_match_the_js_guard() {
        assert!(is_upstream_host("SocialStream.Ninja"));
        assert!(is_upstream_host("a.SOCIALSTREAM.ninja"));
        assert!(is_upstream_host(".vdo.ninja"));
        assert!(!is_upstream_host("socialstream.ninja.evil.test"));
    }

    #[test]
    fn whatwg_hosts_are_refused() {
        for value in [
            "https://vdo.ninja\\@evil.test/",
            "https://vdo%2Eninja/",
            "https:vdo.ninja/x",
        ] {
            let url = Url::parse(value).unwrap_or_else(|error| panic!("{value}: {error}"));
            assert_eq!(hostname_of(&url), "vdo.ninja", "{value}");
            assert!(is_upstream_url(value), "{value}");
            assert_eq!(
                check_request(&url).unwrap_err().code,
                CoreErrorCode::UpstreamBlocked,
                "{value}"
            );
            assert_eq!(
                check_request_str(value).unwrap_err().code,
                CoreErrorCode::UpstreamBlocked,
                "{value}"
            );
        }
    }

    #[test]
    fn trailing_dot_is_blocked() {
        let url = Url::parse("https://vdo.ninja./").unwrap();
        assert_eq!(hostname_of(&url), "vdo.ninja.");
        assert_eq!(
            check_request(&url).unwrap_err().code,
            CoreErrorCode::UpstreamBlocked
        );
    }
}
