//! The parts of the T146 fixture runner: the CDP client, the relay listener,
//! the Electron and Rust targets and the fixture player. The `gdv-fixtures`
//! binary and the end-to-end bench (T195) use them.

pub mod cdp;
pub mod fixture;
pub mod relay;
pub mod rust_target;
pub mod schema;
pub mod target;
