// WebView2 probe: opens hidden pages (capture windows) and, with --ui, one visible web chat panel.
// Usage: webview-probe [--ui] [--low] [--hide] [url ...]
// --low sets the WebView2 memory target to Low on the hidden pages.
// --hide makes the page itself invisible (no frames drawn) and turns off background throttling,
// like Electron's show:false with backgroundThrottling:false.
// Each hidden page counts the elements added to it and appends the count to %TEMP%\webview-probe.log,
// so a run proves that chat still arrives while the page is hidden.
#![windows_subsystem = "windows"]

use std::io::Write;

use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{MemoryUsageLevel, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

const COUNTER: &str = r#"(function(){let n=0,sent=0;new MutationObserver(function(list){
for(const r of list)n+=r.addedNodes.length;if(n-sent>=50){sent=n;window.ipc.postMessage(location.host+' '+n);}})
.observe(document,{subtree:true,childList:true});})();"#;

const NO_THROTTLE: &str = "--disable-background-timer-throttling --disable-renderer-backgrounding --disable-backgrounding-occluded-windows";

fn log_line(line: &str) {
    let path = std::env::temp_dir().join("webview-probe.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0), line);
    }
}

const CHAT_HTML: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>
body{margin:0;background:#110e16;color:#faf1cc;font:14px system-ui}
header{height:40px;background:#19141f;color:#c9bd9a;display:flex;align-items:center;padding:0 12px;font-size:13px}
#list{overflow-y:auto;height:calc(100vh - 40px)}
.m{padding:4px 12px}.u{font-weight:700;font-size:13px;color:#ee9a3a}
</style></head><body><header>Web UI in WebView2</header><div id="list"></div><script>
const list=document.getElementById('list');
function add(u,t){const d=document.createElement('div');d.className='m';d.innerHTML='<div class="u"></div><div></div>';
d.firstChild.textContent=u;d.lastChild.textContent=t;list.appendChild(d);if(list.children.length>300)list.firstChild.remove();
list.scrollTop=list.scrollHeight;}
for(let i=0;i<20;i++)add('viewer'+i,'Test message '+i);
</script></body></html>"#;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ui = args.iter().any(|a| a == "--ui");
    let low = args.iter().any(|a| a == "--low");
    let hide = args.iter().any(|a| a == "--hide");
    let fake: Option<u32> = args.iter().position(|a| a == "--fake").and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok());
    let urls: Vec<&String> = args.iter().filter(|a| a.starts_with("http")).collect();

    // --fake N: the Rust side pushes N test messages per second into the web UI, like a backend would.
    let event_loop = EventLoopBuilder::<u64>::with_user_event().build();
    if let Some(rate) = fake {
        let proxy = event_loop.create_proxy();
        std::thread::spawn(move || {
            let pause = std::time::Duration::from_secs_f64(1.0 / rate.max(1) as f64);
            let mut n = 0u64;
            while proxy.send_event(n).is_ok() {
                n += 1;
                std::thread::sleep(pause);
            }
        });
    }
    let mut keep = Vec::new();
    for url in urls {
        let window = WindowBuilder::new().with_title("capture").with_visible(false).build(&event_loop).expect("window");
        let mut builder = WebViewBuilder::new()
            .with_url(url.as_str())
            .with_initialization_script(COUNTER)
            .with_ipc_handler(|request| log_line(request.body()));
        if hide {
            builder = builder.with_visible(false).with_additional_browser_args(NO_THROTTLE);
        }
        let webview = builder.build(&window).expect("webview");
        if low {
            webview.set_memory_usage_level(MemoryUsageLevel::Low).ok();
        }
        keep.push((window, webview));
    }
    if ui {
        let window = WindowBuilder::new()
            .with_title("GD View Live - WebView2 spike")
            .with_inner_size(tao::dpi::LogicalSize::new(420.0, 720.0))
            .build(&event_loop)
            .expect("window");
        let webview = WebViewBuilder::new().with_html(CHAT_HTML).build(&window).expect("webview");
        keep.push((window, webview));
    }

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(n) => {
                if let Some((_, view)) = keep.last() {
                    let _ = view.evaluate_script(&format!("add('viewer{}','Test message {} with some words so the line wraps in a narrow panel')", n % 97, n));
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}
