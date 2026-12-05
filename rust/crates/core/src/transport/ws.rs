//! WebSocket client of the kit, over the shared connector.

use super::connect::{connect, endpoint};
use crate::error::{CoreError, CoreErrorCode};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::WebSocketStream;

/// An open WebSocket. Read and write it with `futures_util` `StreamExt` and
/// `SinkExt`.
pub type WsStream = WebSocketStream<Box<dyn super::Io>>;

/// Open a WebSocket to a `ws` or `wss` address with extra request headers.
pub async fn open(url: &str, headers: &[(&str, &str)]) -> Result<WsStream, CoreError> {
    let parsed = url::Url::parse(url).map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    if !matches!(parsed.scheme(), "ws" | "wss") {
        return Err(CoreError::new(CoreErrorCode::InvalidAddress));
    }
    let (host, port, tls) = endpoint(&parsed)?;
    let mut request = url
        .into_client_request()
        .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
    for (name, value) in headers {
        let value = HeaderValue::from_str(value)
            .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
        let name = tokio_tungstenite::tungstenite::http::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| CoreError::new(CoreErrorCode::InvalidAddress))?;
        request.headers_mut().insert(name, value);
    }
    let stream = connect(&host, port, tls).await?;
    let handshake = tokio_tungstenite::client_async(request, stream);
    let (socket, _) = tokio::time::timeout(super::connect::CONNECT_TIMEOUT, handshake)
        .await
        .map_err(|_| super::connect::connect_failed(&host))?
        .map_err(|_| super::connect::connect_failed(&host))?;
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn a_message_goes_out_and_its_echo_comes_back() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut server = tokio_tungstenite::accept_async(socket).await.unwrap();
            while let Some(Ok(message)) = server.next().await {
                if message.is_text() {
                    server.send(message).await.unwrap();
                }
            }
        });
        let mut socket = open(&format!("ws://127.0.0.1:{port}/chat"), &[("x-test", "1")])
            .await
            .unwrap();
        socket.send(Message::text("PING")).await.unwrap();
        let echo = socket.next().await.unwrap().unwrap();
        assert_eq!(echo.into_text().unwrap().as_str(), "PING");
        assert_eq!(
            open("http://127.0.0.1/", &[]).await.err().unwrap().code,
            CoreErrorCode::InvalidAddress
        );
    }
}
