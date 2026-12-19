//! Saved chat overlays and live receiver status.

use crate::locale::Locale;
use crate::{
    AppWindow, CatalogItem, IconName, OverlayStrings, OverlayUi, Place, SetupUi, SetupWidgetView,
};
use gdv_core::overlay::is_widget_id;
use gdv_core::{CoreError, CoreErrorCode, CoreEvent, CoreHandle, RelayStatus};
use serde_json::{json, Value};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;
use url::Url;

const WIDGETS: &str = "overlay_widgets";

/// The Add widget catalog of the mockup: name and description keys, category
/// (an index into `CATEGORIES`) and icon.
const CATALOG: [(&str, &str, usize, IconName); 36] = [
    (
        "id.widget.chat_overlay",
        "id.desc.live_messages_from_connected_channels",
        1,
        IconName::MessageSquare,
    ),
    (
        "id.widget.featured_message",
        "id.desc.show_a_selected_viewer_message",
        1,
        IconName::Star,
    ),
    (
        "id.widget.event_alerts",
        "id.desc.animated_alerts_for_incoming_events",
        2,
        IconName::Radio,
    ),
    (
        "id.widget.activity_feed",
        "id.desc.recent_events_in_a_persistent_list",
        2,
        IconName::List,
    ),
    (
        "id.widget.tip_jar",
        "id.desc.donation_goal_and_progress",
        2,
        IconName::Star,
    ),
    (
        "id.widget.viewer_queue",
        "id.desc.viewer_queue_display",
        3,
        IconName::ListChecks,
    ),
    (
        "id.widget.poll",
        "id.desc.live_vote_results",
        3,
        IconName::Table2,
    ),
    (
        "id.widget.emote_wall",
        "id.desc.emotes_from_chat",
        3,
        IconName::Sparkles,
    ),
    (
        "id.widget.hype_meter",
        "id.desc.audience_activity",
        3,
        IconName::CircleGauge,
    ),
    (
        "id.widget.word_cloud",
        "id.desc.frequent_words_from_chat",
        3,
        IconName::MessageSquare,
    ),
    (
        "id.widget.battle_royale",
        "id.desc.chat_driven_game",
        3,
        IconName::Gamepad2,
    ),
    (
        "id.widget.gif_sticker_rewards",
        "id.desc.visual_rewards",
        4,
        IconName::Film,
    ),
    (
        "id.widget.media_actions",
        "id.desc.event_flow_audio_and_visual_actions",
        4,
        IconName::Play,
    ),
    (
        "id.widget.ticker_credits",
        "id.desc.scrolling_names_and_credits",
        5,
        IconName::List,
    ),
    (
        "id.widget.banner",
        "id.desc.stream_information_or_socials",
        5,
        IconName::Monitor,
    ),
    (
        "id.widget.timer",
        "id.desc.countdown_or_elapsed_time",
        5,
        IconName::History,
    ),
    (
        "id.widget.starting_soon",
        "id.desc.stream_intermission_screen",
        5,
        IconName::Monitor,
    ),
    (
        "id.widget.custom_overlay",
        "id.desc.use_a_custom_html_widget",
        6,
        IconName::FileText,
    ),
    (
        "id.widget.streamelements_import",
        "id.desc.import_compatible_widget_files",
        6,
        IconName::FileArchive,
    ),
    (
        "id.activity.giveaway",
        "id.desc.display_giveaway_entries_and_winner",
        3,
        IconName::Star,
    ),
    (
        "id.activity.trivia",
        "id.desc.show_a_trivia_question_and_winner",
        3,
        IconName::ListChecks,
    ),
    (
        "id.widget.captions",
        "id.desc.live_speech_captions",
        5,
        IconName::MessageSquare,
    ),
    (
        "id.widget.reactions_overlay",
        "id.desc.display_audience_reactions",
        3,
        IconName::Sparkles,
    ),
    (
        "id.widget.viewer_map",
        "id.desc.locations_shared_by_viewers",
        3,
        IconName::Globe,
    ),
    (
        "id.widget.leaderboard",
        "id.desc.rank_viewers_by_points_or_activity",
        3,
        IconName::Table2,
    ),
    (
        "id.widget.scoreboard",
        "id.desc.display_scores_for_teams_or_players",
        5,
        IconName::Table2,
    ),
    (
        "id.widget.spotify_now_playing",
        "id.desc.current_track_metadata",
        4,
        IconName::Play,
    ),
    (
        "id.widget.ai_event_overlay",
        "id.desc.display_ai_generated_event_responses",
        2,
        IconName::Bot,
    ),
    (
        "id.widget.ai_cohost_overlay",
        "id.desc.display_cohost_responses",
        5,
        IconName::Bot,
    ),
    (
        "id.widget.points_scoreboard",
        "id.desc.rank_viewers_by_loyalty_balance",
        3,
        IconName::Table2,
    ),
    (
        "id.widget.viewer_counts",
        "id.desc.viewer_and_chatter_counts_per_platform",
        3,
        IconName::Eye,
    ),
    (
        "id.widget.supporter_showcase",
        "id.desc.recent_and_top_supporter_events",
        2,
        IconName::Star,
    ),
    (
        "id.widget.stream_stats_strip",
        "id.desc.stream_activity_in_a_horizontal_strip",
        5,
        IconName::CircleGauge,
    ),
    (
        "id.widget.stacked_goals",
        "id.desc.several_event_goals_in_one_source",
        2,
        IconName::Table2,
    ),
    (
        "id.widget.subathon_timer",
        "id.desc.event_extended_countdown",
        5,
        IconName::History,
    ),
    (
        "id.widget.counter_display",
        "id.desc.a_named_counter_from_automation",
        5,
        IconName::Table2,
    ),
];
const CATEGORIES: [&str; 7] = [
    "id.option.all",
    "id.group.chat",
    "id.category.events",
    "id.category.audience",
    "id.group.media",
    "id.category.stream",
    "id.category.custom",
];
/// The catalog type the overlay server renders now: a widget with `layout: chat`.
const CREATABLE: &str = "id.widget.chat_overlay";

pub(crate) mod bindings;
pub mod editor;
#[cfg(windows)]
pub mod preview;

pub fn bind(
    window: &AppWindow,
    core: CoreHandle,
    locale: Arc<Locale>,
    profile: std::path::PathBuf,
) {
    bindings::bind(window, core.clone(), Arc::clone(&locale), profile);
    let strings = window.global::<OverlayStrings>();
    let t = |key| SharedString::from(locale.t(key));
    strings.set_my_widgets(t("widgets.my_widgets"));
    strings.set_chat(t("id.widget.chat_overlay"));
    strings.set_name(t("widgets.name"));
    strings.set_save_name(t("widgets.save_name"));
    strings.set_copy_url(t("overlays.copy_obs_url"));
    strings.set_browser_source_help(t("settings.viewer_facing_output_obs_browser_source"));
    strings.set_relay_error(t("relay.the_chat_relay_is_not_connected"));
    strings.set_server_error(t("overlays.server_unavailable"));
    strings.set_retry(t("relay.retry"));
    strings.set_cancel(t("widgets.cancel"));
    strings.set_add_widget(t("widgets.add_widget"));
    strings.set_find_widget(t("widgets.find_a_widget"));
    strings.set_no_matching(t("widgets.no_matching_widgets"));
    strings.set_later(t("overlays.later"));
    strings.set_close(t("overlays.close"));
    strings.set_widget_settings(t("widgets.widget_settings"));
    strings.set_rename_help(
        locale
            .t("widgets.renaming_does_not_change_the_browser")
            .replace("{type}", &locale.t(CREATABLE))
            .into(),
    );
    strings.set_duplicate(t("widgets.duplicate_widget"));
    strings.set_delete_widget(t("widgets.delete_widget"));
    strings.set_delete_title(t("activity.delete_widget"));
    strings.set_delete_help(t("activity.its_browser_source_url_will_no"));
    strings.set_resize_list(t("overlays.resize_list"));
    strings.set_resize_settings(t("overlays.resize_settings"));

    let ui = window.global::<OverlayUi>();
    let weak = window.as_weak();
    let chat = t(CREATABLE);
    let catalog_locale = Arc::clone(&locale);
    ui.set_categories(ModelRc::from(Rc::new(VecModel::from(
        CATEGORIES.iter().map(|key| t(key)).collect::<Vec<_>>(),
    ))));
    let filter_window = window.as_weak();
    let filter_locale = Arc::clone(&locale);
    ui.on_filter_catalog(move || {
        if let Some(window) = filter_window.upgrade() {
            publish_catalog(&window, &filter_locale);
        }
    });
    ui.on_open(move |id| {
        let Some(window) = weak.upgrade() else { return };
        let ui = window.global::<OverlayUi>();
        if ui.get_busy() {
            return;
        }
        if id.is_empty() {
            // The new widget takes the type name, numbered when that name is taken.
            let widgets = window.global::<SetupUi>().get_widgets();
            let taken = |name: &str| widgets.iter().any(|w| w.title == name);
            let name = (2..)
                .map(|n| format!("{chat} {n}"))
                .find(|name| !taken(name))
                .filter(|_| taken(&chat))
                .unwrap_or_else(|| chat.to_string());
            ui.set_notice(SharedString::default());
            ui.set_new_name(name.into());
            ui.set_catalog_query(SharedString::default());
            ui.set_category(0);
            publish_catalog(&window, &catalog_locale);
            ui.set_choice(0);
            ui.set_adding(true);
        } else {
            select_widget(&window, id);
        }
    });
    let weak = window.as_weak();
    ui.on_close(move || {
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<OverlayUi>();
            ui.set_adding(false);
            open_first(&window);
        }
    });
    let dispatch = {
        let weak = window.as_weak();
        let core = core.clone();
        let locale = Arc::clone(&locale);
        move |action| run(weak.clone(), core.clone(), Arc::clone(&locale), action)
    };
    let save = dispatch.clone();
    ui.on_save(move |id, name| save(Action::Save(id, name)));
    let copy = dispatch.clone();
    ui.on_copy_url(move |id| copy(Action::Copy(id)));
    ui.on_retry(move || dispatch(Action::Retry));

    let weak = window.as_weak();
    let mut events = core.subscribe();
    let _ = slint::spawn_local(async move {
        refresh(&weak, &core, &locale).await;
        loop {
            match events.recv().await {
                Ok(CoreEvent::SettingsChanged { key })
                    if key == WIDGETS || key.starts_with("overlay_widgets.") => {}
                Ok(CoreEvent::RelayStatus { .. } | CoreEvent::OverlayStatus { .. })
                | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
                _ => continue,
            }
            if !refresh(&weak, &core, &locale).await {
                break;
            }
        }
    });
}

/// The catalog rows that match the search text and the category.
fn publish_catalog(window: &AppWindow, locale: &Locale) {
    let ui = window.global::<OverlayUi>();
    let query = ui.get_catalog_query().to_lowercase();
    let category = usize::try_from(ui.get_category()).unwrap_or_default();
    let rows: Vec<CatalogItem> = CATALOG
        .iter()
        .filter(|(_, _, group, _)| category == 0 || *group == category)
        .map(|&(name, about, group, icon)| {
            (
                locale.t(CATEGORIES[group]),
                CatalogItem {
                    title: locale.t(name).into(),
                    about: locale.t(about).into(),
                    icon,
                    available: name == CREATABLE,
                },
            )
        })
        .filter(|(group, item)| {
            [item.title.as_str(), item.about.as_str(), group.as_str()]
                .iter()
                .any(|text| text.to_lowercase().contains(&query))
        })
        .map(|(_, item)| item)
        .collect();
    ui.set_catalog(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// With nothing open, the editor opens the first widget.
pub(crate) fn open_first(window: &AppWindow) {
    let ui = window.global::<OverlayUi>();
    if ui.get_adding() || !ui.get_selected().is_empty() {
        return;
    }
    if let Some(widget) = window.global::<SetupUi>().get_widgets().iter().next() {
        select_widget(window, widget.id);
    }
}

fn select_widget(window: &AppWindow, id: SharedString) {
    let widgets = window.global::<SetupUi>().get_widgets();
    let Some(widget) = widgets.iter().find(|widget| widget.id == id) else {
        return;
    };
    let ui = window.global::<OverlayUi>();
    ui.set_notice(SharedString::default());
    ui.set_adding(false);
    ui.set_selected(id);
    ui.set_draft_name(widget.title);
}

enum Action {
    Save(SharedString, SharedString),
    Copy(SharedString),
    Retry,
}

enum Outcome {
    Saved(String),
    Address(Url),
    Retried,
}

fn run(weak: slint::Weak<AppWindow>, core: CoreHandle, locale: Arc<Locale>, action: Action) {
    let Some(window) = weak.upgrade() else { return };
    let ui = window.global::<OverlayUi>();
    if ui.get_busy() {
        return;
    }
    ui.set_busy(true);
    ui.set_notice(SharedString::default());
    let _ = slint::spawn_local(async move {
        let (result, error_key) = match action {
            Action::Save(_, ref name) if name.trim().is_empty() => (
                Err(CoreError::new(CoreErrorCode::InvalidSetting)),
                "activity.enter_a_widget_name",
            ),
            Action::Save(id, name) => (
                save_widget(&core, &id, name.trim())
                    .await
                    .map(Outcome::Saved),
                "overlays.save_failed",
            ),
            Action::Copy(id) => (
                widget_url(&core, &id).await.map(Outcome::Address),
                "relay.this_widget_has_no_obs_address",
            ),
            Action::Retry => (
                core.overlay_start().await.and_then(|status| {
                    if status.running {
                        Ok(Outcome::Retried)
                    } else {
                        Err(CoreError::new(CoreErrorCode::NotRunning))
                    }
                }),
                "overlays.server_unavailable",
            ),
        };
        if matches!(&result, Ok(Outcome::Saved(_) | Outcome::Retried)) {
            refresh(&weak, &core, &locale).await;
        }
        if let Some(window) = weak.upgrade() {
            let ui = window.global::<OverlayUi>();
            ui.set_busy(false);
            match result {
                Ok(Outcome::Saved(id)) => {
                    select_widget(&window, id.into());
                    ui.set_notice(locale.t("overlays.name_saved").into());
                }
                Ok(Outcome::Address(url)) if window.get_place() == Place::Overlays => {
                    let copied = arboard::Clipboard::new()
                        .and_then(|mut clipboard| clipboard.set_text(url.as_str()))
                        .is_ok();
                    let key = if copied {
                        "relay.overlay_url_copied"
                    } else {
                        "overlays.copy_failed"
                    };
                    ui.set_notice(locale.t(key).into());
                }
                Ok(Outcome::Address(_) | Outcome::Retried) => {}
                Err(_) => ui.set_notice(locale.t(error_key).into()),
            }
        }
    });
}

async fn create_widget(core: &CoreHandle, values: Value) -> Result<String, CoreError> {
    // Never assign a removed browser source's address to another widget.
    let id = format!("chat-{:032x}", rand::random::<u128>());
    core.settings_set(&format!("{WIDGETS}.{id}"), values)
        .await?;
    Ok(id)
}

async fn save_widget(core: &CoreHandle, id: &str, name: &str) -> Result<String, CoreError> {
    if id.is_empty() {
        create_widget(core, json!({ "name": name, "layout": "chat" })).await
    } else {
        let settings = core.settings_get(WIDGETS).await?;
        if !is_widget_id(id) || !is_chat(settings.get(id).unwrap_or(&Value::Null)) {
            return Err(CoreError::new(CoreErrorCode::InvalidSetting));
        }
        core.settings_set(&format!("{WIDGETS}.{id}.name"), json!(name))
            .await?;
        Ok(id.to_owned())
    }
}

async fn widget_url(core: &CoreHandle, id: &str) -> Result<Url, CoreError> {
    let missing = || CoreError::new(CoreErrorCode::NotRunning);
    if !is_widget_id(id) || !is_chat(&core.settings_get(&format!("{WIDGETS}.{id}")).await?) {
        return Err(CoreError::new(CoreErrorCode::InvalidSetting));
    }
    let relay = core.relay_status().await?;
    let overlay = core.overlay_status().await?;
    if !relay.running || !overlay.running || !overlay.has_token {
        return Err(missing());
    }
    let auth = core.settings_get("localMediaLibrary.token").await?;
    let room = core.settings_get("streamID").await?;
    let auth = auth
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(missing)?;
    let room = room
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or_else(missing)?;
    let mut url =
        Url::parse(&format!("http://127.0.0.1:{}", overlay.port)).map_err(|_| missing())?;
    url.path_segments_mut()
        .map_err(|_| missing())?
        .push(auth)
        .push("overlay.html");
    url.query_pairs_mut()
        .append_pair("session", room)
        .append_pair("localserverport", &relay.port.to_string())
        .append_pair("widget", id);
    Ok(url)
}

fn is_chat(settings: &Value) -> bool {
    settings.is_object()
        && settings
            .get("layout")
            .is_none_or(|value| value.as_str() == Some("chat"))
}

fn widget_views(
    settings: &Value,
    relay: Option<&RelayStatus>,
    locale: &Locale,
) -> Vec<SetupWidgetView> {
    let Some(widgets) = settings.as_object() else {
        return Vec::new();
    };
    widgets
        .iter()
        .filter(|(id, settings)| is_widget_id(id) && is_chat(settings))
        .map(|(id, settings)| {
            let connected = relay.is_some_and(|relay| relay.running && relay.widgets.contains(id));
            let title = settings
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .map_or_else(|| locale.t("id.widget.chat_overlay"), str::to_owned);
            let status = locale.t(if connected {
                "id.diag.connected"
            } else {
                "id.diag.configured"
            });
            SetupWidgetView {
                id: id.as_str().into(),
                title: title.into(),
                status: status.into(),
                connected,
            }
        })
        .collect()
}

async fn refresh(weak: &slint::Weak<AppWindow>, core: &CoreHandle, locale: &Locale) -> bool {
    let settings = core.settings_get(WIDGETS).await;
    let relay = core.relay_status().await;
    let overlay = core.overlay_status().await;
    let Some(window) = weak.upgrade() else {
        return false;
    };
    let ui = window.global::<OverlayUi>();
    ui.set_relay_ready(relay.as_ref().is_ok_and(|status| status.running));
    ui.set_overlay_ready(overlay.is_ok_and(|status| status.running && status.has_token));
    let setup = window.global::<SetupUi>();
    if let Ok(settings) = settings {
        let widgets = widget_views(&settings, relay.as_ref().ok(), locale);
        setup.set_widgets(ModelRc::from(Rc::new(VecModel::from(widgets))));
        setup.set_widgets_loaded(true);
        setup.set_widgets_error(SharedString::default());
        open_first(&window);
    } else {
        setup.set_widgets_error(locale.t("overlays.load_failed").into());
    }
    true
}

#[cfg(test)]
mod tests;
