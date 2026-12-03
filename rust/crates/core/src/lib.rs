//! GD View Live core.
//!
//! The core owns the relay, the overlay file server and the settings store.
//! It has no colors, icons, display names or interface text. The window and
//! adapters use `CoreHandle` only: commands go in, typed events come out.

pub mod adapter;
pub mod error;
pub mod guard;
pub mod handle;
pub mod htmltag;
pub mod hub;
pub(crate) mod js;
pub mod logging;
pub mod overlay;
pub mod registry;
pub mod relay;
pub mod runtime;
pub mod sanitize;
pub mod settings;

#[cfg(feature = "test-control")]
pub mod test_control;

pub use adapter::{
    not_a_channel, Adapter, Capabilities, InputKind, SendFlags, SourceHandle, SourceInput,
    SourceMode, Support,
};
pub use error::{CoreError, CoreErrorCode};
pub use handle::{CoreCommand, CoreEvent, CoreHandle, OverlayStatus, RelayStatus};
pub use hub::{HubEvent, HubHandle, HubMessage};
pub use registry::{declared_for_mode, Registry};
pub use runtime::{start, CoreConfig};
pub use settings::{profile_dir, temp_profile, SettingsStore, SCHEMA_VERSION};
