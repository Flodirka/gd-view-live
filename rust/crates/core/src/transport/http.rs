//! HTTP client of the kit: one request per connection over the shared
//! connector, HTTP/1.1, a whole-request time limit and a body size limit.

use super::connect::{connect, endpoint};
use crate::error::{CoreError, CoreErrorCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::time::Duration;

/// Time allowed for one request, from connect to the last body byte.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Largest response body the client reads.
pub const BODY_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn get(url: &str) -> Self {
        Self {
            method: "GET",
            url: url.to_string(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// A form post (`application/x-www-form-urlencoded`).
    pub fn form(url: &str, fields: &[(&str, &str)]) -> Self {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(fields)
            .finish();
        Self {
            method: "POST",
            url: url.to_string(),
            headers: vec![(
                "content-type".into(),
                "application/x-www-form-urlencoded".into(),
            )],
            body: body.into_bytes(),
        }
    }

    /// A JSON request with any method.
    pub fn json(method: &'static str, url: &str, body: &Value) -> Self {
        Self {
            method,
            url: url.to_string(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// `Authorization: Bearer <token>`.
    pub fn bearer(self, token: &str) -> Self {
        self.header("authorization", &format!("Bearer {token}"))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The response as itself when the status is a success, else a code:
    /// 401 `session_expired`, 429 `rate_limited`, any other `http_status`.
    /// The status and `retry-after` go into the error data.
    pub fn success(self) -> Result<Self, CoreError> {
        if (200..300).contains(&self.status) {
            return Ok(self);
        }
        let code = match self.status {
            401 => CoreErrorCode::SessionExpired,
            429 => CoreErrorCode::RateLimited,
            _ => CoreErrorCode::HttpStatus,
        };
        let retry_after = self
            .header("retry-after")
            .and_then(|v| v.trim().parse::<u64>().ok());
        Err(CoreError::with_data(
            code,
            json!({ "status": self.status, "retry_after": retry_after }),
        ))
    }

    /// The body as JSON.
    pub fn json(&self) -> Result<Value, CoreError> {
        serde_json::from_slice(&self.body).map_err(|_| CoreError::new(CoreErrorCode::ProtocolError))
    }
}

/// Connect, send the request and read the response head.
async fn send(
    request: HttpRequest,
) -> Result<(String, hyper::Response<hyper::body::Incoming>), CoreError> {
    let url =
        url::Url::parse(&request.url).map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    let (host, _, _) = endpoint(&url)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(CoreError::new(CoreErrorCode::InvalidAddress));
    }
    let stream = connect(&url).await?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| super::connect::connect_failed(&host))?;
    tokio::spawn(connection);

    let mut target = url.path().to_string();
    if let Some(query) = url.query() {
        target.push('?');
        target.push_str(query);
    }
    let authority = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.clone(),
    };
    let mut builder = hyper::Request::builder()
        .method(request.method)
        .uri(target)
        .header("host", authority)
        .header(
            "user-agent",
            concat!("gdv-live/", env!("CARGO_PKG_VERSION")),
        );
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let outgoing = builder
        .body(Full::new(Bytes::from(request.body)))
        .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    let response = sender
        .send_request(outgoing)
        .await
        .map_err(|_| CoreError::new(CoreErrorCode::ConnectionLost))?;
    Ok((host, response))
}

fn head_of(response: &hyper::Response<hyper::body::Incoming>) -> (u16, Vec<(String, String)>) {
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_string(), value.to_string()))
        })
        .collect();
    (response.status().as_u16(), headers)
}

fn timed_out(host: &str) -> CoreError {
    CoreError::with_data(CoreErrorCode::ConnectionLost, json!({ "host": host }))
}

/// Send one request and read the whole response.
pub async fn request(request: HttpRequest) -> Result<HttpResponse, CoreError> {
    let host = url::Url::parse(&request.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let exchange = async {
        let (_, response) = send(request).await?;
        let (status, headers) = head_of(&response);
        let body = Limited::new(response.into_body(), BODY_LIMIT)
            .collect()
            .await
            .map_err(|_| CoreError::new(CoreErrorCode::ProtocolError))?
            .to_bytes()
            .to_vec();
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    };
    tokio::time::timeout(REQUEST_TIMEOUT, exchange)
        .await
        .map_err(|_| timed_out(&host))?
}

/// A response whose body arrives in parts over a long time, as a server
/// stream sends it. The head came within [`REQUEST_TIMEOUT`]; each part is
/// read with [`HttpStream::chunk`].
pub struct HttpStream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    host: String,
    body: hyper::body::Incoming,
}

impl HttpStream {
    /// The next part of the body, or `None` at its end. A part that does
    /// not come within `idle` ends the stream with `connection_lost`.
    pub async fn chunk(&mut self, idle: std::time::Duration) -> Result<Option<Vec<u8>>, CoreError> {
        loop {
            let frame = tokio::time::timeout(idle, self.body.frame())
                .await
                .map_err(|_| timed_out(&self.host))?;
            match frame {
                None => return Ok(None),
                Some(Err(_)) => return Err(CoreError::new(CoreErrorCode::ConnectionLost)),
                Some(Ok(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Ok(Some(data.to_vec()));
                    }
                }
            }
        }
    }

    /// The whole remaining body, up to [`BODY_LIMIT`], as a response; for
    /// an error answer.
    pub async fn rest(self) -> Result<HttpResponse, CoreError> {
        let body = tokio::time::timeout(
            REQUEST_TIMEOUT,
            Limited::new(self.body, BODY_LIMIT).collect(),
        )
        .await
        .map_err(|_| timed_out(&self.host))?
        .map_err(|_| CoreError::new(CoreErrorCode::ProtocolError))?
        .to_bytes()
        .to_vec();
        Ok(HttpResponse {
            status: self.status,
            headers: self.headers,
            body,
        })
    }
}

/// Send one request and return once the response head arrives.
pub async fn stream(request: HttpRequest) -> Result<HttpStream, CoreError> {
    let host = url::Url::parse(&request.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .unwrap_or_default();
    let (host, response) = tokio::time::timeout(REQUEST_TIMEOUT, send(request))
        .await
        .map_err(|_| timed_out(&host))??;
    let (status, headers) = head_of(&response);
    Ok(HttpStream {
        status,
        headers,
        host,
        body: response.into_body(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A one-shot HTTP server on 127.0.0.1 that answers `answer` and hands
    /// back the raw request it read.
    pub(crate) async fn one_shot(answer: &'static str) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                raw.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&raw);
                if let Some(head) = text.find("\r\n\r\n") {
                    let length = text[..head]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if raw.len() >= head + 4 + length {
                        break;
                    }
                }
                if read == 0 {
                    break;
                }
            }
            socket.write_all(answer.as_bytes()).await.unwrap();
            socket.shutdown().await.unwrap();
            String::from_utf8_lossy(&raw).to_string()
        });
        (port, task)
    }

    #[tokio::test]
    async fn a_form_post_reaches_the_server_and_json_comes_back() {
        let (port, server) = one_shot(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\n\r\n{\"ok\":true}",
        )
        .await;
        let url = format!("http://127.0.0.1:{port}/token?x=1");
        let response = request(HttpRequest::form(&url, &[("code", "a b")]).bearer("t0k"))
            .await
            .unwrap()
            .success()
            .unwrap();
        assert_eq!(response.json().unwrap(), json!({ "ok": true }));
        let raw = server.await.unwrap();
        assert!(raw.starts_with("POST /token?x=1 HTTP/1.1\r\n"), "{raw}");
        assert!(raw.contains("authorization: Bearer t0k"));
        assert!(raw.ends_with("code=a+b"));
    }

    #[tokio::test]
    async fn statuses_map_to_codes() {
        let (port, _server) = one_shot(
            "HTTP/1.1 429 Too Many Requests\r\nretry-after: 7\r\ncontent-length: 0\r\n\r\n",
        )
        .await;
        let error = request(HttpRequest::get(&format!("http://127.0.0.1:{port}/")))
            .await
            .unwrap()
            .success()
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::RateLimited);
        assert_eq!(error.data["retry_after"], json!(7));

        let (port, _server) =
            one_shot("HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n").await;
        let error = request(HttpRequest::get(&format!("http://127.0.0.1:{port}/")))
            .await
            .unwrap()
            .success()
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::SessionExpired);
    }

    #[tokio::test]
    async fn a_stream_gives_its_parts_as_they_come() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\n[{}\r\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            socket.write_all(b"1\r\n]\r\n0\r\n\r\n").await.unwrap();
            // Keep the socket until the client read the end.
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        let mut stream = super::stream(HttpRequest::get(&format!("http://127.0.0.1:{port}/s")))
            .await
            .unwrap();
        assert_eq!(stream.status, 200);
        let idle = Duration::from_secs(5);
        assert_eq!(stream.chunk(idle).await.unwrap().unwrap(), b"[{}");
        assert_eq!(stream.chunk(idle).await.unwrap().unwrap(), b"]");
        assert_eq!(stream.chunk(idle).await.unwrap(), None);
        server.await.unwrap();

        // A stream that goes quiet past the idle limit is lost.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let _server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await.unwrap();
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let mut stream = super::stream(HttpRequest::get(&format!("http://127.0.0.1:{port}/s")))
            .await
            .unwrap();
        let error = stream.chunk(Duration::from_millis(100)).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::ConnectionLost);
    }
}
