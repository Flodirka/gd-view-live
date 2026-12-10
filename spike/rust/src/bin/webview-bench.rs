#![windows_subsystem = "windows"]

use std::io::Write;
use std::time::{Duration, Instant};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::WindowBuilder;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, WebResourceRequestedEventHandler};
use windows_core::{w, Interface};
use wry::{
    MemoryUsageLevel, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
};

const SHIM: &str = r#"
(() => {
    let messages = 0, events = 0, deletions = 0;
    const settings = {disableAutoLiveYoutube: true};
    window.ninjafy = true;
    window.chrome.runtime = {
        id: "gdv-bench",
        onMessage: {addListener() {}},
        sendMessage(id, request, callback) {
            if (request.message?.event || request.message?.hasDonation) events++;
            else if (request.message?.chatmessage) messages++;
            if (request.delete) deletions++;
            if (callback) queueMicrotask(() => callback({state: true, settings}));
        }
    };
    const twitch = location.hostname === "www.twitch.tv";
    const selector = twitch ? ".chat-line__message" : "yt-live-chat-text-message-renderer";
    setInterval(() => {
        window.ipc.postMessage([twitch ? "twitch" : "youtube", messages, events, document.querySelectorAll(selector).length, deletions].join(" "));
    }, 5000);
})();
"#;

fn capture_script(platform: &str) -> String {
    let (source, host, path) = match platform {
        "twitch" => (
            include_str!("../../../../app/sources/twitch.js"),
            "www.twitch.tv",
            "/popout/",
        ),
        _ => (
            include_str!("../../../../app/sources/youtube.js"),
            "www.youtube.com",
            "/live_chat",
        ),
    };
    // Keep chat parsing, with inert responses in place of upstream enrichment.
    let script = source
        .replace("https://api.socialstream.ninja/twitch/avatar?", "data:,?")
        .replace("https://api.socialstream.ninja/twitch/viewers?", "data:,0#")
        .replace("https://api.socialstream.ninja/twitch/?", "data:,#")
        .replace(
            "https://api.socialstream.ninja/youtube/channel_info?",
            "data:application/json,{}#",
        )
        .replace(
            "https://api.socialstream.ninja/youtube/viewers?",
            "data:application/json,{}#",
        );
    assert!(!script.contains("socialstream.ninja") && !script.contains("vdo.ninja"));
    format!(
        "if (window === window.top && location.hostname === '{host}' && location.pathname.startsWith('{path}')) {{\n{SHIM}\n{script}\n}}"
    )
}

fn restrict_requests(view: &WebView, flags: &[String]) -> windows_core::Result<()> {
    let browser = view.webview();
    let filters = browser.cast::<ICoreWebView2_22>()?;
    let add_filter = |url, context| unsafe {
        filters.AddWebResourceRequestedFilterWithRequestSourceKinds(
            url,
            context,
            COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
        )
    };
    for domain in [
        w!("*://socialstream.ninja/*"),
        w!("*://*.socialstream.ninja/*"),
        w!("*://vdo.ninja/*"),
        w!("*://*.vdo.ninja/*"),
    ] {
        add_filter(domain, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?;
    }
    for (flag, context) in [
        ("--no-images", COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE),
        ("--no-media", COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA),
        ("--no-fonts", COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT),
    ] {
        if flags.iter().any(|arg| arg == flag) {
            add_filter(w!("*"), context)?;
        }
    }
    let environment = view.environment();
    let mut token = 0;
    unsafe {
        browser.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let empty = environment.CreateWebResourceResponse(
                        None,
                        204,
                        w!("No Content"),
                        w!(""),
                    )?;
                    args.SetResponse(&empty)?;
                }
                Ok(())
            })),
            &mut token,
        )
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let flags: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| flags.iter().any(|arg| arg == flag);
    let dir = std::path::PathBuf::from(std::env::var("GDV_T158_RUN_DIR")?);
    let log_path = dir.join("capture.log");
    let mut browser_args = vec![
        "--disable-background-timer-throttling",
        "--disable-renderer-backgrounding",
        "--disable-backgrounding-occluded-windows",
    ];
    if has("--no-gpu") {
        browser_args.extend(["--disable-gpu", "--disable-software-rasterizer"]);
    }
    let cleanup = has("--cleanup");
    let shared = has("--shared");
    let event_loop = EventLoop::new();
    let mut windows = Vec::new();
    let mut views: Vec<WebView> = Vec::new();
    for (platform, variable) in [
        ("twitch", "GDV_T158_TWITCH_URL"),
        ("youtube", "GDV_T158_YOUTUBE_URL"),
    ] {
        let window = WindowBuilder::new()
            .with_visible(false)
            .build(&event_loop)?;
        let mut context = WebContext::new(Some(dir.join(platform)));
        let mut builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_visible(false)
            .with_additional_browser_args(browser_args.join(" "))
            .with_initialization_script(&capture_script(platform))
            .with_ipc_handler({
                let path = log_path.clone();
                move |request| {
                    let body = request.body();
                    let fields: Vec<_> = body.split_ascii_whitespace().collect();
                    if fields.len() != 5
                        || fields[0] != platform
                        || !fields[1..].iter().all(|value| value.parse::<u64>().is_ok())
                    {
                        return;
                    }
                    if let Ok(mut log) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                    {
                        let time = std::time::UNIX_EPOCH
                            .elapsed()
                            .unwrap_or_default()
                            .as_secs();
                        let _ = writeln!(log, "{time} {body}");
                    }
                }
            });
        if shared {
            if let Some(first) = views.first() {
                builder = builder.with_environment(first.environment());
            }
        }
        let view = builder.build(&window)?;
        restrict_requests(&view, &flags)?;
        if has("--low") {
            view.set_memory_usage_level(MemoryUsageLevel::Low)?;
        }
        view.load_url(&std::env::var(variable)?)?;
        views.push(view);
        windows.push(window);
    }
    let interval = Duration::from_secs(30);
    let mut next = Instant::now() + interval;
    event_loop.run(move |event, _, flow| {
        let _keep_alive = &windows;
        if cleanup
            && matches!(
                event,
                Event::NewEvents(StartCause::ResumeTimeReached { .. })
            )
        {
            next = Instant::now() + interval;
            for view in &views {
                unsafe {
                    view.webview()
                        .CallDevToolsProtocolMethod(
                            w!("HeapProfiler.collectGarbage"),
                            w!("{}"),
                            &CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                                |result, _| result,
                            )),
                        )
                        .expect("collectGarbage request");
                }
            }
        }
        *flow = if cleanup {
            ControlFlow::WaitUntil(next)
        } else {
            ControlFlow::Wait
        };
    });
}

fn main() {
    if let Err(error) = run() {
        if let Ok(dir) = std::env::var("GDV_T158_RUN_DIR") {
            let _ = std::fs::write(
                std::path::Path::new(&dir).join("probe-error.txt"),
                error.to_string(),
            );
        }
        std::process::exit(1);
    }
}
