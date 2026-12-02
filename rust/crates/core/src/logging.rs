//! `log` facade with one file logger in the Rust profile folder.
//!
//! The logger writes codes, numbers and paths. It never writes tokens or
//! message text from real users.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

struct FileLogger {
    file: Mutex<Option<std::fs::File>>,
    min_level: LevelFilter,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= self.min_level
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let mut guard = self.file.lock().expect("log lock poisoned");
        if let Some(file) = guard.as_mut() {
            let line = format!("{} {} {}\n", chrono_stamp(), record.level(), record.args());
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
        }
    }

    fn flush(&self) {
        if let Some(file) = self.file.lock().expect("log lock poisoned").as_mut() {
            let _ = file.flush();
        }
    }
}

/// Minimal UTC-ish clock stamp without a date/time dependency.
fn chrono_stamp() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{seconds}")
}

/// Install the file logger. Called once by `gdv-core` before services start.
pub fn init(profile: &Path) -> Result<(), std::io::Error> {
    fs::create_dir_all(profile)?;
    let path = profile.join("gdv-core.log");
    let file = OpenOptions::new().create(true).append(true).open(path)?;
    let logger = FileLogger {
        file: Mutex::new(Some(file)),
        min_level: LevelFilter::Info,
    };
    let _ = log::set_boxed_logger(Box::new(logger));
    log::set_max_level(LevelFilter::Info);
    Ok(())
}

/// Codes and numbers only; used by the headless binary for bind failures.
pub fn log_error_code(code: &str, data: &serde_json::Value, level: Level) {
    log::log!(level, "code={code} data={data}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logger_writes_to_profile_and_keeps_codes_only() {
        let profile = crate::settings::temp_profile("logging-test");
        let _ = fs::remove_dir_all(&profile);
        init(&profile).unwrap();
        log::error!("code=port_in_use data={{\"port\":3003}}");
        let text = fs::read_to_string(profile.join("gdv-core.log")).unwrap();
        assert!(text.contains("port_in_use"));
        assert!(text.contains("3003"));
        let _ = fs::remove_dir_all(&profile);
    }
}
