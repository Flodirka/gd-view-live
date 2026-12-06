//! Electron target: launches the app with `--remote-debugging-port` and a
//! temporary profile, attaches to the hub (`background.html`) execution
//! context, and exposes the two black-box ports of T146:
//!
//! * relay port — real WebSocket clients (see `relay.rs`);
//! * test control — `Runtime.evaluate` against the same functions the capture
//!   listener shim (B2) and the command handler (B3) call, plus a send-route
//!   recorder (B7) installed the same way.
//!
//! The Rust core target replaces this file's role in T147+; `run --target
//! rust` fails with "target not implemented" until then.

use crate::cdp::{self, Cdp};
use serde_json::{json, Value};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct ElectronTarget {
    child: Child,
    pub profile_dir: PathBuf,
    pub cdp_port: u16,
    pub relay_port: u16,
    cdp: Cdp,
    page_session: Option<String>,
    hub_frame_id: Option<String>,
    hub_context: Option<u64>,
    pub room: String,
    settings_snapshot: Value,
}

fn fail<E: std::fmt::Display>(context: &str, error: E) -> String {
    format!("electron target {context}: {error}")
}

/// Last lines of a child log, for a launch failure report.
pub(crate) fn log_tail(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(20);
    lines[start..].join("\n")
}

/// The fixed capture sender tab id the test control presents to the hub.
pub const FAKE_TAB_ID: i64 = 71;

/// The two black-box ports every fixture target exposes. The Electron target
/// implements it through CDP, the Rust target through the test-control
/// WebSocket. `fixture::run` uses only these methods.
pub trait FixtureTarget {
    fn room(&self) -> String;
    fn relay_port(&self) -> u16;
    fn apply_setting(&mut self, key: &str, value: &Value) -> Result<(), String>;
    fn inject_capture(&mut self, payload: &Value) -> Result<Value, String>;
    fn command(&mut self, request: &Value) -> Result<Value, String>;
    fn take_send_log(&mut self) -> Result<Vec<Value>, String>;
    fn reset_settings(&mut self, keys: &[String]) -> Result<(), String>;
    fn state(&mut self) -> Result<Value, String>;
    /// A method of a test host that stands in for a platform.
    fn platform(&mut self, method: &str, params: &Value) -> Result<Value, String>;
}

impl FixtureTarget for ElectronTarget {
    fn platform(&mut self, method: &str, _params: &Value) -> Result<Value, String> {
        Err(format!(
            "platform step '{method}' needs the Rust fixture host (gdv-fixture-host)"
        ))
    }
    fn room(&self) -> String {
        self.room.clone()
    }
    fn relay_port(&self) -> u16 {
        self.relay_port
    }
    fn apply_setting(&mut self, key: &str, value: &Value) -> Result<(), String> {
        ElectronTarget::apply_setting(self, key, value)
    }
    fn inject_capture(&mut self, payload: &Value) -> Result<Value, String> {
        ElectronTarget::inject_capture(self, payload)
    }
    fn command(&mut self, request: &Value) -> Result<Value, String> {
        ElectronTarget::command(self, request)
    }
    fn take_send_log(&mut self) -> Result<Vec<Value>, String> {
        ElectronTarget::take_send_log(self)
    }
    fn reset_settings(&mut self, keys: &[String]) -> Result<(), String> {
        ElectronTarget::reset_settings(self, keys)
    }
    fn state(&mut self) -> Result<Value, String> {
        ElectronTarget::state(self)
    }
}

impl ElectronTarget {
    /// Launch the app and attach. `app_dir` is the Electron project root
    /// (the directory with package.json); `electron_exe` defaults to
    /// `<app_dir>/node_modules/electron/dist/electron.exe`.
    pub fn launch(
        app_dir: &Path,
        electron_exe: Option<&Path>,
        cdp_port: u16,
        relay_port: u16,
        keep_profile: bool,
    ) -> Result<ElectronTarget, String> {
        let exe = match electron_exe {
            Some(exe) => exe.to_path_buf(),
            None => app_dir.join("node_modules/electron/dist/electron.exe"),
        };
        if !exe.is_file() {
            return Err(format!("electron executable not found: {}", exe.display()));
        }
        let run_id = format!(
            "gdv-fixtures-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        for (name, port) in [("CDP", cdp_port), ("relay", relay_port)] {
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
                return Err(format!(
                    "electron target {name} port {port} is already in use"
                ));
            }
        }
        let profile_dir = std::env::temp_dir().join(run_id);
        std::fs::create_dir_all(&profile_dir).map_err(|e| fail("create profile", e))?;

        let mut env = std::env::vars_os().collect::<Vec<_>>();
        // The agent host sets ELECTRON_RUN_AS_NODE=1, which turns electron.exe
        // into plain Node; the app must run as Electron. NODE_OPTIONS could
        // inject into the main process; drop both for a clean launch.
        env.retain(|(key, _)| {
            let key = key.to_string_lossy().to_ascii_lowercase();
            key != "electron_run_as_node" && key != "node_options"
        });
        env.push((
            "SSAPP_USER_DATA_DIR".into(),
            profile_dir.clone().into_os_string(),
        ));
        let stdout_path = profile_dir.join("fixtures-stdout.log");
        let stderr_path = profile_dir.join("fixtures-stderr.log");
        let stdout = File::create(&stdout_path).map_err(|e| fail("create stdout log", e))?;
        let stderr = File::create(&stderr_path).map_err(|e| fail("create stderr log", e))?;
        let mut command = Command::new(&exe);
        command
            .args([
                ".",
                "--running-from-source",
                &format!("--remote-debugging-port={cdp_port}"),
                &format!("--ssapp-local-server-port={relay_port}"),
            ])
            .current_dir(app_dir)
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        command.env_remove("ELECTRON_RUN_AS_NODE");
        command.env_remove("NODE_OPTIONS");
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command.spawn().map_err(|e| fail("spawn electron", e))?;

        let cdp = match wait_for_cdp(cdp_port, Duration::from_secs(120)) {
            Ok(cdp) => cdp,
            Err(error) => {
                let _ = Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &child.id().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = child.wait();
                let detail = format!(
                    "{error}\n--- stdout (tail) ---\n{}\n--- stderr (tail) ---\n{}",
                    log_tail(&stdout_path),
                    log_tail(&stderr_path)
                );
                if !keep_profile {
                    let _ = std::fs::remove_dir_all(&profile_dir);
                }
                return Err(detail);
            }
        };
        let mut target = ElectronTarget {
            child,
            profile_dir,
            cdp_port,
            relay_port,
            cdp,
            page_session: None,
            hub_frame_id: None,
            hub_context: None,
            room: String::new(),
            settings_snapshot: Value::Null,
        };
        if let Err(error) = target.attach_and_wait(Duration::from_secs(120)) {
            let _ = target.cleanup(keep_profile);
            return Err(error);
        }
        Ok(target)
    }

    /// Attach to the main window page and locate the hub context.
    fn attach_and_wait(&mut self, deadline_after: Duration) -> Result<(), String> {
        let start = Instant::now();
        let page_target = loop {
            let targets = self
                .cdp
                .call("Target.getTargets", json!({}), None)
                .map_err(|e| fail("Target.getTargets", e))?;
            let pages: Vec<&Value> = targets["targetInfos"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(page) = pages.first() {
                break (*page)["targetId"].as_str().unwrap_or_default().to_string();
            }
            if start.elapsed() > deadline_after {
                return Err("no page target appeared (main window never opened)".to_string());
            }
            std::thread::sleep(Duration::from_millis(500));
        };
        let attached = self
            .cdp
            .call(
                "Target.attachToTarget",
                json!({ "targetId": page_target, "flatten": true }),
                None,
            )
            .map_err(|e| fail("attach page", e))?;
        let session = attached["sessionId"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.page_session = Some(session.clone());
        self.cdp
            .call(
                "Target.setAutoAttach",
                json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
                Some(&session),
            )
            .map_err(|e| fail("setAutoAttach", e))?;
        self.cdp
            .call("Page.enable", json!({}), Some(&session))
            .map_err(|e| fail("Page.enable", e))?;
        self.cdp
            .call("Runtime.enable", json!({}), Some(&session))
            .map_err(|e| fail("Runtime.enable", e))?;

        // The hub is an iframe of the page; wait for its execution context.
        let deadline = Instant::now() + deadline_after;
        let mut context_log: Vec<String> = Vec::new();
        let mut frame_contexts: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        loop {
            let events = self.cdp.poll_events().map_err(|e| fail("poll events", e))?;
            for (method, event_session, params) in events {
                if method == "Runtime.executionContextCreated" {
                    context_log.push(format!(
                        "{} name={} aux={} session={}",
                        params["context"]
                            .get("id")
                            .map(Value::to_string)
                            .unwrap_or_default(),
                        params["context"]
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("?"),
                        params["context"]
                            .get("auxData")
                            .map(Value::to_string)
                            .unwrap_or_default(),
                        event_session.as_deref().unwrap_or("browser")
                    ));
                }
                if method == "Runtime.executionContextCreated"
                    && event_session.as_deref() == Some(session.as_str())
                {
                    let context = &params["context"];
                    let id = context.get("id").and_then(Value::as_i64);
                    let frame_id = context
                        .get("auxData")
                        .and_then(|aux| aux.get("frameId"))
                        .and_then(Value::as_str);
                    if let (Some(id), Some(frame_id)) = (id, frame_id) {
                        frame_contexts.insert(frame_id.to_string(), id as u64);
                        if self.hub_frame_id.as_deref() == Some(frame_id) {
                            self.hub_context = Some(id as u64);
                        }
                    }
                }
            }
            if self.hub_context.is_none() {
                // Discover the hub frame id from the frame tree, then match contexts.
                let tree = self
                    .cdp
                    .call("Page.getFrameTree", json!({}), Some(&session))
                    .map_err(|e| fail("getFrameTree", e))?;
                if let Some(frame_id) = find_frame_with_url(&tree["frameTree"], "background.html") {
                    self.hub_frame_id = Some(frame_id.to_string());
                }
            }
            if let Some(frame_id) = self.hub_frame_id.as_deref() {
                if let Some(context) = frame_contexts.get(frame_id) {
                    self.hub_context = Some(*context);
                }
            }
            if let Some(context) = self.hub_context {
                let ready = self.evaluate_at(
                    context,
                    "typeof handleRuntimeMessage==='function' && typeof sendMessageToTabs==='function' && loadedFirst===true",
                    Duration::from_secs(10),
                )?;
                if ready == Some(Value::Bool(true)) {
                    return Ok(());
                }
            }
            if Instant::now() > deadline {
                return Err(format!(
                    "hub context not reachable in time (frame {:?}, context {:?}); contexts: {}",
                    self.hub_frame_id,
                    self.hub_context,
                    context_log.join(" | ")
                ));
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Evaluate an expression in the hub context and return the value.
    pub fn evaluate(&mut self, expression: &str, timeout: Duration) -> Result<Value, String> {
        let context = self
            .hub_context
            .ok_or_else(|| "not attached to the hub context".to_string())?;
        let result = self.evaluate_at(context, expression, timeout)?;
        result.ok_or_else(|| "hub evaluate returned no value".to_string())
    }

    fn evaluate_at(
        &mut self,
        context: u64,
        expression: &str,
        timeout: Duration,
    ) -> Result<Option<Value>, String> {
        let session = self
            .page_session
            .clone()
            .ok_or_else(|| "not attached".to_string())?;
        self.cdp
            .call_with_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "contextId": context,
                }),
                Some(&session),
                timeout,
            )
            .map_err(|e| fail("evaluate", e))
            .and_then(|result| {
                if let Some(exception) = result.get("exceptionDetails") {
                    let text = exception
                        .get("exception")
                        .and_then(|e| e.get("description").or_else(|| e.get("value")))
                        .and_then(Value::as_str)
                        .unwrap_or("evaluation exception");
                    Err(format!("hub evaluate failed: {text}"))
                } else {
                    let value = result.get("result").cloned().unwrap_or(Value::Null);
                    Ok(value.get("value").cloned())
                }
            })
    }

    /// The session room id the hub joined (`$room` for fixtures).
    pub fn read_room(&mut self) -> Result<String, String> {
        let value = self.evaluate("String(streamID || '')", Duration::from_secs(10))?;
        let room = value.as_str().unwrap_or_default().to_string();
        if room.is_empty() {
            return Err("hub streamID is empty; no room to join".to_string());
        }
        self.room = room.clone();
        Ok(room)
    }

    /// Read the settings snapshot for later resets.
    pub fn snapshot_settings(&mut self) -> Result<(), String> {
        let value = self.evaluate(
            "JSON.stringify(getEffectiveSettingsForSources ? getEffectiveSettingsForSources() : settings)",
            Duration::from_secs(10),
        )?;
        self.settings_snapshot =
            serde_json::from_str(value.as_str().unwrap_or("null")).unwrap_or(Value::Null);
        Ok(())
    }

    /// Turn the engine on and open the relay sockets the same way the window's
    /// `ensureHubRelay` does, then wait for the dock socket to be connected.
    pub fn ensure_engine_state(&mut self) -> Result<(), String> {
        for (setting, value) in [
            ("server2", true),
            ("server3", true),
            ("showdocksentmessages", true),
        ] {
            self.command(&json!({
                "cmd": "saveSetting", "type": "setting", "setting": setting, "value": value
            }))?;
        }
        self.command(&json!({ "cmd": "setOnOffState", "data": { "value": true } }))?;
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let ready = self.evaluate(
                "!!(typeof socketserverDock !== 'undefined' && socketserverDock && socketserverDock.readyState === 1)",
                Duration::from_secs(5),
            )?;
            if ready == Value::Bool(true) {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err("the hub dock socket never connected (readyState 1)".to_string());
            }
            std::thread::sleep(Duration::from_millis(400));
        }
    }

    /// Call the B2 capture entry: the same function the capture listener shim
    /// routes into, with a fixed sender tab id.
    pub fn inject_capture(&mut self, payload: &Value) -> Result<Value, String> {
        self.runtime_message(&json!({ "message": payload }), 8000)
    }

    /// Call the B3 command handler the way the window does and return the
    /// `sendResponse` value.
    pub fn command(&mut self, request: &Value) -> Result<Value, String> {
        self.runtime_message(request, 10000)
    }

    /// Hand one request to `handleRuntimeMessage` from the fake capture tab and
    /// wait for `sendResponse`. A throw, a rejected promise or no response
    /// within `wait_ms` is an error.
    fn runtime_message(&mut self, request: &Value, wait_ms: u64) -> Result<Value, String> {
        let wrapped = format!(
            "new Promise(function(resolve){{ var done=false; function finish(v){{ if(done) return; done=true; clearTimeout(t); resolve(v); }} var t=setTimeout(function(){{ finish({{__fixtureTimeout:true}}); }}, {wait_ms}); try {{ Promise.resolve(handleRuntimeMessage({}, {{tab:{{id:{FAKE_TAB_ID}}}}}, function(v){{ finish(v===undefined?null:v); }})).catch(function(e){{ finish({{__fixtureError:String(e)}}); }}); }} catch(e) {{ finish({{__fixtureError:String(e)}}); }} }})",
            serde_json::to_string(request).map_err(|e| fail("serialize request", e))?
        );
        let response = self.evaluate(&wrapped, Duration::from_millis(wait_ms + 10000))?;
        if response.get("__fixtureTimeout").is_some() {
            return Err(format!("no sendResponse within {wait_ms} ms"));
        }
        if let Some(error) = response.get("__fixtureError") {
            return Err(format!("hub threw: {error}"));
        }
        Ok(response)
    }

    /// Read engine state for the run header.
    pub fn state(&mut self) -> Result<Value, String> {
        self.evaluate(
            "JSON.stringify({state: isExtensionOn, loadedFirst: loadedFirst, streamID: streamID, socket: typeof socketserverDock !== 'undefined' && socketserverDock ? socketserverDock.readyState : null})",
            Duration::from_secs(10),
        )
        .and_then(|text| {
            serde_json::from_str::<Value>(text.as_str().unwrap_or("null"))
                .map_err(|e| fail("parse state", e))
        })
    }

    /// Install the B7 recorder around `sendMessageToTabs`. Returns true when
    /// newly installed.
    pub fn install_send_recorder(&mut self) -> Result<bool, String> {
        let installed = self.evaluate(
            "typeof window.__gdvFixturesSendLog !== 'undefined' && window.__gdvFixturesSendLog !== null",
            Duration::from_secs(10),
        )?;
        if installed == Value::Bool(true) {
            return Ok(false);
        }
        self.evaluate(
            r#"(function(){
                window.__gdvFixturesSendLog = [];
                var origSend = sendMessageToTabs;
                window.__gdvFixturesOrigSend = origSend;
                sendMessageToTabs = function(data, reverse, metadata, relayMode, antispam, overrideTimeout){
                    try {
                        window.__gdvFixturesSendLog.push(JSON.parse(JSON.stringify({
                            data: data, reverse: reverse, relayMode: relayMode, antispam: antispam
                        })));
                    } catch (e) {}
                    return origSend.apply(this, arguments);
                };
                return true;
            })()"#,
            Duration::from_secs(10),
        )?;
        Ok(true)
    }

    /// Drain the send-route recorder.
    pub fn take_send_log(&mut self) -> Result<Vec<Value>, String> {
        let text = self.evaluate(
            "JSON.stringify(window.__gdvFixturesSendLog.splice(0))",
            Duration::from_secs(10),
        )?;
        let parsed: Value = serde_json::from_str(text.as_str().unwrap_or("[]"))
            .map_err(|e| fail("parse send log", e))?;
        Ok(parsed.as_array().cloned().unwrap_or_default())
    }

    /// Apply one fixture setting through the real `saveSetting` command.
    pub fn apply_setting(&mut self, key: &str, value: &Value) -> Result<(), String> {
        let setting_type = if value.is_string() {
            "textsetting"
        } else {
            "setting"
        };
        let request = json!({
            "cmd": "saveSetting",
            "type": setting_type,
            "setting": key,
            "value": value,
        });
        self.command(&request)
            .map(|_| ())
            .map_err(|e| format!("saveSetting {key} failed: {e}"))
    }

    /// Restore settings the fixture changed, from the startup snapshot.
    pub fn reset_settings(&mut self, keys: &[String]) -> Result<(), String> {
        if keys.is_empty() {
            return Ok(());
        }
        let mut saved = serde_json::Map::new();
        for key in keys {
            if let Some(value) = self.settings_snapshot.get(key) {
                saved.insert(key.clone(), value.clone());
            }
        }
        let script = format!(
            r#"(function(keys, saved){{
                for (const k of keys) {{
                    if (Object.prototype.hasOwnProperty.call(saved, k)) settings[k] = saved[k];
                    else delete settings[k];
                }}
                return true;
            }})({}, {})"#,
            serde_json::to_string(keys).unwrap_or_else(|_| "[]".to_string()),
            serde_json::to_string(&Value::Object(saved)).unwrap_or_else(|_| "{}".to_string()),
        );
        self.evaluate(&script, Duration::from_secs(10))?;
        Ok(())
    }

    /// Kill the app process tree and optionally remove the profile.
    pub fn cleanup(&mut self, keep_profile: bool) -> Result<(), String> {
        let pid = self.child.id();
        if pid > 0 {
            // Electron spawns renderer and GPU children; kill the tree.
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        let _ = self.child.wait();
        if !keep_profile {
            let _ = std::fs::remove_dir_all(&self.profile_dir);
        }
        Ok(())
    }
}

pub fn wait_for_cdp(port: u16, timeout: Duration) -> Result<Cdp, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match cdp::Cdp::connect(port) {
            Ok(cdp) => return Ok(cdp),
            Err(error) => {
                if Instant::now() > deadline {
                    return Err(format!("CDP endpoint never came up on {port}: {error}"));
                }
                std::thread::sleep(Duration::from_millis(700));
            }
        }
    }
}

/// Depth-first search of a frame tree for a frame whose URL contains `needle`.
fn find_frame_with_url<'a>(node: &'a Value, needle: &str) -> Option<&'a str> {
    let frame = node.get("frame");
    if let Some(url) = frame.and_then(|f| f.get("url")).and_then(Value::as_str) {
        if url.contains(needle) {
            return frame.and_then(|f| f.get("id")).and_then(Value::as_str);
        }
    }
    if let Some(children) = node.get("childFrames").and_then(Value::as_array) {
        for child in children {
            if let Some(found) = find_frame_with_url(child, needle) {
                return Some(found);
            }
        }
    }
    None
}

/// Flush a line to stdout immediately so progress survives piping.
pub fn println_now(line: &str) {
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{line}");
    let _ = lock.flush();
}
