//! Opt-in test builds only. Only counters and declared enum values leave this module.
use crate::{CoreErrorCode, CoreEvent, HubEvent, HubHandle, SessionState, SourceMode, SourceState};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;

const MAX_RUNS: usize = 16;

/// Disk bounds of one run. Periodic lines stop at `file_bytes`; the final line is always written.
#[derive(Clone, Copy)]
struct Limits {
    period: Duration,
    /// Periodic lines at one period before the period doubles. Each half of the remaining
    /// `file_bytes` also doubles it, so many source rows cannot end the periodic lines early.
    lines_per_period: u64,
    file_bytes: u64,
}

const LIMITS: Limits = Limits {
    period: Duration::from_secs(15),
    lines_per_period: 240,
    file_bytes: 4 << 20,
};

#[cfg(windows)]
mod windows;

#[cfg(test)]
mod regression;

#[derive(Default, Serialize)]
struct Durations {
    count: u64,
    total_ms: u128,
    max_ms: u128,
    last_ms: Option<u128>,
}

impl Durations {
    fn add(&mut self, elapsed: Duration) {
        let ms = elapsed.as_millis();
        self.count += 1;
        self.total_ms += ms;
        self.max_ms = self.max_ms.max(ms);
        self.last_ms = Some(ms);
    }
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionState {
    Connecting,
    Connected,
    Reconnecting,
    Switched,
    Error,
    Stopped,
}

#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ModeAttribution {
    #[default]
    Unknown,
    SingleObservedMode,
    Mixed,
    Incomplete,
}

/// Auxiliary connections are numbered per source in the order first seen.
const MAX_CONNECTIONS: usize = 4;

#[derive(Default, Serialize)]
struct AuxiliaryConnection {
    /// The adapter's connection name. Only the position in the list is recorded.
    #[serde(skip)]
    name: String,
    available: Option<bool>,
    unavailable_events: u64,
    recovery: Durations,
    #[serde(skip)]
    lost_at: Option<Instant>,
}

impl AuxiliaryConnection {
    fn update(&mut self, available: bool, now: Instant) {
        if self.available == Some(available) {
            return;
        }
        self.available = Some(available);
        if available {
            if let Some(lost) = self.lost_at.take() {
                self.recovery.add(now.saturating_duration_since(lost));
            }
        } else {
            self.unavailable_events += 1;
            self.lost_at = Some(now);
        }
    }

    fn clear(&mut self) {
        self.available = None;
        self.lost_at = None;
    }
}

#[derive(Default, Serialize)]
struct Source {
    #[serde(skip)]
    id: u64,
    number: usize,
    mode: Option<SourceMode>,
    mode_changes: u64,
    mode_attribution: ModeAttribution,
    state: Option<ConnectionState>,
    starts: u64,
    connected_events: u64,
    reconnecting_events: u64,
    disconnects: u64,
    switches: u64,
    startup: Durations,
    recovery: Durations,
    connections: Vec<AuxiliaryConnection>,
    other_connection_events: u64,
    #[serde(skip)]
    starting_at: Option<Instant>,
    #[serde(skip)]
    lost_at: Option<Instant>,
    published: u64,
    accepted_parts: u64,
    rejected_sends: u64,
    last_error: Option<crate::CoreErrorCode>,
    errors_by_code: BTreeMap<&'static str, u64>,
    other_errors: u64,
    hub: HubSourceCounts,
}

impl Source {
    fn attribute_send_mode(&mut self, first: SourceMode, mixed: bool) {
        if mixed || self.mode.is_some_and(|mode| mode != first) {
            self.mode_attribution = ModeAttribution::Mixed;
        } else if self.mode_attribution == ModeAttribution::Unknown {
            self.mode_attribution = ModeAttribution::SingleObservedMode;
        }
        self.mode.get_or_insert(first);
    }

    fn connection(&mut self, name: String, available: bool, now: Instant) {
        if let Some(connection) = self.connections.iter_mut().find(|c| c.name == name) {
            connection.update(available, now);
        } else if self.connections.len() < MAX_CONNECTIONS {
            let mut connection = AuxiliaryConnection {
                name,
                ..AuxiliaryConnection::default()
            };
            connection.update(available, now);
            self.connections.push(connection);
        } else {
            self.other_connection_events += 1;
        }
    }

    fn clear_connections(&mut self) {
        for connection in &mut self.connections {
            connection.clear();
        }
    }

    fn error(&mut self, code: crate::CoreErrorCode) {
        self.last_error = Some(code);
        let name = code.as_str();
        if let Some(count) = self.errors_by_code.get_mut(name) {
            *count += 1;
        } else if self.errors_by_code.len() < 16 {
            self.errors_by_code.insert(name, 1);
        } else {
            self.other_errors += 1;
        }
    }

    fn state_changed(&mut self, state: SourceState, mode: SourceMode, now: Instant) {
        use ConnectionState as State;
        if self.mode.is_some_and(|previous| previous != mode) {
            self.mode_changes += 1;
            self.mode_attribution = ModeAttribution::Mixed;
            self.reset_state();
        } else if self.mode_attribution == ModeAttribution::Unknown {
            self.mode_attribution = ModeAttribution::SingleObservedMode;
        }
        self.mode = Some(mode);
        self.state = Some(match state {
            SourceState::Connecting => {
                self.starts += 1;
                self.starting_at = Some(now);
                self.lost_at = None;
                self.clear_connections();
                State::Connecting
            }
            SourceState::Connected => {
                self.connected_events += 1;
                if let Some(started) = self.starting_at.take() {
                    self.startup.add(now.saturating_duration_since(started));
                }
                if let Some(lost) = self.lost_at.take() {
                    self.recovery.add(now.saturating_duration_since(lost));
                }
                State::Connected
            }
            SourceState::Reconnecting { code } => {
                self.reconnecting_events += 1;
                self.error(code);
                if self.lost_at.is_none() {
                    self.disconnects += 1;
                    self.lost_at = Some(now);
                }
                State::Reconnecting
            }
            SourceState::Switched { code, .. } => {
                self.switches += 1;
                self.error(code);
                if self.state == Some(State::Connected) {
                    self.disconnects += 1;
                    self.lost_at = Some(now);
                }
                self.clear_connections();
                State::Switched
            }
            SourceState::Error { code } => {
                self.error(code);
                if self.state == Some(State::Connected) {
                    self.disconnects += 1;
                }
                self.reset_state();
                State::Error
            }
            SourceState::Stopped => {
                self.reset_state();
                State::Stopped
            }
        });
    }

    fn reset_state(&mut self) {
        self.state = None;
        self.starting_at = None;
        self.lost_at = None;
        self.clear_connections();
    }
}

#[derive(Default, Serialize)]
struct Counts {
    session: Option<SessionState>,
    sources: Vec<Source>,
    missed_core_events: u64,
    missed_hub_events: u64,
    source_limit_events: u64,
    /// Refused sends to a source the recorder has no row for. They take no source slot.
    unknown_source_refusals: u64,
}

#[derive(Clone, Default)]
pub(crate) struct HubMeasurements(Arc<Mutex<HubCounts>>);

#[derive(Clone, Default)]
struct HubCounts {
    sources: Vec<(u64, HubSourceCounts)>,
    source_limit_events: u64,
    unknown_source_refusals: u64,
}

/// Microsecond latencies in power-of-two buckets: bucket `b` holds values below `2^b` us
/// and at least `2^(b-1)` us; the last bucket also holds every longer value.
#[derive(Clone, Default, Serialize)]
pub(crate) struct Latency {
    count: u64,
    total_us: u64,
    max_us: u64,
    log2_us: [u64; 24],
}

impl Latency {
    fn add(&mut self, elapsed: Duration) {
        let us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.count += 1;
        self.total_us = self.total_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
        self.log2_us[(u64::BITS - us.leading_zeros()).min(23) as usize] += 1;
    }
}

#[derive(Clone, Default, Serialize)]
pub(crate) struct HubSourceCounts {
    /// Payloads a source's sink queued for the hub (producer side).
    pub(crate) enqueued_payloads: u64,
    pub(crate) last_payload_unix_ms: Option<u128>,
    pub(crate) last_response_unix_ms: Option<u128>,
    pub(crate) window_rows: u64,
    pub(crate) retries: u64,
    /// The most payloads of the source waiting in the hub queue at once.
    pub(crate) peak_queued_payloads: u64,
    #[serde(skip)]
    queued_payloads: u64,
    /// From the sink queueing a payload to the hub taking it.
    pub(crate) queue_wait_us: Latency,
    /// From the sink queueing a payload to the core publishing it.
    pub(crate) publish_latency_us: Latency,
    /// Payloads the hub took from the queue (consumer side).
    pub(crate) ingress_payloads: u64,
    pub(crate) unpublished_payloads: u64,
    pub(crate) relay_enqueued: u64,
    pub(crate) attempted_sends: u64,
    pub(crate) completed_sends: u64,
    pub(crate) failed_sends: u64,
    pub(crate) planned_parts: u64,
    pub(crate) attempted_parts: u64,
    pub(crate) accepted_parts: u64,
    pub(crate) failed_parts: u64,
    #[serde(skip)]
    first_send_mode: Option<SourceMode>,
    #[serde(skip)]
    mixed_send_modes: bool,
    #[serde(skip)]
    pub(crate) departed: bool,
}

impl HubSourceCounts {
    pub(crate) fn observe_send_mode(&mut self, mode: SourceMode) {
        let first = self.first_send_mode.get_or_insert(mode);
        self.mixed_send_modes |= *first != mode;
    }

    fn send_mode(&self) -> Option<(SourceMode, bool)> {
        Some((self.first_send_mode?, self.mixed_send_modes))
    }
}

fn enabled() -> bool {
    cfg!(feature = "live-diagnostics") || std::env::var("GDV_DIAGNOSTICS").as_deref() == Ok("1")
}

fn timestamp_ms() -> Option<u128> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis())
}

impl HubMeasurements {
    pub(crate) fn response(&self, id: u64) {
        self.update(id, |row| row.last_response_unix_ms = timestamp_ms());
    }

    pub(crate) fn enabled() -> Option<Self> {
        enabled().then(Self::default)
    }

    pub(crate) fn update(&self, id: u64, change: impl FnOnce(&mut HubSourceCounts)) {
        let mut counts = self.0.lock().unwrap();
        if let Some((_, row)) = counts.sources.iter_mut().find(|(source, _)| *source == id) {
            change(row);
        } else if counts.sources.len() < 64 {
            let mut row = HubSourceCounts::default();
            change(&mut row);
            counts.sources.push((id, row));
        } else {
            counts.source_limit_events += 1;
        }
    }

    /// A sink queued a payload.
    pub(crate) fn enqueued(&self, id: u64) {
        self.update(id, |row| {
            row.enqueued_payloads += 1;
            row.last_payload_unix_ms = timestamp_ms();
            row.queued_payloads += 1;
            row.peak_queued_payloads = row.peak_queued_payloads.max(row.queued_payloads);
        });
    }

    /// The hub took a payload from the queue and published it or not.
    pub(crate) fn dequeued(&self, id: u64, queued_at: Instant, taken_at: Instant, published: bool) {
        let now = Instant::now();
        self.update(id, |row| {
            row.ingress_payloads += 1;
            row.queued_payloads = row.queued_payloads.saturating_sub(1);
            row.queue_wait_us
                .add(taken_at.saturating_duration_since(queued_at));
            if published {
                row.publish_latency_us
                    .add(now.saturating_duration_since(queued_at));
            } else {
                row.unpublished_payloads += 1;
            }
        });
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        let counts = self.0.lock().unwrap();
        counts.sources.iter().any(|(source, _)| *source == id)
    }

    fn send_mode(&self, id: u64) -> Option<(SourceMode, bool)> {
        let counts = self.0.lock().unwrap();
        let (_, row) = counts.sources.iter().find(|(source, _)| *source == id)?;
        row.send_mode()
    }

    /// A refused send to a source the hub does not list. It takes no source slot.
    pub(crate) fn refused_unknown(&self) {
        self.0.lock().unwrap().unknown_source_refusals += 1;
    }

    fn snapshot(&self) -> HubCounts {
        self.0.lock().unwrap().clone()
    }
}

impl Counts {
    fn source(&mut self, id: u64) -> Option<&mut Source> {
        if let Some(i) = self.sources.iter().position(|s| s.id == id) {
            return self.sources.get_mut(i);
        }
        if self.sources.len() == 64 {
            self.source_limit_events += 1;
            return None;
        }
        log::info!(
            "code=diagnostic_source source={id} number={}",
            self.sources.len() + 1
        );
        self.sources.push(Source {
            id,
            number: self.sources.len() + 1,
            mode_attribution: if self.missed_core_events == 0 {
                ModeAttribution::Unknown
            } else {
                ModeAttribution::Incomplete
            },
            ..Source::default()
        });
        self.sources.last_mut()
    }

    fn core(&mut self, event: CoreEvent) {
        self.core_at(event, Instant::now());
    }

    fn core_at(&mut self, event: CoreEvent, now: Instant) {
        match event {
            CoreEvent::SessionChanged { status } => self.session = Some(status.state),
            CoreEvent::SourceState { info } => {
                if let Some(row) = self.source(info.id.0) {
                    row.state_changed(info.state, info.mode, now);
                }
            }
            CoreEvent::SourceConnection {
                source_id,
                connection,
                available,
            } => {
                if let Some(row) = self.source(source_id.0) {
                    row.connection(connection, available, now);
                }
            }
            _ => {}
        }
    }

    fn hub(&mut self, event: HubEvent, measurements: &HubMeasurements) {
        match event {
            HubEvent::Published { message } => {
                if let Some(row) = message.source_tid.and_then(|id| self.source(id)) {
                    row.published += 1;
                }
            }
            HubEvent::ReplyRouted { source_id, .. } => {
                if let Some(row) = self.source(source_id) {
                    row.accepted_parts += 1;
                }
            }
            HubEvent::SendRefused { source_id, code } => {
                let observed_mode = measurements.send_mode(source_id);
                if observed_mode.is_none() && !self.sources.iter().any(|row| row.id == source_id) {
                    self.unknown_source_refusals += 1;
                } else if let Some(row) = self.source(source_id) {
                    if let Some((first, mixed)) = observed_mode {
                        row.attribute_send_mode(first, mixed);
                    }
                    row.rejected_sends += 1;
                    row.error(code);
                }
            }
        }
    }

    fn core_lagged(&mut self, n: u64) {
        self.missed_core_events += n;
        self.session = None;
        for source in &mut self.sources {
            source.reset_state();
            if source.mode_attribution != ModeAttribution::Mixed {
                source.mode_attribution = ModeAttribution::Incomplete;
            }
        }
    }

    fn hub_lagged(&mut self, n: u64) {
        self.missed_hub_events += n;
    }

    fn merge_hub_sources(&mut self, sources: Vec<(u64, HubSourceCounts)>) -> u64 {
        let mut omitted = 0;
        for (id, measurement) in sources {
            if self.sources.len() == 64 && !self.sources.iter().any(|row| row.id == id) {
                omitted += 1;
                continue;
            }
            let row = self.source(id).expect("existing or available source row");
            if let Some((first, mixed)) = measurement.send_mode() {
                row.attribute_send_mode(first, mixed);
            }
            if measurement.departed {
                row.reset_state();
                row.state = Some(ConnectionState::Stopped);
            }
            row.hub = measurement;
        }
        omitted
    }
}

fn run_number(name: &std::ffi::OsStr) -> Option<u64> {
    name.to_str()?
        .strip_prefix("run-")?
        .strip_suffix(".jsonl")?
        .parse()
        .ok()
}

fn run_path(dir: &Path, number: u64) -> std::path::PathBuf {
    dir.join(format!("run-{number:06}.jsonl"))
}

// The newest run always records. The oldest runs are removed so at most MAX_RUNS remain.
fn output(profile: &Path) -> io::Result<std::fs::File> {
    let dir = profile.join("diagnostics");
    std::fs::create_dir_all(&dir)?;
    let mut runs: Vec<u64> = std::fs::read_dir(&dir)?
        .filter_map(|entry| run_number(&entry.ok()?.file_name()))
        .collect();
    runs.sort_unstable();
    let mut next = runs.last().map_or(1, |last| last + 1);
    for &old in &runs[..runs.len().saturating_sub(MAX_RUNS - 1)] {
        // A run another program holds open stays; the new run still records.
        let _ = std::fs::remove_file(run_path(&dir, old));
    }
    loop {
        match std::fs::File::create_new(run_path(&dir, next)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => next += 1,
            result => return result,
        }
    }
}

#[cfg(test)]
fn latest_run(profile: &Path) -> String {
    let dir = profile.join("diagnostics");
    let last = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| run_number(&entry.unwrap().file_name()))
        .max()
        .expect("a recording");
    std::fs::read_to_string(run_path(&dir, last)).unwrap()
}

type Recorder = (oneshot::Sender<()>, JoinHandle<()>);

pub(super) fn start(
    profile: &Path,
    events: &broadcast::Sender<CoreEvent>,
    hub: Option<&HubHandle>,
    relay_start_error: Option<CoreErrorCode>,
) -> Option<Recorder> {
    if !enabled() {
        return None;
    }
    let measurements = hub
        .and_then(|hub| hub.measurements.clone())
        .unwrap_or_default();
    let file = output(profile)
        .map_err(|e| log::warn!("code=diagnostics_open reason={:?}", e.kind()))
        .ok()?;
    let (stop, done) = oneshot::channel();
    log::info!("code=diagnostics_start");
    let core = events.subscribe();
    let messages = hub.map(HubHandle::subscribe);
    let task = tokio::spawn(async move {
        if let Err(e) = record_with_measurements(
            tokio::fs::File::from_std(file),
            core,
            messages,
            done,
            measurements,
            relay_start_error,
            LIMITS,
        )
        .await
        {
            log::warn!("code=diagnostics_write reason={:?}", e.kind());
        }
    });
    Some((stop, task))
}

// Drain only the messages pending at shutdown. New traffic cannot hold up exit.
fn drain<T: Clone>(
    rx: &mut broadcast::Receiver<T>,
    counts: &mut Counts,
    mut apply: impl FnMut(&mut Counts, T),
    lagged: fn(&mut Counts, u64),
) {
    let mut remaining = rx.len();
    while remaining > 0 {
        match rx.try_recv() {
            Ok(event) => {
                apply(counts, event);
                remaining -= 1;
            }
            Err(broadcast::error::TryRecvError::Lagged(n)) => {
                lagged(counts, n);
                remaining = remaining.saturating_sub(n as usize);
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
async fn record(
    file: tokio::fs::File,
    core: broadcast::Receiver<CoreEvent>,
    hub: broadcast::Receiver<HubEvent>,
    done: oneshot::Receiver<()>,
) -> io::Result<()> {
    record_with_measurements(
        file,
        core,
        Some(hub),
        done,
        HubMeasurements::default(),
        None,
        LIMITS,
    )
    .await
}

async fn record_with_measurements(
    mut file: tokio::fs::File,
    mut core: broadcast::Receiver<CoreEvent>,
    mut hub: Option<broadcast::Receiver<HubEvent>>,
    mut done: oneshot::Receiver<()>,
    measurements: HubMeasurements,
    relay_start_error: Option<CoreErrorCode>,
    limits: Limits,
) -> io::Result<()> {
    use broadcast::error::RecvError;
    let start = Instant::now();
    let mut timer = tokio::time::interval(limits.period);
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut counts = Counts {
        session: Some(SessionState::default()),
        ..Counts::default()
    };
    let revision = option_env!("GDV_BUILD_REVISION")
        .filter(|s| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let logical_cpus = std::thread::available_parallelism().ok().map(|n| n.get());
    #[cfg(windows)]
    let installed_ram_bytes = windows::installed_ram_bytes();
    #[cfg(not(windows))]
    let installed_ram_bytes: Option<u64> = None;
    let mut ticks = 0u64;
    let mut periodic_lines = 0u64;
    let mut written_bytes = 0u64;
    let mut limited = false;
    let hub_available = hub.is_some();
    loop {
        let previous_session = counts.session;
        // If shutdown is already pending, drain source states before refusals.
        // Keep fair scheduling between the two feeds during normal operation.
        let result = if matches!(done.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
            tokio::select! {
                _ = &mut done => Err(RecvError::Closed),
                _ = timer.tick() => Ok(false),
                event = core.recv() => match event {
                    Ok(event) => { counts.core(event); Ok(true) }
                    Err(RecvError::Lagged(n)) => { counts.core_lagged(n); Ok(true) }
                    Err(RecvError::Closed) => Err(RecvError::Closed),
                },
                event = async {
                    match &mut hub {
                        Some(receiver) => receiver.recv().await,
                        None => std::future::pending().await,
                    }
                } => match event {
                    Ok(event) => { counts.hub(event, &measurements); Ok(true) }
                    Err(RecvError::Lagged(n)) => { counts.hub_lagged(n); Ok(true) }
                    Err(RecvError::Closed) => Err(RecvError::Closed),
                },
            }
        } else {
            Err(RecvError::Closed)
        };
        let line_phase = periodic_lines / limits.lines_per_period;
        let remaining = (limits.file_bytes - written_bytes).max(1);
        let byte_phase = u64::from((limits.file_bytes / remaining).max(1).ilog2());
        let stride = 1u64 << line_phase.max(byte_phase).min(32);
        let finish = match result {
            Ok(true) if counts.session == previous_session => continue,
            Ok(true) => false,
            Ok(false) => {
                ticks += 1;
                if !(ticks - 1).is_multiple_of(stride) {
                    continue;
                }
                false
            }
            Err(_) => {
                drain(&mut core, &mut counts, Counts::core, Counts::core_lagged);
                if let Some(hub) = &mut hub {
                    drain(
                        hub,
                        &mut counts,
                        |counts, event| counts.hub(event, &measurements),
                        Counts::hub_lagged,
                    );
                }
                true
            }
        };
        let hub = measurements.snapshot();
        let hub_rows_omitted = counts.merge_hub_sources(hub.sources);
        #[cfg(windows)]
        let current_process = windows::current_process();
        #[cfg(not(windows))]
        let current_process: Option<()> = None;
        let sample = serde_json::json!({
            "version": 2, "build": crate::logging::BUILD_VERSION,
            "build_id": crate::logging::BUILD_ID, "revision": revision,
            "elapsed_ms": start.elapsed().as_millis(), "finished": finish,
            "limit": limited,
            "sample_period_ms": limits.period.as_millis() * u128::from(stride),
            "machine": { "available_logical_cpus": logical_cpus, "installed_ram_bytes": installed_ram_bytes },
            "current_process": current_process,
            "hub_available": hub_available,
            "relay_start_error": relay_start_error,
            "hub_source_limit_events": hub.source_limit_events,
            "hub_unknown_source_refusals": hub.unknown_source_refusals,
            "hub_rows_omitted": hub_rows_omitted,
            "counts": counts
        });
        let mut line = serde_json::to_vec(&sample)?;
        line.push(b'\n');
        if !finish && written_bytes + line.len() as u64 > limits.file_bytes {
            limited = true;
            continue;
        }
        file.write_all(&line).await?;
        file.flush().await?;
        written_bytes += line.len() as u64;
        if finish {
            return Ok(());
        }
        periodic_lines += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HubMessage, SessionStatus};
    use serde_json::json;

    #[tokio::test]
    async fn relay_bind_failure_still_records_core_and_process_samples() {
        // Run the normal opt-in path without changing the environment of other tests.
        if !enabled() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .env("GDV_DIAGNOSTICS", "1")
                .args([
                    "--exact",
                    "diagnostics::tests::relay_bind_failure_still_records_core_and_process_samples",
                ])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }

        let dir = crate::temp_profile("diagnostic-relay-bind");
        let listener = std::net::TcpListener::bind((crate::relay::DEFAULT_HOST, 0)).unwrap();
        let core = crate::runtime::start(crate::CoreConfig {
            profile: Some(dir.clone()),
            relay_port: Some(listener.local_addr().unwrap().port()),
            overlay_port: Some(0),
            overlay_root: Some(dir.clone()),
            test_control_port: None,
        })
        .unwrap();
        assert_eq!(
            core.relay_status().await.unwrap_err().code,
            CoreErrorCode::PortInUse
        );
        core.shutdown().await.unwrap();

        let data = latest_run(&dir);
        std::fs::remove_dir_all(dir).unwrap();
        let last: serde_json::Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
        assert_eq!(last["finished"], true);
        assert_eq!(last["hub_available"], false);
        assert_eq!(last["relay_start_error"], "port_in_use");
        assert_eq!(last["counts"]["session"], "idle");
        #[cfg(windows)]
        assert!(last["current_process"]["private_bytes"].as_u64().unwrap() > 0);
    }

    async fn record_for(name: &str, limits: Limits, run_for: Duration) -> Vec<serde_json::Value> {
        let dir = crate::temp_profile(name);
        let file = tokio::fs::File::from_std(output(&dir).unwrap());
        let (events, core) = broadcast::channel(16);
        let (stop, done) = oneshot::channel();
        let recorder = tokio::spawn(record_with_measurements(
            file,
            core,
            None,
            done,
            HubMeasurements::default(),
            None,
            limits,
        ));
        tokio::time::sleep(run_for).await;
        events
            .send(CoreEvent::SessionChanged {
                status: SessionStatus {
                    state: SessionState::Running,
                    ..Default::default()
                },
            })
            .unwrap();
        stop.send(()).unwrap();
        recorder.await.unwrap().unwrap();
        let data = latest_run(&dir);
        std::fs::remove_dir_all(dir).unwrap();
        data.lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    #[tokio::test]
    async fn periodic_samples_are_written_before_shutdown() {
        let lines = record_for(
            "diagnostic-periodic",
            Limits {
                period: Duration::from_millis(10),
                ..LIMITS
            },
            Duration::from_millis(80),
        )
        .await;
        let (last, periodic) = lines.split_last().unwrap();
        assert!(periodic.len() >= 3, "{} periodic lines", periodic.len());
        assert!(periodic.iter().all(|line| line["finished"] == false));
        assert_eq!(periodic[0]["sample_period_ms"], 10);
        assert_eq!(last["finished"], true);
        assert_eq!(last["limit"], false);
    }

    #[tokio::test]
    async fn sample_limit_keeps_the_final_summary() {
        let lines = record_for(
            "diagnostic-sample-limit",
            Limits {
                period: Duration::from_millis(2),
                lines_per_period: 2,
                file_bytes: 1,
            },
            Duration::from_millis(40),
        )
        .await;
        // No periodic line fits in one byte; the final summary is still written.
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["finished"], true);
        assert_eq!(lines[0]["limit"], true);
        assert_eq!(lines[0]["counts"]["session"], "running");
    }

    #[tokio::test]
    async fn long_runs_double_the_sample_period() {
        let lines = record_for(
            "diagnostic-period-doubling",
            Limits {
                period: Duration::from_millis(2),
                lines_per_period: 2,
                file_bytes: LIMITS.file_bytes,
            },
            Duration::from_millis(60),
        )
        .await;
        let periods: Vec<u64> = lines
            .iter()
            .map(|line| line["sample_period_ms"].as_u64().unwrap())
            .collect();
        assert_eq!(&periods[..4], [2, 2, 4, 4]);
        assert!(periods.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[tokio::test]
    async fn the_file_budget_doubles_the_sample_period() {
        let lines = record_for(
            "diagnostic-byte-doubling",
            Limits {
                period: Duration::from_millis(2),
                lines_per_period: u64::MAX,
                file_bytes: 4096,
            },
            Duration::from_millis(120),
        )
        .await;
        let periods: Vec<u64> = lines
            .iter()
            .map(|line| line["sample_period_ms"].as_u64().unwrap())
            .collect();
        assert_eq!(periods[0], 2);
        assert!(periods.iter().any(|period| *period >= 4), "{periods:?}");
        assert!(periods.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn cumulative_counts_are_marked_mixed_after_mode_switch() {
        let now = Instant::now();
        let mut row = Source::default();
        row.state_changed(SourceState::Connected, SourceMode::Api, now);
        let first = serde_json::to_value(&row).unwrap();
        assert_eq!(first["mode_attribution"], "single_observed_mode");

        row.state_changed(SourceState::Connecting, SourceMode::Website, now);
        let second = serde_json::to_value(&row).unwrap();
        assert_eq!(second["mode"], "website");
        assert_eq!(second["mode_attribution"], "mixed");
        assert_eq!(second["mode_changes"], 1);
        assert_eq!(second["connected_events"], 1);
    }

    #[test]
    fn chat_delivery_distinguishes_ingress_from_window_and_relay() {
        let measurements = HubMeasurements::default();
        measurements.enqueued(91);
        let mut counts = Counts::default();
        counts.merge_hub_sources(measurements.snapshot().sources);
        let row = serde_json::to_value(&counts.sources[0]).unwrap();
        assert_eq!(row["hub"]["enqueued_payloads"], 1);
        assert!(row["hub"]["last_payload_unix_ms"].is_u64());
        assert_eq!(row["hub"]["window_rows"], 0);
        assert_eq!(row["hub"]["relay_enqueued"], 0);
        assert!(row["hub"]["last_response_unix_ms"].is_null());
        assert_eq!(row["hub"]["retries"], 0);
    }

    #[tokio::test]
    async fn a_quiet_response_retry_and_window_delivery_are_per_source() {
        let measurements = HubMeasurements::default();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let id = crate::SourceId(91);
        let sink = crate::SourceSink::new(id, crate::Engine::Api, 1, tx)
            .measured(Some(measurements.clone()));
        let (events, _) = broadcast::channel(16);
        let (core, _commands) = crate::CoreHandle::new(events);
        assert!(core.measurements.set(measurements.clone()).is_ok());
        sink.wait_to_retry(Duration::ZERO).await;
        sink.chat_response();
        let quiet = measurements.snapshot();
        assert_eq!(quiet.sources[0].1.retries, 1);
        assert!(quiet.sources[0].1.last_response_unix_ms.is_some());
        assert_eq!(quiet.sources[0].1.enqueued_payloads, 0);
        sink.push(json!({"chatmessage": "fixture_private_text"}));
        core.chat_row_added(id);
        measurements.enqueued(92);
        let mut counts = Counts::default();
        counts.merge_hub_sources(measurements.snapshot().sources);
        let data = serde_json::to_value(counts).unwrap();
        assert_eq!(data["sources"][0]["hub"]["window_rows"], 1);
        assert_eq!(data["sources"][1]["hub"]["window_rows"], 0);
        assert_eq!(data["sources"][1]["hub"]["retries"], 0);
        assert!(!data.to_string().contains("fixture_private_text"));
    }

    #[tokio::test]
    async fn shutdown_flushes_pending_counts_without_identifiers_or_text() {
        let dir = crate::temp_profile("diagnostic-shutdown");
        let file = tokio::fs::File::from_std(output(&dir).unwrap());
        let (events, core) = broadcast::channel(16);
        let (messages, hub) = broadcast::channel(16);
        let (stop, done) = oneshot::channel();
        let source_id = 912345678;
        events
            .send(CoreEvent::SessionChanged {
                status: SessionStatus {
                    state: SessionState::Running,
                    ..Default::default()
                },
            })
            .unwrap();
        let message = HubMessage {
            source_tid: Some(source_id),
            source_adapter_id: "fixture_private_adapter".into(),
            payload: json!({
                "chatname": "fixture_private_name", "chatmessage": "fixture_private_text",
                "url": "https://test.invalid/secret"
            }),
        };
        messages.send(HubEvent::Published { message }).unwrap();
        messages
            .send(HubEvent::ReplyRouted {
                source_id,
                adapter_id: "fixture_private_adapter".into(),
                text: "fixture_private_reply".into(),
                bot: false,
            })
            .unwrap();
        messages
            .send(HubEvent::SendRefused {
                source_id,
                code: CoreErrorCode::SourceMissing,
            })
            .unwrap();
        stop.send(()).unwrap();
        record(file, core, hub, done).await.unwrap();
        let data = latest_run(&dir);
        for value in ["fixture_private_", "secret", "912345678", "test.invalid"] {
            assert!(!data.contains(value));
        }
        let last: serde_json::Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
        assert_eq!(last["finished"], true);
        assert_eq!(last["counts"]["session"], "running");
        let row = &last["counts"]["sources"][0];
        assert_eq!(row["number"], 1);
        assert_eq!(row["published"], 1);
        assert_eq!(row["accepted_parts"], 1);
        assert_eq!(row["rejected_sends"], 1);
        assert_eq!(row["last_error"], "source_missing");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
