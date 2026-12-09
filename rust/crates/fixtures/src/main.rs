//! gdv-fixtures — the T146 contract fixture runner.
//!
//!   gdv-fixtures validate [--schema-dir <dir>]
//!   gdv-fixtures run  --target electron --app <dir> [--electron <exe>]
//!                     [--cdp-port N] [--relay-port N] [--fixtures <dir>]
//!                     [--filter <name>] [--keep-profile]
//!   gdv-fixtures run  --target rust ...        (stub: target not implemented)
//!   gdv-fixtures record --target electron ...  (writes observed frames into expect)
//!
//! The runner is black-box: it talks to the engine only through the relay
//! WebSocket (B1) and the test-control port (CDP Runtime.evaluate against the
//! same functions the capture listener and the command handler call).

mod cdp;
mod fixture;
mod relay;
mod rust_target;
mod schema;
mod target;

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Instant;

const DEFAULT_SCHEMA_DIR: &str = "contract/schema";
const DEFAULT_FIXTURES_DIR: &str = "contract/fixtures";
const DEFAULT_CDP_PORT: u16 = 9223;
const DEFAULT_RELAY_PORT: u16 = 13003;

struct Args {
    mode: String,
    target: Option<String>,
    app: Option<PathBuf>,
    electron: Option<PathBuf>,
    core: Option<PathBuf>,
    cdp_port: u16,
    test_control_port: Option<u16>,
    relay_port: u16,
    schema_dir: PathBuf,
    fixtures_dir: PathBuf,
    filter: Option<String>,
    keep_profile: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or_else(usage)?;
    let mut parsed = Args {
        mode,
        target: None,
        app: None,
        electron: None,
        core: None,
        cdp_port: DEFAULT_CDP_PORT,
        test_control_port: None,
        relay_port: DEFAULT_RELAY_PORT,
        schema_dir: PathBuf::from(DEFAULT_SCHEMA_DIR),
        fixtures_dir: PathBuf::from(DEFAULT_FIXTURES_DIR),
        filter: None,
        keep_profile: false,
    };
    while let Some(flag) = args.next() {
        let mut take = |name: &str| -> Result<String, String> {
            args.next().ok_or_else(|| format!("{name} needs a value"))
        };
        match flag.as_str() {
            "--target" => parsed.target = Some(take("--target")?),
            "--app" => parsed.app = Some(PathBuf::from(take("--app")?)),
            "--electron" => parsed.electron = Some(PathBuf::from(take("--electron")?)),
            "--core" => parsed.core = Some(PathBuf::from(take("--core")?)),
            "--test-control-port" => {
                parsed.test_control_port = Some(
                    take("--test-control-port")?
                        .parse()
                        .map_err(|e| format!("--test-control-port: {e}"))?,
                )
            }
            "--cdp-port" => {
                parsed.cdp_port = take("--cdp-port")?
                    .parse()
                    .map_err(|e| format!("--cdp-port: {e}"))?
            }
            "--relay-port" => {
                parsed.relay_port = take("--relay-port")?
                    .parse()
                    .map_err(|e| format!("--relay-port: {e}"))?
            }
            "--schema-dir" => parsed.schema_dir = PathBuf::from(take("--schema-dir")?),
            "--fixtures" => parsed.fixtures_dir = PathBuf::from(take("--fixtures")?),
            "--filter" => parsed.filter = Some(take("--filter")?),
            "--keep-profile" => parsed.keep_profile = true,
            other => return Err(format!("unknown flag '{other}'\n{}", usage())),
        }
    }
    Ok(parsed)
}

fn usage() -> String {
    "usage: gdv-fixtures <validate|run|record> [--target electron|rust] --app <dir>\n       [--electron <exe>] [--core <exe>] [--cdp-port N] [--test-control-port N]\n       [--relay-port N] [--schema-dir <dir>] [--fixtures <dir>] [--filter <name>]\n       [--keep-profile]"
        .to_string()
}

fn collect_fixture_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    let mut paths: Vec<_> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            files.extend(collect_fixture_files(&path)?);
        } else if path.extension().map(|e| e == "json").unwrap_or(false) {
            files.push(path);
        }
    }
    Ok(files)
}

/// Validate the contract schemas and their examples; always runs first.
fn run_validate(schema_dir: &Path) -> Result<bool, String> {
    let report = schema::validate_schemas(schema_dir)?;
    for error in &report.errors {
        target::println_now(&format!("SCHEMA ERROR {error}"));
    }
    target::println_now(&format!(
        "schemas: {} checked, {} example(s), {} error(s)",
        report.schemas,
        report.examples,
        report.errors.len()
    ));
    Ok(report.errors.is_empty())
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    match args.mode.as_str() {
        "validate" => match run_validate(&args.schema_dir) {
            Ok(true) => {}
            Ok(false) => std::process::exit(1),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        },
        "run" | "record" => {
            let recording = args.mode == "record";
            let code = run_suite(&args, recording);
            std::process::exit(code);
        }
        other => {
            eprintln!("unknown mode '{other}'\n{}", usage());
            std::process::exit(2);
        }
    }
}

fn run_suite(args: &Args, recording: bool) -> i32 {
    // Schemas validate before any fixture runs.
    if let Err(error) = run_validate(&args.schema_dir) {
        eprintln!("{error}");
        return 1;
    }

    let files = match collect_fixture_files(&args.fixtures_dir) {
        Ok(files) => files,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let files: Vec<PathBuf> = files
        .into_iter()
        .filter(|path| {
            args.filter
                .as_ref()
                .map(|needle| path.to_string_lossy().contains(needle.as_str()))
                .unwrap_or(true)
        })
        .collect();
    if files.is_empty() {
        eprintln!("no fixture files under {}", args.fixtures_dir.display());
        return 1;
    }

    let mut fixtures = Vec::new();
    for path in &files {
        match fixture::parse(path) {
            Ok(fx) if fx.target.is_none() || fx.target == args.target => fixtures.push(fx),
            Ok(_) => {}
            Err(error) => {
                eprintln!("{error}");
                return 1;
            }
        }
    }

    if fixtures.is_empty() {
        eprintln!("no applicable fixtures for the selected target");
        return 1;
    }

    match args.target.as_deref() {
        Some("electron") => run_electron_suite(args, fixtures, recording),
        Some("rust") => run_rust_suite(args, fixtures, recording),
        other => {
            eprintln!(
                "--target must be 'electron' or 'rust', got '{}'\n{}",
                other.unwrap_or("(none)"),
                usage()
            );
            2
        }
    }
}

fn run_electron_suite(args: &Args, mut fixtures: Vec<fixture::Fixture>, recording: bool) -> i32 {
    let started = Instant::now();
    let app_dir = match &args.app {
        Some(dir) => dir.clone(),
        None => {
            eprintln!("--app <dir> is required for the electron target");
            return 2;
        }
    };
    target::println_now("launching the app (electron target)...");
    let mut target_app = match target::ElectronTarget::launch(
        &app_dir,
        args.electron.as_deref(),
        args.cdp_port,
        args.relay_port,
        args.keep_profile,
    ) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let room = match target_app.read_room() {
        Ok(room) => room,
        Err(error) => {
            eprintln!("{error}");
            let _ = target_app.cleanup(args.keep_profile);
            return 1;
        }
    };
    if let Err(error) = target_app.snapshot_settings() {
        eprintln!("{error}");
        let _ = target_app.cleanup(args.keep_profile);
        return 1;
    }
    if let Err(error) = target_app.ensure_engine_state() {
        eprintln!("{error}");
        let _ = target_app.cleanup(args.keep_profile);
        return 1;
    }
    if let Err(error) = target_app.install_send_recorder() {
        eprintln!("{error}");
        let _ = target_app.cleanup(args.keep_profile);
        return 1;
    }
    let state = target_app.state().unwrap_or(Value::Null);
    target::println_now(&format!(
        "app ready: room={room} state={} cdp-port={} profile={}",
        state,
        target_app.cdp_port,
        target_app.profile_dir.display()
    ));

    let mut passed = 0usize;
    let mut failed = 0usize;
    for fx in fixtures.iter_mut() {
        let result = match fixture::run(fx, &mut target_app, recording) {
            Ok(result) => result,
            Err(error) => {
                target::println_now(&format!("FAIL {} (runner error: {error})", fx.name));
                failed += 1;
                continue;
            }
        };
        fixture::print_result(&fx.name, &result);
        if result.passed {
            passed += 1;
        } else {
            failed += 1;
        }
        // A failed fixture is not written back: its frames are not a reference.
        if recording && result.passed {
            if let Err(error) = fixture::write_fixture(fx) {
                target::println_now(&format!(
                    "record: could not write {}: {error}",
                    fx.path.display()
                ));
            }
        }
    }

    let elapsed = started.elapsed();
    let verdict = if failed == 0 { "OK" } else { "FAILURES" };
    target::println_now(&format!(
        "summary: {}/{} fixtures pass ({}), suite took {:.1}s",
        passed,
        passed + failed,
        verdict,
        elapsed.as_secs_f64()
    ));
    if recording {
        target::println_now("record mode: empty expect/expect_response/expect_send frames of passing fixtures were written back; review each recorded fixture by hand and move volatile fields into ignore.");
    }
    let cleanup = target_app.cleanup(args.keep_profile);
    if let Err(error) = cleanup {
        eprintln!("cleanup: {error}");
    }
    if failed == 0 {
        0
    } else {
        1
    }
}

fn run_rust_suite(args: &Args, mut fixtures: Vec<fixture::Fixture>, recording: bool) -> i32 {
    use crate::target::FixtureTarget;
    let started = Instant::now();
    let core = match rust_target::locate_core(args.core.as_deref()) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let app_dir = match &args.app {
        Some(dir) => dir.clone(),
        None => PathBuf::from("app"),
    };
    let control_port = args.test_control_port.unwrap_or(args.cdp_port);
    target::println_now(&format!(
        "launching gdv-core (rust target): {} cdp-port={} relay-port={}",
        core.display(),
        control_port,
        args.relay_port
    ));
    let mut target_app = match rust_target::RustTarget::launch(
        &core,
        &app_dir,
        args.relay_port,
        control_port,
        args.keep_profile,
    ) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("{error}");
            return 1;
        }
    };
    let state = match target_app.state() {
        Ok(state) => state,
        Err(error) => {
            eprintln!("{error}");
            let _ = target_app.cleanup(args.keep_profile);
            return 1;
        }
    };
    let room = target_app.room.clone();
    target::println_now(&format!(
        "core ready: room={room} state={state} profile={}",
        target_app.profile_dir.display()
    ));

    let mut passed = 0usize;
    let mut failed = 0usize;
    for fx in fixtures.iter_mut() {
        let result = match fixture::run(fx, &mut target_app, recording) {
            Ok(result) => result,
            Err(error) => {
                target::println_now(&format!("FAIL {} (runner error: {error})", fx.name));
                failed += 1;
                continue;
            }
        };
        fixture::print_result(&fx.name, &result);
        if result.passed {
            passed += 1;
        } else {
            failed += 1;
        }
        if recording && result.passed {
            if let Err(error) = fixture::write_fixture(fx) {
                target::println_now(&format!(
                    "record: could not write {}: {error}",
                    fx.path.display()
                ));
            }
        }
    }

    let elapsed = started.elapsed();
    let verdict = if failed == 0 { "OK" } else { "FAILURES" };
    target::println_now(&format!(
        "summary: {}/{} fixtures pass ({}), suite took {:.1}s",
        passed,
        passed + failed,
        verdict,
        elapsed.as_secs_f64()
    ));
    if let Err(error) = target_app.cleanup(args.keep_profile) {
        eprintln!("cleanup: {error}");
    }
    if failed == 0 {
        0
    } else {
        1
    }
}
