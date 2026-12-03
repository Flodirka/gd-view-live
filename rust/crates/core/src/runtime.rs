//! Core runtime: one current-thread Tokio runtime on one background thread.

use crate::adapter::Adapter;
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreCommand, CoreEvent, CoreHandle, OverlayStatus, RelayStatus};
use crate::hub::{self, HubConfig, HubHandle};
use crate::overlay::{self, OverlayConfig, OverlayHandle};
use crate::registry::Registry;
use crate::relay::{self, RelayConfig, RelayHandle};
use crate::settings::{self, SettingsStore};
#[cfg(feature = "test-control")]
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::broadcast;

/// All startup inputs. Tests and fixture runs pass explicit ports and roots;
/// the headless binary reads the same names from the environment.
#[derive(Debug, Clone, Default)]
pub struct CoreConfig {
    pub profile: Option<PathBuf>,
    pub relay_port: Option<u16>,
    pub overlay_port: Option<u16>,
    pub overlay_root: Option<PathBuf>,
    pub test_control_port: Option<u16>,
}

impl CoreConfig {
    pub fn from_env() -> Self {
        let port =
            |name: &str| -> Option<u16> { std::env::var(name).ok().and_then(|v| v.parse().ok()) };
        Self {
            profile: None,
            relay_port: port("GDV_RELAY_PORT")
                .or_else(|| port("SSAPP_LOCAL_SERVER_PORT"))
                .or_else(|| port("SSAPP_WS_PORT")),
            overlay_port: port("GDV_OVERLAY_PORT"),
            overlay_root: std::env::var_os("GDV_OVERLAY_ROOT").map(PathBuf::from),
            #[cfg(feature = "test-control")]
            test_control_port: port("GDV_TEST_CONTROL_PORT"),
            #[cfg(not(feature = "test-control"))]
            test_control_port: None,
        }
    }
}

/// Fixtures address the test source as tid 71, the first tab id of the engine.
#[cfg(feature = "test-control")]
const FIRST_SOURCE_ID: u64 = 71;
#[cfg(not(feature = "test-control"))]
const FIRST_SOURCE_ID: u64 = 1;

fn stopped_relay(port: u16) -> RelayStatus {
    RelayStatus {
        running: false,
        host: relay::DEFAULT_HOST.to_string(),
        port,
        clients: 0,
    }
}

fn stopped_overlay() -> OverlayStatus {
    OverlayStatus {
        running: false,
        host: overlay::DEFAULT_HOST.to_string(),
        port: 0,
        has_token: false,
    }
}

/// Start the core with no platform adapters.
pub fn start(config: CoreConfig) -> Result<CoreHandle, CoreError> {
    start_with_adapters(config, Vec::new())
}

/// Start the core and return its one public handle. Each adapter registers
/// before the hub starts; the registry does not change while the core runs.
pub fn start_with_adapters(
    config: CoreConfig,
    adapters: Vec<Arc<dyn Adapter>>,
) -> Result<CoreHandle, CoreError> {
    let profile = config.profile.clone().unwrap_or_else(settings::profile_dir);
    let settings = Arc::new(SettingsStore::open(&profile)?);
    let (events, _) = broadcast::channel(256);
    let (handle, commands) = CoreHandle::new(events.clone());

    std::thread::Builder::new()
        .name("gdv-core".into())
        .spawn({
            let handle = handle.clone();
            let events = events.clone();
            move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::error!("code=runtime_start data={error}");
                        let _ = events.send(CoreEvent::Shutdown);
                        return;
                    }
                };
                runtime.block_on(run(config, adapters, settings, handle, events, commands));
            }
        })
        .map_err(|_| CoreError::new(CoreErrorCode::Internal))?;
    Ok(handle)
}

/// The stored `streamID`, or a new one that is stored for the next start.
fn stream_id(settings: &SettingsStore) -> String {
    if let Some(id) = settings
        .get("streamID")
        .as_str()
        .filter(|id| !id.is_empty())
    {
        return id.to_string();
    }
    use rand::RngCore;
    let mut bytes = [0u8; 5];
    rand::rng().fill_bytes(&mut bytes);
    let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    if let Err(error) = settings.set("streamID", serde_json::json!(id)) {
        log::error!("code={}", error.code.as_str());
    }
    id
}

async fn run(
    config: CoreConfig,
    adapters: Vec<Arc<dyn Adapter>>,
    settings: Arc<SettingsStore>,
    handle: CoreHandle,
    events: broadcast::Sender<CoreEvent>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<CoreCommand>,
) {
    let initial = settings.snapshot();
    let relay_config = RelayConfig {
        host: relay::DEFAULT_HOST,
        port: relay::resolve_port(&initial, config.relay_port),
    };
    let mut relay_error: Option<CoreError> = None;
    let mut relay: Option<RelayHandle> = match relay::start(&relay_config, events.clone()).await {
        Ok(server) => {
            let _ = events.send(CoreEvent::RelayStatus {
                status: RelayStatus {
                    running: true,
                    host: relay_config.host.to_string(),
                    port: relay_config.port,
                    clients: 0,
                },
            });
            Some(server)
        }
        Err(error) => {
            relay_error = Some(error.clone());
            log::error!("code={} port={}", error.code.as_str(), relay_config.port);
            None
        }
    };

    let mut overlay_config = OverlayConfig::default();
    if let Some(root) = config.overlay_root {
        overlay_config.root = root;
    }
    // Explicit environment or CLI port wins; otherwise the stored
    // localMediaLibrary.port survives profile import (4b).
    overlay_config.port = config
        .overlay_port
        .unwrap_or_else(|| overlay::port_from_settings(&settings));
    let mut overlay: Option<OverlayHandle> =
        match overlay::start(&overlay_config, &settings, events.clone()).await {
            Ok(server) => Some(server),
            Err(error) => {
                log::error!("code={} port={}", error.code.as_str(), overlay_config.port);
                None
            }
        };

    let mut registry = Registry::new();
    for adapter in adapters {
        registry.register(adapter);
    }
    #[cfg(feature = "test-control")]
    let test_adapter = {
        let adapter = Arc::new(crate::test_control::TestAdapter::default());
        registry.register(adapter.clone());
        adapter
    };
    let registry = Arc::new(registry);

    // The hub needs the relay; without it the core runs and reports the relay error.
    let stream_id = stream_id(&settings);
    let hub: Option<HubHandle> = match &relay {
        Some(server) => Some(
            hub::start_hub(HubConfig {
                registry: Arc::clone(&registry),
                settings: Arc::clone(&settings),
                relay: server.clone(),
                core_events: events.clone(),
                stream_id: stream_id.clone(),
                first_source_id: FIRST_SOURCE_ID,
            })
            .await,
        ),
        None => None,
    };

    #[cfg(feature = "test-control")]
    let mut control = match &hub {
        Some(hub) => match crate::test_control::start(
            config.test_control_port.unwrap_or(13003),
            handle.clone(),
            &settings,
            events.clone(),
            hub.clone(),
            test_adapter,
            stream_id,
        )
        .await
        {
            Ok(control) => Some(control),
            Err(error) => {
                log::error!("code={}", error.code.as_str());
                None
            }
        },
        None => None,
    };
    #[cfg(not(feature = "test-control"))]
    let control: Option<()> = None;

    // Ctrl+C is a development-binary convenience. It sends a normal command.
    let ctrl_handle = handle.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = ctrl_handle.shutdown().await;
    });

    while let Some(command) = commands.recv().await {
        match command {
            CoreCommand::RelayStatus { reply } => {
                let status = match &relay {
                    Some(server) => server.status().await,
                    None => stopped_relay(relay_config.port),
                };
                let result = if status.running {
                    Ok(status)
                } else {
                    Err(relay_error
                        .clone()
                        .unwrap_or_else(|| CoreError::new(CoreErrorCode::NotRunning)))
                };
                let _ = reply.send(result);
            }
            CoreCommand::OverlayStatus { reply } => {
                let status = match &overlay {
                    Some(server) => server.status().await,
                    None => stopped_overlay(),
                };
                let _ = reply.send(Ok(status));
            }
            CoreCommand::OverlayStart { reply } => {
                if overlay.is_none() {
                    overlay = match overlay::start(&overlay_config, &settings, events.clone()).await
                    {
                        Ok(server) => Some(server),
                        Err(error) => {
                            let _ = reply.send(Err(error));
                            continue;
                        }
                    };
                }
                let status = match &overlay {
                    Some(server) => server.status().await,
                    None => stopped_overlay(),
                };
                let _ = reply.send(Ok(status));
            }
            CoreCommand::OverlayRotateToken { reply } => {
                let result = match &overlay {
                    Some(server) => server.rotate_token(&settings).await,
                    None => Err(CoreError::new(CoreErrorCode::NotRunning)),
                };
                let _ = reply.send(result);
            }
            CoreCommand::HubFrame { frame, reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.frame(frame).await),
                    None => reply.send(Err(CoreError::new(CoreErrorCode::NotRunning))),
                };
            }
            CoreCommand::SourceStart {
                adapter_id,
                mode,
                input,
                reply,
            } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.start_source(&adapter_id, mode, input).await),
                    None => reply.send(Err(CoreError::new(CoreErrorCode::NotRunning))),
                };
            }
            CoreCommand::SourceStop { id, reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.stop_source(id)),
                    None => reply.send(Err(CoreError::new(CoreErrorCode::NotRunning))),
                };
            }
            CoreCommand::SettingsGet { key, reply } => {
                let _ = reply.send(Ok(settings.get(&key)));
            }
            CoreCommand::SettingsSet { key, value, reply } => {
                let result = settings
                    .set(&key, value)
                    .map(|()| events.send(CoreEvent::SettingsChanged { key: key.clone() }));
                let _ = reply.send(result.map(|_| ()));
            }
            #[cfg(feature = "test-control")]
            CoreCommand::SettingsReset { snapshot, reply } => {
                let before = settings.snapshot();
                match settings.replace(snapshot) {
                    Ok(()) => {
                        let after = settings.snapshot();
                        let mut keys = BTreeSet::new();
                        if let Some(object) = before.as_object() {
                            keys.extend(object.keys().cloned());
                        }
                        if let Some(object) = after.as_object() {
                            keys.extend(object.keys().cloned());
                        }
                        for key in keys {
                            if before.get(&key) != after.get(&key) {
                                let _ =
                                    events.send(CoreEvent::SettingsChanged { key: key.clone() });
                            }
                        }
                        let _ = reply.send(Ok(()));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            CoreCommand::Shutdown { reply } => {
                let _ = reply.send(Ok(()));
                if let Some(server) = relay.take() {
                    server.stop();
                }
                if let Some(server) = overlay.take() {
                    server.stop();
                }
                #[cfg(feature = "test-control")]
                if let Some(server) = control.take() {
                    server.stop();
                }
                #[cfg(not(feature = "test-control"))]
                let _ = control;
                break;
            }
        }
    }
    let _ = events.send(CoreEvent::Shutdown);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A port that is free right now for the test to bind.
    fn free_port() -> u16 {
        std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[tokio::test]
    async fn explicit_overlay_port_wins_over_the_stored_port() {
        let dir = settings::temp_profile("runtime-overlay-port");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SettingsStore::open(&dir).unwrap();
        store.set("localMediaLibrary.port", json!(31450)).unwrap();
        drop(store);

        let relay_port = free_port();
        let overlay_port = free_port();
        assert_ne!(overlay_port, 31450);
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(relay_port),
            overlay_port: Some(overlay_port),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        })
        .unwrap();
        let status = handle.overlay_status().await.unwrap();
        assert_eq!(status.port, overlay_port);
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The reset emits the top-level key of a changed nested value, and the
    /// listener rule at `CoreEvent::SettingsChanged` makes that key reach a
    /// listener for the nested path.
    #[cfg(feature = "test-control")]
    #[tokio::test]
    async fn nested_reset_emits_its_top_level_key() {
        let dir = settings::temp_profile("runtime-reset-key");
        let _ = std::fs::remove_dir_all(&dir);
        let port = free_port();
        let overlay_port = free_port();
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(port),
            overlay_port: Some(overlay_port),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        })
        .unwrap();
        let mut events = handle.subscribe();

        // Reset to a snapshot whose nested value differs from the stored one.
        let snapshot = json!({ "localWebSocket": { "port": 3999 } });
        handle.settings_reset(&snapshot).await.unwrap();

        let mut keys = Vec::new();
        while let Ok(event) =
            tokio::time::timeout(std::time::Duration::from_millis(300), events.recv()).await
        {
            if let Ok(CoreEvent::SettingsChanged { key }) = event {
                keys.push(key);
            }
        }
        assert!(
            keys.contains(&"localWebSocket".to_string()),
            "keys: {keys:?}"
        );

        // The documented rule: a listener matches the key or any of its parents.
        let listener_key = "localWebSocket.port";
        let matches = keys
            .iter()
            .any(|key| listener_key == key || listener_key.starts_with(&format!("{key}.")));
        assert!(matches);

        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn handle_reports_real_service_status() {
        let dir = settings::temp_profile("runtime-test");
        let _ = std::fs::remove_dir_all(&dir);
        let port = free_port();
        let overlay_port = free_port();
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(port),
            overlay_port: Some(overlay_port),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        })
        .unwrap();
        let status = handle.relay_status().await.unwrap();
        assert!(status.running);
        assert_eq!(status.port, port);
        handle.settings_set("probe", json!(true)).await.unwrap();
        assert_eq!(handle.settings_get("probe").await.unwrap(), json!(true));
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
