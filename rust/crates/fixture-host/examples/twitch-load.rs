//! Release-mode loopback load check. The stand-in runs in a child process so
//! its sockets, request history and frame generator are outside the sample.

use gdv_adapter_twitch::helix::Endpoints;
use gdv_adapter_twitch::standin::{Answers, Standin};
use gdv_adapter_twitch::{Twitch, ADAPTER_ID, MAIN_SCOPES};
use gdv_core::adapter::{AccountRole, SourceInput, SourceMode};
use gdv_core::credentials::ApiToken;
use gdv_core::handle::CoreEvent;
use gdv_core::runtime::start_with_kit;
use gdv_core::{CoreConfig, Kit, SourceState};
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::time::{interval, timeout};

const CHANNEL: &str = "test_channel";
const TOKEN: &str = "twitch-load-fixture-token";
const PER_SECOND: usize = 10;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

async fn serve(count: usize) {
    let answers = Answers {
        tokens: [(TOKEN.into(), json!({
            "client_id": "load-client", "login": CHANNEL, "user_id": "1001", "scopes": MAIN_SCOPES
        }))].into(),
        users: [(CHANNEL.into(), json!({ "id": "1001", "login": CHANNEL }))].into(),
        ..Answers::default()
    };
    let standin = Standin::start(answers.clone()).await;
    let Endpoints {
        irc,
        eventsub,
        validate,
        helix,
    } = &standin.endpoints;
    println!("{}", json!([irc, eventsub, validate, helix]));
    assert_eq!(
        std::io::stdin().lock().lines().next().unwrap().unwrap(),
        "start"
    );
    standin.set_answers(Answers {
        users_delay: Duration::from_secs(2),
        ..answers
    });

    let mut tick = interval(Duration::from_millis(100));
    for index in 0..count {
        tick.tick().await;
        let user = format!("viewer_{index}");
        standin.say(&format!(
            "@id=00000000-0000-4000-8000-{index:012};display-name={user};user-id={} :{user}!{user}@localhost PRIVMSG #{CHANNEL} :{index}-{}",
            5000 + index,
            now_ms()
        ));
    }
    // Keep the connection open while the final lookup drains.
    tokio::time::sleep(Duration::from_secs(5)).await;
}

async fn measure(seconds: usize, profile: PathBuf) {
    let count = seconds * PER_SECOND;
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["standin", &count.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let line = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let [irc, eventsub, validate, helix] = serde_json::from_str(&line).unwrap();
    let endpoints = Endpoints {
        irc,
        eventsub,
        validate,
        helix,
    };

    let kit = Kit::open(&profile);
    kit.credentials
        .set_api_token(
            ADAPTER_ID,
            AccountRole::Main,
            &ApiToken {
                access_token: TOKEN.into(),
                ..ApiToken::default()
            },
        )
        .unwrap();
    let adapter = Arc::new(Twitch::with_endpoints(kit.clone(), endpoints));
    let config = CoreConfig {
        profile: Some(profile.clone()),
        relay_port: Some(0),
        overlay_port: Some(0),
        overlay_root: Some(profile),
        test_control_port: None,
    };
    let core = start_with_kit(config, kit, vec![adapter]).unwrap();
    let mut events = core.subscribe();
    let id = core
        .source_start(
            ADAPTER_ID,
            SourceMode::Api,
            SourceInput::Username(CHANNEL.into()),
        )
        .await
        .unwrap();
    timeout(Duration::from_secs(10), async {
        loop {
            if let CoreEvent::SourceState { info } = events.recv().await.unwrap() {
                if info.id == id && info.state == SourceState::Connected {
                    break;
                }
            }
        }
    })
    .await
    .expect("Twitch source did not connect");
    let mut latency = Vec::with_capacity(count);
    let mut first_sent = None;
    let mut last_sent = 0;
    let mut max_send_gap_ms = 0;
    println!("load start: {count} messages at {PER_SECOND} per second");
    let start = Instant::now();
    writeln!(child.stdin.take().unwrap(), "start").unwrap();

    let delivery = timeout(Duration::from_secs(seconds as u64 + 10), async {
        while latency.len() < count {
            if let CoreEvent::Message { source_id, payload } = events.recv().await.unwrap() {
                assert_eq!(source_id, Some(id.0));
                let (index, sent) = payload["chatmessage"]
                    .as_str()
                    .unwrap()
                    .split_once('-')
                    .unwrap();
                assert_eq!(
                    index.parse::<usize>().unwrap(),
                    latency.len(),
                    "capture order"
                );
                let sent: u64 = sent.parse().unwrap();
                if last_sent != 0 {
                    max_send_gap_ms = max_send_gap_ms.max(sent.saturating_sub(last_sent));
                }
                first_sent.get_or_insert(sent);
                last_sent = sent;
                latency.push(now_ms().saturating_sub(sent));
                if latency.len().is_multiple_of(1000) {
                    println!("received {} of {count}", latency.len());
                }
            }
        }
    })
    .await;
    let elapsed = start.elapsed().as_secs_f64();
    let extra = timeout(Duration::from_millis(1200), async {
        loop {
            if let CoreEvent::Message { .. } = events.recv().await.unwrap() {
                break;
            }
        }
    })
    .await;
    core.shutdown().await.unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        delivery.is_ok(),
        "received {} of {count} captures",
        latency.len()
    );
    assert!(extra.is_err(), "extra capture after the last message");
    let send_span = (last_sent - first_sent.unwrap()) as f64 / 1000.0;
    let send_rate = (count - 1) as f64 / send_span;
    assert!((9.9..=10.1).contains(&send_rate), "send rate {send_rate}");
    assert!(max_send_gap_ms < 1000, "send gap {max_send_gap_ms} ms");
    latency.sort_unstable();
    let quantile = |percent: usize| latency[(count * percent).div_ceil(100) - 1];
    println!(
        "{}",
        json!({
            "received": latency.len(), "elapsed_seconds": elapsed,
            "send_span_seconds": send_span, "send_rate": send_rate, "max_send_gap_ms": max_send_gap_ms,
            "p50_ms": quantile(50), "p95_ms": quantile(95), "p99_ms": quantile(99), "max_ms": quantile(100)
        })
    );
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(
        args.len(),
        2,
        "usage: twitch-load <seconds> <clean-profile-dir>"
    );
    if args[0] == "standin" {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(serve(args[1].parse().unwrap()));
    } else {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let seconds = args[0].parse().unwrap();
        assert!(seconds > 0);
        runtime.block_on(measure(seconds, PathBuf::from(&args[1])));
    }
}
