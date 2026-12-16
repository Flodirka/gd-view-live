use super::*;
use gdv_core::credentials::Cookie;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);
const DOCUMENT: &str = r#"
<!doctype html>
<meta charset="utf-8">
<img src="/blocked.png">
<textarea></textarea>
<script>
chrome.runtime.onMessage.addListener(request => {
    chrome.runtime.sendMessage({ delivered: request });
});
chrome.runtime.sendMessage({ started: window.fixture_document_start }, response => {
    chrome.runtime.sendMessage({ acknowledged: response });
});
document.querySelector("textarea").addEventListener("keydown", event => {
    if (event.key === "Enter") chrome.runtime.sendMessage({ sent: event.target.value });
});
</script>
"#;

struct FakeSite {
    address: String,
    blocked_asset_requested: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeSite {
    fn start() -> (Self, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/chat", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let (seen, requests) = std::sync::mpsc::channel();
        let running = Arc::new(AtomicBool::new(true));
        let blocked_asset_requested = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let running = running.clone();
            let blocked_asset_requested = blocked_asset_requested.clone();
            move || {
                while running.load(Ordering::Relaxed) {
                    if let Ok((mut stream, _)) = listener.accept() {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(1)))
                            .unwrap();
                        let mut lines = BufReader::new(&stream).lines();
                        let Some(Ok(request)) = lines.next() else {
                            continue;
                        };
                        let headers: Vec<_> = lines
                            .map_while(Result::ok)
                            .take_while(|line| !line.is_empty())
                            .collect();
                        let (body, extra) = if request.starts_with("GET /chat ") {
                            let cookie = headers
                                .iter()
                                .filter_map(|line| line.split_once(": "))
                                .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                                .map(|(_, value)| value.to_owned())
                                .unwrap_or_default();
                            let _ = seen.send(cookie);
                            (
                                DOCUMENT,
                                "Set-Cookie: renewed=fixture; Path=/; HttpOnly\r\n",
                            )
                        } else {
                            if request.starts_with("GET /blocked.png ") {
                                blocked_asset_requested.store(true, Ordering::Relaxed);
                            }
                            ("", "")
                        };
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",
                            body.len()
                        );
                    } else {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        });
        (
            Self {
                address,
                blocked_asset_requested,
                running,
                thread: Some(thread),
            },
            requests,
        )
    }
}

impl Drop for FakeSite {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

/// Deletes the WebView2 data folder of a run, also after a failed assertion.
struct DataDir(std::path::PathBuf);

impl Drop for DataDir {
    fn drop(&mut self) {
        // The browser process releases the folder shortly after the host closes.
        for _ in 0..50 {
            if !self.0.exists() || std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

async fn event_matching(
    receiver: &mut mpsc::UnboundedReceiver<PageEvent>,
    matches: impl Fn(&PageEvent) -> bool,
) -> PageEvent {
    timeout(WAIT, async {
        loop {
            let event = receiver.recv().await.expect("page closed before the event");
            if matches(&event) {
                return event;
            }
        }
    })
    .await
    .expect("page event timed out")
}

async fn command(host: &WebView2Host, page: PageId, method: &str, params: Value) -> Value {
    timeout(WAIT, host.devtools(page, method.into(), params))
        .await
        .expect("DevTools command timed out")
        .expect("DevTools command failed")
}

async fn message(receiver: &mut mpsc::UnboundedReceiver<PageEvent>, key: &str) -> Value {
    let event = event_matching(
        receiver,
        |event| matches!(event, PageEvent::Message { data, .. } if data.get(key).is_some()),
    )
    .await;
    let PageEvent::Message { data, .. } = event else {
        unreachable!()
    };
    data
}

#[tokio::test]
#[ignore = "requires Windows WebView2 Runtime and an interactive desktop"]
async fn hidden_pages_capture_send_restart_and_isolate_sessions() {
    let (site, requests) = FakeSite::start();
    let dir = DataDir(std::env::temp_dir().join(format!(
        "gdv-webview2-fixture-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    let host = WebView2Host::new(dir.0.clone());
    assert!(host.worker.lock().unwrap().is_none());
    assert!(!dir.0.exists());
    let spec = |value: &str| PageSpec {
        address: site.address.clone(),
        document_start: vec!["window.fixture_document_start = true;".into()],
        chrome_shim: true,
        cookies: vec![
            Cookie {
                name: "session".into(),
                value: value.into(),
                domain: "127.0.0.1".into(),
                path: "/".into(),
                expires: None,
                secure: false,
                http_only: true,
            },
            Cookie {
                name: "sibling".into(),
                value: value.into(),
                domain: "chat.test.invalid".into(),
                path: "/".into(),
                expires: None,
                secure: false,
                http_only: true,
            },
        ],
    };
    let (events, mut first) = mpsc::unbounded_channel();
    let page = timeout(WAIT, host.open(spec("first"), events))
        .await
        .unwrap()
        .unwrap();
    let started = message(&mut first, "started").await;
    assert_eq!(started["started"], true);
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "session=first");
    let PageEvent::CookiesChanged { cookies, .. } = event_matching(&mut first, |event| {
        matches!(event, PageEvent::CookiesChanged { .. })
    })
    .await
    else {
        unreachable!()
    };
    let mut names: Vec<_> = cookies.iter().map(|cookie| cookie.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["renewed", "session", "sibling"]);
    let callback = started["__gdv_callback"].as_u64().unwrap();
    command(
        &host,
        page,
        "Runtime.evaluate",
        json!({"expression": format!("__gdv_website_response({callback}, {{state:true,id:7}})")}),
    )
    .await;
    assert_eq!(
        message(&mut first, "acknowledged").await["acknowledged"],
        json!({"state":true,"id":7})
    );
    command(&host, page, "Runtime.evaluate",
        json!({"expression": "document.querySelector('textarea').focus(); __gdv_website_message('fixture')"})).await;
    assert_eq!(
        message(&mut first, "delivered").await["delivered"],
        "fixture"
    );
    command(
        &host,
        page,
        "Input.insertText",
        json!({"text":"first chat"}),
    )
    .await;
    command(
        &host,
        page,
        "Input.dispatchKeyEvent",
        json!({"type":"keyDown","key":"Enter","code":"Enter","windowsVirtualKeyCode":13}),
    )
    .await;
    assert_eq!(message(&mut first, "sent").await["sent"], "first chat");

    let (events, mut second) = mpsc::unbounded_channel();
    let other = timeout(WAIT, host.open(spec("second"), events))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(page, other);
    assert_eq!(message(&mut second, "started").await["started"], true);
    assert_eq!(requests.recv_timeout(WAIT).unwrap(), "session=second");
    assert!(!site.blocked_asset_requested.load(Ordering::Relaxed));

    host.inject(page, "window.fixture_injected = 42;".into())
        .await
        .unwrap();
    host.trim_memory(page).await.unwrap();
    // Page.crash terminates the renderer before replying to the command.
    let _ = timeout(
        Duration::from_secs(1),
        host.devtools(page, "Page.crash".into(), json!({})),
    )
    .await;
    event_matching(&mut first, |event| event == &PageEvent::Crashed { page }).await;
    timeout(WAIT, host.restart(page)).await.unwrap().unwrap();
    assert_eq!(message(&mut first, "started").await["started"], true);
    assert_eq!(
        command(
            &host,
            page,
            "Runtime.evaluate",
            json!({"expression":"window.fixture_injected", "returnByValue":true})
        )
        .await["result"]["value"],
        42
    );
    let restarted = requests.recv_timeout(WAIT).unwrap();
    assert!(restarted.contains("session=first"));
    assert!(restarted.contains("renewed=fixture"));
    host.close(page).await.unwrap();
    host.close(other).await.unwrap();
    assert_eq!(
        host.devtools(page, "Runtime.evaluate".into(), json!({}))
            .await
            .unwrap_err()
            .code,
        CoreErrorCode::SourceMissing
    );
}
