// Chat display check: everything a Stream panel message needs, drawn natively with Slint.
// Plain messages are selectable text (mouse selection, Ctrl+C). Messages with emotes flow
// words and images in a wrapping row. Animated emotes play from one image strip.
// Usage: chat-check [--twitch <channel>] [--fake <messages per second, 0 = each test message once>]
#![windows_subsystem = "windows"]

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slint::{Color, FilterModel, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode, VecModel};

slint::slint! {
    import { ListView, LineEdit, CheckBox, Slider } from "std-widgets.slint";

    export struct Token { image: bool, text: string, img: image, frames: int, fw: int, fh: int }
    export struct ChatRow {
        id: int, user: string, color: color, look: color, letter: string,
        text: string, rich: bool, tokens: [Token],
        event: bool, tag: string, mention: bool, time: string, pinned: bool,
    }

    export global Anim { in property <int> tick; }

    component Emote inherits Image {
        in property <Token> t;
        in property <length> size;
        source: t.img;
        height: size;
        width: t.fh > 0 ? size * t.fw / t.fh : size;
        source-clip-x: t.frames > 1 ? Math.mod(Anim.tick, t.frames) * t.fw : 0;
        source-clip-y: 0;
        source-clip-width: t.fw;
        source-clip-height: t.fh;
    }

    component ToolButton inherits Rectangle {
        in property <string> label;
        callback clicked;
        height: 20px;
        width: label-text.preferred-width + 12px;
        border-radius: 4px;
        background: area.has-hover ? #2a2432 : #201b27;
        label-text := Text { text: root.label; color: #faf1cc; font-size: 11px; }
        area := TouchArea { clicked => { root.clicked(); } }
    }

    component Message inherits Rectangle {
        in property <ChatRow> msg;
        in property <bool> selected;
        in property <bool> timestamps;
        in property <length> fsize;
        callback select();
        callback act(string);
        border-radius: 6px;
        background: msg.pinned ? #2c0d5c : msg.event ? #2a2432 : msg.mention ? #3a2a1a : selected ? #201b27 : transparent;

        hover := TouchArea { clicked => { root.select(); } }

        VerticalLayout {
            padding-left: 10px;
            padding-right: 10px;
            padding-top: 4px;
            padding-bottom: 4px;
            spacing: 2px;
            HorizontalLayout {
                spacing: 6px;
                height: 20px;
                if root.timestamps : Text { text: msg.time; color: #c9bd9a; font-size: root.fsize * 0.85; vertical-alignment: center; }
                VerticalLayout {
                    alignment: center;
                    Rectangle {
                        width: 16px;
                        height: 16px;
                        border-radius: 4px;
                        background: msg.look;
                        Text { text: msg.letter; color: #ffffff; font-size: 10px; font-weight: 700; }
                    }
                }
                Text { text: msg.user; color: msg.color; font-size: root.fsize * 0.93; font-weight: 700; vertical-alignment: center; }
                if msg.tag != "" : VerticalLayout {
                    alignment: center;
                    Rectangle {
                        height: 16px;
                        width: tag-text.preferred-width + 10px;
                        border-radius: 4px;
                        background: #2a2432;
                        tag-text := Text { text: msg.tag; color: #ee9a3a; font-size: 11px; }
                    }
                }
                Rectangle { horizontal-stretch: 1; }
                if hover.has-hover || root.selected : HorizontalLayout {
                    spacing: 4px;
                    ToolButton { label: "Reply"; clicked => { root.act("reply"); } }
                    ToolButton { label: msg.pinned ? "Unpin" : "Pin"; clicked => { root.act("pin"); } }
                    ToolButton { label: "Copy"; clicked => { root.act("copy"); } }
                }
            }
            if !msg.rich : TextInput {
                text: msg.text;
                read-only: true;
                single-line: false;
                wrap: word-wrap;
                color: msg.event ? #f4b66e : #faf1cc;
                font-size: root.fsize;
                selection-background-color: #ee9a3a;
                selection-foreground-color: #110e16;
                key-pressed(event) => {
                    root.act("debug:key " + event.text + (event.modifiers.control ? " ctrl" : ""));
                    if (event.modifiers.control && (event.text == "c" || event.text == "C" || event.text == "\u{3}")) {
                        self.copy();
                        return accept;
                    }
                    return reject;
                }
            }
            if msg.rich : FlexboxLayout {
                spacing-horizontal: 4px;
                spacing-vertical: 2px;
                cross-axis-alignment: center;
                for t in msg.tokens : HorizontalLayout {
                    if t.image : Emote { t: t; size: root.fsize * 2; }
                    if !t.image : Text { text: t.text; color: #faf1cc; font-size: root.fsize; }
                }
            }
        }
    }

    export component MainWindow inherits Window {
        title: "GD View Live - chat check";
        preferred-width: 440px;
        preferred-height: 760px;
        background: #110e16;
        in property <[ChatRow]> rows;
        in property <[ChatRow]> pinned;
        in property <string> status;
        in property <string> unseen-text;
        in-out property <int> selected-id: -1;
        in-out property <bool> timestamps: false;
        in-out property <float> scale: 100;
        callback search(string);
        callback act(int, string);
        callback jump();

        public function at-end() -> bool {
            return list.viewport-y <= list.visible-height - list.viewport-height + 30px;
        }
        public function scroll-to-end() {
            list.viewport-y = min(0px, list.visible-height - list.viewport-height);
        }

        VerticalLayout {
            Rectangle {
                height: 40px;
                background: #19141f;
                HorizontalLayout {
                    padding-left: 12px;
                    padding-right: 8px;
                    spacing: 8px;
                    Text { text: root.status; color: #c9bd9a; font-size: 12px; vertical-alignment: center; horizontal-stretch: 1; overflow: elide; }
                    CheckBox { text: "Time"; checked <=> root.timestamps; }
                    Slider { width: 90px; minimum: 80; maximum: 160; value <=> root.scale; }
                }
            }
            LineEdit { placeholder-text: "Search messages"; edited(text) => { root.search(text); } }
            for p in root.pinned : Message {
                msg: p;
                timestamps: root.timestamps;
                fsize: 14px * root.scale / 100;
                act(a) => { root.act(p.id, a); }
            }
            Rectangle {
                vertical-stretch: 1;
                list := ListView {
                    for row in root.rows : Message {
                        msg: row;
                        selected: row.id == root.selected-id;
                        timestamps: root.timestamps;
                        fsize: 14px * root.scale / 100;
                        select => { root.selected-id = row.id; }
                        act(a) => { root.act(row.id, a); }
                    }
                }
                if root.unseen-text != "" : Rectangle {
                    y: parent.height - 44px;
                    x: (parent.width - self.width) / 2;
                    width: 170px;
                    height: 30px;
                    border-radius: 15px;
                    background: #ee9a3a;
                    Text { text: root.unseen-text; color: #110e16; font-weight: 700; }
                    TouchArea { clicked => { root.jump(); } }
                }
            }
        }
    }
}

const MAX_ROWS: usize = 300;
const MENTION: &str = "@streamer";

struct Incoming {
    platform: u8,
    user: String,
    color: Option<(u8, u8, u8)>,
    text: String,
    emotes: Vec<(usize, usize, String)>, // char range (inclusive) and image URL
    event: bool,
}

type Filtered = FilterModel<Rc<VecModel<ChatRow>>, Box<dyn Fn(&ChatRow) -> bool>>;

struct State {
    ui: slint::Weak<MainWindow>,
    base: Rc<VecModel<ChatRow>>,
    filter: Rc<Filtered>,
    pinned: Rc<VecModel<ChatRow>>,
    query: Rc<RefCell<String>>,
    emotes: HashMap<String, Option<Token>>,
    seen: HashSet<String>,
    next_id: i32,
    unseen: i32,
    anim: Option<Timer>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|s| f(s.borrow_mut().as_mut().expect("state")))
}

// ---- Emote images ----

fn decode(bytes: &[u8]) -> Option<(SharedPixelBuffer<Rgba8Pixel>, u32, u32, i32)> {
    use image::AnimationDecoder;
    let frames: Vec<image::RgbaImage> = match image::guess_format(bytes).ok()? {
        image::ImageFormat::Gif => image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?
            .into_frames().take(64).filter_map(Result::ok).map(|f| f.into_buffer()).collect(),
        image::ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if d.has_animation() {
                d.into_frames().take(64).filter_map(Result::ok).map(|f| f.into_buffer()).collect()
            } else {
                vec![image::load_from_memory(bytes).ok()?.to_rgba8()]
            }
        }
        _ => vec![image::load_from_memory(bytes).ok()?.to_rgba8()],
    };
    let (fw, fh) = frames.first()?.dimensions();
    let n = frames.len() as u32;
    let mut strip = SharedPixelBuffer::<Rgba8Pixel>::new(fw * n, fh);
    let row_bytes = (fw * n * 4) as usize;
    let out = strip.make_mut_bytes();
    for (i, frame) in frames.iter().enumerate() {
        if frame.dimensions() != (fw, fh) {
            continue;
        }
        for y in 0..fh as usize {
            let src = &frame.as_raw()[y * fw as usize * 4..(y + 1) * fw as usize * 4];
            let at = y * row_bytes + i * fw as usize * 4;
            out[at..at + src.len()].copy_from_slice(src);
        }
    }
    Some((strip, fw, fh, n as i32))
}

fn load_emote(url: String, name: String) {
    thread::spawn(move || {
        let bytes = ureq::get(&url).call().ok().and_then(|mut r| r.body_mut().read_to_vec().ok());
        let Some((strip, fw, fh, frames)) = bytes.as_deref().and_then(decode) else { return };
        let _ = slint::invoke_from_event_loop(move || {
            let token = Token { image: true, text: name.into(), img: Image::from_rgba8(strip), frames, fw: fw as i32, fh: fh as i32 };
            with_state(|s| {
                // Rows that arrived while the image was loading show its name: swap in the image.
                for i in 0..s.base.row_count() {
                    let Some(row) = s.base.row_data(i) else { continue };
                    if !row.rich {
                        continue;
                    }
                    for j in 0..row.tokens.row_count() {
                        if let Some(t) = row.tokens.row_data(j) {
                            if !t.image && t.text == token.text {
                                row.tokens.set_row_data(j, token.clone());
                            }
                        }
                    }
                }
                s.emotes.insert(url, Some(token));
                if frames > 1 && s.anim.is_none() {
                    let ui = s.ui.clone();
                    let timer = Timer::default();
                    timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
                        if let Some(ui) = ui.upgrade() {
                            let anim = ui.global::<Anim>();
                            anim.set_tick(anim.get_tick().wrapping_add(1));
                        }
                    });
                    s.anim = Some(timer);
                }
            });
        });
    });
}

fn word_token(text: &str) -> Token {
    Token { image: false, text: text.into(), img: Image::default(), frames: 0, fw: 0, fh: 0 }
}

// Splits a message into word and emote tokens. An emote that is still loading shows as its name.
fn tokens(s: &mut State, text: &str, emotes: &[(usize, usize, String)]) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut sorted = emotes.to_vec();
    sorted.sort_by_key(|e| e.0);
    let mut out = Vec::new();
    let mut at = 0;
    let mut push_words = |out: &mut Vec<Token>, from: usize, to: usize| {
        let part: String = chars[from.min(chars.len())..to.min(chars.len())].iter().collect();
        out.extend(part.split_whitespace().map(word_token));
    };
    for (start, end, url) in sorted {
        if start < at || end >= chars.len() {
            continue;
        }
        push_words(&mut out, at, start);
        let name: String = chars[start..=end].iter().collect();
        match s.emotes.get(&url) {
            Some(Some(token)) => out.push(token.clone()),
            Some(None) => out.push(word_token(&name)),
            None => {
                s.emotes.insert(url.clone(), None);
                load_emote(url, name.clone());
                out.push(word_token(&name));
            }
        }
        at = end + 1;
    }
    push_words(&mut out, at, chars.len());
    out
}

fn name_color(name: &str) -> (u8, u8, u8) {
    const PALETTE: [(u8, u8, u8); 4] = [(0xee, 0x9a, 0x3a), (0xee, 0x83, 0x89), (0x6e, 0x8b, 0xef), (0x3f, 0xa3, 0x7a)];
    let hash = name.bytes().fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

fn clock() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}", (secs / 3600) % 24, (secs / 60) % 60)
}

fn add_row(s: &mut State, m: Incoming) {
    let (look, letter) = match m.platform {
        0 => (Color::from_rgb_u8(0x91, 0x46, 0xff), "T"),
        1 => (Color::from_rgb_u8(0xff, 0x00, 0x33), "Y"),
        _ => (Color::from_rgb_u8(0xee, 0x9a, 0x3a), "•"),
    };
    let mention = m.text.to_lowercase().contains(MENTION);
    let first = s.seen.insert(m.user.clone());
    let tag = if m.event { "" } else if first { "First message" } else if m.text.trim_end().ends_with('?') { "Question" } else if mention { "Mention" } else { "" };
    let rich = !m.emotes.is_empty();
    let token_list = if rich { tokens(s, &m.text, &m.emotes) } else { Vec::new() };
    let (r, g, b) = m.color.unwrap_or_else(|| name_color(&m.user));
    s.next_id += 1;
    s.base.push(ChatRow {
        id: s.next_id,
        user: m.user.into(),
        color: Color::from_rgb_u8(r, g, b),
        look,
        letter: letter.into(),
        text: m.text.into(),
        rich,
        tokens: ModelRc::new(VecModel::from(token_list)),
        event: m.event,
        tag: tag.into(),
        mention,
        time: clock().into(),
        pinned: false,
    });
    let extra = s.base.row_count().saturating_sub(MAX_ROWS);
    for _ in 0..extra {
        s.base.remove(0);
    }
}

// ---- Feed: batches messages into one UI wake-up ----

#[derive(Clone)]
struct Feed {
    tx: Sender<Incoming>,
    rx: Arc<Mutex<Receiver<Incoming>>>,
    pending: Arc<AtomicBool>,
}

impl Feed {
    fn push(&self, message: Incoming) {
        if self.tx.send(message).is_err() || self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let rx = self.rx.clone();
        let pending = self.pending.clone();
        let _ = slint::invoke_from_event_loop(move || {
            pending.store(false, Ordering::Release);
            with_state(|s| {
                let Some(ui) = s.ui.upgrade() else { return };
                let follow = ui.invoke_at_end();
                let mut count = 0;
                for m in rx.lock().unwrap().try_iter() {
                    add_row(s, m);
                    count += 1;
                }
                if follow {
                    // Scroll after the list has measured the new rows.
                    let weak = ui.as_weak();
                    Timer::single_shot(Duration::from_millis(0), move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.invoke_scroll_to_end();
                        }
                    });
                } else {
                    s.unseen += count;
                    ui.set_unseen_text(format!("{} new messages", s.unseen).into());
                }
            });
        });
    }
}

// ---- Sources ----

fn parse_hex(value: &str) -> Option<(u8, u8, u8)> {
    let n = u32::from_str_radix(value.strip_prefix('#')?, 16).ok()?;
    (value.len() == 7).then_some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

fn twitch_emotes(tag: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    for group in tag.split('/').filter(|g| !g.is_empty()) {
        let Some((id, ranges)) = group.split_once(':') else { continue };
        for range in ranges.split(',') {
            if let Some((a, b)) = range.split_once('-') {
                if let (Ok(a), Ok(b)) = (a.parse(), b.parse()) {
                    out.push((a, b, format!("https://static-cdn.jtvnw.net/emoticons/v2/{}/default/dark/1.0", id)));
                }
            }
        }
    }
    out
}

// Reads PRIVMSG (chat) and USERNOTICE (subscriptions, raids, gifts) lines.
fn parse_irc(line: &str) -> Option<Incoming> {
    let (tags, rest) = line.strip_prefix('@')?.split_once(' ')?;
    let mut map = HashMap::new();
    for tag in tags.split(';') {
        if let Some((k, v)) = tag.split_once('=') {
            map.insert(k, v);
        }
    }
    let user = map.get("display-name").filter(|v| !v.is_empty()).map(|v| v.to_string())
        .unwrap_or_else(|| rest.trim_start_matches(':').split('!').next().unwrap_or("").to_string());
    let color = map.get("color").and_then(|v| parse_hex(v));
    let body = |marker: &str| rest.split_once(marker).and_then(|(_, after)| after.split_once(" :")).map(|(_, t)| t.trim_end().to_string());
    if rest.contains(" PRIVMSG #") {
        let text = body(" PRIVMSG #")?;
        let emotes = map.get("emotes").map(|e| twitch_emotes(e)).unwrap_or_default();
        return Some(Incoming { platform: 0, user, color, text, emotes, event: false });
    }
    if rest.contains(" USERNOTICE #") {
        let system = map.get("system-msg").map(|v| v.replace("\\s", " ")).unwrap_or_default();
        let text = match body(" USERNOTICE #") { Some(own) => format!("{} {}", system, own), None => system };
        return Some(Incoming { platform: 0, user, color, text, emotes: Vec::new(), event: true });
    }
    None
}

fn run_twitch(channel: String, feed: Feed, ui: slint::Weak<MainWindow>) {
    thread::spawn(move || {
        let status = |text: String| {
            let _ = ui.upgrade_in_event_loop(move |ui| ui.set_status(text.into()));
        };
        let Ok(mut stream) = TcpStream::connect("irc.chat.twitch.tv:6667") else {
            status("Twitch: connection failed".into());
            return;
        };
        let login = format!("CAP REQ :twitch.tv/tags twitch.tv/commands\r\nNICK justinfan{}\r\nJOIN #{}\r\n", 10000 + std::process::id() % 80000, channel.to_lowercase());
        if stream.write_all(login.as_bytes()).is_err() {
            return;
        }
        status(format!("Twitch: #{} (read only)", channel));
        let reader = BufReader::new(stream.try_clone().expect("socket clone"));
        for line in reader.lines().map_while(Result::ok) {
            if let Some(token) = line.strip_prefix("PING") {
                let _ = stream.write_all(format!("PONG{}\r\n", token).as_bytes());
            } else if let Some(message) = parse_irc(&line) {
                feed.push(message);
            }
        }
        status("Twitch: disconnected".into());
    });
}

const TEST_EMOTES: [(&str, &str); 3] = [
    ("Kappa", "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/1.0"),
    ("LUL", "https://static-cdn.jtvnw.net/emoticons/v2/425618/default/dark/1.0"),
    ("catJAM", "https://cdn.betterttv.net/emote/5f1b0186cf6d2144653d2970/1x"),
];

fn test_messages() -> Vec<(u8, &'static str, &'static str, bool)> {
    vec![
        (0, "viewer", "Hello chat, what are we playing today?", false),
        (1, "Анна", "Привет всем 👋🔥😂 как дела?", false),
        (0, "linker", "https://example.com/a/very/long/path/that/does/not/have/spaces/and/must/wrap/inside/the/panel/somewhere", false),
        (0, "kappafan", "Kappa that was close LUL Kappa 😂🔥", false),
        (0, "dancer", "catJAM catJAM vibing to this track catJAM", false),
        (1, "asker", "@streamer can you show the settings again?", false),
        (0, "gifter", "gifted 5 subscriptions to the community!", true),
        (1, "writer", "This is a long message that keeps going so we can see how wrapping works over several lines in a narrow panel, with punctuation, numbers like 1,234.56 and a mix of short and long words: antidisestablishmentarianism.", false),
        (2, "emoji", "❤️ 🎉 🇷🇸 👍🏽 👨‍👩‍👧 ✅", false),
    ]
}

fn test_emotes(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut at = 0;
    for word in text.split(' ') {
        let len = word.chars().count();
        if let Some((_, url)) = TEST_EMOTES.iter().find(|(name, _)| *name == word) {
            out.push((at, at + len - 1, url.to_string()));
        }
        at += len + 1;
    }
    out
}

fn run_fake(rate: u32, feed: Feed) {
    thread::spawn(move || {
        let pause = Duration::from_secs_f64(1.0 / rate.max(1) as f64);
        let samples = test_messages();
        let mut n = 0usize;
        loop {
            let (platform, user, text, event) = samples[n % samples.len()];
            let user = if n < samples.len() { user.to_string() } else { format!("{}{}", user, n % 7) };
            feed.push(Incoming { platform, user, color: None, text: text.to_string(), emotes: test_emotes(text), event });
            n += 1;
            if rate == 0 && n == samples.len() {
                return; // --fake 0: each test message once
            }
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

    let base = Rc::new(VecModel::<ChatRow>::default());
    let query = Rc::new(RefCell::new(String::new()));
    let q = query.clone();
    let matcher: Box<dyn Fn(&ChatRow) -> bool> = Box::new(move |row: &ChatRow| {
        let q = q.borrow();
        q.is_empty() || row.text.to_lowercase().contains(q.as_str()) || row.user.to_lowercase().contains(q.as_str())
    });
    let filter = Rc::new(FilterModel::new(base.clone(), matcher));
    let pinned = Rc::new(VecModel::<ChatRow>::default());
    ui.set_rows(ModelRc::from(filter.clone()));
    ui.set_pinned(ModelRc::from(pinned.clone()));
    ui.set_status("No source".into());

    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ui: ui.as_weak(), base, filter, pinned, query, emotes: HashMap::new(),
            seen: HashSet::new(), next_id: 0, unseen: 0, anim: None,
        })
    });

    ui.on_search(|text| with_state(|s| {
        *s.query.borrow_mut() = text.to_lowercase();
        s.filter.reset();
    }));

    ui.on_jump(|| with_state(|s| {
        s.unseen = 0;
        if let Some(ui) = s.ui.upgrade() {
            ui.set_unseen_text("".into());
            ui.invoke_scroll_to_end();
        }
    }));

    ui.on_act(|id, action| with_state(|s| {
        let Some(index) = (0..s.base.row_count()).find(|&i| s.base.row_data(i).map(|r| r.id) == Some(id)) else { return };
        let mut row = s.base.row_data(index).unwrap();
        let Some(ui) = s.ui.upgrade() else { return };
        match action.as_str() {
            "pin" => {
                row.pinned = !row.pinned;
                s.base.set_row_data(index, row.clone());
                if row.pinned {
                    s.pinned.push(row);
                } else if let Some(p) = (0..s.pinned.row_count()).find(|&i| s.pinned.row_data(i).map(|r| r.id) == Some(id)) {
                    s.pinned.remove(p);
                }
            }
            "copy" => {
                let text = format!("{}: {}", row.user, row.text);
                let done = arboard::Clipboard::new().and_then(|mut c| c.set_text(text)).is_ok();
                ui.set_status(if done { "Copied to clipboard".into() } else { "Copy failed".into() });
            }
            "reply" => ui.set_status(format!("Reply to {}", row.user).into()),
            debug if debug.starts_with("debug:") => ui.set_status(format!("{} {:?}", ui.get_status(), &debug[6..]).into()),
            _ => {}
        }
    }));

    let (tx, rx) = channel();
    let feed = Feed { tx, rx: Arc::new(Mutex::new(rx)), pending: Arc::new(AtomicBool::new(false)) };
    if let Some(channel) = arg(&args, "--twitch") {
        run_twitch(channel, feed.clone(), ui.as_weak());
    }
    if let Some(rate) = arg(&args, "--fake").and_then(|v| v.parse().ok()) {
        ui.set_status(format!("Test chat: {} messages per second", rate).into());
        run_fake(rate, feed.clone());
    }
    ui.run()
}
