//! Core runtime: one current-thread Tokio runtime on one background thread.

use crate::adapter::{AccountRole, Adapter, ApiClientField, ApiSignin, SourceMode};
use crate::credentials::{oauth, OAuthClient};
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{
    CoreCommand, CoreEvent, CoreHandle, OverlayStatus, RelayStatus, SigninClientStatus,
};
use crate::hub::{self, HubConfig, HubHandle};
use crate::kit::Kit;
use crate::logging;
use crate::media;
use crate::os;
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
        widgets: vec![],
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

const RELAY_PORT_KEY: &str = "localWebSocket.port";
const OVERLAY_PORT_KEY: &str = "localMediaLibrary.port";
const LEGACY_KEY: &str = "localWebSocket.legacyEnabled";

fn port_parent(key: &str) -> Option<&'static str> {
    match key {
        RELAY_PORT_KEY | LEGACY_KEY => Some("localWebSocket"),
        OVERLAY_PORT_KEY => Some("localMediaLibrary"),
        _ => None,
    }
}

/// Validate explicit and inherited port changes, including parent writes.
/// A parent without a port restores the service's inherited default.
fn requested_port(
    settings: &SettingsStore,
    key: &str,
    value: &serde_json::Value,
) -> Result<Option<(&'static str, u16)>, CoreError> {
    let invalid = |key: &str| {
        CoreError::with_data(
            CoreErrorCode::InvalidSetting,
            serde_json::json!({ "key": key }),
        )
    };
    if let Some(parent) = port_parent(key) {
        let mut saved = settings.snapshot();
        if saved.get(parent).is_some_and(|entry| !entry.is_object()) {
            return Err(invalid(parent));
        }
        if key == LEGACY_KEY {
            let before = relay::resolve_port(&saved, None);
            saved[parent]["legacyEnabled"] = value.clone();
            let after = relay::resolve_port(&saved, None);
            return Ok((before != after).then_some((RELAY_PORT_KEY, after)));
        }
    } else if matches!(key, "localWebSocket" | "localMediaLibrary") && !value.is_object() {
        return Err(invalid(key));
    }
    let (port_key, explicit, fallback) = match key {
        RELAY_PORT_KEY => (RELAY_PORT_KEY, Some(value), relay::DEFAULT_PORT),
        OVERLAY_PORT_KEY => (OVERLAY_PORT_KEY, Some(value), overlay::DEFAULT_PORT),
        "localWebSocket" => (
            RELAY_PORT_KEY,
            value.get("port"),
            relay::resolve_port(&serde_json::json!({ "localWebSocket": value }), None),
        ),
        "localMediaLibrary" => (OVERLAY_PORT_KEY, value.get("port"), overlay::DEFAULT_PORT),
        _ => return Ok(None),
    };
    let port = match explicit {
        Some(value) => value
            .as_u64()
            .and_then(|port| u16::try_from(port).ok())
            .filter(|port| *port >= 1024)
            .ok_or_else(|| invalid(port_key))?,
        None => fallback,
    };
    Ok(Some((port_key, port)))
}

async fn port_restart_notice(
    settings: &SettingsStore,
    events: &broadcast::Sender<CoreEvent>,
    relay: Option<&RelayHandle>,
    overlay: Option<&OverlayHandle>,
    key: &str,
    value: &serde_json::Value,
) -> Result<Option<CoreEvent>, CoreError> {
    let Some((port_key, port)) = requested_port(settings, key, value)? else {
        return Ok(None);
    };
    let (active, other_saved, host) = if port_key == RELAY_PORT_KEY {
        let active = match relay {
            Some(server) => Some(server.status().await.port),
            None => None,
        };
        (
            active,
            overlay::port_from_settings(settings),
            relay::DEFAULT_HOST,
        )
    } else {
        let active = match overlay {
            Some(server) => Some(server.status().await.port),
            None => None,
        };
        (
            active,
            relay::resolve_port(&settings.snapshot(), None),
            overlay::DEFAULT_HOST,
        )
    };
    if active == Some(port) {
        return Ok(None);
    }

    // Detect a conflict now and keep the saved value. The next launch still
    // checks the bind result because port availability can change in between.
    let available = if port == other_saved {
        Err(CoreError::new(CoreErrorCode::PortInUse))
    } else {
        std::net::TcpListener::bind((host, port))
            .map(drop)
            .map_err(CoreError::from)
    };
    if let Err(mut error) = available {
        let event = if port_key == RELAY_PORT_KEY {
            CoreEvent::RelayError {
                code: error.code,
                port,
            }
        } else {
            CoreEvent::OverlayError {
                code: error.code,
                port,
            }
        };
        let _ = events.send(event);
        error.data["port"] = serde_json::json!(port);
        return Err(error);
    }
    Ok(Some(CoreEvent::ServiceRestartRequired {
        key: port_key.into(),
        port,
    }))
}

/// Start the core with no platform adapters.
pub fn start(config: CoreConfig) -> Result<CoreHandle, CoreError> {
    start_with_adapters(config, Vec::new())
}

/// Start the core with the kit of its profile and the given adapters.
pub fn start_with_adapters(
    config: CoreConfig,
    adapters: Vec<Arc<dyn Adapter>>,
) -> Result<CoreHandle, CoreError> {
    let profile = config.profile.clone().unwrap_or_else(settings::profile_dir);
    start_with_kit(config, Kit::open(&profile), adapters)
}

/// Methods a test host adds to the test-control port.
#[cfg(feature = "test-control")]
type ControlHook = Option<Arc<dyn crate::test_control::ControlExtension>>;
#[cfg(not(feature = "test-control"))]
type ControlHook = Option<std::convert::Infallible>;

/// Start the core with a test-control extension: a test host that links
/// adapters answers methods of its own on the port.
#[cfg(feature = "test-control")]
pub fn start_with_control(
    config: CoreConfig,
    kit: Kit,
    adapters: Vec<Arc<dyn Adapter>>,
    extension: Arc<dyn crate::test_control::ControlExtension>,
) -> Result<CoreHandle, CoreError> {
    start_inner(config, kit, adapters, Some(extension))
}

/// Start the core and return its one public handle. The app builds the kit,
/// gives a clone to each adapter, and passes the same kit here. Each adapter
/// registers before the hub starts; the registry does not change while the
/// core runs.
pub fn start_with_kit(
    config: CoreConfig,
    kit: Kit,
    adapters: Vec<Arc<dyn Adapter>>,
) -> Result<CoreHandle, CoreError> {
    start_inner(config, kit, adapters, ControlHook::default())
}

fn start_inner(
    config: CoreConfig,
    kit: Kit,
    adapters: Vec<Arc<dyn Adapter>>,
    hook: ControlHook,
) -> Result<CoreHandle, CoreError> {
    let profile = config.profile.clone().unwrap_or_else(settings::profile_dir);
    let settings = Arc::new(SettingsStore::open(&profile)?);
    kit.settings.attach(Arc::clone(&settings));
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
                        log::error!("code=runtime_start reason={:?}", error.kind());
                        let _ = events.send(CoreEvent::Shutdown);
                        return;
                    }
                };
                runtime.block_on(run(
                    config, kit, adapters, settings, handle, events, commands, hook,
                ));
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

/// A command whose part is not built yet. The code names the part, so the
/// interface shows the right text and the test reads the reason.
fn not_implemented(part: &str) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::NotImplemented,
        serde_json::json!({ "part": part }),
    )
}

fn no_hub() -> CoreError {
    CoreError::new(CoreErrorCode::NotRunning)
}

fn signin_adapter(registry: &Registry, adapter_id: &str) -> Result<Arc<dyn Adapter>, CoreError> {
    registry.get(adapter_id).ok_or_else(|| {
        CoreError::with_data(
            CoreErrorCode::AdapterMissing,
            serde_json::json!({ "adapter": adapter_id }),
        )
    })
}

fn signin_not_declared(adapter_id: &str, mode: SourceMode, role: AccountRole) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::SigninNotDeclared,
        serde_json::json!({ "adapter": adapter_id, "mode": mode, "role": role }),
    )
}

fn client_api(registry: &Registry, adapter_id: &str) -> Result<(ApiSignin, bool), CoreError> {
    let adapter = signin_adapter(registry, adapter_id)?;
    let api = adapter
        .signin()
        .api
        .ok_or_else(|| signin_not_declared(adapter_id, SourceMode::Api, AccountRole::Main))?;
    let needs_secret = adapter
        .api_client_fields()
        .contains(&ApiClientField::ClientSecret);
    Ok((api, needs_secret))
}

fn set_signin_client(
    kit: &Kit,
    registry: &Registry,
    adapter_id: &str,
    client_id: &str,
    client_secret: Option<String>,
) -> Result<(), CoreError> {
    let (_, needs_secret) = client_api(registry, adapter_id)?;
    let client_id = client_id.trim();
    if client_id.is_empty() {
        return Err(CoreError::new(CoreErrorCode::ClientIdMissing));
    }
    let client_secret = match client_secret.filter(|secret| !secret.trim().is_empty()) {
        Some(secret) => Some(secret),
        None => kit
            .credentials
            .custom_client(adapter_id)?
            .and_then(|client| client.client_secret),
    };
    let client = OAuthClient {
        client_id: client_id.to_string(),
        client_secret,
        token_service: None,
    };
    if needs_secret && client.secret().is_none() {
        return Err(CoreError::new(CoreErrorCode::ClientSecretMissing));
    }
    kit.credentials.set_oauth_client(adapter_id, &client)
}

fn signin_client_status(
    kit: &Kit,
    registry: &Registry,
    adapter_id: &str,
) -> Result<SigninClientStatus, CoreError> {
    let (api, _) = client_api(registry, adapter_id)?;
    let client = kit
        .credentials
        .custom_client(adapter_id)?
        .unwrap_or_default();
    Ok(SigninClientStatus {
        client_id_set: !client.client_id.trim().is_empty(),
        client_secret_set: client.secret().is_some(),
        redirect_address: api.loopback.redirect_address(api.loopback.port),
    })
}

async fn sign_in(
    kit: Kit,
    registry: Arc<Registry>,
    events: broadcast::Sender<CoreEvent>,
    adapter_id: String,
    mode: SourceMode,
    role: AccountRole,
) -> Result<Option<CoreErrorCode>, CoreError> {
    let data = signin_adapter(&registry, &adapter_id)?.signin();
    let not_declared = || signin_not_declared(&adapter_id, mode, role);
    match mode {
        SourceMode::Api => {
            let signin = data.api_for(role).ok_or_else(not_declared)?;
            let client = kit
                .credentials
                .oauth_client(&adapter_id)?
                .ok_or_else(|| CoreError::new(CoreErrorCode::ClientIdMissing))?;
            log::info!("code=signin adapter={adapter_id} mode=api step=loopback");
            let pending = oauth::begin(signin, client, kit.signin_texts()).await?;
            if role.opens_browser() {
                oauth::open_in_browser(&pending.authorize_url)?;
            } else {
                let _ = events.send(CoreEvent::SigninLink {
                    adapter_id: adapter_id.clone(),
                    mode,
                    role,
                    address: pending.authorize_url.clone(),
                });
            }
            let token = pending.finish().await?;
            log::info!("code=signin adapter={adapter_id} mode=api step=store");
            kit.credentials.set_api_token(&adapter_id, role, &token)?;
            // A provider that names the granted access may grant less than
            // the adapter asks for.
            Ok(
                partial_access(signin.scopes, &token.scopes)
                    .then_some(CoreErrorCode::SigninPartial),
            )
        }
        SourceMode::Website => {
            if role != AccountRole::Main {
                return Err(not_declared());
            }
            let signin = data.website.ok_or_else(not_declared)?;
            let flow = kit
                .website_signin
                .clone()
                .ok_or_else(|| not_implemented("website_signin"))?;
            log::info!("code=signin adapter={adapter_id} mode=website step=browser");
            let session = flow.sign_in(&adapter_id, signin).await?;
            log::info!("code=signin adapter={adapter_id} mode=website step=store");
            kit.credentials.set_website_session(&adapter_id, &session)?;
            Ok(None)
        }
    }
}

/// True when the provider named the granted access and it lacks one of the
/// declared scopes. A provider that names nothing is taken at its word.
fn partial_access(declared: &[&str], granted: &[String]) -> bool {
    !granted.is_empty()
        && !declared
            .iter()
            .all(|scope| granted.iter().any(|granted| granted == scope))
}

#[allow(clippy::too_many_arguments)]
async fn run(
    config: CoreConfig,
    kit: Kit,
    adapters: Vec<Arc<dyn Adapter>>,
    settings: Arc<SettingsStore>,
    handle: CoreHandle,
    events: broadcast::Sender<CoreEvent>,
    mut commands: tokio::sync::mpsc::UnboundedReceiver<CoreCommand>,
    hook: ControlHook,
) {
    let profile = config
        .profile
        .clone()
        .unwrap_or_else(crate::settings::profile_dir);
    let initial = settings.snapshot();
    let relay_config = RelayConfig {
        host: relay::DEFAULT_HOST,
        port: relay::resolve_port(&initial, config.relay_port),
    };
    let mut relay_error: Option<CoreError> = None;
    let mut relay: Option<RelayHandle> = match relay::start(&relay_config, events.clone()).await {
        Ok(server) => {
            let _ = events.send(CoreEvent::RelayStatus {
                status: server.status().await,
            });
            Some(server)
        }
        Err(error) => {
            relay_error = Some(error.clone());
            log::error!(
                "code={} port={} service=relay",
                error.code.as_str(),
                relay_config.port
            );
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
                log::error!(
                    "code={} port={} service=overlay",
                    error.code.as_str(),
                    overlay_config.port
                );
                None
            }
        };

    let mut registry = Registry::new();
    for adapter in adapters {
        registry.register(adapter);
    }
    // Test control and its fixture adapter run only when a test-control port
    // is given, so a caller that brings its own adapters keeps the registry.
    #[cfg(feature = "test-control")]
    let test_control = config.test_control_port.map(|port| {
        let probe = crate::testkit::StreamProbe::default();
        // Only the synthetic API adapter can edit its loopback stream title.
        probe
            .authorized
            .store(true, std::sync::atomic::Ordering::Relaxed);
        probe
            .allow_write
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let adapter = Arc::new(crate::testkit::TestAdapter::with_stream(probe));
        registry.register(adapter.clone());
        (port, adapter)
    });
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
                sources: crate::runner::SourceStore::open(&profile),
                stream_demand: handle.stream_demand.clone(),
            })
            .await,
        ),
        None => None,
    };

    #[cfg(feature = "test-control")]
    let mut control = match (&hub, test_control) {
        (Some(hub), Some((port, test_adapter))) => match crate::test_control::start(
            port,
            handle.clone(),
            &settings,
            hub.clone(),
            test_adapter,
            stream_id,
            hook,
        )
        .await
        {
            Ok(control) => Some(control),
            Err(error) => {
                log::error!("code={}", error.code.as_str());
                None
            }
        },
        _ => None,
    };
    #[cfg(not(feature = "test-control"))]
    let control: Option<()> = None;
    #[cfg(not(feature = "test-control"))]
    let _ = hook;

    #[cfg(feature = "diagnostics")]
    let recorder = crate::diagnostics::start(
        &profile,
        &events,
        hub.as_ref(),
        relay_error.as_ref().map(|error| error.code),
    );

    let mut signins: std::collections::HashMap<
        (String, SourceMode, AccountRole),
        tokio::sync::oneshot::Sender<()>,
    > = std::collections::HashMap::new();

    // Ctrl+C is a development-binary convenience. It sends a normal command.
    let ctrl_handle = handle.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = ctrl_handle.shutdown().await;
    });

    let mut obs = crate::obs::Service::open(&profile, events.clone());
    loop {
        let command = tokio::select! {
            command = commands.recv() => match command {
                Some(command) => command,
                None => break,
            },
            signal = obs.next() => {
                obs.update(signal, hub.as_ref()).await;
                continue;
            }
        };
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
            CoreCommand::ObsStatus { reply } => {
                let _ = reply.send(Ok(obs.status.clone()));
            }
            CoreCommand::ObsConfigure { settings, reply } => {
                let _ = reply.send(obs.configure(settings).await);
            }
            CoreCommand::ObsDismissNotice { reply } => {
                obs.dismiss();
                let _ = reply.send(Ok(()));
            }
            CoreCommand::SessionStart { reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.start_session(None).await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::SessionState { reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.session_state().await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::SessionStop { reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.stop_session().await),
                    None => reply.send(Err(no_hub())),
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
                    Some(hub) => reply.send(hub.stop_source(id).await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::Sources { reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.sources().await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::SourceState { id, reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.source_state(id).await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::StreamSnapshot { reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.stream_snapshot().await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::StreamEdit { id, edit, reply } => {
                if let Some(hub) = hub.clone() {
                    tokio::spawn(async move {
                        let _ = reply.send(hub.stream_edit(id, edit).await);
                    });
                } else {
                    let _ = reply.send(Err(no_hub()));
                }
            }
            CoreCommand::Send {
                source_id,
                text,
                flags,
                reply,
            } => {
                // A split text takes a pause between parts: the answer waits
                // off the command loop.
                match &hub {
                    Some(hub) => {
                        let hub = hub.clone();
                        tokio::spawn(async move {
                            let _ = reply.send(hub.post(source_id, &text, flags).await);
                        });
                    }
                    None => {
                        let _ = reply.send(Err(no_hub()));
                    }
                }
            }
            CoreCommand::SourceRestart { id, reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.restart_source(id).await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::AdaptersList { reply } => {
                let _ = reply.send(Ok(registry.catalog()));
            }
            CoreCommand::SourceAdd {
                label,
                adapter_id,
                mode,
                input,
                enabled,
                send,
                reply,
            } => {
                let _ = match &hub {
                    Some(hub) => reply.send(
                        hub.add_source(&adapter_id, mode, input, enabled, send, label)
                            .await,
                    ),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::SourceEdit {
                label,
                id,
                mode,
                input,
                enabled,
                send,
                reply,
            } => {
                let _ = match &hub {
                    Some(hub) => {
                        reply.send(hub.edit_source(id, mode, input, enabled, send, label).await)
                    }
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::SourceRemove { id, reply } => {
                let _ = match &hub {
                    Some(hub) => reply.send(hub.remove_source(id).await),
                    None => reply.send(Err(no_hub())),
                };
            }
            CoreCommand::SigninStart {
                adapter_id,
                mode,
                role,
                reply,
            } => {
                // A sign-in waits for the user, so it runs beside the command
                // loop. A sign-in of the same mode and role while one waits
                // answers `signin_pending`; `signin_cancel` ends the waiting one.
                let key = (adapter_id.clone(), mode, role);
                let adapter = registry.get(&adapter_id);
                let name = adapter.as_ref().map_or("unknown", |a| a.id()).to_owned();
                if signins
                    .get(&key)
                    .is_some_and(|waiting| !waiting.is_closed())
                {
                    log::warn!(
                        "code=signin_pending adapter={name} mode={} role={}",
                        mode.as_str(),
                        role.as_str()
                    );
                    let _ = reply.send(Err(CoreError::new(CoreErrorCode::SigninPending)));
                    continue;
                }
                let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
                signins.insert(key, cancel);
                let started = std::time::Instant::now();
                log::info!(
                    "code=signin_start adapter={name} mode={} role={}",
                    mode.as_str(),
                    role.as_str()
                );
                let work = sign_in(
                    kit.clone(),
                    Arc::clone(&registry),
                    events.clone(),
                    adapter_id.clone(),
                    mode,
                    role,
                );
                let events = events.clone();
                let signed_hub = hub.clone();
                let credentials = kit.credentials.clone();
                tokio::spawn(async move {
                    let result = tokio::select! {
                        result = work => result,
                        _ = cancelled => Err(CoreError::new(CoreErrorCode::SigninCancelled)),
                    };
                    // Every end is an event: how it ended, and whether a
                    // credential is stored now.
                    let (signed_in, code) = match &result {
                        Ok(code) => {
                            log::info!("code=signin_done adapter={name} mode={} role={} result={} elapsed_ms={}",
                                mode.as_str(), role.as_str(), code.map_or("ok", |c| c.as_str()), started.elapsed().as_millis());
                            // Running sources take the new credential.
                            if let Some(hub) = &signed_hub {
                                let _ = hub.restart_signed_in(&adapter_id, mode).await;
                            }
                            (true, *code)
                        }
                        Err(error) => {
                            log::warn!(
                                "code=signin_failed adapter={name} mode={} role={} reason={} status={} elapsed_ms={}",
                                mode.as_str(),
                                role.as_str(),
                                error.code.as_str(),
                                crate::logging::http_status(error),
                                started.elapsed().as_millis()
                            );
                            let stored = match mode {
                                SourceMode::Api => credentials
                                    .api_token(&adapter_id, role)
                                    .is_ok_and(|token| token.is_some()),
                                SourceMode::Website => credentials
                                    .website_session(&adapter_id)
                                    .is_ok_and(|session| session.is_some()),
                            };
                            (stored, Some(error.code))
                        }
                    };
                    let _ = events.send(CoreEvent::SigninChanged {
                        adapter_id,
                        mode,
                        role,
                        signed_in,
                        code,
                    });
                    let _ = reply.send(result.map(|_| ()));
                });
            }
            CoreCommand::SigninCancel {
                adapter_id,
                mode,
                role,
                reply,
            } => {
                if let Some(cancel) = signins.remove(&(adapter_id, mode, role)) {
                    let _ = cancel.send(());
                }
                let _ = reply.send(Ok(()));
            }
            CoreCommand::SigninClientRemove { adapter_id, reply } => {
                let result = client_api(&registry, &adapter_id)
                    .and_then(|_| kit.credentials.remove_oauth_client(&adapter_id));
                let _ = reply.send(result);
            }
            CoreCommand::SigninClientSet {
                adapter_id,
                client_id,
                client_secret,
                reply,
            } => {
                let result =
                    set_signin_client(&kit, &registry, &adapter_id, &client_id, client_secret);
                if let Err(error) = &result {
                    log::warn!(
                        "code=signin_client_failed adapter={} reason={}",
                        registry
                            .get(&adapter_id)
                            .as_ref()
                            .map_or("unknown", |a| a.id()),
                        error.code.as_str()
                    );
                }
                let _ = reply.send(result);
            }
            CoreCommand::SigninClientStatus { adapter_id, reply } => {
                let _ = reply.send(signin_client_status(&kit, &registry, &adapter_id));
            }
            CoreCommand::Signout {
                adapter_id,
                mode,
                role,
                reply,
            } => {
                let website = kit
                    .website_signin
                    .as_deref()
                    .zip(registry.signin(&adapter_id).website);
                let result = kit
                    .credentials
                    .sign_out(&adapter_id, mode, role, website)
                    .await;
                if let Ok(true) = result {
                    // Running sources drop the removed credential.
                    if let Some(hub) = &hub {
                        let _ = hub.restart_signed_in(&adapter_id, mode).await;
                    }
                    let _ = events.send(CoreEvent::SigninChanged {
                        adapter_id,
                        mode,
                        role,
                        signed_in: false,
                        code: None,
                    });
                }
                let _ = reply.send(result.map(|_| ()));
            }
            CoreCommand::Accounts { reply } => {
                let _ = reply.send(kit.credentials.accounts());
            }
            CoreCommand::LogTail { limit, reply } => {
                let _ = reply.send(Ok(logging::tail(&profile, limit)));
            }
            CoreCommand::MediaAdd { path, reply } => {
                let _ = reply.send(media::add(&settings, &path).await);
            }
            CoreCommand::MediaList { reply } => {
                let _ = reply.send(media::list(&settings).await);
            }
            CoreCommand::MediaRelink { id, path, reply } => {
                let _ = reply.send(media::relink(&settings, id, &path).await);
            }
            CoreCommand::MediaRemove { id, reply } => {
                let _ = reply.send(media::remove(&settings, &id));
            }
            CoreCommand::SettingsGet { key, reply } => {
                let _ = reply.send(Ok(settings.get(&key)));
            }
            CoreCommand::SettingsSet { key, value, reply } => {
                let result = port_restart_notice(
                    &settings,
                    &events,
                    relay.as_ref(),
                    overlay.as_ref(),
                    &key,
                    &value,
                )
                .await
                .and_then(|notice| {
                    settings.set(&key, value)?;
                    if let (Some(server), Some(frame)) =
                        (&relay, overlay::widget_settings_changed(&key))
                    {
                        let _ = server.publish(frame.to_string());
                    }
                    let key = port_parent(&key).map(String::from).unwrap_or(key);
                    let _ = events.send(CoreEvent::SettingsChanged { key });
                    if let Some(notice) = notice {
                        let _ = events.send(notice);
                    }
                    Ok(())
                });
                let _ = reply.send(result);
            }
            CoreCommand::LaunchAtLoginGet { reply } => {
                let _ = reply.send(os::launch_at_login_get());
            }
            CoreCommand::LaunchAtLoginSet { enabled, reply } => {
                let _ = reply.send(os::launch_at_login_set(enabled));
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
                obs.stop_listening().await;
                #[cfg(feature = "diagnostics")]
                if let Some((stop, task)) = recorder {
                    let _ = stop.send(());
                    let _ = task.await;
                }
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
mod obs_tests;

#[cfg(test)]
mod session_tests;

#[cfg(test)]
mod setup_tests;

#[cfg(test)]
mod stream_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{Engine, SourceInput, SourceMode, SourceState};
    use crate::testkit::TestAdapter;
    use serde_json::json;

    /// The test adapter proves every `CoreHandle` place of this slice: a source
    /// starts on the preferred engine, the list and the state report it, a send
    /// reaches the adapter, a stop clears it, and the parts that are not built
    /// yet answer with the part name instead of pretending to work.
    #[tokio::test]
    async fn test_adapter_proves_the_core_handle_places() {
        let dir = settings::temp_profile("runtime-places");
        let _ = std::fs::remove_dir_all(&dir);
        let adapter = Arc::new(TestAdapter::default());
        let handle = start_with_adapters(
            CoreConfig {
                profile: Some(dir.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(dir.clone()),
                test_control_port: None,
            },
            vec![adapter.clone()],
        )
        .unwrap();

        let mut events = handle.subscribe();
        let id = handle
            .source_start(
                "test",
                SourceMode::Website,
                SourceInput::Username("chan".into()),
            )
            .await
            .unwrap();
        wait_for_state(&mut events, id, &SourceState::Connected).await;

        let sources = handle.sources().await.unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].id, id);
        assert_eq!(sources[0].adapter_id, "test");
        assert_eq!(sources[0].mode, SourceMode::Website);
        assert_eq!(sources[0].engine, Some(Engine::SiteProtocol));
        assert_eq!(sources[0].input, SourceInput::Username("chan".into()));
        assert_eq!(
            handle.source_state(id).await.unwrap(),
            SourceState::Connected
        );

        handle.send_text(id, "hello", false).await.unwrap();
        let sends = adapter.take_sends().await;
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0]["data"]["tid"], json!(id.0));
        assert_eq!(sends[0]["data"]["response"], json!("hello"));

        // Without a Website sign-in flow in the kit the place names its part.
        let error = handle
            .signin_start("test", SourceMode::Website, AccountRole::Main)
            .await
            .unwrap_err();
        assert_eq!(error.data["part"], json!("website_signin"));
        assert!(handle.accounts().await.unwrap().is_empty());

        handle.source_stop(id).await.unwrap();
        assert!(handle.sources().await.unwrap().is_empty());
        assert_eq!(
            handle.source_state(id).await.unwrap_err().code,
            CoreErrorCode::SourceMissing
        );
        assert!(handle.log_tail(10).await.unwrap().is_empty());

        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Wait until a `source_state` event reports `state` for `id`.
    pub(super) async fn wait_for_state(
        events: &mut broadcast::Receiver<CoreEvent>,
        id: crate::adapter::SourceId,
        state: &SourceState,
    ) -> crate::SourceInfo {
        let deadline = std::time::Duration::from_secs(2);
        tokio::time::timeout(deadline, async {
            loop {
                if let Ok(CoreEvent::SourceState { info }) = events.recv().await {
                    if info.id == id && &info.state == state {
                        return info;
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {state:?} for source {}", id.0))
    }

    /// Test message from the editor reaches the overlay channel through the hub.
    #[tokio::test]
    async fn a_test_message_goes_to_the_overlay_channel() {
        let dir = settings::temp_profile("runtime-test-message");
        let _ = std::fs::remove_dir_all(&dir);
        let handle = start_with_adapters(
            CoreConfig {
                profile: Some(dir.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(dir.clone()),
                test_control_port: None,
            },
            vec![],
        )
        .unwrap();
        let mut events = handle.subscribe();
        handle
            .test_message(
                json!({ "chatname": "Viewer", "chatmessage": "sample", "textonly": true }),
            )
            .await
            .unwrap();
        let payload = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(CoreEvent::Message { payload, .. }) = events.recv().await {
                    return payload;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(payload["chatmessage"], json!("sample"));
        assert_eq!(payload["out"], json!(4));
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sign-out restarts the running sources of that adapter and mode, so
    /// none keeps the removed credential; other modes keep running.
    #[tokio::test]
    async fn a_signout_restarts_the_sources_of_its_adapter_and_mode() {
        let dir = settings::temp_profile("runtime-signout-restart");
        let _ = std::fs::remove_dir_all(&dir);
        let token = crate::credentials::ApiToken {
            access_token: "token-a".into(),
            ..Default::default()
        };
        crate::credentials::Credentials::open(&dir)
            .set_api_token("test", AccountRole::Main, &token)
            .unwrap();
        let config = CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        };
        let adapter = Arc::new(TestAdapter::default());
        let handle = start_with_adapters(config, vec![adapter.clone()]).unwrap();
        let mut events = handle.subscribe();
        let api = handle
            .source_start("test", SourceMode::Api, SourceInput::Username("a".into()))
            .await
            .unwrap();
        wait_for_state(&mut events, api, &SourceState::Connected).await;
        let website = handle
            .source_start(
                "test",
                SourceMode::Website,
                SourceInput::Username("b".into()),
            )
            .await
            .unwrap();
        wait_for_state(&mut events, website, &SourceState::Connected).await;
        // Starts so far: the API source and the Website source.
        assert!(adapter.capture_from_start(2, json!({})).is_err());

        handle
            .signout("test", SourceMode::Api, AccountRole::Main)
            .await
            .unwrap();
        wait_for_state(&mut events, api, &SourceState::Connected).await;
        // One new start, for the API source only.
        assert!(adapter.capture_from_start(2, json!({})).is_ok());
        assert!(adapter.capture_from_start(3, json!({})).is_err());
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Saved sources survive a core restart, start on the preferred engine,
    /// stop back to `stopped`, and leave the list when removed.
    #[tokio::test]
    async fn saved_sources_are_kept_in_the_profile() {
        let dir = settings::temp_profile("runtime-saved-sources");
        let _ = std::fs::remove_dir_all(&dir);
        let config = CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        };
        let adapter = Arc::new(TestAdapter::default());
        let handle = start_with_adapters(config.clone(), vec![adapter.clone()]).unwrap();
        let id = handle
            .source_add("test", SourceMode::Api, "chan", true, true)
            .await
            .unwrap();
        assert_eq!(handle.source_state(id).await.unwrap(), SourceState::Stopped);
        let error = handle
            .source_add("missing", SourceMode::Api, "x", true, true)
            .await
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::AdapterMissing);
        handle.shutdown().await.unwrap();

        let handle = start_with_adapters(config, vec![adapter.clone()]).unwrap();
        let mut events = handle.subscribe();
        let sources = handle.sources().await.unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].id, id);
        assert_eq!(sources[0].state, SourceState::Stopped);

        handle.source_restart(id).await.unwrap();
        wait_for_state(&mut events, id, &SourceState::Connected).await;
        assert_eq!(handle.sources().await.unwrap()[0].engine, Some(Engine::Api));

        // An edit of a running source restarts it on the new mode.
        handle
            .source_edit(id, SourceMode::Website, "other", true, true)
            .await
            .unwrap();
        wait_for_state(&mut events, id, &SourceState::Connected).await;
        let info = handle.sources().await.unwrap().remove(0);
        assert_eq!(info.mode, SourceMode::Website);
        assert_eq!(info.engine, Some(Engine::SiteProtocol));
        assert_eq!(info.input, SourceInput::Username("other".into()));

        handle.source_stop(id).await.unwrap();
        assert_eq!(handle.source_state(id).await.unwrap(), SourceState::Stopped);
        handle.source_remove(id).await.unwrap();
        assert!(handle.sources().await.unwrap().is_empty());
        assert_eq!(
            handle.source_remove(id).await.unwrap_err().code,
            CoreErrorCode::SourceMissing
        );
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Website sign-in through the kit's flow stores the session, lists the
    /// account, and signs out; a waiting sign-in can be cancelled.
    #[tokio::test]
    async fn signin_places_store_list_and_drop_credentials() {
        use crate::testkit::TestSigninFlow;
        let dir = settings::temp_profile("runtime-signin");
        let _ = std::fs::remove_dir_all(&dir);
        let config = CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        };
        let mut kit = Kit::open(&dir);
        kit.website_signin = Some(Arc::new(TestSigninFlow::default()));
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(TestAdapter::default())];
        let handle = start_with_kit(config.clone(), kit.clone(), adapters.clone()).unwrap();
        let mut events = handle.subscribe();

        handle
            .signin_start("test", SourceMode::Website, AccountRole::Main)
            .await
            .unwrap();
        let changed = loop {
            if let Ok(CoreEvent::SigninChanged { signed_in, .. }) = events.recv().await {
                break signed_in;
            }
        };
        assert!(changed);
        let accounts = handle.accounts().await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].mode, SourceMode::Website);
        assert_eq!(accounts[0].name, "viewer_one");
        let session = kit.credentials.website_session("test").unwrap().unwrap();
        assert_eq!(session.cookies[0].domain, "test.invalid");

        assert_eq!(
            handle
                .signin_start("missing", SourceMode::Api, AccountRole::Main)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::AdapterMissing
        );
        // API sign-in reads the user's client from the vault; without one it
        // answers a code the window can show, before any browser opens.
        assert_eq!(
            handle
                .signin_start("test", SourceMode::Api, AccountRole::Main)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::ClientIdMissing
        );

        // Settings stores the client through the handle; a blank id is refused
        // and a blank secret is stored as none.
        assert_eq!(
            handle
                .signin_client_set("test", "  ", None)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::ClientIdMissing
        );
        assert_eq!(
            handle
                .signin_client_set("missing", "client-one", None)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::AdapterMissing
        );
        assert!(kit.credentials.oauth_client("test").unwrap().is_none());
        handle
            .signin_client_set("test", " client-one ", Some(" "))
            .await
            .unwrap();
        let client = kit.credentials.oauth_client("test").unwrap().unwrap();
        assert_eq!(client.client_id, "client-one");
        assert_eq!(client.client_secret, None);
        handle
            .signin_client_set("test", "client-one", Some("test-secret"))
            .await
            .unwrap();
        let client = kit.credentials.oauth_client("test").unwrap().unwrap();
        assert_eq!(client.secret(), Some("test-secret"));
        handle
            .signin_client_set("test", "client-two", None)
            .await
            .unwrap();
        let client = kit.credentials.oauth_client("test").unwrap().unwrap();
        assert_eq!(client.client_id, "client-two");
        assert!(client.secret() == Some("test-secret"));
        handle.signin_client_remove("test").await.unwrap();
        assert_eq!(handle.accounts().await.unwrap(), accounts);

        handle
            .signout("test", SourceMode::Website, AccountRole::Main)
            .await
            .unwrap();
        assert!(handle.accounts().await.unwrap().is_empty());
        handle.shutdown().await.unwrap();

        // A sign-in that waits for the user ends with `signin_cancelled`.
        kit.website_signin = Some(Arc::new(TestSigninFlow { wait_forever: true }));
        let handle = start_with_kit(config, kit, adapters).unwrap();
        let waiting = {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .signin_start("test", SourceMode::Website, AccountRole::Main)
                    .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        // A second sign-in while the first one waits answers at once and
        // leaves the first one waiting.
        let second = handle
            .signin_start("test", SourceMode::Website, AccountRole::Main)
            .await
            .unwrap_err();
        assert_eq!(second.code, CoreErrorCode::SigninPending);
        assert!(!waiting.is_finished());
        handle
            .signin_cancel("test", SourceMode::Website, AccountRole::Main)
            .await
            .unwrap();
        assert_eq!(
            waiting.await.unwrap().unwrap_err().code,
            CoreErrorCode::SigninCancelled
        );
        // Once the first one ended, a new sign-in starts.
        let again = {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .signin_start("test", SourceMode::Website, AccountRole::Main)
                    .await
            })
        };
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!again.is_finished());
        handle
            .signin_cancel("test", SourceMode::Website, AccountRole::Main)
            .await
            .unwrap();
        assert_eq!(
            again.await.unwrap().unwrap_err().code,
            CoreErrorCode::SigninCancelled
        );
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A platform delete reaches the dock channel as `{ delete }` while the
    /// hub is on; a delete that names nothing, or one while the hub is off,
    /// is dropped (`app/background.js:6819-6826`).
    #[tokio::test]
    async fn a_platform_delete_reaches_the_dock_channel() {
        let dir = settings::temp_profile("runtime-delete");
        let _ = std::fs::remove_dir_all(&dir);
        let adapter = Arc::new(TestAdapter::default());
        let handle = start_with_adapters(
            CoreConfig {
                profile: Some(dir.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(dir.clone()),
                test_control_port: None,
            },
            vec![adapter.clone()],
        )
        .unwrap();
        let mut events = handle.subscribe();
        let id = handle
            .source_start(
                "test",
                SourceMode::Api,
                SourceInput::Username("chan".into()),
            )
            .await
            .unwrap();
        wait_for_state(&mut events, id, &SourceState::Connected).await;

        let deletes = |events: &mut broadcast::Receiver<CoreEvent>| {
            let mut found = Vec::new();
            while let Ok(event) = events.try_recv() {
                if let CoreEvent::Message { payload, .. } = event {
                    if payload.get("delete").is_some() {
                        found.push(payload);
                    }
                }
            }
            found
        };
        adapter
            .delete(json!({ "type": "test", "chatname": "viewer_one" }))
            .unwrap();
        adapter.delete(json!({})).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            deletes(&mut events),
            vec![json!({ "delete": { "type": "test", "chatname": "viewer_one" }, "out": 4 })]
        );

        handle.settings_set("state", json!(false)).await.unwrap();
        adapter.delete(json!({ "type": "test" })).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(deletes(&mut events).is_empty());
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_access_is_a_declared_scope_the_provider_did_not_grant() {
        let granted = |scopes: &[&str]| scopes.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(partial_access(&["read", "write"], &granted(&["read"])));
        assert!(!partial_access(
            &["read", "write"],
            &granted(&["write", "read", "extra"])
        ));
        // A provider that names no access is taken at its word.
        assert!(!partial_access(&["read", "write"], &[]));
    }

    /// A `bot` sign-in opens no browser: it publishes its authorize address
    /// in `signin_link` and waits on the loopback like a `main` sign-in. A
    /// role the mode does not have is refused; sign-out of `bot` keeps `main`.
    #[tokio::test]
    async fn a_bot_signin_gives_its_link_and_waits() {
        let dir = settings::temp_profile("runtime-bot-link");
        let _ = std::fs::remove_dir_all(&dir);
        let config = CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        };
        let kit = Kit::open(&dir);
        let adapters: Vec<Arc<dyn Adapter>> = vec![Arc::new(TestAdapter::default())];
        let handle = start_with_kit(config, kit.clone(), adapters).unwrap();
        let mut events = handle.subscribe();
        handle
            .signin_client_set("test", "client-one", None)
            .await
            .unwrap();

        let waiting = {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .signin_start("test", SourceMode::Api, AccountRole::Bot)
                    .await
            })
        };
        let address = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let Ok(CoreEvent::SigninLink {
                    adapter_id,
                    mode,
                    role,
                    address,
                }) = events.recv().await
                {
                    assert_eq!(
                        (adapter_id.as_str(), mode, role),
                        ("test", SourceMode::Api, AccountRole::Bot)
                    );
                    return address;
                }
            }
        })
        .await
        .expect("a bot sign-in publishes its link");
        let query: std::collections::HashMap<String, String> = url::Url::parse(&address)
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        assert_eq!(query["scope"], "chat:write");
        assert_eq!(query["client_id"], "client-one");
        assert!(!query["state"].is_empty());
        // The listener waits: the redirect address answers on loopback.
        let redirect = url::Url::parse(&query["redirect_uri"]).unwrap();
        assert!(std::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).is_ok());

        handle
            .signin_cancel("test", SourceMode::Api, AccountRole::Bot)
            .await
            .unwrap();
        assert_eq!(
            waiting.await.unwrap().unwrap_err().code,
            CoreErrorCode::SigninCancelled
        );
        // The end is an event too, with its code; no credential is stored.
        let ended = loop {
            if let Ok(CoreEvent::SigninChanged {
                role,
                signed_in,
                code,
                ..
            }) = events.recv().await
            {
                break (role, signed_in, code);
            }
        };
        assert_eq!(
            ended,
            (
                AccountRole::Bot,
                false,
                Some(CoreErrorCode::SigninCancelled)
            )
        );
        assert_eq!(
            handle
                .signin_start("test", SourceMode::Website, AccountRole::Bot)
                .await
                .unwrap_err()
                .code,
            CoreErrorCode::SigninNotDeclared
        );

        let token = |name: &str| crate::credentials::ApiToken {
            access_token: format!("{name}-secret"),
            ..Default::default()
        };
        kit.credentials
            .set_api_token("test", AccountRole::Main, &token("main"))
            .unwrap();
        kit.credentials
            .set_api_token("test", AccountRole::Bot, &token("bot"))
            .unwrap();
        handle
            .signout("test", SourceMode::Api, AccountRole::Bot)
            .await
            .unwrap();
        let changed = loop {
            if let Ok(CoreEvent::SigninChanged {
                role,
                signed_in,
                code: None,
                ..
            }) = events.recv().await
            {
                break (role, signed_in);
            }
        };
        assert_eq!(changed, (AccountRole::Bot, false));
        let accounts = handle.accounts().await.unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].role, AccountRole::Main);
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn service_port_legacy_switch_must_not_collide_with_saved_overlay() {
        let dir = settings::temp_profile("runtime-legacy-port");
        SettingsStore::open(&dir)
            .unwrap()
            .set(OVERLAY_PORT_KEY, json!(relay::LEGACY_PORT))
            .unwrap();
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            overlay_root: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            ..CoreConfig::default()
        })
        .unwrap();
        let key = "localWebSocket.legacyEnabled";
        let error = handle.settings_set(key, json!(true)).await.unwrap_err();
        assert_eq!(error.code, CoreErrorCode::PortInUse);
        assert!(handle.settings_get(key).await.unwrap().is_null());
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn service_port_writes_reject_non_object_parents() {
        let dir = settings::temp_profile("runtime-invalid-parent");
        let store = SettingsStore::open(&dir).unwrap();
        store.set("localWebSocket", json!(null)).unwrap();
        store.set("localMediaLibrary", json!(false)).unwrap();
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            overlay_root: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            ..CoreConfig::default()
        })
        .unwrap();
        handle.relay_status().await.unwrap();
        let mut events = handle.subscribe();
        for (key, value) in [
            (RELAY_PORT_KEY, json!(3104)),
            (OVERLAY_PORT_KEY, json!(3105)),
            ("localWebSocket", json!(false)),
            ("localMediaLibrary", json!(null)),
        ] {
            let error = handle.settings_set(key, value).await.unwrap_err();
            assert_eq!(error.code, CoreErrorCode::InvalidSetting, "{key}");
        }
        assert!(events.try_recv().is_err());
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn service_port_writes_validate_and_take_effect_on_restart() {
        let dir = settings::temp_profile("runtime-service-ports");
        std::fs::create_dir_all(&dir).unwrap();
        let config = CoreConfig {
            profile: Some(dir.clone()),
            overlay_root: Some(dir.clone()),
            ..CoreConfig::default()
        };
        let handle = start(CoreConfig {
            relay_port: Some(0),
            overlay_port: Some(0),
            ..config.clone()
        })
        .unwrap();
        let original_relay = handle.relay_status().await.unwrap().port;
        let original_overlay = handle.overlay_status().await.unwrap().port;
        let mut events = handle.subscribe();
        let fixture: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../../contract/fixtures-core-handle/os/service_ports.json"
        ))
        .unwrap();
        let rejected = fixture
            .iter()
            .filter(|step| step["error"]["code"] == "invalid_setting");
        for step in rejected {
            let args = &step["request"]["args"];
            let error = handle
                .settings_set(args["key"].as_str().unwrap(), args["value"].clone())
                .await
                .unwrap_err();
            assert_eq!(error.code, CoreErrorCode::InvalidSetting, "{step}");
        }

        let occupied = std::net::TcpListener::bind((relay::DEFAULT_HOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        for key in [RELAY_PORT_KEY, OVERLAY_PORT_KEY] {
            let error = handle.settings_set(key, json!(port)).await.unwrap_err();
            assert_eq!(error.code, CoreErrorCode::PortInUse);
            assert!(handle.settings_get(key).await.unwrap().is_null());
        }
        assert_eq!(
            events.recv().await.unwrap(),
            CoreEvent::RelayError {
                code: CoreErrorCode::PortInUse,
                port
            }
        );
        assert_eq!(
            events.recv().await.unwrap(),
            CoreEvent::OverlayError {
                code: CoreErrorCode::PortInUse,
                port
            }
        );

        let reserve_relay = std::net::TcpListener::bind((relay::DEFAULT_HOST, 0)).unwrap();
        let reserve_overlay = std::net::TcpListener::bind((overlay::DEFAULT_HOST, 0)).unwrap();
        let relay_port = reserve_relay.local_addr().unwrap().port();
        let overlay_port = reserve_overlay.local_addr().unwrap().port();
        drop((reserve_relay, reserve_overlay));
        for (key, parent, port) in [
            (RELAY_PORT_KEY, "localWebSocket", relay_port),
            (OVERLAY_PORT_KEY, "localMediaLibrary", overlay_port),
        ] {
            handle.settings_set(key, json!(port)).await.unwrap();
            assert_eq!(
                events.recv().await.unwrap(),
                CoreEvent::SettingsChanged { key: parent.into() }
            );
            assert_eq!(
                events.recv().await.unwrap(),
                CoreEvent::ServiceRestartRequired {
                    key: key.into(),
                    port
                }
            );
        }
        assert_eq!(handle.relay_status().await.unwrap().port, original_relay);
        assert_eq!(
            handle.overlay_status().await.unwrap().port,
            original_overlay
        );
        handle.shutdown().await.unwrap();

        let restarted = start(config).unwrap();
        assert_eq!(restarted.relay_status().await.unwrap().port, relay_port);
        assert_eq!(restarted.overlay_status().await.unwrap().port, overlay_port);
        restarted.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn explicit_overlay_port_wins_over_the_stored_port() {
        let dir = settings::temp_profile("runtime-overlay-port");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SettingsStore::open(&dir).unwrap();
        store.set("localMediaLibrary.port", json!(31450)).unwrap();
        drop(store);

        // Port 0 is explicit too: the system picks the port, not the store.
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        })
        .unwrap();
        let status = handle.overlay_status().await.unwrap();
        assert_ne!(status.port, 31450);
        assert_ne!(status.port, 0);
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
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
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
        let handle = start(CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(0),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        })
        .unwrap();
        let status = handle.relay_status().await.unwrap();
        assert!(status.running);
        // The status names the port the relay holds.
        assert!(std::net::TcpStream::connect(("127.0.0.1", status.port)).is_ok());
        handle.settings_set("probe", json!(true)).await.unwrap();
        assert_eq!(handle.settings_get("probe").await.unwrap(), json!(true));
        handle.shutdown().await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
