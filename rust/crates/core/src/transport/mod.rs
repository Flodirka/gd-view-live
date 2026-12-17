//! Transport kit (`docs/PLATFORMS.md`, Rust core: sources and transports).
//!
//! One implementation of each part that API adapters and the site-protocol
//! engine share: the connector (TCP or TLS), the HTTP and WebSocket clients,
//! reconnect back-off and the rate limit. The Website engine contracts are
//! here too: the page host and the site-protocol engine. No platform name and
//! no engine implementation name appears in this module.

pub mod backoff;
pub mod connect;
pub mod http;
pub mod page;
mod page_source;
pub mod rate;
pub mod ws;

pub use backoff::Backoff;
pub use connect::{connect, Io};
pub use http::{HttpRequest, HttpResponse};
pub use page::{PageEvent, PageHost, PageId, PageSpec};
pub use rate::RateLimit;
pub use ws::WsStream;
