//! A local obs-websocket 5 stand-in: the frames of
//! `contract/fixtures-core-handle/obs/stream.json`. No OBS process or real
//! broadcast. Used by the core OBS tests and the end-to-end bench (T195).
use crate::ObsConfig;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_tungstenite::WebSocketStream;

const WAIT: Duration = Duration::from_secs(5);

pub fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../contract/fixtures-core-handle/obs/stream.json"
    ))
    .unwrap()
}

pub struct Server(pub TcpListener);

impl Server {
    pub async fn local() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    pub fn config(&self) -> ObsConfig {
        ObsConfig {
            host: "127.0.0.1".into(),
            port: self.0.local_addr().unwrap().port(),
            auto_start: true,
            auto_stop: true,
        }
    }

    pub async fn identify(&self, auth: bool) -> (WebSocketStream<TcpStream>, bool) {
        timeout(WAIT, async {
            let (socket, _) = self.0.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(socket).await.unwrap();
            let data = fixture();
            let mut hello = data["hello"].clone();
            if !auth {
                hello["d"].as_object_mut().unwrap().remove("authentication");
            }
            socket.send(Message::text(hello.to_string())).await.unwrap();
            let identify = read(&mut socket).await;
            assert_eq!(identify["op"], 1);
            assert_eq!(identify["d"]["rpcVersion"], 1);
            assert_eq!(identify["d"]["eventSubscriptions"], 64);
            let accepted = if auth {
                identify["d"]["authentication"] == data["authentication"]
            } else {
                identify["d"].get("authentication").is_none()
            };
            (socket, accepted)
        })
        .await
        .expect("no OBS Identify")
    }

    pub async fn connect(&self, auth: bool, active: bool) -> WebSocketStream<TcpStream> {
        self.connect_with_event(auth, active, None).await
    }

    pub async fn connect_with_event(
        &self,
        auth: bool,
        active: bool,
        event: Option<&str>,
    ) -> WebSocketStream<TcpStream> {
        let (mut socket, accepted) = self.identify(auth).await;
        assert!(accepted);
        send(&mut socket, "identified").await;
        let request = timeout(WAIT, read(&mut socket)).await.unwrap();
        assert_eq!(request["op"], 6);
        assert_eq!(request["d"]["requestType"], "GetStreamStatus");
        if let Some(key) = event {
            send(&mut socket, key).await;
        }
        let reply = json!({"op":7,"d":{
            "requestType":"GetStreamStatus","requestId":request["d"]["requestId"],
            "requestStatus":{"result":true,"code":100},"responseData":{"outputActive":active}
        }});
        socket.send(Message::text(reply.to_string())).await.unwrap();
        socket
    }
}

pub async fn read(socket: &mut WebSocketStream<TcpStream>) -> Value {
    let frame = socket.next().await.unwrap().unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

pub async fn send(socket: &mut WebSocketStream<TcpStream>, key: &str) {
    socket
        .send(Message::text(fixture()[key].to_string()))
        .await
        .unwrap();
}
