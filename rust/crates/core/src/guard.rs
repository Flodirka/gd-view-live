//! Upstream guard: the host list from `desktop/resources/gdv-upstream-guard.js`.
//!
//! Every outgoing HTTP client in Rust must call `check_request` before a
//! request. No request to a blocked host is made from core or fixtures.

use crate::error::{CoreError, CoreErrorCode};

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

/// Extract the hostname from an absolute URL. A missing or invalid authority
/// is not a match, the same as the JS `new URL` try/catch fallback.
pub fn hostname_of(value: &str) -> Option<&str> {
    let rest = value.split_once("://").map(|(_, rest)| rest)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return None;
    }
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default()
    };
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// True for a URL the guard refuses, for any scheme the JS guard filters.
pub fn is_upstream_url(value: &str) -> bool {
    hostname_of(value).map(is_upstream_host).unwrap_or(false)
}

/// The single check every HTTP client calls before a request.
pub fn check_request(value: &str) -> Result<(), CoreError> {
    if is_upstream_url(value) {
        Err(CoreError::with_data(
            CoreErrorCode::UpstreamBlocked,
            serde_json::json!({ "host": hostname_of(value) }),
        ))
    } else {
        Ok(())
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
                check_request(url).unwrap_err().code,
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
            assert!(check_request(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn case_and_subdomain_variants_match_the_js_guard() {
        assert!(is_upstream_host("SocialStream.Ninja"));
        assert!(is_upstream_host("a.SOCIALSTREAM.ninja"));
        assert!(is_upstream_host(".vdo.ninja"));
        assert!(!is_upstream_host("socialstream.ninja.evil.test"));
    }
}
