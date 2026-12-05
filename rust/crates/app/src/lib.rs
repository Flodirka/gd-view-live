//! The GD View Live desktop window.
//!
//! `build.rs` turns `design/tokens.json` into `ui/tokens.slint` and compiles
//! `ui/app.slint`. The shell owns the places of the window; screens register
//! into them.

slint::include_modules!();

#[cfg(test)]
mod design_tokens;
pub mod locale;
pub mod platform_look;
pub mod shell;
