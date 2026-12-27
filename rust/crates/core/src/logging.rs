//! `log` facade with one file logger in the Rust profile folder.
//!
//! Connection logs contain fixed codes and numbers only.

use log::{LevelFilter, Log, Metadata, Record};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

/// Package identity shared by the startup log and local diagnostic samples.
pub const BUILD_VERSION: &str = match option_env!("GDV_BUILD_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};
pub const BUILD_ID: Option<&str> = option_env!("GDV_BUILD_ID");

/// Zero means no HTTP response status was available.
pub(crate) fn http_status(error: &crate::CoreError) -> u64 {
    error.data["status"]
        .as_u64()
        .filter(|s| (100..=599).contains(s))
        .unwrap_or(0)
}

struct FileLogger {
    file: Mutex<Option<std::fs::File>>,
    min_level: LevelFilter,
}

impl Log for FileLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        // HTTP clients and browser dependencies can log request URLs.
        metadata.level() <= self.min_level && metadata.target().starts_with("gdv_")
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

/// One log line as `CoreHandle` reports it. Codes and numbers only, as the
/// writer above puts them in the file.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LogEntry {
    /// The stamp the writer wrote, in seconds since the Unix epoch.
    pub stamp: u64,
    /// `ERROR`, `WARN`, `INFO`, `DEBUG` or `TRACE`.
    pub level: String,
    pub message: String,
}

/// Read the last `limit` lines of the profile log, oldest first. A missing log
/// file reads as no lines.
pub fn tail(profile: &Path, limit: usize) -> Vec<LogEntry> {
    let Ok(text) = fs::read_to_string(profile.join("gdv-core.log")) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(limit);
    lines[start..]
        .iter()
        .map(|line| {
            let mut parts = line.splitn(3, ' ');
            LogEntry {
                stamp: parts
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0),
                level: parts.next().unwrap_or_default().to_string(),
                message: parts.next().unwrap_or_default().to_string(),
            }
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logger_writes_to_profile_and_keeps_codes_only() {
        let profile = crate::settings::temp_profile("logging-test");
        let _ = fs::remove_dir_all(&profile);
        fs::create_dir_all(&profile).unwrap();
        // One logger instance, not the global one: other tests own that.
        let logger = FileLogger {
            file: Mutex::new(Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(profile.join("gdv-core.log"))
                    .unwrap(),
            )),
            min_level: LevelFilter::Info,
        };
        logger.log(
            &Record::builder()
                .target("gdv_core::runtime")
                .level(log::Level::Error)
                .args(format_args!("code=port_in_use data={{\"port\":3003}}"))
                .build(),
        );
        logger.log(
            &Record::builder()
                .target("external_http_client")
                .level(log::Level::Warn)
                .args(format_args!("https://example.invalid/private"))
                .build(),
        );
        let text = fs::read_to_string(profile.join("gdv-core.log")).unwrap();
        assert!(!text.contains("private"));
        assert!(text.contains("port_in_use"));
        assert!(text.contains("3003"));
        let _ = fs::remove_dir_all(&profile);
    }

    #[test]
    fn tail_reads_the_last_lines_and_a_missing_file_is_empty() {
        let profile = crate::settings::temp_profile("logging-tail");
        let _ = fs::remove_dir_all(&profile);
        assert!(tail(&profile, 10).is_empty());
        // The global logger can be installed once per process, so the reader is
        // checked against a file written the same way the writer writes it.
        fs::create_dir_all(&profile).unwrap();
        fs::write(
            profile.join("gdv-core.log"),
            "1 INFO code=first\n2 ERROR code=second\n",
        )
        .unwrap();
        let entries = tail(&profile, 1);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].level, "ERROR");
        assert_eq!(entries[0].message, "code=second");
        assert_eq!(tail(&profile, 10).len(), 2);
        let _ = fs::remove_dir_all(&profile);
    }
}
