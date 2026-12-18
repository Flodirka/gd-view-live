//! GD View Live core.
//!
//! The core owns the relay, the overlay file server and the settings store.
//! It has no colors, icons, display names or interface text. The window and
//! adapters use `CoreHandle` only: commands go in, typed events come out.

#[macro_use]
mod names;

pub mod adapter;
pub mod credentials;
#[cfg(feature = "diagnostics")]
mod diagnostics;
pub mod error;
pub mod guard;
pub mod handle;
pub mod htmltag;
pub mod hub;
pub(crate) mod js;
pub mod kit;
pub mod logging;
pub mod media;
mod obs;
pub use obs::{ObsConfig, ObsState, ObsStatus};
pub mod os;
pub mod overlay;
pub mod registry;
pub mod relay;
pub mod runner;
pub mod runtime;
pub mod sanitize;
pub mod settings;
pub mod split;
pub mod stream;
pub mod stream_filters;
pub mod time;
pub mod transport;

#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

#[cfg(feature = "test-control")]
pub mod test_control;

pub use adapter::{
    engine_not_declared, not_a_channel, AccountCheck, Adapter, ApiSignin, Capabilities, Capability,
    CaptureCapabilities, Engine, Ingest, InputKind, InsertInto, Loopback, OAuthGrant,
    SendCapabilities, SendFlags, SigninCapabilities, SigninData, SiteProtocolModule, Source,
    SourceHandle, SourceId, SourceInfo, SourceInput, SourceMode, SourceSignal, SourceSink,
    SourceState, Submit, Support, WebsiteChat, WebsiteData, WebsiteSignin,
};
pub use error::{CoreError, CoreErrorCode};
pub use handle::{
    command_name, event_name, Account, CoreCommand, CoreEvent, CoreHandle, OverlayStatus,
    RelayStatus, SessionFailure, SessionState, SessionStatus, SigninClientStatus,
    StreamSubscription, COMMAND_CATALOG, EVENT_CATALOG,
};
pub use hub::{HubEvent, HubHandle, HubMessage, SendResult};
pub use kit::Kit;
pub use registry::{declared_for_mode, AdapterEngineInfo, AdapterInfo, AdapterModeInfo, Registry};
pub use runner::{SavedSource, SourceStore};
pub use runtime::{start, CoreConfig};
pub use settings::{profile_dir, temp_profile, SettingsStore, SCHEMA_VERSION};
pub use stream::{
    StreamCapabilities, StreamEdit, StreamEditField, StreamField, StreamFields, StreamOperation,
    StreamVisibility,
    StreamSnapshot, StreamSource,
};
