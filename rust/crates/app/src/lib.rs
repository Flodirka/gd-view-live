//! The GD View Live desktop window.
//!
//! `build.rs` turns `design/tokens.json` into `ui/tokens.slint`, the Lucide files
//! of `design/icons/` into `ui/icons.slint`, and compiles `ui/app.slint`. The
//! shell owns the places of the window; screens register into them.

slint::include_modules!();

#[cfg(test)]
mod design_tokens;
#[cfg(test)]
mod icons;
pub mod locale;
pub mod platform_apps;
pub mod session;
pub mod shell;
pub mod sources;
pub mod theme;
