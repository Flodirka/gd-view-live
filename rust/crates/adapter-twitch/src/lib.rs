//! The Twitch adapter, API mode (`docs/PLATFORMS.md`): chat over Twitch IRC on
//! WebSocket, events over EventSub, sending through Helix. The platform data
//! (addresses, scopes, limits) is declared here; the core runs it through the
//! kit.

pub mod chat;
pub mod directory;
pub mod emotes;
pub mod eventsub;
pub mod irc;
