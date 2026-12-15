//! The chat connection: IRC over WebSocket, as tmi.js runs it for 0.2.7
//! (`app/shared/vendor/tmi.js` 1240-1265 log-on, 469-510 PING/PONG; options
//! of `createTmiClientFactory`, `app/providers/twitch/chatClient.js` 903).
//! Without a token it reads as an anonymous `justinfan` user. A dropped
//! connection reports the loss, then reconnects with the kit back-off (1 s
//! doubling to 30 s, as `DEFAULT_RECONNECT` of the chat client); the next
//! join reports the recovery.

use crate::irc::{self, IrcMessage};
use crate::source::{CaptureQueue, Incoming};
use futures_util::{SinkExt, StreamExt};
use gdv_core::transport::{ws, Backoff, WsStream};
use gdv_core::{CoreError, CoreErrorCode, SourceSink};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

/// tmi.js pings after this much quiet time ...
const PING_AFTER: Duration = Duration::from_secs(60);
/// ... and reconnects when no answer comes in this time.
const PONG_WITHIN: Duration = Duration::from_secs(10);

/// The account the connection logs on with; `None` reads anonymously.
#[derive(Clone)]
pub struct Login {
    pub login: String,
    pub token: String,
}

/// One chat connection of a source.
pub struct ChatSocket {
    pub url: String,
    pub channel: String,
    pub login: Option<Login>,
    pub out: CaptureQueue,
    pub sink: SourceSink,
    /// True while the channel is joined: the main account sends only then
    /// (`isTwitchChatConnected`).
    pub joined: Arc<AtomicBool>,
}

/// tmi.js `_.justinfan()`: `justinfan` and a number from 1000 to 80999.
#[cfg(feature = "dev-read-other-channel")]
fn anonymous_nick() -> String {
    use rand::Rng;
    format!("justinfan{}", rand::rng().random_range(1_000..81_000))
}

impl ChatSocket {
    /// Connect, read and reconnect until `stop` closes or Twitch refuses the
    /// log-on.
    pub async fn run(self, mut stop: watch::Receiver<()>) {
        let mut backoff = Backoff::new(Duration::from_secs(1), Duration::from_secs(30));
        loop {
            let result = tokio::select! {
                _ = stop.changed() => return,
                result = self.session(&mut backoff) => result,
            };
            let was_joined = self.joined.swap(false, Ordering::SeqCst);
            let error = result
                .err()
                .unwrap_or_else(|| CoreError::new(CoreErrorCode::ConnectionLost));
            if error.code == CoreErrorCode::SessionExpired {
                log::warn!("code={} part=chat", error.code.as_str());
                self.sink.failed(error);
                return;
            }
            // The source shows the loss until the next join.
            if was_joined {
                self.sink.lost(error.clone());
            }
            log::warn!(
                "code={} part=chat attempt={}",
                error.code.as_str(),
                backoff.attempts() + 1
            );
            tokio::select! {
                _ = stop.changed() => return,
                _ = backoff.wait() => {}
            }
        }
    }

    async fn session(&self, backoff: &mut Backoff) -> Result<(), CoreError> {
        let mut socket = ws::open(&self.url, &[]).await?;
        let nick = match &self.login {
            Some(login) => login.login.to_lowercase(),
            #[cfg(feature = "dev-read-other-channel")]
            None => anonymous_nick(),
            #[cfg(not(feature = "dev-read-other-channel"))]
            None => return Err(CoreError::new(CoreErrorCode::SessionMissing)),
        };
        send(
            &mut socket,
            "CAP REQ :twitch.tv/tags twitch.tv/commands twitch.tv/membership",
        )
        .await?;
        match &self.login {
            Some(login) => send(&mut socket, &format!("PASS oauth:{}", login.token)).await?,
            #[cfg(feature = "dev-read-other-channel")]
            None => send(&mut socket, "PASS SCHMOOPIIE").await?,
            #[cfg(not(feature = "dev-read-other-channel"))]
            None => return Err(CoreError::new(CoreErrorCode::SessionMissing)),
        }
        send(&mut socket, &format!("NICK {nick}")).await?;
        let mut pinged = false;
        loop {
            let wait = if pinged { PONG_WITHIN } else { PING_AFTER };
            let frame = match tokio::time::timeout(wait, socket.next()).await {
                Err(_) if pinged => return Err(CoreError::new(CoreErrorCode::ConnectionLost)),
                Err(_) => {
                    send(&mut socket, "PING").await?;
                    pinged = true;
                    continue;
                }
                Ok(None) | Ok(Some(Err(_))) => {
                    return Err(CoreError::new(CoreErrorCode::ConnectionLost))
                }
                Ok(Some(Ok(frame))) => frame,
            };
            pinged = false;
            let text = match frame {
                Message::Text(text) => text,
                Message::Close(_) => return Err(CoreError::new(CoreErrorCode::ConnectionLost)),
                _ => continue,
            };
            for line in text.as_str().split("\r\n").filter(|line| !line.is_empty()) {
                let Some(message) = irc::parse(line) else {
                    continue;
                };
                self.line(&mut socket, message, &nick, backoff).await?;
            }
        }
    }

    async fn line(
        &self,
        socket: &mut WsStream,
        message: IrcMessage,
        nick: &str,
        backoff: &mut Backoff,
    ) -> Result<(), CoreError> {
        match message.command.as_str() {
            "PING" => {
                let server = message
                    .params
                    .first()
                    .map_or("tmi.twitch.tv", String::as_str);
                send(socket, &format!("PONG :{server}")).await?;
            }
            // End of the log-on greeting: tmi.js joins here.
            "376" => send(socket, &format!("JOIN #{}", self.channel)).await?,
            "JOIN" if message.nick() == nick => {
                self.joined.store(true, Ordering::SeqCst);
                backoff.reset();
                self.sink.connected();
            }
            "RECONNECT" => return Err(CoreError::new(CoreErrorCode::ConnectionLost)),
            "NOTICE" if message.params.first().is_some_and(|target| target == "*") => {
                let text = message.text().unwrap_or("");
                if text.contains("Login authentication failed")
                    || text.contains("Improperly formatted auth")
                {
                    return Err(CoreError::new(CoreErrorCode::SessionExpired));
                }
            }
            "PRIVMSG" | "USERNOTICE" | "CLEARCHAT" | "CLEARMSG" => {
                self.out.push(Incoming::Irc(message)).await;
            }
            _ => {}
        }
        Ok(())
    }
}

async fn send(socket: &mut WsStream, line: &str) -> Result<(), CoreError> {
    socket
        .send(Message::text(line))
        .await
        .map_err(|_| CoreError::new(CoreErrorCode::ConnectionLost))
}
