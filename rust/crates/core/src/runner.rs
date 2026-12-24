//! Source runner (`docs/PLATFORMS.md`, Website transport, Fallback and
//! switching).
//!
//! The only place that starts, stops and restarts sources and calls
//! `Adapter::start`. It runs the engine order the adapter declares for the
//! mode, moves a failed source to the next engine under the same `SourceId`,
//! never crosses modes, and starts again from the preferred engine at the next
//! start. It holds no platform name and no engine name: both come from the
//! registry as data.

use crate::adapter::{
    Adapter, Capability, Engine, Ingest, Source, SourceId, SourceInfo, SourceInput, SourceMode,
    SourceSignal, SourceSink, SourceState,
};
use crate::error::{CoreError, CoreErrorCode};
use crate::handle::{CoreEvent, SessionFailure, SessionState, SessionStatus};
use crate::registry::{declared_for_mode, Registry};
use crate::settings::write_atomic;
use crate::stream::{
    StreamCapabilities, StreamEdit, StreamFields, StreamOperation, StreamSnapshot, StreamSource,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};

/// File of the saved sources, in the profile folder.
pub const SOURCES_FILE: &str = "sources.json";
const SOURCES_VERSION: u32 = 1;

/// How long a message stays in the memory that drops the copy a second engine
/// of the same source delivers.
const SEEN_WINDOW: Duration = Duration::from_secs(30);
/// After a switch, how long a message without a platform message id that
/// matches one of the previous engine is taken as a copy. A new engine
/// replays recent chat in its first batch: the page engine loads the chat
/// page and captures the rows it shows. 10 s covers that page load and the
/// first capture pass; after it, a viewer who repeats a text is never
/// dropped.
const REPLAY_WINDOW: Duration = Duration::from_secs(10);
/// Messages kept per source for that check.
const SEEN_LIMIT: usize = 256;

/// One saved source, as `sources.json` holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSource {
    pub id: SourceId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub adapter_id: String,
    pub mode: SourceMode,
    pub input: SourceInput,
    #[serde(default = "flag_on")]
    pub enabled: bool,
    #[serde(default = "flag_on")]
    pub send: bool,
}

fn flag_on() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
struct SourcesFile {
    version: u32,
    sources: Vec<SavedSource>,
}

/// The saved sources of one profile.
pub struct SourceStore {
    path: PathBuf,
    folder: PathBuf,
    sources: Vec<SavedSource>,
}

impl SourceStore {
    /// Open the store of a profile. A missing file is an empty store. A file
    /// that does not parse is kept as `sources.json.bad` and the store starts
    /// empty, so the next write does not destroy it.
    pub fn open(profile: &Path) -> Self {
        let path = profile.join(SOURCES_FILE);
        let sources = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<SourcesFile>(&bytes) {
                Ok(file) if file.version == SOURCES_VERSION => file.sources,
                _ => {
                    log::error!("code={}", CoreErrorCode::SettingsFormat.as_str());
                    let _ = std::fs::rename(&path, path.with_extension("json.bad"));
                    Vec::new()
                }
            },
            Err(_) => Vec::new(),
        };
        Self {
            path,
            folder: profile.to_path_buf(),
            sources,
        }
    }

    pub fn list(&self) -> &[SavedSource] {
        &self.sources
    }

    fn get(&self, id: SourceId) -> Option<&SavedSource> {
        self.sources.iter().find(|saved| saved.id == id)
    }

    fn put(&mut self, source: SavedSource) -> Result<(), CoreError> {
        let mut next = self.sources.clone();
        match next.iter_mut().find(|saved| saved.id == source.id) {
            Some(slot) => *slot = source,
            None => next.push(source),
        }
        self.write(next)
    }

    fn remove(&mut self, id: SourceId) -> Result<(), CoreError> {
        let next = self
            .sources
            .iter()
            .filter(|saved| saved.id != id)
            .cloned()
            .collect();
        self.write(next)
    }

    /// Write first, then take the new list: a failed write changes nothing.
    fn write(&mut self, sources: Vec<SavedSource>) -> Result<(), CoreError> {
        let file = SourcesFile {
            version: SOURCES_VERSION,
            sources,
        };
        let value =
            serde_json::to_value(&file).map_err(|_| CoreError::new(CoreErrorCode::Internal))?;
        std::fs::create_dir_all(&self.folder)
            .map_err(|_| CoreError::new(CoreErrorCode::SettingsIo))?;
        write_atomic(&self.path, &value, &self.folder)?;
        self.sources = file.sources;
        Ok(())
    }
}

/// The sender and the text that identify one message across engines.
/// `None` for a payload that names neither.
pub(crate) fn sender_and_text(payload: &Value) -> (&str, &str) {
    let text = payload
        .get("chatmessage")
        .and_then(Value::as_str)
        .unwrap_or("");
    let user = payload
        .get("userid")
        .and_then(Value::as_str)
        .filter(|user| !user.is_empty())
        .or_else(|| payload.get("chatname").and_then(Value::as_str))
        .unwrap_or("");
    (user, text)
}

/// The platform's own id of a message, `meta.messageId`, as the capture
/// scripts set it (`app/sources/twitch.js:1671`, `app/sources/youtube.js:1750`)
/// and the hub reads it (`app/background.js:5766-5768`, `:14461`).
pub fn platform_message_id(payload: &Value) -> Option<String> {
    match payload.get("meta")?.get("messageId")? {
        Value::String(id) if !id.is_empty() => Some(id.clone()),
        Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

/// Messages one source received lately, with the engine that delivered each.
/// A message that another engine of the same source already delivered is the
/// copy a switch produces, and is dropped once. Two messages that both carry a
/// platform message id match on the id only. When one of them has no id, they
/// match on sender, text and event, and only within [`REPLAY_WINDOW`] after a
/// switch: one engine can set the id on a row that the other cannot read.
#[derive(Default)]
struct SeenAcrossEngines {
    entries: VecDeque<Seen>,
    switched_at: Option<Instant>,
}

/// One message in [`SeenAcrossEngines`]: both keys it can match on.
struct Seen {
    engine: Engine,
    id: Option<String>,
    text: Option<String>,
    at: Instant,
}

/// The sender, text and event key of a payload; `None` when it names neither
/// sender nor text.
fn text_key(payload: &Value) -> Option<String> {
    let (user, text) = sender_and_text(payload);
    if user.is_empty() && text.is_empty() {
        return None;
    }
    let event = payload
        .get("event")
        .map(Value::to_string)
        .unwrap_or_default();
    Some(format!("{user}\u{1f}{text}\u{1f}{event}"))
}

impl SeenAcrossEngines {
    /// The source moved to another engine now.
    fn switched(&mut self) {
        self.switched_at = Some(Instant::now());
    }

    /// True when the payload is new; false for the copy of a message that
    /// another engine delivered.
    fn accept(&mut self, engine: Engine, payload: &Value) -> bool {
        let now = Instant::now();
        let id = platform_message_id(payload);
        let text = text_key(payload);
        if id.is_none() && text.is_none() {
            return true;
        }
        let replaying = self
            .switched_at
            .is_some_and(|at| now.saturating_duration_since(at) <= REPLAY_WINDOW);
        while self
            .entries
            .front()
            .is_some_and(|seen| now.saturating_duration_since(seen.at) > SEEN_WINDOW)
        {
            self.entries.pop_front();
        }
        let copy = self.entries.iter().position(|seen| {
            seen.engine != engine
                && match (&seen.id, &id) {
                    (Some(seen_id), Some(id)) => seen_id == id,
                    // A text match outside the replay window is a viewer who
                    // repeats a text.
                    _ => replaying && text.is_some() && seen.text == text,
                }
        });
        if let Some(index) = copy {
            self.entries.remove(index);
            return false;
        }
        if self.entries.len() == SEEN_LIMIT {
            self.entries.pop_front();
        }
        self.entries.push_back(Seen {
            engine,
            id,
            text,
            at: now,
        });
        true
    }
}

/// One known source: running, failed or saved and stopped.
struct Entry {
    source: Option<Arc<dyn Source>>,
    /// The start of the running source; 0 when none runs. Signals of any
    /// other start are dropped.
    launch: u64,
    /// The start of the engine the source switched away from: its late
    /// messages still count, and the duplicate check drops their copies.
    switched_from: u64,
    info: SourceInfo,
    saved: bool,
    seen: SeenAcrossEngines,
    stream: StreamRun,
    /// The last broadcast live state this source reported. It survives a
    /// reconnect, a restart and an engine switch, so `stream_online` and
    /// `stream_offline` report broadcast changes only.
    broadcast_live: Option<bool>,
    /// When the current connection loss began; `None` while connected.
    lost_at: Option<Instant>,
    first_payload_since: Option<Instant>,
}

#[derive(Default)]
struct StreamRun {
    fields: StreamFields,
    reported: bool,
    poll: Option<(u64, tokio::task::JoinHandle<()>)>,
}

impl StreamRun {
    fn stop_poll(&mut self) {
        if let Some((_, task)) = self.poll.take() {
            task.abort();
        }
    }
}

impl Drop for StreamRun {
    fn drop(&mut self) {
        self.stop_poll();
    }
}

/// What a sink signal gives the hub.
#[derive(Debug, Clone, PartialEq)]
pub enum Delivery {
    /// A captured message.
    Payload(Value),
    /// A delete request (`SourceSignal::Delete`).
    Delete(Value),
    StreamChanged,
}

/// Starts, stops, restarts and switches sources. Owned by the hub task.
pub struct SourceRunner {
    registry: Arc<Registry>,
    ingest_tx: mpsc::UnboundedSender<Ingest>,
    core_events: broadcast::Sender<CoreEvent>,
    store: SourceStore,
    next_id: u64,
    /// The last start number given to a sink.
    launches: AtomicU64,
    sources: HashMap<SourceId, Entry>,
    session: SessionStatus,
    #[cfg(feature = "diagnostics")]
    measurements: Option<crate::diagnostics::HubMeasurements>,
    session_failures: Option<watch::Sender<()>>,
}

fn source_missing(id: SourceId) -> CoreError {
    CoreError::with_data(CoreErrorCode::SourceMissing, json!({ "source": id.0 }))
}

fn source_exists(adapter_id: &str, mode: SourceMode) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::SourceExists,
        json!({ "adapter": adapter_id, "mode": mode }),
    )
}

fn adapter_missing(adapter_id: &str) -> CoreError {
    CoreError::with_data(
        CoreErrorCode::AdapterMissing,
        json!({ "adapter": adapter_id }),
    )
}

/// Capabilities the `from` engine declares and the `to` engine does not.
fn lost_capabilities(
    adapter: &dyn Adapter,
    mode: SourceMode,
    from: Engine,
    to: Engine,
) -> Vec<Capability> {
    let before = adapter.engine_capabilities(mode, from);
    let after = adapter.engine_capabilities(mode, to);
    Capability::ALL
        .iter()
        .copied()
        .filter(|&capability| {
            declared_for_mode(&before, capability) && !declared_for_mode(&after, capability)
        })
        .collect()
}

impl SourceRunner {
    /// Give each source's sink the opt-in test recorder's counters.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn measured(
        mut self,
        measurements: Option<crate::diagnostics::HubMeasurements>,
    ) -> Self {
        self.measurements = measurements;
        self
    }

    /// The runner of one hub. Saved sources are listed as stopped; the first
    /// new id follows both `first_id` and every saved id.
    pub fn new(
        registry: Arc<Registry>,
        ingest_tx: mpsc::UnboundedSender<Ingest>,
        core_events: broadcast::Sender<CoreEvent>,
        store: SourceStore,
        first_id: u64,
    ) -> Self {
        let next_id = store
            .list()
            .iter()
            .map(|saved| saved.id.0 + 1)
            .max()
            .unwrap_or(0)
            .max(first_id);
        let mut runner = Self {
            registry,
            ingest_tx,
            core_events,
            store,
            next_id,
            launches: AtomicU64::new(0),
            sources: HashMap::new(),
            session: SessionStatus::default(),
            #[cfg(feature = "diagnostics")]
            measurements: None,
            session_failures: None,
        };
        for saved in runner.store.list().to_vec() {
            let info = runner.stopped_info(&saved);
            runner.sources.insert(
                saved.id,
                Entry {
                    source: None,
                    info,
                    saved: true,
                    seen: SeenAcrossEngines::default(),
                    stream: StreamRun::default(),
                    broadcast_live: None,
                    lost_at: None,
                    first_payload_since: None,
                    launch: 0,
                    switched_from: 0,
                },
            );
        }
        runner
    }

    fn stopped_info(&self, saved: &SavedSource) -> SourceInfo {
        let engine = self
            .registry
            .engines(&saved.adapter_id, saved.mode)
            .first()
            .copied();
        let state = match engine {
            Some(_) => SourceState::Stopped,
            None => SourceState::Error {
                code: CoreErrorCode::AdapterMissing,
            },
        };
        SourceInfo {
            id: saved.id,
            label: saved.label.clone(),
            adapter_id: saved.adapter_id.clone(),
            mode: saved.mode,
            engine,
            input: saved.input.clone(),
            state,
            enabled: saved.enabled,
            send: saved.send,
            can_send: false,
        }
    }

    fn emit_state(&self, info: &SourceInfo) {
        let _ = self
            .core_events
            .send(CoreEvent::SourceState { info: info.clone() });
    }

    fn emit_list(&self) {
        let _ = self.core_events.send(CoreEvent::SourcesChanged);
    }

    pub(crate) fn session_state(&self) -> SessionStatus {
        self.session.clone()
    }

    pub(crate) fn session_running(&self) -> bool {
        self.session.state == SessionState::Running
    }

    pub(crate) fn start_session(
        &mut self,
        failures: Option<watch::Sender<()>>,
    ) -> Result<SessionStatus, CoreError> {
        if self.session_running() {
            log::info!("code=session_start result=already_running");
            return Ok(self.session_state());
        }
        let mut enabled: Vec<_> = self
            .enabled_saved_sources()
            .map(|entry| entry.info.id)
            .collect();
        if enabled.is_empty() {
            log::warn!("code=session_start result=no_source");
            return Err(CoreError::new(CoreErrorCode::SessionNoSource));
        }
        log::info!("code=session_start enabled={}", enabled.len());
        enabled.sort_by_key(|id| id.0);
        for id in enabled {
            if self.sources[&id].source.is_none() {
                let _ = self.restart(id);
            }
        }
        self.set_session_state(SessionState::Running);
        self.session_failures = failures;
        Ok(self.session_state())
    }

    /// Stop every running saved source, as 0.2.7 `stop()`: also a disabled
    /// one started with `source_restart`. Ad hoc sources keep running.
    /// Return the stopped ids so the hub also clears their reply tracking.
    pub(crate) fn stop_session(&mut self) -> Vec<SourceId> {
        log::info!("code=session_stop");
        self.session_failures = None;
        let ids: Vec<SourceId> = self
            .running_ids()
            .into_iter()
            .filter(|id| self.sources[id].saved)
            .collect();
        for &id in &ids {
            self.stop(id);
        }
        self.set_session_state(SessionState::Idle);
        ids
    }

    fn enabled_saved_sources(&self) -> impl Iterator<Item = &Entry> {
        self.sources
            .values()
            .filter(|entry| entry.saved && entry.info.enabled)
    }

    pub(crate) fn refresh_session(&mut self) {
        if self.session_running() {
            self.set_session_state(SessionState::Running);
        }
    }

    fn set_session_state(&mut self, state: SessionState) {
        let mut status = SessionStatus {
            state,
            ..SessionStatus::default()
        };
        if state == SessionState::Running {
            for entry in self.enabled_saved_sources() {
                let id = entry.info.id;
                if entry.source.is_some() {
                    status.source_ids.push(id);
                } else if let SourceState::Error { code } = entry.info.state {
                    status.failures.push(SessionFailure {
                        source_id: id,
                        code,
                    });
                }
            }
            status.source_ids.sort_by_key(|id| id.0);
            status.failures.sort_by_key(|failure| failure.source_id.0);
        }
        if status != self.session {
            if let Some(failures) = &self.session_failures {
                if status
                    .failures
                    .iter()
                    .any(|failure| !self.session.failures.contains(failure))
                    && failures.send(()).is_err()
                {
                    self.session_failures = None;
                }
            }
            self.session = status.clone();
            let _ = self.core_events.send(CoreEvent::SessionChanged { status });
        }
    }

    /// Check that the adapter is registered and runs the mode.
    fn adapter_for(
        &self,
        adapter_id: &str,
        mode: SourceMode,
    ) -> Result<Arc<dyn Adapter>, CoreError> {
        let adapter = self
            .registry
            .get(adapter_id)
            .ok_or_else(|| adapter_missing(adapter_id))?;
        if !adapter.modes().contains(&mode) || adapter.engines(mode).is_empty() {
            return Err(CoreError::with_data(
                CoreErrorCode::EngineNotDeclared,
                json!({ "adapter": adapter_id, "mode": mode }),
            ));
        }
        Ok(adapter)
    }

    /// Start one source that is not saved. It gets a new id.
    pub fn start(
        &mut self,
        adapter_id: &str,
        mode: SourceMode,
        input: SourceInput,
    ) -> Result<SourceId, CoreError> {
        let adapter = self.adapter_for(adapter_id, mode)?;
        let id = SourceId(self.next_id);
        let mut info = SourceInfo {
            id,
            label: String::new(),
            adapter_id: adapter_id.into(),
            mode,
            engine: None,
            input,
            state: SourceState::Connecting,
            enabled: true,
            send: true,
            can_send: false,
        };
        let (source, launch) = self.launch(&mut info, adapter.as_ref(), 0, None)?;
        self.next_id += 1;
        self.sources.insert(
            id,
            Entry {
                source: Some(source),
                info,
                saved: false,
                seen: SeenAcrossEngines::default(),
                stream: StreamRun::default(),
                broadcast_live: None,
                lost_at: None,
                first_payload_since: Some(Instant::now()),
                launch,
                switched_from: 0,
            },
        );
        self.emit_list();
        Ok(id)
    }

    /// Start a known source again from the mode's preferred engine: a saved
    /// source that is stopped, a source that failed, or a running one.
    pub fn restart(&mut self, id: SourceId) -> Result<(), CoreError> {
        let entry = self
            .sources
            .get_mut(&id)
            .ok_or_else(|| source_missing(id))?;
        if let Some(source) = entry.source.take() {
            source.stop();
        }
        entry.launch = 0;
        entry.switched_from = 0;
        entry.stream = StreamRun::default();
        entry.lost_at = None;
        entry.info.can_send = false;
        let mut info = entry.info.clone();
        let adapter = match self.adapter_for(&info.adapter_id, info.mode) {
            Ok(adapter) => adapter,
            Err(error) => {
                log::warn!(
                    "code=connection source={} mode={} step=adapter reason={}",
                    id.0,
                    info.mode.as_str(),
                    error.code.as_str()
                );
                let entry = self
                    .sources
                    .get_mut(&id)
                    .ok_or_else(|| source_missing(id))?;
                entry.info.state = SourceState::Error { code: error.code };
                let info = entry.info.clone();
                self.emit_state(&info);
                return Err(error);
            }
        };
        // `launch` reports a failure itself: state event and log line.
        let result = self.launch(&mut info, adapter.as_ref(), 0, None);
        let entry = self
            .sources
            .get_mut(&id)
            .ok_or_else(|| source_missing(id))?;
        entry.seen = SeenAcrossEngines::default();
        entry.info = info;
        let (source, launch) = result?;
        entry.source = Some(source);
        entry.launch = launch;
        entry.first_payload_since = Some(Instant::now());
        Ok(())
    }

    /// Restart every running source of an adapter and mode, after its
    /// sign-in changed: a new start reads the vault again and drops what the
    /// old one held (tokens, accounts). A failed restart reports itself.
    pub fn restart_signed_in(&mut self, adapter_id: &str, mode: SourceMode) {
        let ids: Vec<SourceId> = self
            .running_ids()
            .into_iter()
            .filter(|id| {
                self.sources.get(id).is_some_and(|entry| {
                    entry.info.adapter_id == adapter_id && entry.info.mode == mode
                })
            })
            .collect();
        for id in ids {
            let _ = self.restart(id);
        }
    }

    /// Stop a source. A saved source stays in the list as stopped; any other
    /// source leaves it. An unknown id changes nothing.
    pub fn stop(&mut self, id: SourceId) {
        let Some(entry) = self.sources.get_mut(&id) else {
            return;
        };
        if let Some(source) = entry.source.take() {
            source.stop();
        }
        entry.launch = 0;
        entry.switched_from = 0;
        entry.stream = StreamRun::default();
        entry.broadcast_live = None;
        entry.lost_at = None;
        if entry.saved {
            entry.info.state = SourceState::Stopped;
            entry.info.can_send = false;
            let info = entry.info.clone();
            self.emit_state(&info);
        } else {
            self.sources.remove(&id);
        }
        self.emit_list();
    }

    /// Save a new source. An enabled source joins a running session.
    pub fn add(
        &mut self,
        adapter_id: &str,
        mode: SourceMode,
        input: &str,
        enabled: bool,
        send: bool,
        label: String,
    ) -> Result<SourceId, CoreError> {
        let adapter = self.adapter_for(adapter_id, mode)?;
        self.refuse_second(adapter.as_ref(), mode)?;
        let input = adapter.parse_input(input)?;
        let saved = SavedSource {
            id: SourceId(self.next_id),
            label,
            adapter_id: adapter_id.to_string(),
            mode,
            input,
            enabled,
            send,
        };
        self.store.put(saved.clone())?;
        log::info!(
            "code=source_saved source={} adapter={} mode={} enabled={enabled}",
            saved.id.0,
            adapter.id(),
            mode.as_str()
        );
        self.next_id += 1;
        let info = self.stopped_info(&saved);
        self.sources.insert(
            saved.id,
            Entry {
                source: None,
                info,
                saved: true,
                seen: SeenAcrossEngines::default(),
                stream: StreamRun::default(),
                broadcast_live: None,
                lost_at: None,
                first_payload_since: None,
                launch: 0,
                switched_from: 0,
            },
        );
        self.emit_list();
        if enabled && self.session_running() {
            let _ = self.restart(saved.id);
        }
        Ok(saved.id)
    }

    /// When a mode reads the signed-in channel, refuse a second saved source
    /// of that adapter and mode.
    fn refuse_second(&self, adapter: &dyn Adapter, mode: SourceMode) -> Result<(), CoreError> {
        let adapter_id = adapter.id();
        let taken = adapter.channel_from_signin(mode)
            && self
                .store
                .list()
                .iter()
                .any(|saved| saved.adapter_id == adapter_id && saved.mode == mode);
        if taken {
            return Err(source_exists(adapter_id, mode));
        }
        Ok(())
    }

    /// Save the parsed field and flags. A running session follows enablement.
    /// A running source restarts when its mode or parsed input changes.
    pub fn edit(
        &mut self,
        id: SourceId,
        mode: SourceMode,
        input: &str,
        enabled: bool,
        send: bool,
        label: Option<String>,
    ) -> Result<(), CoreError> {
        let saved = self
            .store
            .get(id)
            .cloned()
            .ok_or_else(|| source_missing(id))?;
        let adapter = self.adapter_for(&saved.adapter_id, mode)?;
        if saved.mode != mode {
            self.refuse_second(adapter.as_ref(), mode)?;
        }
        let input = adapter.parse_input(input)?;
        let was_enabled = saved.enabled;
        let new_input = saved.input != input;
        let new_connection = saved.mode != mode || new_input;
        let saved = SavedSource {
            label: label.unwrap_or(saved.label),
            mode,
            input,
            enabled,
            send,
            ..saved
        };
        self.store.put(saved.clone())?;
        log::info!("code=source_saved source={} adapter={} mode={} enabled={enabled} changed={new_connection}", id.0, adapter.id(), mode.as_str());
        let running = self
            .sources
            .get(&id)
            .is_some_and(|entry| entry.source.is_some());
        let stopped = new_connection.then(|| self.stopped_info(&saved));
        if let Some(entry) = self.sources.get_mut(&id) {
            if let Some(info) = stopped {
                entry.info = info;
            } else {
                entry.info.enabled = enabled;
                entry.info.send = send;
                entry.info.label.clone_from(&saved.label);
                Self::update_can_send(&self.registry, &mut entry.info);
            }
            if new_input {
                entry.broadcast_live = None;
            }
        }
        if self.session_running() {
            if !enabled && (was_enabled || running) {
                self.stop(id);
                return Ok(());
            }
            self.emit_list();
            if enabled && (!running || new_connection) {
                let _ = self.restart(id);
            }
        } else {
            self.emit_list();
            if running && new_connection {
                self.restart(id)?;
            }
        }
        Ok(())
    }

    /// Save the channel a running source found as its input, without a
    /// restart. A failed save keeps the old input; the next start binds
    /// again.
    fn bind(&mut self, id: SourceId, input: SourceInput) {
        let Some(saved) = self.store.get(id).cloned() else {
            return;
        };
        if saved.input == input {
            return;
        }
        if let Err(error) = self.store.put(SavedSource {
            input: input.clone(),
            ..saved
        }) {
            log::warn!(
                "code={} part=source_bind source={}",
                error.code.as_str(),
                id.0
            );
            return;
        }
        if let Some(entry) = self.sources.get_mut(&id) {
            entry.info.input = input;
        }
        self.emit_list();
    }

    /// Stop and delete a saved source.
    pub fn remove(&mut self, id: SourceId) -> Result<(), CoreError> {
        if self.store.get(id).is_none() {
            return Err(source_missing(id));
        }
        self.store.remove(id)?;
        if let Some(entry) = self.sources.remove(&id) {
            if let Some(source) = entry.source {
                source.stop();
            }
        }
        self.emit_list();
        Ok(())
    }

    /// Every known source, lowest id first.
    pub fn list(&self) -> Vec<SourceInfo> {
        let mut list: Vec<SourceInfo> = self
            .sources
            .values()
            .map(|entry| entry.info.clone())
            .collect();
        list.sort_by_key(|info| info.id.0);
        list
    }

    fn update_can_send(registry: &Registry, info: &mut SourceInfo) {
        info.can_send = info.send
            && info.state == SourceState::Connected
            && info.engine.is_some_and(|engine| {
                registry.can_on(&info.adapter_id, info.mode, engine, Capability::Send)
            });
    }

    pub fn state(&self, id: SourceId) -> Result<SourceState, CoreError> {
        self.sources
            .get(&id)
            .map(|entry| entry.info.state.clone())
            .ok_or_else(|| source_missing(id))
    }

    /// The facts of a known source.
    pub fn info(&self, id: SourceId) -> Option<&SourceInfo> {
        self.sources.get(&id).map(|entry| &entry.info)
    }

    /// The running source of an id, for a send.
    pub fn running(&self, id: SourceId) -> Option<Arc<dyn Source>> {
        self.sources.get(&id).and_then(|entry| entry.source.clone())
    }

    /// The ids of every running source.
    pub fn running_ids(&self) -> Vec<SourceId> {
        let mut ids: Vec<SourceId> = self
            .sources
            .iter()
            .filter(|(_, entry)| entry.source.is_some())
            .map(|(id, _)| *id)
            .collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    fn stream_capabilities(registry: &Registry, entry: &Entry) -> StreamCapabilities {
        let declared = entry.info.engine.and_then(|engine| {
            registry.capabilities_on(&entry.info.adapter_id, entry.info.mode, engine)
        });
        let mut stream = declared
            .and_then(|declared| declared.stream)
            .unwrap_or_default();
        if entry.info.state == SourceState::Connected {
            let authorized = entry
                .source
                .as_ref()
                .map_or_else(Vec::new, |source| source.stream_edit_fields());
            stream.edit.retain(|field| authorized.contains(field));
        } else {
            stream.edit.clear();
        }
        stream
    }

    pub(crate) fn stream_snapshot(&self, revision: u64) -> StreamSnapshot {
        let sources = self
            .sources
            .values()
            .filter(|entry| entry.source.is_some())
            .map(|entry| StreamSource {
                source_id: entry.info.id,
                adapter_id: entry.info.adapter_id.clone(),
                stream: Self::stream_capabilities(&self.registry, entry),
                fields: entry.stream.fields.clone(),
            })
            .collect();
        StreamSnapshot::from_sources(revision, sources)
    }

    pub(crate) fn edit_stream(
        &self,
        id: SourceId,
        edit: StreamEdit,
    ) -> Result<StreamOperation<()>, CoreError> {
        let entry = self.sources.get(&id).ok_or_else(|| source_missing(id))?;
        let source = entry.source.as_ref().ok_or_else(|| source_missing(id))?;
        if !edit.allowed(&Self::stream_capabilities(&self.registry, entry).edit) {
            return Err(CoreError::new(CoreErrorCode::StreamEditRefused));
        }
        Ok(source.edit_stream(edit))
    }

    pub(crate) fn sync_stream_polls(&mut self, subscribed: bool) {
        for entry in self.sources.values_mut() {
            if !subscribed || entry.info.state != SourceState::Connected {
                entry.stream.stop_poll();
                continue;
            }
            if entry.stream.poll.is_some()
                || Self::stream_capabilities(&self.registry, entry)
                    .read
                    .is_empty()
            {
                continue;
            }
            let Some(source) = entry.source.as_ref() else {
                continue;
            };
            let Some(interval) = source
                .stream_poll_interval()
                .filter(|period| !period.is_zero())
            else {
                continue;
            };
            let source = Arc::clone(source);
            let poll = self.launches.fetch_add(1, Ordering::Relaxed) + 1;
            let sink = SourceSink::new(
                entry.info.id,
                source.engine(),
                entry.launch,
                self.ingest_tx.clone(),
            );
            let id = entry.info.id.0;
            let task = tokio::spawn(async move {
                let mut failing = false;
                loop {
                    match source.refresh_stream().await {
                        Ok(fields) => {
                            if failing {
                                log::info!("code=stream_refresh_recovered source={id}");
                                failing = false;
                            }
                            sink.stream_polled(fields, poll);
                        }
                        // Old fields are not shown as current: the source
                        // reports nothing until a refresh succeeds again.
                        Err(error) => {
                            if !failing {
                                log::warn!(
                                    "code=stream_refresh_failed source={id} reason={}",
                                    error.code.as_str()
                                );
                                failing = true;
                            }
                            sink.stream_polled(StreamFields::default(), poll);
                        }
                    }
                    tokio::time::sleep(interval).await;
                }
            });
            entry.stream.poll = Some((poll, task));
        }
    }

    /// Stop every running source, for the core's shutdown.
    pub fn stop_all(&mut self) {
        for entry in self.sources.values_mut() {
            if let Some(source) = entry.source.take() {
                source.stop();
            }
            entry.launch = 0;
            entry.switched_from = 0;
            entry.stream = StreamRun::default();
            entry.broadcast_live = None;
            entry.lost_at = None;
        }
    }

    /// Handle one signal from a sink. Returns what the hub processes, or
    /// `None` when the signal was a state report or the copy of a message
    /// that another engine of the source delivered.
    pub fn signal(&mut self, ingest: Ingest) -> Option<Delivery> {
        let Ingest {
            source_id,
            engine,
            launch,
            signal,
            ..
        } = ingest;
        // A start the runner stopped publishes nothing more, also when its
        // source left the list. The engine a source switched away from
        // still delivers its late messages. Launch 0 is a signal with no
        // start (a test injection).
        let entry = self.sources.get(&source_id);
        let current = entry.is_some_and(|entry| {
            entry.launch == launch
                || (entry.switched_from == launch
                    && matches!(signal, SourceSignal::Payload(_) | SourceSignal::Delete(_)))
        });
        if launch != 0 && !current {
            return None;
        }
        match signal {
            SourceSignal::Payload(payload) => match self.sources.get_mut(&source_id) {
                Some(entry) => {
                    if !entry.seen.accept(engine, &payload) {
                        return None;
                    }
                    if launch != 0 && launch == entry.launch {
                        if let Some(started) = entry.first_payload_since.take() {
                            log::info!("code=connection source={} launch={launch} step=first_payload elapsed_ms={}", source_id.0, started.elapsed().as_millis());
                        }
                    }
                    Some(Delivery::Payload(payload))
                }
                // A payload of a source the runner does not know is passed on,
                // never lost.
                None => Some(Delivery::Payload(payload)),
            },
            SourceSignal::Delete(data) => Some(Delivery::Delete(data)),
            SourceSignal::Connected => {
                let entry = self.sources.get_mut(&source_id)?;
                if entry.source.is_none() || entry.info.engine != Some(engine) {
                    return None;
                }
                if entry.info.state != SourceState::Connected {
                    log::info!(
                        "code=connection source={} launch={launch} step=connected",
                        source_id.0
                    );
                }
                entry.info.state = SourceState::Connected;
                Self::update_can_send(&self.registry, &mut entry.info);
                if let Some(lost_at) = entry.lost_at.take() {
                    log::info!(
                        "code=source_recovered source={} engine={} after_ms={}",
                        source_id.0,
                        engine.as_str(),
                        lost_at.elapsed().as_millis()
                    );
                }
                let info = entry.info.clone();
                self.emit_state(&info);
                Some(Delivery::StreamChanged)
            }
            SourceSignal::Lost(error) => {
                let entry = self.sources.get_mut(&source_id)?;
                if entry.source.is_none() || entry.info.engine != Some(engine) {
                    return None;
                }
                if entry.lost_at.is_none() {
                    entry.lost_at = Some(Instant::now());
                    log::warn!(
                        "code=source_lost source={} engine={} reason={}",
                        source_id.0,
                        engine.as_str(),
                        error.code.as_str()
                    );
                }
                entry.info.state = SourceState::Reconnecting { code: error.code };
                entry.info.can_send = false;
                entry.stream = StreamRun::default();
                let info = entry.info.clone();
                self.emit_state(&info);
                Some(Delivery::StreamChanged)
            }
            SourceSignal::Stream { mut fields, poll } => {
                let entry = self.sources.get_mut(&source_id)?;
                if launch == 0
                    || entry.info.state != SourceState::Connected
                    || poll.is_some_and(|id| {
                        entry.stream.poll.as_ref().map(|(poll, _)| *poll) != Some(id)
                    })
                {
                    return None;
                }
                let read = Self::stream_capabilities(&self.registry, entry).read;
                fields.retain_declared(&read);
                if !entry.stream.reported {
                    entry.stream.reported = true;
                    log::info!("code=connection source={} launch={launch} step=stream_snapshot live_known={} title_present={} viewers_known={}",
                        source_id.0, fields.live.is_some(), fields.title.is_some(), fields.viewers.is_some());
                }
                if let Some(live) = fields.live {
                    let event = match (entry.broadcast_live, live) {
                        (Some(true), true) | (Some(false) | None, false) => None,
                        (_, true) => Some(CoreEvent::StreamOnline { source_id }),
                        (Some(true), false) => Some(CoreEvent::StreamOffline { source_id }),
                    };
                    entry.broadcast_live = Some(live);
                    if let Some(event) = event {
                        let _ = self.core_events.send(event);
                    }
                }
                entry.stream.fields = fields;
                Some(Delivery::StreamChanged)
            }
            SourceSignal::Connection {
                connection,
                available,
            } => {
                let _ = self.core_events.send(CoreEvent::SourceConnection {
                    source_id,
                    connection: connection.into(),
                    available,
                });
                None
            }
            SourceSignal::Bound(input) => {
                self.bind(source_id, input);
                None
            }
            SourceSignal::Failed(error) => {
                self.fail_over(source_id, engine, error);
                self.refresh_session();
                Some(Delivery::StreamChanged)
            }
        }
    }

    /// Move a running source off its failed engine: to the next engine of the
    /// mode, or to the error state when none is left.
    fn fail_over(&mut self, id: SourceId, failed: Engine, error: CoreError) {
        let Some(entry) = self.sources.get_mut(&id) else {
            return;
        };
        // A report of an engine the source already left changes nothing.
        if entry.info.engine != Some(failed) {
            return;
        }
        let Some(source) = entry.source.take() else {
            return;
        };
        source.stop();
        entry.switched_from = entry.launch;
        entry.launch = 0;
        entry.stream = StreamRun::default();
        entry.info.can_send = false;
        let mut info = entry.info.clone();
        let Some(adapter) = self.registry.get(&info.adapter_id) else {
            return;
        };
        let next = adapter
            .engines(info.mode)
            .iter()
            .position(|engine| *engine == failed)
            .map_or(usize::MAX, |index| index + 1);
        let result = self.launch(&mut info, adapter.as_ref(), next, Some((failed, error)));
        let Some(entry) = self.sources.get_mut(&id) else {
            return;
        };
        entry.seen.switched();
        entry.info = info;
        if let Ok((source, launch)) = result {
            entry.source = Some(source);
            entry.launch = launch;
            entry.first_payload_since = Some(Instant::now());
        }
    }

    /// Try the mode's engines from `first` on, in order. `cause` is the
    /// engine that failed before and its error: each move to another engine
    /// writes one log line and one `switched` state. When no engine starts,
    /// the source stops with the last error and one log line.
    fn launch(
        &self,
        info: &mut SourceInfo,
        adapter: &dyn Adapter,
        first: usize,
        mut cause: Option<(Engine, CoreError)>,
    ) -> Result<(Arc<dyn Source>, u64), CoreError> {
        let id = info.id;
        let mode = info.mode;
        info.can_send = false;
        // Profiles saved before the binding rule can contain multiple rows.
        // Keep the rows and refuse to launch a second connection.
        if adapter.channel_from_signin(mode)
            && self.sources.values().any(|entry| {
                entry.info.id != id
                    && entry.info.adapter_id == adapter.id()
                    && entry.info.mode == mode
                    && entry.source.is_some()
            })
        {
            return Err(self.report_launch_failure(info, None, source_exists(adapter.id(), mode)));
        }
        for &engine in adapter.engines(mode).iter().skip(first) {
            info.state = match &cause {
                Some((from, error)) => {
                    let lost = lost_capabilities(adapter, mode, *from, engine);
                    let lost_names: Vec<&str> = lost.iter().map(|c| c.as_str()).collect();
                    log::warn!(
                        "code=source_switched source={} from={} to={} reason={} lost={}",
                        id.0,
                        from.as_str(),
                        engine.as_str(),
                        error.code.as_str(),
                        lost_names.join(",")
                    );
                    SourceState::Switched {
                        from: *from,
                        to: engine,
                        code: error.code,
                        lost,
                    }
                }
                None => SourceState::Connecting,
            };
            info.engine = Some(engine);
            self.emit_state(info);
            let launch = self.launches.fetch_add(1, Ordering::Relaxed) + 1;
            log::info!(
                "code=connection source={} launch={launch} adapter={} mode={} engine={} step=start",
                id.0,
                adapter.id(),
                mode.as_str(),
                engine.as_str()
            );
            let sink = SourceSink::new(id, engine, launch, self.ingest_tx.clone());
            #[cfg(feature = "diagnostics")]
            let sink = sink.measured(self.measurements.clone());
            match adapter.start(mode, engine, info.input.clone(), sink) {
                Ok(source) => return Ok((Arc::from(source), launch)),
                Err(error) => cause = Some((engine, error)),
            }
        }
        // No engine started; without a failed one the mode declares none.
        let (engine, error) = match cause {
            Some((engine, error)) => (Some(engine), error),
            None => (
                None,
                CoreError::with_data(
                    CoreErrorCode::EngineNotDeclared,
                    json!({ "mode": mode.as_str() }),
                ),
            ),
        };
        Err(self.report_launch_failure(info, engine, error))
    }

    fn report_launch_failure(
        &self,
        info: &mut SourceInfo,
        engine: Option<Engine>,
        error: CoreError,
    ) -> CoreError {
        log::error!(
            "code=source_stopped source={} engine={} reason={} adapter={} mode={}",
            info.id.0,
            engine.map_or("none", Engine::as_str),
            error.code.as_str(),
            info.adapter_id,
            info.mode.as_str()
        );
        info.engine = engine;
        info.state = SourceState::Error { code: error.code };
        self.emit_state(info);
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::TestAdapter;
    use std::cell::RefCell;

    thread_local! {
        static LOG: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    /// Keeps the log lines of the current thread; each tokio test runs on its own thread.
    struct ThreadLog;

    impl log::Log for ThreadLog {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            LOG.with(|lines| lines.borrow_mut().push(record.args().to_string()));
        }
        fn flush(&self) {}
    }

    /// The log lines of this thread since the last call that contain `code`.
    fn logged(code: &str) -> Vec<String> {
        static INSTALL: std::sync::Once = std::sync::Once::new();
        INSTALL.call_once(|| {
            let _ = log::set_logger(&ThreadLog);
            log::set_max_level(log::LevelFilter::Info);
        });
        LOG.with(|lines| lines.borrow_mut().drain(..).collect::<Vec<_>>())
            .into_iter()
            .filter(|line| line.contains(code))
            .collect()
    }

    struct Bench {
        runner: SourceRunner,
        adapter: Arc<TestAdapter>,
        ingest: mpsc::UnboundedReceiver<Ingest>,
        events: broadcast::Receiver<CoreEvent>,
        dir: PathBuf,
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn bench(name: &str) -> Bench {
        bench_with(name, TestAdapter::default())
    }

    fn bench_with(name: &str, adapter: TestAdapter) -> Bench {
        let dir = crate::settings::temp_profile(name);
        let _ = std::fs::remove_dir_all(&dir);
        let adapter = Arc::new(adapter);
        let mut registry = Registry::new();
        registry.register(adapter.clone());
        let (ingest_tx, ingest) = mpsc::unbounded_channel();
        let (core_events, events) = broadcast::channel(64);
        let runner = SourceRunner::new(
            Arc::new(registry),
            ingest_tx,
            core_events,
            SourceStore::open(&dir),
            71,
        );
        Bench {
            runner,
            adapter,
            ingest,
            events,
            dir,
        }
    }

    impl Bench {
        /// Run every queued signal through the runner, as the hub does, and
        /// return the payloads the hub would process.
        fn drain(&mut self) -> Vec<String> {
            let mut accepted = Vec::new();
            while let Ok(ingest) = self.ingest.try_recv() {
                if let Some(Delivery::Payload(payload)) = self.runner.signal(ingest) {
                    accepted.push(payload["chatmessage"].as_str().unwrap_or("").to_string());
                }
            }
            accepted
        }

        fn states(&mut self) -> Vec<SourceState> {
            let mut states = Vec::new();
            while let Ok(event) = self.events.try_recv() {
                if let CoreEvent::SourceState { info } = event {
                    states.push(info.state);
                }
            }
            states
        }
    }

    fn chat(text: &str) -> Value {
        json!({ "type": "test", "chatname": "viewer_one", "chatmessage": text })
    }

    fn switches(states: &[SourceState]) -> usize {
        states
            .iter()
            .filter(|state| matches!(state, SourceState::Switched { .. }))
            .count()
    }

    /// A running source saves the channel its engine found, keeps running,
    /// and the saved list changes once; the same channel again changes
    /// nothing.
    #[tokio::test]
    async fn a_bound_channel_becomes_the_saved_input() {
        let mut bench = bench("runner-bind");
        let id = bench
            .runner
            .add(
                "test",
                SourceMode::Api,
                "test_channel",
                true,
                true,
                "Evening".into(),
            )
            .unwrap();
        bench.runner.restart(id).unwrap();
        while bench.events.try_recv().is_ok() {}
        let bound = |name: &str| Ingest {
            source_id: id,
            engine: Engine::Api,
            launch: 0,
            signal: SourceSignal::Bound(SourceInput::Username(name.into())),
            #[cfg(feature = "diagnostics")]
            queued_at: std::time::Instant::now(),
        };
        assert_eq!(bench.runner.signal(bound("own_channel")), None);
        assert_eq!(bench.runner.signal(bound("own_channel")), None);
        let info = bench
            .runner
            .list()
            .into_iter()
            .find(|info| info.id == id)
            .unwrap();
        assert_eq!(info.input, SourceInput::Username("own_channel".into()));
        assert_eq!(info.label, "Evening");
        assert!(bench.runner.sources[&id].source.is_some());
        let changes = std::iter::from_fn(|| bench.events.try_recv().ok())
            .filter(|event| matches!(event, CoreEvent::SourcesChanged))
            .count();
        assert_eq!(changes, 1);
        let stored = SourceStore::open(&bench.dir);
        assert_eq!(stored.get(id).unwrap().label, "Evening");
        assert_eq!(
            stored.get(id).unwrap().input,
            SourceInput::Username("own_channel".into())
        );
    }

    /// When a mode reads the channel of the signed-in account, the adapter
    /// has one saved source of it: a second add or an edit into that mode
    /// is refused; the other mode and the source itself stay free.
    #[tokio::test]
    async fn a_signed_in_channel_mode_has_one_source() {
        let mut bench = bench_with("runner-one-signin", TestAdapter::with_signin_channel());
        let first = bench
            .runner
            .add(
                "test",
                SourceMode::Api,
                "test_channel",
                true,
                true,
                String::new(),
            )
            .unwrap();
        let second = bench
            .runner
            .add("test", SourceMode::Api, "other", true, true, String::new())
            .unwrap_err();
        assert_eq!(second.code, CoreErrorCode::SourceExists);
        let website = bench
            .runner
            .add(
                "test",
                SourceMode::Website,
                "other",
                true,
                true,
                String::new(),
            )
            .unwrap();
        let edited = bench
            .runner
            .edit(website, SourceMode::Api, "other", true, true, None)
            .unwrap_err();
        assert_eq!(edited.code, CoreErrorCode::SourceExists);
        bench
            .runner
            .edit(first, SourceMode::Api, "own", true, true, None)
            .unwrap();
        assert_eq!(bench.runner.list().len(), 2);
    }

    #[tokio::test]
    async fn each_mode_starts_on_its_preferred_engine() {
        let mut bench = bench("runner-modes");
        let api = bench
            .runner
            .start("test", SourceMode::Api, SourceInput::Username("a".into()))
            .unwrap();
        let website = bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("b".into()),
            )
            .unwrap();
        bench
            .adapter
            .capture_on(Engine::Api, chat("from api"))
            .unwrap();
        bench
            .adapter
            .capture_on(Engine::SiteProtocol, chat("from website"))
            .unwrap();
        assert_eq!(bench.drain(), vec!["from api", "from website"]);
        assert_eq!(bench.runner.info(api).unwrap().engine, Some(Engine::Api));
        assert_eq!(
            bench.runner.info(website).unwrap().engine,
            Some(Engine::SiteProtocol)
        );
        assert_eq!(bench.runner.state(api).unwrap(), SourceState::Connected);
        assert_eq!(bench.runner.state(website).unwrap(), SourceState::Connected);
    }

    /// The preferred engine fails: the source keeps its id on the next
    /// engine, each message reaches the hub once, and one switch is reported
    /// with the code and the capability the page engine does not declare.
    #[tokio::test]
    async fn a_failed_engine_switches_with_no_lost_or_double_message() {
        let mut bench = bench("runner-switch");
        logged("");
        let id = bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("a".into()),
            )
            .unwrap();
        for text in ["one", "two"] {
            bench
                .adapter
                .capture_on(Engine::SiteProtocol, chat(text))
                .unwrap();
        }
        bench
            .adapter
            .fail(Engine::SiteProtocol, CoreErrorCode::ConnectionLost)
            .unwrap();
        let mut accepted = bench.drain();
        // The page engine loads recent history, so it delivers the first two
        // again; the old engine delivers one late message.
        for text in ["one", "two", "three"] {
            bench.adapter.capture_on(Engine::Page, chat(text)).unwrap();
        }
        bench
            .adapter
            .capture_on(Engine::SiteProtocol, chat("four"))
            .unwrap();
        accepted.extend(bench.drain());
        assert_eq!(accepted, vec!["one", "two", "three", "four"]);

        let info = bench.runner.info(id).unwrap();
        assert_eq!(info.id, id);
        assert_eq!(info.mode, SourceMode::Website);
        assert_eq!(info.engine, Some(Engine::Page));
        assert_eq!(info.state, SourceState::Connected);
        let states = bench.states();
        assert_eq!(switches(&states), 1);
        assert!(states.contains(&SourceState::Switched {
            from: Engine::SiteProtocol,
            to: Engine::Page,
            code: CoreErrorCode::ConnectionLost,
            lost: vec![Capability::CaptureUserId],
        }));
        let lines = logged("code=source_switched");
        println!("{}", lines.join("\n"));
        assert_eq!(lines.len(), 1, "one log line per switch");

        // A late failure report of the engine the source left changes nothing.
        bench
            .adapter
            .fail(Engine::SiteProtocol, CoreErrorCode::ConnectionLost)
            .unwrap();
        bench.drain();
        assert_eq!(bench.runner.info(id).unwrap().engine, Some(Engine::Page));
        assert_eq!(switches(&bench.states()), 0);

        // The next start tries the preferred engine again.
        bench.runner.restart(id).unwrap();
        bench.drain();
        assert_eq!(
            bench.runner.info(id).unwrap().engine,
            Some(Engine::SiteProtocol)
        );
        assert_eq!(bench.runner.state(id).unwrap(), SourceState::Connected);
    }

    fn chat_with_id(text: &str, id: &str) -> Value {
        json!({
            "type": "test",
            "chatname": "viewer_one",
            "chatmessage": text,
            "meta": { "messageId": id },
        })
    }

    /// Start a Website source and move it from the site-protocol engine to
    /// the page engine after the site-protocol engine delivered `before`.
    fn switched_bench(name: &str, before: Value) -> (Bench, SourceId) {
        let mut bench = bench(name);
        let id = bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("a".into()),
            )
            .unwrap();
        bench
            .adapter
            .capture_on(Engine::SiteProtocol, before)
            .unwrap();
        bench
            .adapter
            .fail(Engine::SiteProtocol, CoreErrorCode::ConnectionLost)
            .unwrap();
        bench.drain();
        assert_eq!(bench.runner.info(id).unwrap().engine, Some(Engine::Page));
        (bench, id)
    }

    /// A viewer writes `gg`, the source switches, and the viewer writes `gg`
    /// again after the replay window: both reach the hub.
    #[tokio::test]
    async fn a_repeated_text_after_the_replay_window_reaches_the_hub() {
        let (mut bench, id) = switched_bench("runner-repeat-after", chat("gg"));
        // The replay window ended: the switch lies further back than it.
        bench.runner.sources.get_mut(&id).unwrap().seen.switched_at =
            Some(Instant::now() - REPLAY_WINDOW - Duration::from_secs(1));
        bench.adapter.capture_on(Engine::Page, chat("gg")).unwrap();
        assert_eq!(bench.drain(), vec!["gg"]);
    }

    /// With a platform message id the check matches on the id only: the same
    /// text with another id is a new message, the same id is the copy.
    #[tokio::test]
    async fn messages_with_a_platform_id_match_on_the_id_only() {
        let (mut bench, _) = switched_bench("runner-message-id", chat_with_id("gg", "native-1"));
        for (text, id) in [("gg", "native-2"), ("gg", "native-1"), ("gg", "native-3")] {
            bench
                .adapter
                .capture_on(Engine::Page, chat_with_id(text, id))
                .unwrap();
        }
        // native-1 is the replay of the first message; the others pass.
        assert_eq!(bench.drain(), vec!["gg", "gg"]);
    }

    /// Only one engine sets the platform message id: the copy matches on
    /// sender and text, is dropped once, and a repeat after the replay window
    /// passes. Both orders: the id on the old engine, the id on the new one.
    #[tokio::test]
    async fn a_copy_with_the_id_on_one_engine_only_is_dropped_once() {
        let cases = [
            (
                "runner-id-old-only",
                chat_with_id("gift", "native-1"),
                chat("gift"),
            ),
            (
                "runner-id-new-only",
                chat("gift"),
                chat_with_id("gift", "native-1"),
            ),
        ];
        for (name, before, replay) in cases {
            let (mut bench, _) = switched_bench(name, before.clone());
            bench
                .adapter
                .capture_on(Engine::Page, replay.clone())
                .unwrap();
            assert!(bench.drain().is_empty(), "{name}: the replay is a copy");
            bench
                .adapter
                .capture_on(Engine::Page, replay.clone())
                .unwrap();
            assert_eq!(bench.drain(), vec!["gift"], "{name}: dropped once");
            // The old entry is still there; only the window has ended.
            let (mut bench, id) = switched_bench(&format!("{name}-after"), before);
            bench.runner.sources.get_mut(&id).unwrap().seen.switched_at =
                Some(Instant::now() - REPLAY_WINDOW - Duration::from_secs(1));
            bench.adapter.capture_on(Engine::Page, replay).unwrap();
            assert_eq!(bench.drain(), vec!["gift"], "{name}: after the window");
        }
    }

    /// A saved source whose adapter is not registered names no engine.
    #[tokio::test]
    async fn a_saved_source_of_a_missing_adapter_has_no_engine() {
        let dir = crate::settings::temp_profile("runner-missing-adapter");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = SourceStore::open(&dir);
        store
            .put(SavedSource {
                id: SourceId(5),
                label: String::new(),
                adapter_id: "missing".into(),
                mode: SourceMode::Api,
                input: SourceInput::Username("a".into()),
                enabled: true,
                send: true,
            })
            .unwrap();
        let (ingest_tx, _ingest) = mpsc::unbounded_channel();
        let (core_events, _events) = broadcast::channel(8);
        let runner = SourceRunner::new(
            Arc::new(Registry::new()),
            ingest_tx,
            core_events,
            SourceStore::open(&dir),
            71,
        );
        let info = runner.info(SourceId(5)).unwrap();
        assert_eq!(info.engine, None);
        assert_eq!(
            info.state,
            SourceState::Error {
                code: CoreErrorCode::AdapterMissing
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stopped or restarted start publishes nothing more; the new start
    /// does.
    #[tokio::test]
    async fn a_stopped_start_publishes_nothing() {
        let mut bench = bench("runner-stale");
        let id = bench
            .runner
            .start("test", SourceMode::Api, SourceInput::Username("a".into()))
            .unwrap();
        bench.runner.restart(id).unwrap();
        bench.adapter.capture_from_start(0, chat("old")).unwrap();
        bench.adapter.capture_from_start(1, chat("new")).unwrap();
        assert_eq!(bench.drain(), vec!["new"]);
        bench.runner.stop(id);
        bench
            .adapter
            .capture_from_start(1, chat("after stop"))
            .unwrap();
        assert!(bench.drain().is_empty());
    }

    /// A lost connection shows as reconnecting with its code; the next
    /// `connected` ends it.
    #[tokio::test]
    async fn a_lost_connection_reconnects_and_recovers() {
        let mut bench = bench("runner-lost");
        let id = bench
            .runner
            .start("test", SourceMode::Api, SourceInput::Username("a".into()))
            .unwrap();
        bench.drain();
        bench.states();
        logged("");
        bench
            .adapter
            .lose(Engine::Api, CoreErrorCode::ConnectionLost)
            .unwrap();
        bench.drain();
        let lost = SourceState::Reconnecting {
            code: CoreErrorCode::ConnectionLost,
        };
        assert_eq!(bench.runner.state(id).unwrap(), lost);
        let source = format!("source={} engine={}", id.0, Engine::Api.as_str());
        assert_eq!(
            logged("code=source_lost"),
            [format!(
                "code=source_lost {source} reason={}",
                CoreErrorCode::ConnectionLost.as_str()
            )]
        );
        bench
            .adapter
            .lose(Engine::Api, CoreErrorCode::ConnectionLost)
            .unwrap();
        bench.drain();
        assert!(logged("code=source_lost").is_empty(), "one line per loss");
        bench.adapter.reconnect(Engine::Api).unwrap();
        bench.drain();
        assert_eq!(bench.runner.state(id).unwrap(), SourceState::Connected);
        assert_eq!(
            bench.states(),
            vec![lost.clone(), lost, SourceState::Connected]
        );
        let recovered = logged("code=source_recovered");
        assert_eq!(recovered.len(), 1);
        assert!(recovered[0].starts_with(&format!("code=source_recovered {source} after_ms=")));
    }

    /// A repeated message on one engine is not the copy of a switch.
    #[tokio::test]
    async fn one_engine_repeating_a_message_is_not_dropped() {
        let mut bench = bench("runner-repeat");
        logged("");
        bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("a".into()),
            )
            .unwrap();
        for _ in 0..3 {
            bench
                .adapter
                .capture_on(Engine::SiteProtocol, chat("gg"))
                .unwrap();
        }
        assert_eq!(bench.drain(), vec!["gg", "gg", "gg"]);
        let trace = logged("code=connection");
        assert!(trace
            .iter()
            .any(|line| line.contains("adapter=test mode=website engine=site_protocol")));
        assert_eq!(
            trace
                .iter()
                .filter(|line| line.contains("step=first_payload"))
                .count(),
            1
        );
        assert!(!trace.join(" ").contains("gg"));
    }

    /// The last engine fails: the source stops with the code, in its mode.
    #[tokio::test]
    async fn a_failed_last_engine_stops_the_source_with_its_code() {
        let mut bench = bench("runner-last");
        logged("");
        let id = bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("a".into()),
            )
            .unwrap();
        bench.adapter.refuse(Engine::Page);
        bench
            .adapter
            .fail(Engine::SiteProtocol, CoreErrorCode::ConnectionLost)
            .unwrap();
        bench.drain();
        let info = bench.runner.info(id).unwrap();
        assert_eq!(
            info.state,
            SourceState::Error {
                code: CoreErrorCode::ConnectFailed
            }
        );
        assert_eq!(info.mode, SourceMode::Website);
        assert!(bench.runner.running(id).is_none());
        assert!(bench.runner.running_ids().is_empty());
        let lines = logged("code=source_");
        println!("{}", lines.join("\n"));
        assert_eq!(
            lines.len(),
            2,
            "the switch to the last engine, then the stop"
        );
        assert!(lines[1].contains("code=source_stopped"));
        assert!(lines[1].contains("adapter=test mode=website"));

        // API mode has one engine and never falls back to Website mode.
        let api = bench
            .runner
            .start("test", SourceMode::Api, SourceInput::Username("b".into()))
            .unwrap();
        bench
            .adapter
            .fail(Engine::Api, CoreErrorCode::SessionExpired)
            .unwrap();
        bench.drain();
        let info = bench.runner.info(api).unwrap();
        assert_eq!(info.mode, SourceMode::Api);
        assert_eq!(info.engine, Some(Engine::Api));
        assert_eq!(
            info.state,
            SourceState::Error {
                code: CoreErrorCode::SessionExpired
            }
        );
    }

    /// A refused start moves on before the source exists; when every engine
    /// refuses, the caller gets the last code and no source is left.
    #[tokio::test]
    async fn a_refused_start_tries_the_next_engine() {
        let mut bench = bench("runner-refused");
        bench.adapter.refuse(Engine::SiteProtocol);
        let id = bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("a".into()),
            )
            .unwrap();
        assert_eq!(bench.runner.info(id).unwrap().engine, Some(Engine::Page));
        assert_eq!(switches(&bench.states()), 1);

        bench.adapter.refuse(Engine::Page);
        let error = bench
            .runner
            .start(
                "test",
                SourceMode::Website,
                SourceInput::Username("b".into()),
            )
            .unwrap_err();
        assert_eq!(error.code, CoreErrorCode::ConnectFailed);
        assert_eq!(bench.runner.list().len(), 1);
    }

    #[test]
    fn a_damaged_store_is_kept_aside_and_the_store_starts_empty() {
        let dir = crate::settings::temp_profile("runner-damaged");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SOURCES_FILE), b"{not json").unwrap();
        let store = SourceStore::open(&dir);
        assert!(store.list().is_empty());
        assert!(dir.join("sources.json.bad").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
