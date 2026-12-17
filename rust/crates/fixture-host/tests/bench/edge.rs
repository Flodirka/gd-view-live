//! The installed Edge in headless mode, driven over the DevTools protocol.
//! One browser per test process, with its own temporary profile; one tab per
//! page. Requests outside loopback go to a closed proxy port and host names
//! do not resolve, so a page reaches nothing beyond loopback.

use super::{job, wait_for};
use gdv_fixtures::cdp::Cdp;
use gdv_fixtures::rust_target::free_port;
use gdv_fixtures::target::wait_for_cdp;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

const PROFILE_PREFIX: &str = "gdv-bench-edge-";

pub struct Edge {
    port: u16,
}

fn exe() -> PathBuf {
    if let Some(path) = std::env::var_os("GDV_BENCH_EDGE") {
        return PathBuf::from(path);
    }
    ["ProgramFiles(x86)", "ProgramFiles"]
        .iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("Microsoft/Edge/Application/msedge.exe"))
        .find(|path| path.is_file())
        .expect("Edge is not installed; set GDV_BENCH_EDGE")
}

/// The browser of this test process, started on first use.
pub fn edge() -> &'static Edge {
    static EDGE: OnceLock<Edge> = OnceLock::new();
    EDGE.get_or_init(launch)
}

// The shared browser lives as long as the test process: the job object
// (`job::contain`) ends it with the process, so nothing waits on it.
#[allow(clippy::zombie_processes)]
fn launch() -> Edge {
    job::contain();
    // Profiles of earlier runs: their browsers ended with their test process.
    let temp = std::env::temp_dir();
    for entry in std::fs::read_dir(&temp).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(PROFILE_PREFIX)
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let profile = temp.join(format!("{PROFILE_PREFIX}{}", std::process::id()));
    let port = free_port();
    Command::new(exe())
        .args([
            "--headless=new",
            &format!("--remote-debugging-port={port}"),
            &format!("--user-data-dir={}", profile.display()),
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-default-apps",
            "--no-pings",
            "--proxy-server=127.0.0.1:9",
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            "about:blank",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start Edge");
    wait_for_cdp(port, Duration::from_secs(30)).expect("Edge DevTools endpoint");
    Edge { port }
}

/// One tab.
pub struct Page {
    cdp: Cdp,
    target: String,
    session: String,
}

impl Edge {
    /// Open `url` in a new tab.
    pub fn open(&self, url: &str) -> Page {
        let mut cdp = Cdp::connect(self.port).expect("CDP connect");
        let created = cdp
            .call("Target.createTarget", json!({ "url": url }), None)
            .expect("Target.createTarget");
        let target = created["targetId"].as_str().unwrap().to_string();
        let attached = cdp
            .call(
                "Target.attachToTarget",
                json!({ "targetId": target, "flatten": true }),
                None,
            )
            .expect("Target.attachToTarget");
        let session = attached["sessionId"].as_str().unwrap().to_string();
        Page {
            cdp,
            target,
            session,
        }
    }
}

impl Page {
    /// Evaluate `expression` in the page; a promise is awaited. The value
    /// comes back as JSON; a thrown error is `Err` with its description.
    pub fn eval(&mut self, expression: &str) -> Result<Value, String> {
        let result = self.cdp.call(
            "Runtime.evaluate",
            json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
            Some(&self.session),
        )?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details["exception"]["description"]
                .as_str()
                .or_else(|| details["text"].as_str())
                .unwrap_or("exception");
            return Err(text.to_string());
        }
        Ok(result["result"]["value"].clone())
    }

    /// `eval` that panics on a page error.
    pub fn value(&mut self, expression: &str) -> Value {
        self.eval(expression)
            .unwrap_or_else(|error| panic!("page error: {error}\nin: {expression}"))
    }

    /// Evaluate `expression` until it gives a value other than null, false
    /// or undefined; returns that value.
    pub fn wait(
        &mut self,
        what: &str,
        expression: &str,
        timeout: Duration,
    ) -> Result<Value, String> {
        let mut last = Value::Null;
        wait_for(what, timeout, || {
            last = self.eval(expression).unwrap_or(Value::Null);
            (!last.is_null() && last != Value::Bool(false)).then(|| last.clone())
        })
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.cdp.call(
            "Target.closeTarget",
            json!({ "targetId": self.target }),
            None,
        );
    }
}
