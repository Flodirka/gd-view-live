//! The connector every client of the kit uses: a TCP stream, wrapped in TLS
//! for `https` and `wss`. One TLS configuration with the bundled root
//! certificates serves the whole process.

use crate::error::{CoreError, CoreErrorCode};
use rustls::pki_types::ServerName;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

/// A byte stream the clients read and write, plain or encrypted.
pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Time allowed for the TCP connect and the TLS handshake together.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    Arc::clone(CONFIG.get_or_init(|| {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring supports the default protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        Arc::new(config)
    }))
}

pub(crate) fn connect_failed(host: &str) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::ConnectFailed,
        serde_json::json!({ "host": host }),
    )
}

/// Open a stream to the host of an `http`, `https`, `ws` or `wss` address,
/// with TLS for `https` and `wss`. Every client of the kit connects here, so
/// the upstream guard checks every address in this one place: a blocked host
/// answers `upstream_blocked` and no socket opens.
pub async fn connect(url: &url::Url) -> Result<Box<dyn Io>, CoreError> {
    crate::guard::check_request(url)?;
    let (host, port, tls) = endpoint(url)?;
    let host = host.as_str();
    let open = async {
        let tcp = TcpStream::connect((host, port))
            .await
            .map_err(|_| connect_failed(host))?;
        let _ = tcp.set_nodelay(true);
        if !tls {
            return Ok(Box::new(tcp) as Box<dyn Io>);
        }
        let name = ServerName::try_from(host.to_string())
            .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
        let stream = TlsConnector::from(tls_config())
            .connect(name, tcp)
            .await
            .map_err(|_| connect_failed(host))?;
        Ok(Box::new(stream) as Box<dyn Io>)
    };
    tokio::time::timeout(CONNECT_TIMEOUT, open)
        .await
        .map_err(|_| connect_failed(host))?
}

/// Host, port and TLS flag of an `http`, `https`, `ws` or `wss` address.
pub(crate) fn endpoint(url: &url::Url) -> Result<(String, u16, bool), CoreError> {
    let tls = match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => false,
        _ => return Err(CoreError::new(CoreErrorCode::InvalidAddress)),
    };
    let host = url
        .host_str()
        .ok_or_else(|| CoreError::new(CoreErrorCode::InvalidAddress))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = url
        .port_or_known_default()
        .ok_or_else(|| CoreError::new(CoreErrorCode::InvalidAddress))?;
    Ok((host, port, tls))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_take_the_scheme_default_port() {
        let url = url::Url::parse("https://api.test.invalid/path").unwrap();
        assert_eq!(
            endpoint(&url).unwrap(),
            ("api.test.invalid".into(), 443, true)
        );
        let url = url::Url::parse("ws://127.0.0.1:9000/").unwrap();
        assert_eq!(endpoint(&url).unwrap(), ("127.0.0.1".into(), 9000, false));
        let url = url::Url::parse("ftp://test.invalid/").unwrap();
        assert_eq!(
            endpoint(&url).unwrap_err().code,
            CoreErrorCode::InvalidAddress
        );
    }

    #[test]
    fn the_tls_configuration_builds_with_the_bundled_roots() {
        let config = tls_config();
        assert!(Arc::ptr_eq(&config, &tls_config()));
    }

    #[tokio::test]
    async fn a_closed_port_answers_connect_failed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let url = url::Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let error = connect(&url).await.err().unwrap();
        assert_eq!(error.code, CoreErrorCode::ConnectFailed);
    }

    /// The guard answers before any socket opens: a listener on the port
    /// the address names would see a connection otherwise.
    #[tokio::test]
    async fn a_blocked_host_answers_the_guard_code_and_opens_no_socket() {
        for address in [
            "https://io.socialstream.ninja/api",
            "wss://wss.vdo.ninja:443/",
        ] {
            let url = url::Url::parse(address).unwrap();
            let error = connect(&url).await.err().unwrap();
            assert_eq!(error.code, CoreErrorCode::UpstreamBlocked, "{address}");
        }
        let error = crate::transport::http::request(crate::transport::HttpRequest::get(
            "https://socialstream.ninja/",
        ))
        .await
        .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::UpstreamBlocked);
        let error = crate::transport::ws::open("wss://vdo.ninja/", &[])
            .await
            .err()
            .unwrap();
        assert_eq!(error.code, CoreErrorCode::UpstreamBlocked);
    }
}
