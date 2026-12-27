//! Test pages for the overlay scripts in Edge: a loopback server with the
//! overlay folder at its root, the bench's own test pages, and a frame that
//! loads the scripts of `overlay.html` after the test stand-ins.

use super::edge::{edge, Page};
use super::{overlays, serve};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The test pages: path, test script.
const PAGES: &[(&str, &str)] = &[
    ("/bench-overlay-page.html", include_str!("overlay-page.js")),
    (
        "/bench-legacy-frames.html",
        include_str!("legacy-frames.js"),
    ),
];

/// `overlay.html` with its own start call left out: the stand-ins first,
/// then every script the page loads.
fn overlay_frame() -> String {
    let html = std::fs::read_to_string(overlays().join("overlay.html")).unwrap();
    let scripts: String = html
        .split("<script src=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(|src| format!("<script src=\"{src}\"></script>\n"))
        .collect();
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\n<script>parent.benchInstall(window);</script>\n{scripts}</head><body></body></html>"
    )
}

fn port(path: &str) -> u16 {
    static PORT: OnceLock<u16> = OnceLock::new();
    static LEGACY_PORT: OnceLock<u16> = OnceLock::new();
    // The Rust installer ships the current renderer only. Legacy listeners
    // and their dependencies belong to the Electron sources in app/.
    let legacy = path == "/bench-legacy-frames.html";
    let port = if legacy { &LEGACY_PORT } else { &PORT };
    *port.get_or_init(|| {
        serve::start(
            if legacy { super::repo().join("app") } else { overlays() },
            Arc::new(|path: &str| {
                if path == "/bench-frame.html" {
                    return Some(overlay_frame());
                }
                PAGES.iter().find(|(page, _)| *page == path).map(|(_, script)| {
                    format!("<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body><script>{script}</script></body></html>")
                })
            }),
        )
    })
}

/// Open a test page and wait until its script ran.
pub fn open(path: &str, ready: &str) -> Page {
    let mut page = edge().open(&format!("http://127.0.0.1:{}{path}", port(path)));
    page.wait(path, ready, Duration::from_secs(10)).unwrap();
    page
}
