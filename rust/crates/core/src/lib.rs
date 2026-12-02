//! GD View Live core.
//!
//! The core owns the relay, the overlay file server and the settings store.
//! It has no colors, icons, display names or interface text. The window and
//! adapters use `CoreHandle` only: commands go in, typed events come out.

pub mod error;
pub mod guard;
pub mod handle;
pub(crate) mod js;
pub mod logging;
pub mod overlay;
pub mod relay;
pub mod runtime;
pub mod settings;

#[cfg(feature = "test-control")]
pub mod test_control;

pub use error::{CoreError, CoreErrorCode};
pub use handle::{CoreCommand, CoreEvent, CoreHandle, OverlayStatus, RelayStatus};
pub use runtime::{start, CoreConfig};
