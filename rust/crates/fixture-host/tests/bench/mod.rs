//! The end-to-end bench (T195), shared by the test files of this crate: the
//! fixture host with a clean profile and free ports, the built app, headless
//! Edge over the DevTools protocol and a loopback file server.
//!
//! Environment:
//! - `GDV_BENCH_APP`: the app to check, an installed or a built `gdv-live.exe`.
//!   Default: `build/gdv-live.exe` of this checkout. The overlay pages come
//!   from the `overlays` folder beside it when that folder exists.
//! - `GDV_BENCH_EDGE`: the Edge executable. Default: the installed Edge.

#![allow(dead_code)]

pub mod edge;
pub mod host;
pub mod job;
pub mod pages;
pub mod serve;

use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The repository folder of this checkout.
pub fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// The app executable under test.
pub fn app_exe() -> PathBuf {
    std::env::var_os("GDV_BENCH_APP")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo().join("build").join("gdv-live.exe"))
}

/// The overlay pages the app under test serves: `overlays` beside the app
/// when it has them (an installed app), else `app/` of this checkout.
pub fn overlays() -> PathBuf {
    let beside = app_exe().parent().map(|dir| dir.join("overlays"));
    match beside {
        Some(dir) if dir.is_dir() => dir,
        _ => repo().join("app"),
    }
}

/// The `params` of the first `platform` step with `method` in a contract
/// fixture, so the bench uses the same synthetic accounts as the fixtures.
pub fn fixture_params(file: &str, method: &str) -> Value {
    let path = repo().join("contract").join(file);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let fixture: Value = serde_json::from_str(&text).unwrap();
    fixture["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|step| step["platform"]["method"] == method)
        .map(|step| step["platform"]["params"].clone())
        .unwrap_or_else(|| panic!("{file} has no {method} step"))
}

/// Call `probe` until it gives `Some`, at most `timeout`.
pub fn wait_for<T>(
    what: &str,
    timeout: Duration,
    mut probe: impl FnMut() -> Option<T>,
) -> Result<T, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return Ok(value);
        }
        if Instant::now() > deadline {
            return Err(format!("{what}: nothing after {timeout:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
