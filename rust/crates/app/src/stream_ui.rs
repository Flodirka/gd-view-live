//! Slint presentation and CoreHandle bindings for Stream.

use crate::chat_images::{ChatImage, ChatImages, Picture, TIMELINE_STEP_MS};
use crate::locale::Locale;
use crate::sources::{chat_status, platform};
use crate::stream::{
    Change, ChatRow, ComposeError, ContentPart, MessageId, StreamFeed, StreamModel, Target,
};
use crate::stream_fields::{self, Slot};
use crate::ChatTone;
use crate::{
    AppWindow, ChatClock, ChatPart, FilterView, StreamChatView, StreamFieldView, StreamSourceView,
    StreamStrings, StreamUi,
};
use gdv_core::stream_filters::{self, Match, Rule};
use gdv_core::{CoreErrorCode, CoreHandle, SourceId, SourceInfo, SourceMode, StreamEditField};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, SharedString, StyledText, Timer, TimerMode,
    VecModel,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

/// How often an animated chat image may change its frame.
const CLOCK_TICK: Duration = Duration::from_millis(30);
/// The chat clock starts again from zero after this many steps.
const CLOCK_WRAP: u128 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKey {
    Message(MessageId, bool),
    Gap(u64),
}

struct Presentation {
    window: slint::Weak<AppWindow>,
    core: CoreHandle,
    locale: Arc<Locale>,
    stream: RefCell<StreamModel>,
    rows: Rc<VecModel<StreamChatView>>,
    keys: RefCell<Vec<RowKey>>,
    targets: RefCell<Vec<SourceId>>,
    rules: Rc<VecModel<FilterView>>,
    images: ChatImages,
    /// Rows in `rows` that show an animated image.
    animated: Cell<usize>,
    clock: Timer,
    /// The open channel's rows by slot, drafts included.
    fields: [Rc<VecModel<StreamFieldView>>; 3],
    /// The open channel's rows as the platform reports them.
    originals: RefCell<Vec<StreamFieldView>>,
    /// The open channel's draft and preview loads.
    thumbnail: Rc<Thumbnail>,
}

#[derive(Default)]
struct Thumbnail {
    bytes: RefCell<Option<Vec<u8>>>,
    /// The address of the preview shown or loading.
    preview: RefCell<String>,
    /// Picks and remote previews can finish in either order.
    pick: Cell<u64>,
    fetch: Cell<u64>,
}

impl Thumbnail {
    fn reset(&self, ui: &StreamUi<'_>) {
        self.pick.set(self.pick.get() + 1);
        self.fetch.set(self.fetch.get() + 1);
        self.bytes.borrow_mut().take();
        self.preview.borrow_mut().clear();
        ui.set_thumbnail_pending(false);
        ui.set_thumbnail_changed(false);
        ui.set_thumbnail(Image::default());
        ui.set_has_thumbnail(false);
        ui.set_dirty(false);
        ui.set_details_notice("".into());
    }

    fn set_editable(&self, ui: &StreamUi<'_>, editable: bool) {
        if !editable && ui.get_thumbnail_editable() {
            self.reset(ui);
        }
        ui.set_thumbnail_editable(editable);
    }

    fn begin_pick(&self, ui: &StreamUi<'_>) -> u64 {
        self.pick.set(self.pick.get() + 1);
        ui.set_thumbnail_pending(true);
        self.pick.get()
    }

    fn finish_pick(
        &self,
        ui: &StreamUi<'_>,
        pick: u64,
        image: Option<(Vec<u8>, Image)>,
        invalid: SharedString,
    ) {
        if self.pick.get() != pick {
            return;
        }
        ui.set_thumbnail_pending(false);
        if ui.get_saving() || !ui.get_thumbnail_editable() {
            return;
        }
        let Some((bytes, picture)) = image else {
            ui.set_details_notice(invalid);
            return;
        };
        // A remote preview already in flight must not cover the local draft.
        self.fetch.set(self.fetch.get() + 1);
        ui.set_details_notice("".into());
        ui.set_thumbnail(picture);
        ui.set_has_thumbnail(true);
        ui.set_thumbnail_changed(true);
        *self.bytes.borrow_mut() = Some(bytes);
        ui.set_dirty(true);
    }

    fn finish_preview(&self, ui: &StreamUi<'_>, fetch: u64, image: Image) {
        if self.fetch.get() == fetch {
            ui.set_thumbnail(image);
            ui.set_has_thumbnail(true);
        }
    }
}

const SLOTS: [Slot; 3] = [Slot::Top, Slot::Short, Slot::Long];

/// The largest image file the thumbnail picker reads when the source
/// declares no limit.
const MAX_THUMBNAIL_FILE: u64 = 50 * 1024 * 1024;

macro_rules! bind {
    ($ui:ident, $state:ident, $method:ident, $callback:expr) => {{
        let $state = Rc::clone(&$state);
        $ui.$method($callback);
    }};
}

pub fn bind(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>) {
    set_strings(window, &locale);
    let (images, mut loaded) = ChatImages::new();
    let this = Rc::new(Presentation {
        window: window.as_weak(),
        core,
        locale,
        stream: RefCell::new(StreamModel::default()),
        rows: Rc::new(VecModel::default()),
        keys: RefCell::new(Vec::new()),
        targets: RefCell::new(Vec::new()),
        rules: Rc::new(VecModel::default()),
        images,
        animated: Cell::new(0),
        clock: Timer::default(),
        fields: Default::default(),
        originals: RefCell::default(),
        thumbnail: Rc::default(),
    });

    let ui = window.global::<StreamUi>();
    ui.set_rows(ModelRc::from(this.rows.clone()));
    ui.set_rules(ModelRc::from(this.rules.clone()));
    ui.set_targets(model(vec![this.text("shell.all_writable_channels")]));
    ui.set_viewers_total(this.text("stream.unavailable"));
    ui.set_top_fields(ModelRc::from(this.fields[0].clone()));
    ui.set_short_fields(ModelRc::from(this.fields[1].clone()));
    ui.set_long_fields(ModelRc::from(this.fields[2].clone()));

    bind!(ui, this, on_search, move |query: SharedString| {
        this.stream.borrow_mut().set_search(&query);
        this.publish_rows();
    });
    bind!(ui, this, on_follow_changed, move |follow| {
        this.stream.borrow_mut().set_follow(follow);
        this.publish_follow();
    });
    bind!(ui, this, on_reply, move |value: SharedString| {
        if let Some(window) = this.window.upgrade() {
            if window.global::<StreamUi>().get_sending() {
                return;
            }
            this.notice("".into(), false);
            this.begin_reply(&value);
        }
    });
    bind!(ui, this, on_cancel_reply, move || {
        this.stream.borrow_mut().cancel_reply();
        this.publish_reply();
    });
    bind!(ui, this, on_pin, move |value: SharedString| {
        if let Ok(value) = value.parse() {
            if this.stream.borrow_mut().toggle_pin(MessageId(value)) {
                this.publish_rows();
            }
        }
    });
    bind!(ui, this, on_copy, move |value: SharedString| {
        this.copy_message(&value);
    });
    bind!(ui, this, on_open_link, move |value: SharedString| {
        let opened = web_url(&value)
            .is_some_and(|url| gdv_core::credentials::oauth::open_in_browser(url.as_str()).is_ok());
        if !opened {
            this.notice(this.text("stream.link_failed"), true);
        }
    });
    bind!(ui, this, on_send, move || {
        this.send();
    });
    bind!(ui, this, on_open_details, move || {
        if let Some(window) = this.window.upgrade() {
            let ui = window.global::<StreamUi>();
            ui.invoke_cancel_edit();
            ui.set_details_open(true);
        }
    });
    bind!(ui, this, on_cancel_edit, move || {
        if let Some(window) = this.window.upgrade() {
            let ui = window.global::<StreamUi>();
            ui.set_channel(Default::default());
            this.thumbnail.reset(&ui);
            for model in &this.fields {
                model.set_vec(Vec::new());
            }
        }
    });
    bind!(ui, this, on_open_channel, move |id: SharedString| {
        if let Some(window) = this.window.upgrade() {
            let ui = window.global::<StreamUi>();
            if let Some(channel) = ui.get_sources().iter().find(|row| row.id == id) {
                ui.invoke_cancel_edit();
                ui.set_channel(channel);
                this.publish_details(true);
            }
        }
    });
    bind!(ui, this, on_discard_changes, move || {
        if let Some(window) = this.window.upgrade() {
            this.thumbnail.reset(&window.global::<StreamUi>());
            this.publish_details(true);
        }
    });
    bind!(
        ui,
        this,
        on_field_edited,
        move |key: SharedString, value: SharedString| {
            this.change(&key, |row| row.value = value);
        }
    );
    bind!(
        ui,
        this,
        on_tag_added,
        move |key: SharedString, tag: SharedString| {
            this.change(&key, |row| stream_fields::add_item(row, &tag));
        }
    );
    bind!(
        ui,
        this,
        on_tag_removed,
        move |key: SharedString, at: i32| {
            this.change(&key, |row| stream_fields::remove_item(row, at as usize));
        }
    );
    bind!(
        ui,
        this,
        on_choice_toggled,
        move |key: SharedString, at: i32| {
            this.change(&key, |row| stream_fields::choose(row, at as usize));
        }
    );
    bind!(ui, this, on_switch_toggled, move |key: SharedString| {
        this.change(&key, |row| row.on = !row.on);
    });
    bind!(ui, this, on_pick_thumbnail, move || this.pick_thumbnail());
    bind!(ui, this, on_save_details, move || this.save_details());
    bind!(ui, this, on_test_message, move || {
        let payload = serde_json::json!({"chatname":this.locale.t("shell.test_message"),"chatmessage":this.locale.t("shell.incoming_messages_will_appear_here"),"textonly":true});
        let this = Rc::clone(&this);
        // The hub sends it to Stream and to the overlays; without the hub only Stream shows it.
        let _ = slint::spawn_local(async move {
            if this.core.test_message(payload.clone()).await.is_err() {
                this.stream
                    .borrow_mut()
                    .apply(crate::stream::StreamUpdate::Message {
                        source: None,
                        payload,
                    });
                this.publish_rows();
            }
        });
    });
    bind!(ui, this, on_clear_chat, move || {
        this.stream.borrow_mut().clear_chat();
        this.publish_rows();
    });
    bind!(ui, this, on_open_filters, move || this.open_filters(false));
    bind!(ui, this, on_reset_filters, move || this.open_filters(true));
    bind!(ui, this, on_add_filter, move || {
        this.rules.push(FilterView {
            kind: 0,
            chat: true,
            ..Default::default()
        });
    });
    bind!(ui, this, on_remove_filter, move |index| {
        this.rules.remove(index as usize);
    });
    bind!(ui, this, on_apply_filters, move || this.apply_filters());
    let owner = this.clone();
    let _ = slint::spawn_local(async move {
        if let Ok(value) = owner.core.settings_get(stream_filters::KEY).await {
            let rules = serde_json::from_value(value).unwrap_or_default();
            owner.set_rules(rules);
        }
    });
    let weak = Rc::downgrade(&this);
    let _ = slint::spawn_local(async move {
        while let Some((address, picture)) = loaded.recv().await {
            let Some(this) = weak.upgrade() else { break };
            this.image_loaded(address, picture);
        }
    });
    let _ = slint::spawn_local(async move { this.follow_feed().await });
}

impl Presentation {
    fn text(&self, key: &str) -> SharedString {
        self.locale.t(key).into()
    }

    fn notice(&self, text: SharedString, error: bool) {
        if let Some(window) = self.window.upgrade() {
            let ui = window.global::<StreamUi>();
            ui.set_notice(text);
            ui.set_notice_error(error);
        }
    }

    async fn follow_feed(&self) {
        let Ok((mut feed, initial)) = StreamFeed::attach(self.core.clone()).await else {
            self.notice(self.text("stream.feed_failed"), true);
            return;
        };
        self.stream.borrow_mut().apply(initial);
        self.publish_sources();
        self.publish_status();
        loop {
            let update = match feed.next().await {
                Ok(Some(update)) => update,
                Ok(None) => break,
                Err(_) => {
                    self.notice(self.text("stream.feed_failed"), true);
                    break;
                }
            };
            if self.window.upgrade().is_none() {
                break;
            }
            let source = match &update {
                crate::stream::StreamUpdate::Message { source, .. } => *source,
                _ => None,
            };
            let change = self.stream.borrow_mut().apply(update);
            match change {
                Some(Change::Chat) => {
                    self.publish_rows();
                    if let Some(id) = source {
                        self.core.chat_row_added(id);
                    }
                }
                Some(Change::Sources | Change::Stream) => {
                    self.publish_sources();
                    self.publish_status();
                }
                Some(Change::Resynced) => {
                    self.publish_rows();
                    self.publish_sources();
                    self.publish_status();
                }
                None => {}
            }
        }
    }

    fn publish_rows(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        let stream = self.stream.borrow();
        let (events, rows): (Vec<_>, Vec<_>) = stream.rows().partition(|row| {
            matches!(row, ChatRow::Message(m) if m.payload["event"] == true ||
                m.payload["event"].as_str().is_some_and(|s|!s.is_empty()))
        });
        let current = ui.get_events();
        if current.row_count() != events.len()
            || !events.iter().rev().zip(current.iter()).all(
                |(row, item)| matches!(row, ChatRow::Message(m) if item.id == m.id.0.to_string()),
            )
        {
            ui.set_events(model(
                events
                    .into_iter()
                    .rev()
                    .map(|row| chat_view(row, &self.locale, &self.images))
                    .collect(),
            ));
        }
        let new_keys: Vec<_> = rows
            .iter()
            .map(|row| match row {
                ChatRow::Message(message) => RowKey::Message(message.id, message.pinned),
                ChatRow::Skipped(count) => RowKey::Gap(*count),
            })
            .collect();
        let mut keys = self.keys.borrow_mut();
        if *keys != new_keys {
            let prefix = keys
                .iter()
                .zip(&new_keys)
                .take_while(|(a, b)| a == b)
                .count();
            // The common case at the history limit is one eviction near the front
            // and an append. Keep the existing delegates and scroll state.
            let removed_front = new_keys
                .get(prefix)
                .and_then(|next| keys[prefix..].iter().position(|old| old == next))
                .filter(|offset| new_keys[prefix..].starts_with(&keys[prefix + offset..]));
            if let Some(removed) = removed_front {
                for _ in 0..removed {
                    self.remove_row(prefix);
                }
                for row in &rows[keys.len() - removed..] {
                    self.insert_row(self.rows.row_count(), row);
                }
            } else {
                let suffix = keys[prefix..]
                    .iter()
                    .rev()
                    .zip(new_keys[prefix..].iter().rev())
                    .take_while(|(a, b)| a == b)
                    .count();
                for _ in prefix..keys.len() - suffix {
                    self.remove_row(prefix);
                }
                for (index, row) in rows
                    .iter()
                    .enumerate()
                    .take(rows.len() - suffix)
                    .skip(prefix)
                {
                    self.insert_row(index, row);
                }
            }
            *keys = new_keys;
            self.update_clock();
            ui.set_row_revision(ui.get_row_revision().wrapping_add(1));
        }
        drop(stream);
        self.publish_follow();
    }

    fn remove_row(&self, index: usize) {
        if self.rows.row_data(index).is_some_and(|row| animated(&row)) {
            self.animated.set(self.animated.get() - 1);
        }
        self.rows.remove(index);
    }

    fn insert_row(&self, index: usize, row: &ChatRow) {
        let view = chat_view(row, &self.locale, &self.images);
        if animated(&view) {
            self.animated.set(self.animated.get() + 1);
        }
        self.rows.insert(index, view);
    }

    /// Shows a loaded image in every row that waits for it.
    fn image_loaded(&self, address: String, picture: Option<Picture>) {
        let Some(image) = self.images.store(address.clone(), picture) else {
            return;
        };
        for index in 0..self.rows.row_count() {
            let Some(row) = self.rows.row_data(index) else {
                continue;
            };
            let was_animated = animated(&row);
            for parts in [&row.parts, &row.badges, &row.avatar] {
                for at in 0..parts.row_count() {
                    if let Some(part) = parts.row_data(at) {
                        if !part.image && part.source == address.as_str() {
                            parts.set_row_data(at, picture_part(&image, &part.text, &address));
                        }
                    }
                }
            }
            if !was_animated && animated(&row) {
                self.animated.set(self.animated.get() + 1);
            }
        }
        self.update_clock();
    }

    /// The chat clock runs only while a row shows an animated image.
    fn update_clock(&self) {
        let running = self.clock.running();
        if self.animated.get() > 0 && !running {
            let window = self.window.clone();
            let start = Instant::now();
            self.clock.start(TimerMode::Repeated, CLOCK_TICK, move || {
                if let Some(window) = window.upgrade() {
                    let step = start.elapsed().as_millis() / u128::from(TIMELINE_STEP_MS);
                    window
                        .global::<ChatClock>()
                        .set_step((step % CLOCK_WRAP) as i32);
                }
            });
        } else if self.animated.get() == 0 && running {
            self.clock.stop();
        }
    }

    fn publish_follow(&self) {
        if let Some(window) = self.window.upgrade() {
            let view = window.global::<StreamUi>();
            let stream = self.stream.borrow();
            view.set_following(stream.following());
            view.set_new_messages(if stream.new_messages() > 0 {
                template(
                    &self.locale,
                    "stream.new_messages",
                    &[("count", stream.new_messages())],
                )
            } else {
                "".into()
            });
        }
    }

    fn publish_sources(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        let data = self.stream.borrow();
        let target = self.target(ui.get_target_index());
        let mut destination = 0;
        let sources: Vec<_> = data
            .sources()
            .iter()
            .map(|source| {
                let row = data.current_stream(source.id);
                let fields = row.map(|row| &row.fields);
                let (platform_name, mark) = platform(&source.adapter_id);
                let title = fields.and_then(|f| f.title.as_deref()).unwrap_or_default();
                StreamSourceView {
                    target_index: if source.can_send {
                        destination += 1;
                        destination
                    } else {
                        -1
                    },
                    writable: source.can_send,
                    editable: source.state == gdv_core::SourceState::Connected
                        && row.is_some_and(|r| !r.stream.edit.is_empty()),
                    id: source.id.0.to_string().into(),
                    name: source_name(source, &self.locale),
                    channel_name: channel_name(source),
                    enabled: source.enabled,
                    platform_name,
                    mark,
                    chat: chat_status(source.enabled, &source.state, &self.locale),
                    live_state: fields.and_then(|fields| fields.live).map_or_else(
                        SharedString::new,
                        |live| {
                            self.text(if live {
                                "stream.live"
                            } else {
                                "stream.offline"
                            })
                        },
                    ),
                    live: fields.is_some_and(|fields| fields.live == Some(true)),
                    stream_title: title.into(),
                    viewers: fields.map_or_else(
                        || "".into(),
                        |fields| {
                            fields
                                .viewers
                                .map_or_else(SharedString::new, |value| value.to_string().into())
                        },
                    ),
                }
            })
            .collect();
        let active = sources.iter().filter(|row| row.enabled);
        ui.set_enabled_count(active.clone().count() as i32);
        ui.set_connected(
            active
                .clone()
                .filter(|row| row.chat.tone == ChatTone::Connected)
                .count() as i32,
        );
        ui.set_all_need_login(active.clone().all(|row| row.chat.tone == ChatTone::Login));
        let issue = active.min_by_key(|row| match row.chat.tone {
            ChatTone::Login | ChatTone::Failed => 0,
            ChatTone::Pending => 1,
            _ => 2,
        });
        ui.set_issue(issue.cloned().unwrap_or_default());
        ui.set_footer_title(
            sources
                .iter()
                .find(|s| s.live && !s.stream_title.is_empty())
                .or_else(|| sources.iter().find(|s| !s.stream_title.is_empty()))
                .map(|s| s.stream_title.clone())
                .unwrap_or_default(),
        );
        let open = ui.get_channel();
        let updated = sources.iter().find(|row| row.id == open.id).cloned();
        ui.set_sources(model(sources));
        drop(data);
        if ui.get_details_open() && !open.id.is_empty() {
            match updated {
                Some(updated) => {
                    ui.set_channel(updated);
                    self.publish_details(false);
                }
                None => ui.invoke_cancel_edit(),
            }
        }
        self.publish_targets(&ui, target);
    }

    /// The open channel's rows from the snapshot. A fresh publish drops the
    /// drafts and rebuilds every row; else drafts stay and rows that did not
    /// change keep their controls.
    fn publish_details(&self, fresh: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        let Ok(id) = ui.get_channel().id.parse().map(SourceId) else {
            return;
        };
        let data = self.stream.borrow();
        let connected = data
            .sources()
            .iter()
            .any(|source| source.id == id && source.state == gdv_core::SourceState::Connected);
        let Some(row) = data.current_stream(id) else {
            self.thumbnail.reset(&ui);
            ui.set_thumbnail_editable(false);
            for model in &self.fields {
                model.set_vec(Vec::new());
            }
            return;
        };
        let rows = stream_fields::rows(row, connected, &self.locale);
        let drafts: Vec<_> = if fresh {
            Vec::new()
        } else {
            self.fields.iter().flat_map(|model| model.iter()).collect()
        };
        let merged = stream_fields::merge(&rows, &drafts);
        *self.originals.borrow_mut() = rows.into_iter().map(|(_, row)| row).collect();
        for (slot, model) in SLOTS.iter().zip(&self.fields) {
            let list: Vec<_> = merged
                .iter()
                .filter(|(at, _)| at == slot)
                .map(|(_, row)| row.clone())
                .collect();
            let same_keys = model.row_count() == list.len()
                && model.iter().zip(&list).all(|(old, new)| old.key == new.key);
            if fresh || !same_keys {
                model.set_vec(list);
            } else {
                for (at, new) in list.into_iter().enumerate() {
                    if model.row_data(at).as_ref() != Some(&new) {
                        model.set_row_data(at, new);
                    }
                }
            }
        }
        let editable = connected && row.stream.edit.contains(&StreamEditField::Thumbnail);
        self.thumbnail.set_editable(&ui, editable);
        ui.set_thumbnail_changed(self.thumbnail.bytes.borrow().is_some());
        if self.thumbnail.bytes.borrow().is_none() {
            let address = row
                .fields
                .thumbnail
                .as_deref()
                .and_then(web_url)
                .map_or_else(String::new, String::from);
            if *self.thumbnail.preview.borrow() != address {
                self.load_preview(&ui, address);
            }
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as i64);
        ui.set_likes(
            row.fields
                .likes
                .map_or_else(SharedString::new, |likes| likes.to_string().into()),
        );
        ui.set_started(
            row.fields
                .started_at
                .as_deref()
                .filter(|_| row.fields.live == Some(true))
                .and_then(gdv_core::time::parse_rfc3339_ms)
                .map_or_else(SharedString::new, |ms| {
                    stream_fields::uptime(ms, now).into()
                }),
        );
        drop(data);
        self.publish_dirty(&ui);
    }

    /// Show the preview at `address`: none when empty; else the current one
    /// until the new one loads.
    fn load_preview(&self, ui: &StreamUi<'_>, address: String) {
        let fetch = self.thumbnail.fetch.get() + 1;
        self.thumbnail.fetch.set(fetch);
        self.thumbnail.preview.replace(address.clone());
        if address.is_empty() {
            ui.set_has_thumbnail(false);
            return;
        }
        let loading = crate::chat_images::fetch_preview(address);
        let (window, draft) = (self.window.clone(), self.thumbnail.clone());
        let _ = slint::spawn_local(async move {
            let Ok(Some(picture)) = loading.await else {
                return;
            };
            if let Some(window) = window.upgrade() {
                let ui = window.global::<StreamUi>();
                draft.finish_preview(&ui, fetch, Image::from_rgba8(picture));
            }
        });
    }

    fn publish_dirty(&self, ui: &StreamUi<'_>) {
        ui.set_dirty(
            self.thumbnail.bytes.borrow().is_some()
                || self
                    .fields
                    .iter()
                    .any(|model| model.iter().any(|row| row.changed)),
        );
    }

    /// Apply one change to the editable row `key`.
    fn change(&self, key: &str, apply: impl FnOnce(&mut StreamFieldView)) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        if ui.get_saving() {
            return;
        }
        for model in &self.fields {
            let Some(at) = model.iter().position(|row| row.key == key) else {
                continue;
            };
            let Some(mut row) = model.row_data(at).filter(|row| row.editable) else {
                return;
            };
            apply(&mut row);
            row.changed = self
                .originals
                .borrow()
                .iter()
                .find(|original| original.key == key)
                .is_some_and(|original| !stream_fields::same(original, &row));
            model.set_row_data(at, row);
            self.publish_dirty(&ui);
            return;
        }
    }

    /// Pick a new thumbnail with the system dialog and show it as a draft.
    fn pick_thumbnail(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        if ui.get_saving() || !ui.get_thumbnail_editable() {
            return;
        }
        let Some(path) = crate::file_pick::image(
            crate::file_pick::owner(&window),
            &self.locale.t("stream.images"),
            crate::file_pick::THUMBNAIL,
        ) else {
            return;
        };
        // The source's declared limits decide which file it takes.
        let channel = ui.get_channel().id;
        let stream = channel
            .parse()
            .ok()
            .and_then(|id| self.stream.borrow().current_stream(SourceId(id)).cloned())
            .map(|source| source.stream)
            .unwrap_or_default();
        let max = stream
            .thumbnail_max_bytes
            .map_or(MAX_THUMBNAIL_FILE, u64::from);
        // Read and decode off the window thread: a large file takes time.
        let (done, loaded) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let image = std::fs::metadata(&path)
                .ok()
                .filter(|meta| meta.len() <= max)
                .and_then(|_| std::fs::read(&path).ok())
                .filter(|bytes| stream.thumbnail_type(bytes).is_some())
                .and_then(|bytes| {
                    crate::chat_images::preview(&bytes).map(|picture| (bytes, picture))
                });
            let _ = done.send(image);
        });
        let (window, draft) = (self.window.clone(), Rc::clone(&self.thumbnail));
        let pick = draft.begin_pick(&ui);
        let invalid = self.text("stream.thumbnail_invalid");
        let _ = slint::spawn_local(async move {
            let image = loaded.await.unwrap_or_default();
            let Some(window) = window.upgrade() else {
                return;
            };
            let ui = window.global::<StreamUi>();
            draft.finish_pick(
                &ui,
                pick,
                image.map(|(bytes, picture)| (bytes, Image::from_rgba8(picture))),
                invalid,
            );
        });
    }

    fn publish_targets(&self, ui: &StreamUi<'_>, target: Target) {
        let data = self.stream.borrow();
        let mut new_targets: Vec<_> = data.writable_sources().collect();
        let mut names: Vec<_> = std::iter::once(self.text("shell.all_writable_channels"))
            .chain(
                data.sources()
                    .iter()
                    .filter(|source| source.can_send)
                    .map(|source| source_name(source, &self.locale)),
            )
            .collect();
        ui.set_writable_count(new_targets.len() as i32);
        ui.set_can_send(!new_targets.is_empty());
        // Losing a selected source must never broaden a private choice to all chats.
        let index = match target {
            Target::All => 0,
            Target::One(id) => {
                let position = new_targets
                    .iter()
                    .position(|source| *source == id)
                    .unwrap_or_else(|| {
                        new_targets.push(id);
                        names.push(self.text("stream.unavailable"));
                        new_targets.len() - 1
                    });
                position as i32 + 1
            }
        };
        *self.targets.borrow_mut() = new_targets;
        ui.set_targets(model(names));
        ui.set_target_index(index);
    }

    fn publish_status(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        let model = self.stream.borrow();
        let snapshot = model.snapshot();
        ui.set_viewers_total(snapshot.map_or(0, |s| s.viewers_total).to_string().into());
        ui.set_viewers_partial(snapshot.is_some_and(|s| s.partial));
    }

    fn target(&self, index: i32) -> Target {
        index
            .checked_sub(1)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.targets.borrow().get(index).copied())
            .map_or(Target::All, Target::One)
    }

    fn begin_reply(&self, value: &str) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Ok(id) = value.parse() else { return };
        let ui = window.global::<StreamUi>();
        let reply_target = self.stream.borrow_mut().begin_reply(MessageId(id));
        if let Some(target) = reply_target {
            self.publish_targets(&ui, target);
        }
        self.publish_reply();
    }

    fn publish_reply(&self) {
        if let Some(window) = self.window.upgrade() {
            window
                .global::<StreamUi>()
                .set_reply_label(self.stream.borrow().reply().map_or_else(
                    || "".into(),
                    |reply| {
                        (self
                            .locale
                            .t("stream.replying")
                            .replace("{user}", &reply.mention)
                            + " · "
                            + &reply.quote)
                            .into()
                    },
                ));
        }
    }

    fn copy_message(&self, value: &str) {
        let Ok(id) = value.parse() else { return };
        let stream = self.stream.borrow();
        let message = stream.rows().find_map(|row| match row {
            ChatRow::Message(message) if message.id == MessageId(id) => Some(message),
            _ => None,
        });
        if let Some(message) = message {
            let copied = arboard::Clipboard::new()
                .and_then(|mut clipboard| clipboard.set_text(message.text.as_str()))
                .is_ok();
            self.notice(
                self.text(if copied {
                    "stream.copied"
                } else {
                    "stream.copy_failed"
                }),
                !copied,
            );
        }
    }

    fn send(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        if ui.get_sending() {
            return;
        }
        let target = self.target(ui.get_target_index());
        let request = match self.stream.borrow().prepare_send(target, &ui.get_draft()) {
            Ok(request) => request,
            Err(error) => {
                self.notice(
                    self.text(match error {
                        ComposeError::Empty => "relay.write_a_message_first",
                        ComposeError::NoWritableSource if matches!(target, Target::One(_)) => {
                            "stream.send_lost"
                        }
                        ComposeError::NoWritableSource => "relay.no_writable_channels",
                    }),
                    true,
                );
                return;
            }
        };
        ui.set_sending(true);
        self.notice("".into(), false);
        let this = self.clone();
        let _ = slint::spawn_local(async move {
            let results = request.send(&this.core).await;
            let Some(window) = this.window.upgrade() else {
                return;
            };
            let ui = window.global::<StreamUi>();
            ui.set_sending(false);
            let failed: Vec<_> = results
                .iter()
                .filter(|(_, result)| {
                    !result.as_ref().is_ok_and(|sent| {
                        sent.accepted_parts == sent.total_parts && sent.remaining_text.is_empty()
                    })
                })
                .collect();
            let ok = results.len() - failed.len();
            let delivered = results.iter().any(|(_, result)| match result {
                Ok(sent) => sent.accepted_parts > 0,
                Err(error) => error.data["accepted_parts"].as_u64().unwrap_or_default() > 0,
            });
            if failed.is_empty() {
                ui.set_draft("".into());
                this.stream.borrow_mut().cancel_reply();
                this.publish_reply();
            } else if delivered {
                // A retry must not repeat any part already accepted by this channel.
                let (id, result) = failed[0];
                this.publish_targets(&ui, Target::One(*id));
                let remaining = match result {
                    Ok(sent) => Some(sent.remaining_text.as_str()),
                    Err(error) => error.data["remaining_text"].as_str(),
                };
                if let Some(text) = remaining.filter(|text| !text.is_empty()) {
                    ui.set_draft(text.into());
                    this.stream.borrow_mut().cancel_reply();
                    this.publish_reply();
                }
            }
            let notice = if ok == results.len() {
                template(
                    &this.locale,
                    "stream.send_complete",
                    &[("count", ok as u64)],
                )
            } else if delivered {
                template(
                    &this.locale,
                    "stream.send_partial",
                    &[("ok", ok as u64), ("total", results.len() as u64)],
                )
            } else {
                let failure = results
                    .iter()
                    .find_map(|(_, result)| result.as_ref().err())
                    .map(|error| error.code);
                this.text(match failure {
                    Some(CoreErrorCode::SendNotDeclared) => "stream.send_refused",
                    Some(CoreErrorCode::ConnectionLost | CoreErrorCode::SourceMissing) => {
                        "stream.send_lost"
                    }
                    Some(CoreErrorCode::RateLimited) => "stream.rate_limited",
                    _ => "stream.send_failed",
                })
            };
            this.notice(notice, ok < results.len());
        });
    }

    fn save_details(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        if !ui.get_can_save_details() {
            return;
        }
        let draft = ui.get_channel();
        let rows: Vec<_> = self.fields.iter().flat_map(|model| model.iter()).collect();
        let edit = stream_fields::edit(rows.iter(), self.thumbnail.bytes.borrow().clone());
        if edit.fields().is_empty() {
            return;
        }
        let Ok(id) = draft.id.parse() else { return };
        let Ok(request) = self.stream.borrow().prepare_edit(SourceId(id), edit) else {
            ui.set_details_notice(self.text("stream.edit_refused"));
            return;
        };
        ui.set_saving(true);
        ui.set_details_notice("".into());
        let this = self.clone();
        let _ = slint::spawn_local(async move {
            let result = request.save(&this.core).await;
            let Some(window) = this.window.upgrade() else {
                return;
            };
            let ui = window.global::<StreamUi>();
            ui.set_saving(false);
            match result {
                Ok(()) => {
                    // The picked image stays on screen: the platform's copy
                    // can take a while to change behind the same address.
                    this.thumbnail.bytes.borrow_mut().take();
                    this.publish_details(true);
                    ui.set_details_notice(this.text("stream.saved"));
                }
                Err(error) => ui.set_details_notice(this.text(match error.code {
                    CoreErrorCode::StreamEditRefused => "stream.edit_refused",
                    CoreErrorCode::RateLimited => "stream.rate_limited",
                    _ => "stream.edit_failed",
                })),
            }
        });
    }

    fn set_rules(&self, rules: Vec<Rule>) {
        if let Some(window) = self.window.upgrade() {
            window
                .global::<StreamUi>()
                .set_filtered(rules.iter().any(|r| !r.chat || !r.overlay));
        }
        self.stream.borrow_mut().filters = rules;
        self.publish_rows();
    }

    fn open_filters(&self, reset: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        let stream = self.stream.borrow();
        let saved = if reset {
            &[][..]
        } else {
            stream.filters.as_slice()
        };
        let mut rows = Vec::new();
        let mut fixed = |condition: Match, label, mark| {
            let rule = saved.iter().find(|r| r.condition == condition);
            let (kind, source) = match condition {
                Match::Source(id) => (-3, id.to_string().into()),
                Match::Bots => (-2, SharedString::new()),
                _ => (-1, SharedString::new()),
            };
            rows.push(FilterView {
                kind,
                source,
                label,
                mark,
                chat: rule.is_none_or(|r| r.chat),
                overlay: rule.is_none_or(|r| r.overlay),
                ..Default::default()
            });
        };
        for source in ui.get_sources().iter() {
            if let Ok(id) = source.id.parse() {
                fixed(Match::Source(id), source.name, source.mark);
            }
        }
        fixed(Match::Bots, self.text("bot.messages"), Default::default());
        fixed(
            Match::Commands,
            self.text("styles.chat_commands"),
            Default::default(),
        );
        for rule in saved {
            let (kind, value) = match &rule.condition {
                Match::Contains(s) => (0, s.clone()),
                Match::Author(s) => (1, s.clone()),
                Match::Shorter(n) => (2, n.to_string()),
                _ => continue,
            };
            rows.push(FilterView {
                kind,
                value: value.into(),
                chat: rule.chat,
                overlay: rule.overlay,
                ..Default::default()
            });
        }
        self.rules.set_vec(rows);
        ui.set_filter_error("".into());
        ui.set_filters_open(true);
    }

    fn apply_filters(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<StreamUi>();
        let mut rules = Vec::new();
        for row in self.rules.iter() {
            let value = row.value.trim();
            let condition = match row.kind {
                -3 => Match::Source(row.source.parse().expect("source id")),
                -2 => Match::Bots,
                -1 => Match::Commands,
                0 if !value.is_empty() => Match::Contains(value.into()),
                1 if !value.is_empty() => Match::Author(value.into()),
                2 if value.parse::<usize>().is_ok_and(|n| n > 0) => {
                    Match::Shorter(value.parse().unwrap())
                }
                _ => {
                    ui.set_filter_error(self.text("stream.invalid"));
                    return;
                }
            };
            if row.kind >= 0 || !row.chat || !row.overlay {
                rules.push(Rule {
                    condition,
                    chat: row.chat,
                    overlay: row.overlay,
                });
            }
        }
        ui.set_saving(true);
        let this = self.clone();
        let _ = slint::spawn_local(async move {
            let result = this
                .core
                .settings_set(stream_filters::KEY, serde_json::json!(rules))
                .await;
            if let Some(window) = this.window.upgrade() {
                let ui = window.global::<StreamUi>();
                ui.set_saving(false);
                if result.is_ok() {
                    this.set_rules(rules);
                    ui.set_filters_open(false);
                } else {
                    ui.set_filter_error(this.text("stream.save_failed"));
                }
            }
        });
    }
}

fn set_strings(window: &AppWindow, locale: &Locale) {
    let strings = window.global::<StreamStrings>();
    let text = |key| SharedString::from(locale.t(key));
    strings.set_search(text("shell.search"));
    strings.set_first(text("shell.connect_your_first_platform"));
    strings.set_setup(text("shell.use_setup_to_connect_a_channel"));
    strings.set_stopped(text("shell.chat_is_not_collecting"));
    strings.set_start(text("shell.start_collection_when_you_are_ready"));
    strings.set_waiting(text("shell.incoming_messages_will_appear_here"));
    strings.set_summary(text("stream.summary"));
    strings.set_no_chat(text("stream.no_chat"));
    strings.set_open_setup(text("stream.open_setup"));
    strings.set_login_title(text("stream.login_title"));
    strings.set_login_help(text("stream.login_help"));
    strings.set_change(text("shell.change_the_search_or_filter"));
    strings.set_all(text("shell.all"));
    strings.set_all_writable(text("shell.all_writable_channels"));
    strings.set_send_to(text("shell.send_message_to"));
    strings.set_sign_in(text("shell.sign_in_to_send_messages"));
    strings.set_events(text("id.category.events"));
    strings.set_pause(text("shell.pause_auto_scroll"));
    strings.set_test(text("shell.test_message"));
    strings.set_words(text("stream.words"));
    strings.set_names(text("stream.names"));
    strings.set_characters(text("stream.characters"));
    strings.set_apply(text("editor.apply"));
    strings.set_chat(text("shell.kind.chat"));
    strings.set_done(text("shell.done"));
    strings.set_details(text("stream.details"));
    strings.set_back(text("shell.back"));
    strings.set_tags(text("stream.tags"));
    strings.set_started(text("stream.started"));
    strings.set_edit(text("sources.edit_row"));
    strings.set_save(text("shell.save"));
    strings.set_inactive(text("stream.inactive"));
    strings.set_filters(text("stream.filters"));
    strings.set_filter_title(text("stream.filter_title"));
    strings.set_show_in(text("stream.show_in"));
    strings.set_overlay(text("stream.overlay"));
    strings.set_add_rule(text("stream.add_rule"));
    strings.set_remove_rule(text("stream.remove_rule"));
    strings.set_reset(text("stream.reset"));
    strings.set_contains(text("stream.contains"));
    strings.set_author(text("stream.author"));
    strings.set_shorter(text("stream.shorter"));
    strings.set_filter_hint(text("stream.filter_hint"));
    strings.set_clear(text("stream.clear"));
    strings.set_no_events(text("stream.no_events"));
    strings.set_readonly(text("stream.readonly"));
    strings.set_choose(text("stream.choose"));
    strings.set_close_events(text("stream.close_events"));
    strings.set_clear_ask(text("stream.clear_ask"));
    strings.set_events_hint(text("stream.events_hint"));
    strings.set_empty(text("shell.waiting_for_messages"));
    strings.set_empty_search(text("shell.no_matching_messages"));
    strings.set_current_stream(text("shell.current_stream"));
    strings.set_write(text("shell.type_a_message"));
    strings.set_send(text("stream.send"));
    strings.set_follow(text("stream.follow"));
    strings.set_reply(text("shell.reply"));
    strings.set_cancel_reply(text("shell.cancel_reply"));
    strings.set_pin(text("shell.pin"));
    strings.set_unpin(text("shell.unpin"));
    strings.set_copy(text("stream.copy"));
    strings.set_stream_title(text("stream.title"));
    strings.set_category(text("sources.category"));
    strings.set_viewers(text("stream.viewers"));
    strings.set_partial_hint(text("stream.viewers_partial"));
    strings.set_cancel(text("stream.cancel"));
    strings.set_close(text("stream.close"));
    strings.set_thumbnail(text("stream.thumbnail"));
    strings.set_change_thumbnail(text("stream.change_thumbnail"));
    strings.set_add_tag(text("stream.add_tag"));
    strings.set_remove_tag(text("stream.remove_tag"));
    strings.set_uptime(text("stream.uptime"));
    strings.set_likes(text("stream.likes"));
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(items)))
}

fn channel_name(source: &SourceInfo) -> SharedString {
    match (source.label.as_str(), source.input.value()) {
        ("", "") => platform(&source.adapter_id).0,
        ("", channel) => channel.into(),
        (label, _) => label.into(),
    }
}

fn source_name(source: &SourceInfo, locale: &Locale) -> SharedString {
    let name = channel_name(source);
    let mode = locale.t(match source.mode {
        SourceMode::Api => "apps.tab.platform_api",
        SourceMode::Website => "apps.tab.website",
    });
    format!("{name} · {mode}").into()
}

fn template(locale: &Locale, key: &str, values: &[(&str, u64)]) -> SharedString {
    let mut text = locale.t(key);
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), &value.to_string());
    }
    text.into()
}

fn animated(row: &StreamChatView) -> bool {
    [&row.parts, &row.badges, &row.avatar]
        .iter()
        .any(|parts| parts.iter().any(|part| part.frames > 1))
}

fn picture_part(image: &ChatImage, label: &str, address: &str) -> ChatPart {
    ChatPart {
        image: true,
        text: label.into(),
        source: address.into(),
        picture: image.image.clone(),
        frames: image.frames,
        frame_width: image.width,
        frame_height: image.height,
        timeline: image.timeline.clone(),
        ..Default::default()
    }
}

/// An image part when the address is a web address: loaded, or its label
/// until it loads. Any other address shows only the label.
fn image_part(source: &str, label: &str, images: &ChatImages) -> ChatPart {
    let Some(url) = web_url(source) else {
        return ChatPart {
            text: label.into(),
            ..Default::default()
        };
    };
    let address = url.as_str();
    match images.get(address) {
        Some(image) => picture_part(&image, label, address),
        None => ChatPart {
            text: label.into(),
            source: address.into(),
            ..Default::default()
        },
    }
}

fn word_part(word: &str) -> ChatPart {
    let address = word.trim_end_matches(LINK_END);
    ChatPart {
        text: word.into(),
        link: web_url(address).map_or_else(SharedString::new, |url| url.as_str().into()),
        ..Default::default()
    }
}

/// Words and images of rich content; the layout wraps between parts.
fn content_view(parts: &[ContentPart], images: &ChatImages) -> Vec<ChatPart> {
    let mut out = Vec::new();
    for part in parts {
        match part {
            ContentPart::Text(text) => out.extend(text.split_whitespace().map(word_part)),
            ContentPart::Image { source, label } => out.push(image_part(source, label, images)),
        }
    }
    out
}

fn chat_view(row: &ChatRow, locale: &Locale, images: &ChatImages) -> StreamChatView {
    match row {
        ChatRow::Skipped(count) => StreamChatView {
            skipped: template(locale, "stream.skipped", &[("count", *count)]),
            ..Default::default()
        },
        ChatRow::Message(message) => {
            let payload = &message.payload;
            let name = |field: &str| payload[field].as_str().unwrap_or_default();
            // The message's own platform, as 0.2.7 shows it; else the source's.
            let mark = [name("type"), name("adapter")]
                .into_iter()
                .map(|id| platform(id).1)
                .find(|mark| !mark.path.is_empty())
                .unwrap_or_else(|| platform("").1);
            let avatar: Vec<_> = Some(name("chatimg"))
                .filter(|source| web_url(source).is_some())
                .map(|source| image_part(source, "", images))
                .into_iter()
                .collect();
            let author_color = name("nameColor")
                .strip_prefix('#')
                .filter(|hex| hex.len() == 6)
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .map(|rgb| Color::from_argb_encoded(0xff000000 | rgb));
            let badges: Vec<_> = payload["chatbadges"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|badge| {
                    let text = badge["type"] == "text";
                    let fields = if text {
                        ["text", "title", "alt"]
                    } else {
                        ["title", "alt", "text"]
                    };
                    let label = fields
                        .iter()
                        .filter_map(|key| badge[*key].as_str())
                        .map(str::trim)
                        .find(|text| !text.is_empty())
                        .unwrap_or_default();
                    let source = badge["src"].as_str().filter(|_| !text);
                    match source.filter(|source| web_url(source).is_some()) {
                        Some(source) => Some(image_part(source, label, images)),
                        None => (!label.is_empty()).then(|| ChatPart {
                            text: label.into(),
                            ..Default::default()
                        }),
                    }
                })
                .take(3)
                .collect();
            let stamp = message
                .received_at
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|elapsed| gdv_core::time::iso_string(elapsed.as_millis() as i64))
                .and_then(|iso| iso.get(11..16).map(|time| format!("{time} UTC")));
            let event = payload["event"].as_bool() == Some(true) || !name("event").is_empty();
            let question = message.text.trim_end().ends_with('?');
            let first = payload["firstMessage"] == true || payload["firstmessage"] == true;
            StreamChatView {
                id: message.id.0.to_string().into(),
                author: message.author.as_str().into(),
                body: chat_text(&message.text),
                rich: !message.parts.is_empty(),
                parts: model(content_view(&message.parts, images)),
                author_color: author_color.unwrap_or_default(),
                custom_author_color: author_color.is_some(),
                mark,
                avatar: model(avatar),
                badges: model(badges),
                stamp: stamp.unwrap_or_default().into(),
                question,
                tag: [
                    question.then(|| locale.t("engage.tag.question")),
                    first.then(|| locale.t("engage.tag.first_message")),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
                .into(),
                event_label: if event && !name("event").is_empty() {
                    name("event").into()
                } else if event {
                    locale.t("stream.event").into()
                } else {
                    "".into()
                },
                skipped: "".into(),
                pinned: message.pinned,
                can_reply: message.source.is_some()
                    && (!name("username").is_empty() || !message.author.is_empty()),
            }
        }
    }
}

fn web_url(text: &str) -> Option<Url> {
    let url = Url::parse(text).ok()?;
    (matches!(url.scheme(), "https" | "http")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && gdv_core::guard::check_request(&url).is_ok())
    .then_some(url)
}

fn escape_markdown(text: &str, out: &mut String) {
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// Punctuation after an address that is not part of it.
const LINK_END: [char; 8] = ['.', ',', '!', '?', ')', ']', '}', ';'];

fn chat_text(text: &str) -> StyledText {
    if !text.contains("https://") && !text.contains("http://") {
        return StyledText::from_plain_text(text);
    }
    let mut markdown = String::new();
    let mut linked = false;
    for segment in text.split_inclusive(char::is_whitespace) {
        let word = segment.trim_end();
        let address = word.trim_end_matches(LINK_END);
        if let Some(url) = web_url(address) {
            linked = true;
            markdown.push('[');
            escape_markdown(address, &mut markdown);
            markdown.push_str("](<");
            markdown.push_str(url.as_str());
            markdown.push_str(">)");
            escape_markdown(&word[address.len()..], &mut markdown);
        } else {
            escape_markdown(word, &mut markdown);
        }
        markdown.push_str(&segment[word.len()..]);
    }
    if linked {
        if let Ok(styled) = StyledText::from_markdown(&markdown) {
            return styled;
        }
    }
    StyledText::from_plain_text(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn thumbnail(side: u32) -> Option<(Vec<u8>, Image)> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(side, side)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let bytes = bytes.into_inner();
        let picture = crate::chat_images::preview(&bytes).unwrap();
        Some((bytes, Image::from_rgba8(picture)))
    }

    #[test]
    fn thumbnail_latest_choice_wins_even_if_the_first_pick_finishes_last() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let ui = window.global::<StreamUi>();
        ui.set_thumbnail_editable(true);
        let draft = Thumbnail::default();
        let remote = draft.fetch.get();
        let first = draft.begin_pick(&ui);
        let second = draft.begin_pick(&ui);
        draft.finish_pick(&ui, second, thumbnail(2), "invalid".into());
        draft.finish_pick(&ui, first, thumbnail(1), "invalid".into());
        draft.finish_preview(&ui, remote, thumbnail(3).unwrap().1);
        assert_eq!(ui.get_thumbnail().size().width, 2);
        let edit = stream_fields::edit(std::iter::empty(), draft.bytes.borrow().clone());
        assert_eq!(edit.thumbnail, thumbnail(2).map(|(bytes, _)| bytes));
        assert!(ui.get_dirty());
    }

    #[test]
    fn thumbnail_save_waits_for_the_latest_pick_and_stale_errors_do_not_replace_notices() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let ui = window.global::<StreamUi>();
        ui.set_thumbnail_editable(true);
        ui.set_dirty(true);
        let draft = Thumbnail::default();
        let first = draft.begin_pick(&ui);
        let second = draft.begin_pick(&ui);
        let third = draft.begin_pick(&ui);
        draft.finish_pick(&ui, first, thumbnail(1), "invalid".into());
        assert!(!ui.get_can_save_details());
        assert!(!ui.get_has_thumbnail());
        draft.finish_pick(&ui, third, thumbnail(3), "invalid".into());
        assert!(ui.get_can_save_details());
        ui.set_saving(true);
        assert!(!ui.get_can_save_details());
        draft.bytes.borrow_mut().take();
        ui.set_saving(false);
        ui.set_dirty(false);
        ui.set_details_notice("saved".into());
        draft.finish_pick(&ui, second, None, "invalid".into());
        assert_eq!(ui.get_details_notice(), "saved");
        assert!(!ui.get_dirty());
        let invalid = draft.begin_pick(&ui);
        draft.finish_pick(&ui, invalid, None, "invalid".into());
        assert_eq!(ui.get_details_notice(), "invalid");
        assert!(ui.get_can_save_details());
    }

    #[test]
    fn thumbnail_discard_reopen_and_permission_loss_invalidate_pending_loads() {
        i_slint_backend_testing::init_no_event_loop();
        let window = AppWindow::new().unwrap();
        let ui = window.global::<StreamUi>();
        ui.set_thumbnail_editable(true);
        let draft = Thumbnail::default();
        for lose_permission in [false, true] {
            let first = draft.begin_pick(&ui);
            draft.finish_pick(&ui, first, thumbnail(1), "invalid".into());
            let pending = draft.begin_pick(&ui);
            if lose_permission {
                draft.set_editable(&ui, false);
                draft.set_editable(&ui, true);
            } else {
                draft.reset(&ui);
            }
            draft.finish_pick(&ui, pending, thumbnail(2), "invalid".into());
            assert!(!ui.get_has_thumbnail());
            assert!(!ui.get_thumbnail_changed());
            assert!(!ui.get_dirty());
            assert!(ui.get_can_save_details());
            assert!(draft.bytes.borrow().is_none());
        }
    }

    fn texts(parts: &ModelRc<ChatPart>) -> Vec<String> {
        parts.iter().map(|part| part.text.to_string()).collect()
    }

    #[test]
    fn chat_shows_text_badges_and_image_badges_without_exposing_sources() {
        let (images, _results) = ChatImages::new();
        // Known failures: the test starts no fetch.
        for address in [
            "https://example.invalid/unlabelled",
            "https://example.invalid/labelled",
        ] {
            images.store(address.into(), None);
        }
        let mut stream = StreamModel::default();
        let update = crate::stream::StreamUpdate::Message {
            source: None,
            payload: json!({
                "type": "youtube",
                "chatname": "Viewer",
                "chatmessage": "Look https://example.invalid/chat",
                "textonly": true,
                "chatbadges": [
                    {"type": "text", "text": "🛡️"},
                    {"type": "img", "src": "file:///local.png", "title": " ", "alt": "Mod"},
                    {"type": "img", "src": "https://example.invalid/unlabelled"},
                    {"type": "img", "src": "https://example.invalid/labelled", "title": "Owner"},
                ]
            }),
        };
        assert!(stream.apply(update).is_some());
        let locale = Locale::new("en");
        let body = "Look https://example.invalid/chat";
        let view = chat_view(stream.rows().next().unwrap(), &locale, &images);
        assert_eq!(texts(&view.badges), ["🛡️", "Mod", ""]);
        let sources: Vec<_> = view.badges.iter().map(|badge| badge.source).collect();
        assert_eq!(sources, ["", "", "https://example.invalid/unlabelled"]);
        assert!(!view.rich);
        assert_eq!(view.parts.row_count(), 0);
        assert_eq!(view.body, chat_text(body));
        assert_ne!(view.body, StyledText::from_plain_text(body));
    }

    #[test]
    fn rich_chat_flows_words_and_images_and_loaded_images_replace_labels() {
        let (images, _results) = ChatImages::new();
        let emote = "https://example.invalid/emote.gif";
        let avatar = "https://example.invalid/avatar.png";
        images.store(emote.into(), None);
        images.store(avatar.into(), None);
        let mut stream = StreamModel::default();
        stream.apply(crate::stream::StreamUpdate::Message {
            source: None,
            payload: json!({
                "type": "twitch",
                "adapter": "test",
                "chatimg": avatar,
                "chatname": "Viewer",
                "chatmessage": "hi <img src=\"https://example.invalid/emote.gif\" alt=\"Wave\"> see https://example.invalid/a. <img src=\"data:x\" alt=\"Local\">",
            }),
        });
        let view = chat_view(stream.rows().next().unwrap(), &Locale::new("en"), &images);
        assert!(view.rich);
        assert_eq!(view.mark, platform("twitch").1);
        assert!(!view.mark.path.is_empty());
        assert_eq!(view.avatar.row_data(0).unwrap().source, avatar);
        assert_eq!(
            texts(&view.parts),
            ["hi", "Wave", "see", "https://example.invalid/a.", "Local"]
        );
        let parts: Vec<_> = view.parts.iter().collect();
        assert_eq!(parts[1].source, emote);
        assert!(!parts[1].image);
        assert_eq!(parts[3].link, "https://example.invalid/a");
        assert_eq!(parts[4].source, "");
        assert!(!animated(&view));

        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            for shade in [0, 255] {
                let frame = image::RgbaImage::from_pixel(2, 2, image::Rgba([shade, 0, 0, 255]));
                encoder.encode_frame(image::Frame::new(frame)).unwrap();
            }
        }
        let picture = crate::chat_images::decode(&gif).unwrap();
        let image = images.store(emote.into(), Some(picture)).unwrap();
        view.parts
            .set_row_data(1, picture_part(&image, &parts[1].text, emote));
        assert!(animated(&view));
        let again = chat_view(stream.rows().next().unwrap(), &Locale::new("en"), &images);
        let part = again.parts.row_data(1).unwrap();
        assert!(part.image);
        assert_eq!(
            (part.frames, part.frame_width, part.text.as_str()),
            (2, 2, "Wave")
        );
    }
}
