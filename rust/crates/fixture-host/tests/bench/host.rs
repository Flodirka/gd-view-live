//! The processes under test: the fixture host (the core with test control
//! and both adapters on their stand-ins) and the built app. Each starts with
//! a clean temporary profile and free ports and ends when it is dropped.

use super::{app_exe, job, overlays, wait_for};
use gdv_fixtures::relay::{Listener, ListenerSpec};
use gdv_fixtures::rust_target::{free_port, RustTarget};
use gdv_fixtures::target::FixtureTarget;
use serde_json::{json, Value};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The overlay server token in a profile's settings file.
fn token(profile: &Path) -> String {
    let path = profile.join("settings.json");
    wait_for("overlay token", Duration::from_secs(10), || {
        let text = std::fs::read_to_string(&path).ok()?;
        let settings: Value = serde_json::from_str(&text).ok()?;
        settings["localMediaLibrary"]["token"]
            .as_str()
            .map(str::to_string)
    })
    .unwrap()
}

/// The overlay address of widget `widget`, as the app gives it for OBS.
pub fn overlay_url(overlay: u16, token: &str, room: &str, relay: u16, widget: &str) -> String {
    format!(
        "http://127.0.0.1:{overlay}/{token}/overlay.html?session={room}&widget={widget}&localserver&localserverport={relay}"
    )
}

/// A relay client in `room` that reads channel 4 and writes channel 3, as
/// the app window's chat feed does.
pub fn window_socket(relay: u16, room: &str) -> Listener {
    Listener::connect(
        relay,
        ListenerSpec {
            id: "window".into(),
            room: room.into(),
            out: Some(3),
            inn: Some(4),
            by_path: false,
        },
    )
    .expect("relay connect")
}

pub struct Host {
    target: RustTarget,
    pub token: String,
}

impl Host {
    pub fn start() -> Host {
        job::contain();
        let exe = Path::new(env!("CARGO_BIN_EXE_gdv-fixture-host"));
        let target = RustTarget::launch(exe, &overlays(), free_port(), free_port(), false)
            .expect("start the fixture host");
        let token = token(&target.profile_dir);
        Host { target, token }
    }

    pub fn room(&self) -> &str {
        &self.target.room
    }

    pub fn relay_port(&self) -> u16 {
        self.target.relay_port
    }

    /// A test-control method; panics on an error answer.
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        self.try_call(method, params)
            .unwrap_or_else(|error| panic!("{method}: {error}"))
    }

    pub fn try_call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.target.platform(method, &params)
    }

    /// Save the settings of overlay widget `widget`, as the editor does.
    pub fn widget(&mut self, widget: &str, settings: Value) {
        self.call(
            "settings_set",
            json!({ "key": format!("overlay_widgets.{widget}"), "value": settings }),
        );
    }

    pub fn overlay_url(&self, widget: &str) -> String {
        overlay_url(
            self.target.overlay_port,
            &self.token,
            self.room(),
            self.relay_port(),
            widget,
        )
    }

    pub fn window_socket(&self) -> Listener {
        window_socket(self.relay_port(), self.room())
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.target.cleanup(false);
    }
}

/// The built or installed `gdv-live.exe`, started minimised as at sign-in,
/// with a profile that the bench writes before the start.
pub struct App {
    child: Child,
    pub profile: PathBuf,
    pub relay: u16,
    pub overlay: u16,
    pub token: String,
}

impl App {
    pub fn start(settings: Value) -> App {
        job::contain();
        let exe = app_exe();
        assert!(
            exe.is_file(),
            "no app at {}; build it or set GDV_BENCH_APP",
            exe.display()
        );
        let profile = std::env::temp_dir().join(format!(
            "gdv-bench-app-{}-{}",
            std::process::id(),
            free_port()
        ));
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("settings.json"), settings.to_string()).unwrap();
        let (relay, overlay) = (free_port(), free_port());
        let mut command = Command::new(&exe);
        command
            .arg("--gdv-autostart")
            .env("GDV_PROFILE_DIR", &profile)
            .env("GDV_RELAY_PORT", relay.to_string())
            .env("GDV_OVERLAY_PORT", overlay.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // A build in `build/` has no overlay folder beside it.
        if !exe
            .parent()
            .is_some_and(|dir| dir.join("overlays").is_dir())
        {
            command.env("GDV_OVERLAY_ROOT", overlays());
        }
        let child = command.spawn().expect("start the app");
        let mut app = App {
            child,
            profile,
            relay,
            overlay,
            token: String::new(),
        };
        for port in [relay, overlay] {
            wait_for("app port", Duration::from_secs(30), || {
                TcpStream::connect(("127.0.0.1", port)).ok()
            })
            .unwrap();
        }
        app.token = token(&app.profile);
        app
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.profile);
    }
}
