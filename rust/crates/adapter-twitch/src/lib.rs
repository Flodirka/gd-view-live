//! The Twitch adapter, Website and API modes (`docs/PLATFORMS.md`): chat over Twitch IRC on
//! WebSocket, events over EventSub, sending and the stream state through
//! Helix. The platform data (addresses, scopes, limits) is declared here; the
//! core runs it through the kit. Nothing of the adapter runs until a source
//! starts.

pub mod chat;
pub mod chat_socket;
pub mod directory;
pub mod emotes;
pub mod event_socket;
pub mod eventsub;
pub mod helix;
pub mod irc;
pub mod source;
#[cfg(feature = "standin")]
pub mod standin;
pub mod stream;

use gdv_core::adapter::{
    engine_not_declared, AccountCheck, Adapter, ApiSignin, Capabilities, CaptureCapabilities,
    Engine, InputKind, Loopback, OAuthGrant, SendCapabilities, SendSplit, SigninCapabilities,
    SigninData, Source, SourceInput, SourceMode, SourceSink, Support, WebsiteSignin,
};
use gdv_core::adapter::{InsertInto, Submit, WebsiteChat, WebsiteData};
use gdv_core::stream::{StreamCapabilities, StreamField};
use gdv_core::{CoreError, Kit};
use helix::Endpoints;

const WEBSITE: WebsiteData = WebsiteData {
    retry_chat: false,
    chat: WebsiteChat {
        address: "https://www.twitch.tv/popout/{channel}/chat?popout=",
        capture_script: include_str!("website.js"),
    },
    stream_script: Some(include_str!("website-stream.js")),
    stream_read: &[
        StreamField::Live,
        StreamField::Title,
        StreamField::Category,
        StreamField::Tags,
        StreamField::Viewers,
    ],
    insert: InsertInto {
        input_selector: "[data-a-target='chat-input']",
        submit: Submit::Key("Enter"),
    },
};

pub const ADAPTER_ID: &str = "twitch";

/// Website sign-in: the website keeps the signed-in token in the `auth-token`
/// cookie; the token validation address names its account and refuses an
/// expired one.
const WEBSITE_SIGNIN: WebsiteSignin = WebsiteSignin {
    signin_address: "https://www.twitch.tv/login",
    cookie_domain: "twitch.tv",
    session_cookie: "auth-token",
    account_check: Some(AccountCheck {
        address: "https://id.twitch.tv/oauth2/validate",
        auth_cookie: "auth-token",
        auth_scheme: "OAuth",
        id: "/user_id",
        name: "/login",
    }),
};

/// The 0.2.7 sign-in loopback (`desktop/resources/electron-twitch-handler.js`).
const LOOPBACK: Loopback = Loopback {
    host: "localhost",
    port: 17563,
    path: "/auth/twitch",
};

const AUTHORIZE_ADDRESS: &str = "https://id.twitch.tv/oauth2/authorize";

/// Main account access: the full 0.2.7 list, so later moderation, chatter and ads functions need no new sign-in.
pub const MAIN_SCOPES: &[&str] = &[
    "chat:read",
    "chat:edit",
    "user:write:chat",
    "channel:bot",
    "bits:read",
    "moderator:read:followers",
    "moderator:read:chatters",
    "channel:read:subscriptions",
    "channel:read:hype_train",
    "channel:moderate",
    "moderator:manage:banned_users",
    "moderator:manage:chat_messages",
    "channel:manage:broadcast",
    "channel:read:ads",
    "channel:manage:ads",
    "channel:read:redemptions",
];

/// Bot account scopes (`TWITCH_BOT_REQUIRED_SCOPES`, `twitch.js` 571).
const BOT_SCOPES: &[&str] = &["user:write:chat", "user:bot"];

/// The events the adapter sends (`event` of its payloads).
const EVENTS: &[&str] = &[
    "new_follower",
    "new_subscriber",
    "resub",
    "subscription_gift",
    "cheer",
    "powerup",
    "reward",
    "raid",
    "host",
    "watch_streak",
    "user_banned",
    "stream_online",
    "stream_offline",
    "ad_break",
    "hype_train",
];

/// Twitch's chat message limit, in characters.
const MAX_LENGTH: usize = 500;

fn api_signin(scopes: &'static [&'static str]) -> ApiSignin {
    ApiSignin {
        grant: OAuthGrant::CodePkce,
        loopback: LOOPBACK,
        authorize_address: AUTHORIZE_ADDRESS,
        token_address: Some("https://id.twitch.tv/oauth2/token"),
        scopes,
        authorize_params: &[],
    }
}

/// A Twitch login from a source input: `#`, `@` and case dropped; 1 to 25
/// letters, digits or `_`.
pub fn normalize_channel(value: &str) -> Option<String> {
    let value = value.trim();
    let value = value
        .strip_prefix('#')
        .or_else(|| value.strip_prefix('@'))
        .unwrap_or(value)
        .to_lowercase();
    let valid = (1..=25).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    valid.then_some(value)
}

fn not_a_channel() -> CoreError {
    gdv_core::adapter::not_a_channel()
}

pub struct Twitch {
    kit: Kit,
    endpoints: Endpoints,
}

impl Twitch {
    pub fn new(kit: Kit) -> Self {
        Self::with_endpoints(kit, Endpoints::default())
    }

    /// An adapter that talks to other addresses (tests).
    pub fn with_endpoints(kit: Kit, endpoints: Endpoints) -> Self {
        Self { kit, endpoints }
    }
}

impl Adapter for Twitch {
    fn id(&self) -> &str {
        ADAPTER_ID
    }

    fn support(&self) -> Support {
        Support::Tested
    }

    fn types(&self) -> &[&str] {
        &["twitch"]
    }

    fn input_kind(&self) -> InputKind {
        InputKind::Handle
    }

    /// A channel login, or empty for the signed-in account's own channel.
    fn parse_input(&self, value: &str) -> Result<SourceInput, CoreError> {
        if value.trim().is_empty() {
            return Ok(SourceInput::Username(String::new()));
        }
        normalize_channel(value)
            .map(SourceInput::Username)
            .ok_or_else(not_a_channel)
    }

    fn modes(&self) -> &[SourceMode] {
        &[SourceMode::Website, SourceMode::Api]
    }

    fn channel_from_signin(&self, mode: SourceMode) -> bool {
        mode == SourceMode::Website || cfg!(not(feature = "dev-read-other-channel"))
    }

    fn website(&self) -> Option<WebsiteData> {
        Some(WEBSITE)
    }

    fn capabilities(&self, mode: SourceMode) -> Capabilities {
        if mode == SourceMode::Website {
            return WEBSITE.capabilities(MAX_LENGTH);
        }
        Capabilities {
            capture: CaptureCapabilities {
                chat: true,
                events: EVENTS.iter().map(|event| event.to_string()).collect(),
                user_id: vec![SourceMode::Api],
            },
            send: Some(SendCapabilities {
                max_length: Some(MAX_LENGTH),
                split: Some(SendSplit {
                    kept_prefixes: vec!["/me ".into()],
                }),
            }),
            signin: SigninCapabilities {
                website: false,
                api: true,
            },
            stream: Some(StreamCapabilities {
                read: vec![
                    StreamField::Live,
                    StreamField::Title,
                    StreamField::Category,
                    StreamField::Tags,
                    StreamField::Viewers,
                    StreamField::StartedAt,
                    StreamField::Language,
                    StreamField::Labels,
                    StreamField::Branded,
                    StreamField::Thumbnail,
                ],
                edit: stream::EDIT_FIELDS.to_vec(),
                labels: stream::LABELS
                    .iter()
                    .map(|label| label.to_string())
                    .collect(),
                thumbnail_max_bytes: None,
            }),
        }
    }

    fn signin(&self) -> SigninData {
        SigninData {
            website: Some(WEBSITE_SIGNIN),
            api: Some(api_signin(MAIN_SCOPES)),
            api_bot: Some(api_signin(BOT_SCOPES)),
        }
    }

    fn start(
        &self,
        mode: SourceMode,
        engine: Engine,
        input: SourceInput,
        sink: SourceSink,
    ) -> Result<Box<dyn Source>, CoreError> {
        if mode == SourceMode::Website && engine == Engine::Page {
            return WEBSITE.start(&self.kit, ADAPTER_ID, WEBSITE_SIGNIN, sink);
        }
        if mode != SourceMode::Api || engine != Engine::Api {
            return Err(engine_not_declared(engine));
        }
        Ok(source::start(
            self.kit.clone(),
            self.endpoints.clone(),
            input,
            sink,
        ))
    }
}
