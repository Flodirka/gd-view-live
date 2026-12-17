//! Headless development binary. Starts the core and logs to a file.
//! Release builds on Windows open no console window.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use gdv_core::handle::CoreEvent;
use gdv_core::settings;
use gdv_core::{start, CoreConfig};
use std::path::PathBuf;
use tokio::sync::broadcast::error::RecvError;

fn parse_args() -> CoreConfig {
    let mut config = CoreConfig::from_env();
    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let value = args.next();
        match (flag.as_str(), value) {
            ("--profile", Some(value)) => config.profile = Some(PathBuf::from(value)),
            ("--relay-port", Some(value)) => config.relay_port = value.parse().ok(),
            ("--overlay-port", Some(value)) => config.overlay_port = value.parse().ok(),
            ("--overlay-root", Some(value)) => config.overlay_root = Some(PathBuf::from(value)),
            ("--test-control-port", Some(value)) => config.test_control_port = value.parse().ok(),
            _ => {}
        }
    }
    config
}

fn main() {
    let config = parse_args();
    let profile = config.profile.clone().unwrap_or_else(settings::profile_dir);
    if let Err(error) = gdv_core::logging::init(&profile) {
        eprintln!("log init failed: {error}");
        std::process::exit(1);
    }

    let handle = match start(config) {
        Ok(handle) => handle,
        Err(error) => {
            log::error!("code={} data={}", error.code.as_str(), error.data);
            eprintln!("core start failed: {error}");
            std::process::exit(1);
        }
    };
    let mut events = handle.subscribe();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");

    log::info!("code=core_started profile={}", profile.display());

    let relay = match runtime.block_on(handle.relay_status()) {
        Ok(status) => status,
        Err(error) => {
            log::error!(
                "relay status code={} data={}",
                error.code.as_str(),
                error.data
            );
            if error.code == gdv_core::CoreErrorCode::PortInUse {
                let port = error
                    .data
                    .get("port")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0);
                // The acceptance check looks for this exact line. The core
                // keeps running so the overlay and command channel stay usable.
                eprintln!("port in use: relay {port}");
                log::error!("relay error code=port_in_use port={port}");
            }
            gdv_core::RelayStatus {
                running: false,
                host: "127.0.0.1".into(),
                port: 0,
                clients: 0,
                widgets: vec![],
            }
        }
    };
    if relay.running {
        log::info!("code=relay_started port={}", relay.port);
    }

    loop {
        match runtime.block_on(events.recv()) {
            Ok(CoreEvent::RelayError { code, port }) => {
                log::error!("relay error code={} port={}", code.as_str(), port);
            }
            Ok(CoreEvent::OverlayError { code, port }) => {
                log::error!("overlay error code={} port={}", code.as_str(), port);
            }
            Ok(CoreEvent::Shutdown) => break,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => break,
        }
    }
    log::info!("code=core_stopped");
}
