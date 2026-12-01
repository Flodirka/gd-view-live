// Stream panel spike: native Slint window, Twitch chat read in Rust, no browser.
// Usage: chat-panel [--twitch <channel>] [--fake <messages per second>]
// Renderer: set SLINT_BACKEND=winit-software or winit-femtovg to compare.
#![windows_subsystem = "windows"]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use slint::{Color, Model, ModelRc, VecModel};

slint::slint! {
    import { ListView } from "std-widgets.slint";

    export struct ChatRow { user: string, text: string, color: color }

    export component MainWindow inherits Window {
        title: "GD View Live - Rust spike";
        preferred-width: 420px;
        preferred-height: 720px;
        background: #110e16;
        in property <[ChatRow]> rows;
        in property <string> status;

        public function scroll-to-end() {
            list.viewport-y = min(0px, list.visible-height - list.viewport-height);
        }

        VerticalLayout {
            Rectangle {
                height: 40px;
                background: #19141f;
                Text {
                    x: 12px;
                    text: root.status;
                    color: #c9bd9a;
                    font-size: 13px;
                    vertical-alignment: center;
                }
            }
            list := ListView {
                for row in root.rows : VerticalLayout {
                    padding-left: 12px;
                    padding-right: 12px;
                    padding-top: 4px;
                    padding-bottom: 4px;
                    Text { text: row.user; color: row.color; font-size: 13px; font-weight: 700; }
                    Text { text: row.text; color: #faf1cc; font-size: 14px; wrap: word-wrap; }
                }
            }
        }
    }
}

const MAX_ROWS: usize = 300;

struct Incoming {
    user: String,
    text: String,
    color: Option<(u8, u8, u8)>,
}

// Delivers messages to the UI thread in batches: one wake-up per batch, no polling timer.
#[derive(Clone)]
struct Feed {
    tx: Sender<Incoming>,
    rx: Arc<Mutex<Receiver<Incoming>>>,
    pending: Arc<AtomicBool>,
    ui: slint::Weak<MainWindow>,
}

impl Feed {
    fn push(&self, message: Incoming) {
        if self.tx.send(message).is_err() || self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let rx = self.rx.clone();
        let pending = self.pending.clone();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            pending.store(false, Ordering::Release);
            let rows = ui.get_rows();
            let Some(model) = rows.as_any().downcast_ref::<VecModel<ChatRow>>() else { return };
            for m in rx.lock().unwrap().try_iter() {
                let (r, g, b) = m.color.unwrap_or_else(|| name_color(&m.user));
                model.push(ChatRow { user: m.user.into(), text: m.text.into(), color: Color::from_rgb_u8(r, g, b) });
            }
            let extra = model.row_count().saturating_sub(MAX_ROWS);
            for _ in 0..extra {
                model.remove(0);
            }
            ui.invoke_scroll_to_end();
        });
    }
}

fn name_color(name: &str) -> (u8, u8, u8) {
    const PALETTE: [(u8, u8, u8); 4] = [(0xee, 0x9a, 0x3a), (0xee, 0x83, 0x89), (0x6e, 0x8b, 0xef), (0x3f, 0xa3, 0x7a)];
    let hash = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

fn parse_hex(value: &str) -> Option<(u8, u8, u8)> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

// Reads one IRC line with Twitch tags into a chat message.
fn parse_privmsg(line: &str) -> Option<Incoming> {
    let (tags, rest) = match line.strip_prefix('@') {
        Some(tagged) => tagged.split_once(' ')?,
        None => ("", line),
    };
    let after = rest.split_once(" PRIVMSG #")?.1;
    let text = after.split_once(" :")?.1.trim_end().to_string();
    let mut user = rest.trim_start_matches(':').split('!').next().unwrap_or("").to_string();
    let mut color = None;
    for tag in tags.split(';') {
        match tag.split_once('=') {
            Some(("display-name", v)) if !v.is_empty() => user = v.to_string(),
            Some(("color", v)) => color = parse_hex(v),
            _ => {}
        }
    }
    Some(Incoming { user, text, color })
}

fn run_twitch(channel: String, feed: Feed, status: slint::Weak<MainWindow>) {
    thread::spawn(move || {
        let set_status = |text: String| {
            let _ = status.upgrade_in_event_loop(move |ui| ui.set_status(text.into()));
        };
        let Ok(mut stream) = TcpStream::connect("irc.chat.twitch.tv:6667") else {
            set_status("Twitch: connection failed".into());
            return;
        };
        let login = format!("CAP REQ :twitch.tv/tags\r\nNICK justinfan{}\r\nJOIN #{}\r\n", 10000 + std::process::id() % 80000, channel.to_lowercase());
        if stream.write_all(login.as_bytes()).is_err() {
            return;
        }
        set_status(format!("Twitch: #{} (read only)", channel));
        let reader = BufReader::new(stream.try_clone().expect("socket clone"));
        for line in reader.lines().map_while(Result::ok) {
            if let Some(token) = line.strip_prefix("PING") {
                let _ = stream.write_all(format!("PONG{}\r\n", token).as_bytes());
            } else if let Some(message) = parse_privmsg(&line) {
                feed.push(message);
            }
        }
        set_status("Twitch: disconnected".into());
    });
}

fn run_fake(rate: u32, feed: Feed) {
    thread::spawn(move || {
        let pause = Duration::from_secs_f64(1.0 / rate.max(1) as f64);
        let mut n: u64 = 0;
        loop {
            n += 1;
            feed.push(Incoming {
                user: format!("viewer{}", n % 97),
                text: format!("Test message {} with some words so the line wraps in a narrow panel", n),
                color: None,
            });
            thread::sleep(pause);
        }
    });
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    let ui = MainWindow::new()?;
    ui.set_rows(ModelRc::from(std::rc::Rc::new(VecModel::<ChatRow>::default())));
    ui.set_status("No source".into());

    let (tx, rx) = channel();
    let feed = Feed { tx, rx: Arc::new(Mutex::new(rx)), pending: Arc::new(AtomicBool::new(false)), ui: ui.as_weak() };
    if let Some(channel) = arg(&args, "--twitch") {
        run_twitch(channel, feed.clone(), ui.as_weak());
    }
    if let Some(rate) = arg(&args, "--fake").and_then(|v| v.parse().ok()) {
        ui.set_status(format!("Test chat: {} messages per second", rate).into());
        run_fake(rate, feed.clone());
    }
    ui.run()
}
