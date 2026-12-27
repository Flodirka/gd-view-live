//! The YouTube adapter, API mode (`docs/PLATFORMS.md`): live chat, events and
//! sending through the YouTube Data API, with no web page. The platform data
//! (addresses, scopes, limits) is declared here; the core runs the sign-in
//! and keeps the tokens. Nothing of the adapter runs until a source starts.

pub mod api;
pub mod chat;
pub mod input;
pub mod jsonstream;
pub mod source;
#[cfg(feature = "standin")]
pub mod standin;
pub mod stickers;
pub mod stream;

use api::Endpoints;
use gdv_core::adapter::{
    engine_not_declared, Adapter, ApiClientField, ApiSignin, Capabilities, CaptureCapabilities,
    Engine, InputKind, Loopback, OAuthGrant, SendCapabilities, SigninCapabilities, SigninData,
    Source, SourceInput, SourceMode, SourceSink, Support, WebsiteSignin,
};
use gdv_core::adapter::{InsertInto, Submit, WebsiteChat, WebsiteData};
use gdv_core::stream::{StreamCapabilities, StreamField};
use gdv_core::{CoreError, Kit};

const WEBSITE: WebsiteData = WebsiteData {
    retry_chat: true,
    chat: WebsiteChat {
        address: "https://www.youtube.com/account",
        capture_script: include_str!("website.js"),
    },
    stream_script: Some(include_str!("website-stream.js")),
    stream_read: &[
        StreamField::Live,
        StreamField::Title,
        StreamField::Category,
        StreamField::Tags,
        StreamField::Viewers,
        StreamField::Description,
        StreamField::Thumbnail,
    ],
    insert: InsertInto {
        input_selector: "yt-live-chat-text-input-field-renderer #input[contenteditable]",
        submit: Submit::Key("Enter"),
    },
};

pub const ADAPTER_ID: &str = "youtube";

/// Website sign-in: the Google sign-in for YouTube. `SAPISID` exists only
/// for a signed-in account. No account check yet: the address that names the
/// signed-in channel waits for the live spike (T157).
const WEBSITE_SIGNIN: WebsiteSignin = WebsiteSignin {
    signin_address: "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fwww.youtube.com%2F",
    cookie_domain: "youtube.com",
    session_cookie: "SAPISID",
    account_check: None,
};

/// Payload `type` of a regular source and of a Shorts source.
pub const TYPE: &str = "youtube";
pub const TYPE_SHORTS: &str = "youtubeshorts";

/// Google sign-in with the user's own "Desktop app" client, which accepts any
/// loopback port (`desktop/resources/electron-youtube-handler.js` 16-21).
const LOOPBACK: Loopback = Loopback {
    host: "127.0.0.1",
    port: 0,
    path: "/auth/google",
};

/// The scope that allows sending and editing the broadcast.
pub const WRITE_SCOPE: &str = "https://www.googleapis.com/auth/youtube.force-ssl";

/// The full access of 0.2.7, so later functions such as the members list need no new sign-in.
pub const SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/youtube.readonly",
    "https://www.googleapis.com/auth/youtube.channel-memberships.creator",
    WRITE_SCOPE,
];

/// The events the adapter sends (`event` of its payloads).
const EVENTS: &[&str] = &[
    "superchat",
    "supersticker",
    "sponsorship",
    "giftpurchase",
    "giftredemption",
    "membermilestone",
    "user_banned",
];

/// YouTube's live chat message limit, in characters.
const MAX_LENGTH: usize = 200;

fn api_signin() -> ApiSignin {
    ApiSignin {
        grant: OAuthGrant::CodePkce,
        loopback: LOOPBACK,
        authorize_address: "https://accounts.google.com/o/oauth2/v2/auth",
        token_address: Some("https://oauth2.googleapis.com/token"),
        scopes: SCOPES,
        // A refresh token, and the consent page every time, so a new sign-in
        // can grant the write scope the last one left out.
        authorize_params: &[("access_type", "offline"), ("prompt", "consent")],
    }
}

pub struct YouTube {
    kit: Kit,
    endpoints: Endpoints,
}

impl YouTube {
    pub fn new(kit: Kit) -> Self {
        Self::with_endpoints(kit, Endpoints::default())
    }

    /// An adapter that talks to other addresses (tests).
    pub fn with_endpoints(kit: Kit, endpoints: Endpoints) -> Self {
        Self { kit, endpoints }
    }
}

impl Adapter for YouTube {
    fn id(&self) -> &str {
        ADAPTER_ID
    }

    fn support(&self) -> Support {
        Support::Tested
    }

    fn types(&self) -> &[&str] {
        &[TYPE, TYPE_SHORTS]
    }

    fn input_kind(&self) -> InputKind {
        InputKind::HandleOrUrl
    }

    fn parse_input(&self, value: &str) -> Result<SourceInput, CoreError> {
        input::parse(value)
    }

    fn modes(&self) -> &[SourceMode] {
        &[SourceMode::Website, SourceMode::Api]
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
                split: None,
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
                    StreamField::Description,
                    StreamField::Language,
                    StreamField::Visibility,
                    StreamField::Likes,
                    StreamField::Thumbnail,
                ],
                edit: stream::EDIT_FIELDS.to_vec(),
                labels: vec![],
                thumbnail_max_bytes: Some(stream::MAX_THUMBNAIL_BYTES),
            }),
        }
    }

    fn signin(&self) -> SigninData {
        SigninData {
            website: Some(WEBSITE_SIGNIN),
            api: Some(api_signin()),
            api_bot: None,
        }
    }

    fn api_client_fields(&self) -> &[ApiClientField] {
        &[ApiClientField::ClientId, ApiClientField::ClientSecret]
    }

    fn setup_choices(&self) -> &[&str] {
        &[stickers::SETTING]
    }

    /// A source reads the channel of the signed-in account. A development
    /// build reads other channels too, so it allows several sources.
    fn channel_from_signin(&self, mode: SourceMode) -> bool {
        mode == SourceMode::Website || cfg!(not(feature = "dev-read-other-channel"))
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
            api_signin(),
            input,
            sink,
        ))
    }
}
