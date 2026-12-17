//! Rust target: starts `gdv-core.exe` with `--features test-control` in a
//! temporary profile and drives it through the T146 test-control WebSocket.
//! The relay side is the same real WebSocket client as the Electron target.

use crate::target::{log_tail, println_now, FixtureTarget};
use serde_json::{json, Value};
use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{connect, Message as WsMessage, WebSocket};

type ControlSocket = WebSocket<MaybeTlsStream<TcpStream>>;

fn fail<E: std::fmt::Display>(context: &str, error: E) -> String {
    format!("rust target {context}: {error}")
}

/// A running Rust core under fixture control.
pub struct RustTarget {
    child: Child,
    pub profile_dir: PathBuf,
    pub relay_port: u16,
    pub overlay_port: u16,
    control_port: u16,
    pub room: String,
}

/// A loopback port that is free now; the caller hands it to the process it starts.
pub fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn wait_for_port(
    port: u16,
    label: &str,
    timeout: Duration,
    child: &mut Child,
    stderr_path: &Path,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let code = status
                    .code()
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".into());
                return Err(format!(
                    "{label}: core exited with exit code {code}; stderr log: {}; tail: {}",
                    stderr_path.display(),
                    log_tail(stderr_path)
                ));
            }
            Ok(None) => {}
            Err(error) => return Err(format!("{label}: try_wait failed: {error}")),
        }
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!(
                "{label} port {port} never listened; stderr log: {}; tail: {}",
                stderr_path.display(),
                log_tail(stderr_path)
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("../.."))
}

/// Cargo's build folder for the workspace, as the user's Cargo config sets it.
fn target_dir(root: &Path) -> Result<PathBuf, String> {
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| fail("cargo metadata", e))?;
    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| fail("cargo metadata", e))?;
    metadata["target_directory"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| "cargo metadata gave no target_directory".into())
}

/// Locate the test-control binary. An explicit `--core` or `GDV_CORE_EXE`
/// wins; otherwise the runner always builds the current source with the
/// `test-control` feature, so a plain debug build cannot be reused.
pub fn locate_core(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(format!("core executable not found: {}", path.display()));
        }
        return Ok(path.to_path_buf());
    }
    if let Some(value) = std::env::var_os("GDV_CORE_EXE") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Ok(path);
        }
    }
    let root = workspace_root();
    let binary = target_dir(&root)?.join(if cfg!(windows) {
        "debug/gdv-core.exe"
    } else {
        "debug/gdv-core"
    });
    println_now("building gdv-core with test-control feature...");
    let status = Command::new("cargo")
        .args(["build", "-p", "gdv-core", "--features", "test-control"])
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| fail("cargo build", e))?;
    if !status.success() {
        return Err("cargo build of gdv-core failed".into());
    }
    if !binary.is_file() {
        return Err(format!(
            "build succeeded but {} is missing",
            binary.display()
        ));
    }
    Ok(binary)
}

fn control_connect(port: u16) -> Result<ControlSocket, String> {
    let url = format!("ws://127.0.0.1:{port}");
    let (socket, _) = connect(url.as_str()).map_err(|e| fail("control connect", e))?;
    if let MaybeTlsStream::Plain(stream) = socket.get_ref() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(12)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(12)));
    }
    Ok(socket)
}

fn call(port: u16, method: &str, params: Value) -> Result<Value, String> {
    let mut socket = control_connect(port)?;
    let request = json!({ "id": 1, "method": method, "params": params }).to_string();
    socket
        .send(WsMessage::Text(request.into()))
        .map_err(|e| fail("control send", e))?;
    loop {
        let message = socket.read().map_err(|e| fail("control read", e))?;
        if let WsMessage::Text(text) = message {
            let value: Value = serde_json::from_str(&text).map_err(|e| fail("control parse", e))?;
            if let Some(error) = value.get("error") {
                return Err(format!(
                    "control error {} {}",
                    error
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown"),
                    error
                ));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

impl RustTarget {
    /// Start a fresh core in a temporary profile with free ports.
    pub fn launch(
        core: &Path,
        app_dir: &Path,
        relay_port: u16,
        control_port: u16,
        keep_profile: bool,
    ) -> Result<RustTarget, String> {
        for (name, port) in [("relay", relay_port), ("test control", control_port)] {
            if TcpListener::bind(("127.0.0.1", port)).is_err() {
                return Err(format!("rust target {name} port {port} is already in use"));
            }
        }
        let overlay_port = free_port();
        // The control port keeps profiles apart when several cores start at
        // once (the end-to-end bench runs its scenarios in parallel).
        let run_id = format!(
            "gdv-fixtures-rust-{}-{control_port}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0)
        );
        let profile_dir = std::env::temp_dir().join(run_id);
        std::fs::create_dir_all(&profile_dir).map_err(|e| fail("create profile", e))?;
        let stdout_path = profile_dir.join("fixtures-stdout.log");
        let stderr_path = profile_dir.join("fixtures-stderr.log");
        let stdout = File::create(&stdout_path).map_err(|e| fail("create stdout log", e))?;
        let stderr = File::create(&stderr_path).map_err(|e| fail("create stderr log", e))?;

        let child = Command::new(core)
            .env("GDV_PROFILE_DIR", &profile_dir)
            .env("GDV_RELAY_PORT", relay_port.to_string())
            .env("GDV_OVERLAY_PORT", overlay_port.to_string())
            .env("GDV_TEST_CONTROL_PORT", control_port.to_string())
            .env("GDV_OVERLAY_ROOT", app_dir)
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn()
            .map_err(|e| fail("spawn gdv-core", e))?;

        let mut target = RustTarget {
            child,
            profile_dir,
            relay_port,
            overlay_port,
            control_port,
            room: String::new(),
        };
        let stderr_path = target.profile_dir.join("fixtures-stderr.log");
        if let Err(error) = wait_for_port(
            control_port,
            "test control",
            Duration::from_secs(60),
            &mut target.child,
            &stderr_path,
        ) {
            let _ = target.cleanup(keep_profile);
            return Err(error);
        }
        if let Err(error) = wait_for_port(
            relay_port,
            "relay",
            Duration::from_secs(60),
            &mut target.child,
            &stderr_path,
        ) {
            let _ = target.cleanup(keep_profile);
            return Err(error);
        }
        let state = target.state()?;
        target.room = state
            .get("room")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if target.room.is_empty() {
            let _ = target.cleanup(keep_profile);
            return Err("core test control returned an empty room".into());
        }
        Ok(target)
    }

    pub fn cleanup(&mut self, keep_profile: bool) -> Result<(), String> {
        let pid = self.child.id();
        if pid > 0 {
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

impl FixtureTarget for RustTarget {
    fn room(&self) -> String {
        self.room.clone()
    }

    fn relay_port(&self) -> u16 {
        self.relay_port
    }

    fn apply_setting(&mut self, key: &str, value: &Value) -> Result<(), String> {
        let request = json!({
            "cmd": "saveSetting",
            "type": if value.is_string() { "textsetting" } else { "setting" },
            "setting": key,
            "value": value,
        });
        call(self.control_port, "command", json!({ "request": request }))?;
        Ok(())
    }

    fn inject_capture(&mut self, payload: &Value) -> Result<Value, String> {
        call(
            self.control_port,
            "inject_capture",
            json!({ "payload": payload, "source": payload.get("type").cloned().unwrap_or(Value::Null) }),
        )
    }

    fn command(&mut self, request: &Value) -> Result<Value, String> {
        call(self.control_port, "command", json!({ "request": request }))
    }

    fn take_send_log(&mut self) -> Result<Vec<Value>, String> {
        let value = call(self.control_port, "send_log", json!({}))?;
        Ok(value.as_array().cloned().unwrap_or_default())
    }

    fn reset_settings(&mut self, _keys: &[String]) -> Result<(), String> {
        // The core holds the startup snapshot; an empty request restores it.
        call(self.control_port, "reset", json!({}))?;
        Ok(())
    }

    fn state(&mut self) -> Result<Value, String> {
        call(self.control_port, "state", json!({}))
    }

    fn platform(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        call(self.control_port, method, params.clone())
    }
}
