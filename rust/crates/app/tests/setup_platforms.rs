// Element queries require the Slint metadata enabled by build.rs in debug builds.
#![cfg(debug_assertions)]

use gdv_app::locale::Locale;
use gdv_app::{AppWindow, ObsUi, OverlayUi, Place, PortsUi, SetupUi, SourceStrings, SourceUi};
use gdv_core::runtime::start_with_adapters;
use gdv_core::settings::SettingsStore;
use gdv_core::testkit::TestAdapter;
use gdv_core::{temp_profile, CoreConfig, CoreHandle, ObsState, SourceMode};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::cell::RefCell;
use std::net::TcpListener;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

mod common;
use common::{eventually, window};

fn button(window: &AppWindow, label: &str) -> ElementHandle {
    let buttons = ElementQuery::from_root(window)
        .match_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .match_accessible_label(label)
        .find_all();
    let button = buttons
        .into_iter()
        .next_back()
        .unwrap_or_else(|| panic!("button {label:?} is missing"));
    assert_ne!(button.accessible_enabled(), Some(false), "{label:?}");
    button
}

fn click(window: &AppWindow, label: &str) {
    button(window, label).invoke_accessible_default_action();
}

/// The action `label` on the list row titled `row`.
fn row_action(window: &AppWindow, label: &str, row: &str) {
    ElementQuery::from_root(window)
        .match_descendants()
        .match_accessible_role(AccessibleRole::Button)
        .match_accessible_label(label)
        .find_all()
        .into_iter()
        .find(|button| button.accessible_description().as_deref() == Some(row))
        .unwrap_or_else(|| panic!("row {row:?} has no {label:?}"))
        .invoke_accessible_default_action();
}

fn field(window: &AppWindow, label: &str) -> Option<ElementHandle> {
    ElementQuery::from_root(window)
        .match_descendants()
        .match_accessible_role(AccessibleRole::TextInput)
        .match_accessible_label(label)
        .find_first()
}

fn search_the_platform_picker(window: &AppWindow) {
    let source = window.global::<SourceUi>();
    let categories: Vec<_> = window
        .global::<SourceStrings>()
        .get_categories()
        .iter()
        .collect();
    assert_eq!(
        categories,
        ["All", "Streaming", "Meetings", "Communities", "Shopping"]
    );
    let meetings = source.invoke_filter_platforms(source.get_picker(), "".into(), 2);
    assert!(meetings.row_count() > 0);
    assert!(meetings.iter().all(|row| row.category == "meetings"));
    assert!(meetings
        .iter()
        .any(|row| row.title == "Zoom" && row.adapter_index < 0));

    let search = field(window, "Find a platform").unwrap();
    search.set_accessible_value("  zOoM  ");
    let candidate = |label: &str| {
        ElementQuery::from_root(window)
            .match_descendants()
            .match_accessible_role(AccessibleRole::Button)
            .match_accessible_label(label)
            .find_first()
    };
    let zoom = candidate("Zoom").expect("Zoom matches the picker search");
    assert_eq!(zoom.accessible_enabled(), Some(false));
    assert_eq!(
        zoom.accessible_description().as_deref(),
        Some("Coming later")
    );
    assert!(candidate("YouTube").is_none());
    zoom.invoke_accessible_default_action();
    assert_eq!(source.get_editor(), 1);
}

async fn partial_reply_keeps_unsent_text(sources: Vec<gdv_core::SourceInfo>) {
    use gdv_core::{CoreCommand, CoreError, CoreErrorCode};
    let (events, _) = tokio::sync::broadcast::channel(8);
    let (core, mut commands) = CoreHandle::new(events);
    let window = AppWindow::new().unwrap();
    gdv_app::stream_ui::bind(&window, core, Arc::new(Locale::new("en")));
    let ui = window.global::<gdv_app::StreamUi>();
    // The filter settings and the feed load concurrently.
    let mut sources = Some(sources);
    for _ in 0..3 {
        match commands.recv().await.unwrap() {
            CoreCommand::SettingsGet { key, reply } => {
                assert_eq!(key, gdv_core::stream_filters::KEY);
                reply.send(Ok(json!([]))).unwrap();
            }
            CoreCommand::Sources { reply } => reply.send(Ok(sources.take().unwrap())).unwrap(),
            CoreCommand::StreamSnapshot { reply } => reply.send(Ok(Default::default())).unwrap(),
            _ => panic!("unexpected Stream startup command"),
        }
    }
    eventually("partial delivery fixture", || ui.get_can_send()).await;
    ui.set_draft("first second".into());
    ui.invoke_send();
    let Some(CoreCommand::Send { reply, .. }) = commands.recv().await else {
        panic!("expected send");
    };
    reply
        .send(Err(CoreError::with_data(
            CoreErrorCode::ConnectionLost,
            json!({"accepted_parts":1,"total_parts":2,"remaining_text":"second"}),
        )))
        .unwrap();
    eventually("the partial send result", || !ui.get_sending()).await;
    assert!(ui.get_notice_error());
    assert_eq!(ui.get_draft(), "second");
    assert_ne!(ui.get_target_index(), 0);
}

async fn stream_warning_opens_on_pointer_move(window: &AppWindow) {
    use slint::{platform::WindowEvent, LogicalPosition};
    let stream = window.global::<gdv_app::StreamUi>();
    let original = stream.get_viewers_partial();
    stream.set_viewers_partial(true);
    let warning = button(
        window,
        "Some channels have not reported their viewer count.",
    );
    let origin = warning.absolute_position();
    let size = warning.size();
    let tip_visible = || {
        warning
            .query_descendants()
            .match_type_name("Text")
            .find_first()
            .is_some()
    };
    assert!(!tip_visible());
    window.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(origin.x + size.width / 2., origin.y + size.height / 2.),
    });
    eventually("tooltip with no button press", tip_visible).await;
    assert!(!stream.get_details_open());
    assert_eq!(warning.absolute_position(), origin);
    window.window().dispatch_event(WindowEvent::PointerMoved {
        position: LogicalPosition::new(origin.x, origin.y - size.height),
    });
    eventually("tooltip to close on pointer exit", || !tip_visible()).await;
    stream.set_viewers_partial(original);
}

fn stream_destination_rows_have_equal_width(window: &AppWindow) {
    let stream = window.global::<gdv_app::StreamUi>();
    click(window, "All");
    let all = button(window, "All writable channels");
    for name in stream.get_targets().iter().skip(1) {
        let row = button(window, &name);
        assert_eq!(row.absolute_position().x, all.absolute_position().x);
        assert_eq!(row.size().width, all.size().width);
    }
    all.invoke_accessible_default_action();
}

fn stream_editor_follows_permissions(window: &AppWindow) {
    use gdv_app::{FieldKind, IconName, StreamFieldView};
    let stream = window.global::<gdv_app::StreamUi>();
    let original = stream.get_sources();
    let mut source = original.row_data(0).unwrap();
    let has_button = |label: &str| {
        ElementQuery::from_root(window)
            .match_descendants()
            .match_accessible_role(AccessibleRole::Button)
            .match_accessible_label(label)
            .find_first()
            .is_some()
    };
    let edit = format!("Edit {}", source.channel_name);
    for editable in [false, true] {
        source.editable = editable;
        stream.set_sources(Rc::new(slint::VecModel::from(vec![source.clone()])).into());
        stream.invoke_open_details();
        assert!(field(window, "Title").is_none());
        assert_eq!(has_button(&edit), editable);
        click(window, "Done");
        assert!(!stream.get_details_open());
    }

    // The details draw each field by its kind: an input only where the
    // source can edit, plain text elsewhere.
    stream.invoke_open_details();
    click(window, &edit);
    assert_eq!(stream.get_channel().id, source.id);
    let rows = |rows: Vec<StreamFieldView>| -> slint::ModelRc<StreamFieldView> {
        Rc::new(slint::VecModel::from(rows)).into()
    };
    let text = |items: &[&str]| -> slint::ModelRc<slint::SharedString> {
        Rc::new(slint::VecModel::from(
            items.iter().map(|item| (*item).into()).collect::<Vec<_>>(),
        ))
        .into()
    };
    let kept = (
        stream.get_top_fields(),
        stream.get_short_fields(),
        stream.get_long_fields(),
    );
    stream.set_top_fields(rows(vec![
        StreamFieldView {
            key: "title".into(),
            kind: FieldKind::Line,
            icon: IconName::Type,
            label: "Title".into(),
            value: "Night stream".into(),
            editable: true,
            ..Default::default()
        },
        StreamFieldView {
            key: "category".into(),
            kind: FieldKind::Line,
            icon: IconName::LayoutGrid,
            label: "Category".into(),
            value: "Art".into(),
            ..Default::default()
        },
    ]));
    stream.set_short_fields(rows(vec![StreamFieldView {
        key: "visibility".into(),
        kind: FieldKind::Choice,
        icon: IconName::Globe,
        label: "Visibility".into(),
        choices: text(&["Public", "Unlisted", "Private"]),
        choice_icons: Rc::new(slint::VecModel::from(vec![
            IconName::Globe,
            IconName::Link,
            IconName::Lock,
        ]))
        .into(),
        selected: Rc::new(slint::VecModel::from(vec![false, true, false])).into(),
        editable: true,
        ..Default::default()
    }]));
    stream.set_long_fields(rows(vec![StreamFieldView {
        key: "tags".into(),
        kind: FieldKind::List,
        icon: IconName::Tags,
        label: "Tags".into(),
        items: text(&["Art", "Coop"]),
        editable: true,
        ..Default::default()
    }]));
    assert!(field(window, "Title").is_some());
    // A read-only value keeps the same field, which shows it but takes no typing.
    assert_eq!(
        field(window, "Category")
            .and_then(|category| category.accessible_value())
            .as_deref(),
        Some("Art")
    );
    assert!(field(window, "Add tag").is_some());
    assert!(has_button("Remove tag Coop"));
    assert!(has_button("Private"));
    assert!(!has_button("Save"));
    stream.set_dirty(true);
    assert!(has_button("Save") && has_button("Cancel"));
    stream.set_dirty(false);
    stream.set_top_fields(kept.0);
    stream.set_short_fields(kept.1);
    stream.set_long_fields(kept.2);
    click(window, "Back");
    assert!(stream.get_channel().id.is_empty());
    assert!(stream.get_details_open());
    click(window, "Done");
    assert!(!stream.get_details_open());
    stream.set_sources(original);
}

async fn configure_obs_from_setup(window: &AppWindow, core: &CoreHandle) {
    window.invoke_place_selected(Place::Setup);
    let setup = window.global::<SetupUi>();
    eventually("the initial OBS status", || {
        setup.get_obs_status() == "Not connected"
    })
    .await;
    assert!(!setup.get_obs_configured());

    click(window, "Connect OBS");
    assert_eq!(window.get_place(), Place::Settings);
    assert!(window.get_settings_obs());
    field(window, "Host")
        .unwrap()
        .set_accessible_value(" 127.0.0.1 ");
    field(window, "Port").unwrap().set_accessible_value("4456");
    click(window, "Save");
    eventually("the saved OBS status", || {
        setup.get_obs_status() == "Configured" && !window.global::<ObsUi>().get_busy()
    })
    .await;
    let status = core.obs_status().await.unwrap();
    let config = status.config.unwrap();
    assert_eq!(config.host, "127.0.0.1");
    assert_eq!(config.port, 4456);
    assert!(!config.auto_start && !config.auto_stop);
    assert_eq!(status.state, ObsState::Off);
    assert!(!setup.get_obs_connected());

    window.invoke_place_selected(Place::Setup);
    click(window, "Configure");
    assert!(window.get_settings_obs());
    window.invoke_place_selected(Place::Stream);
    window.set_settings_obs(false);
    click(window, "Session options");
    assert_eq!(window.get_place(), Place::Settings);
    assert!(window.get_settings_obs());
    assert_eq!(
        field(window, "Port").unwrap().accessible_value().as_deref(),
        Some("4456")
    );
    click(window, "Disconnect");
    eventually("the disconnected OBS status", || {
        setup.get_obs_status() == "Not connected"
    })
    .await;
    assert!(core.obs_status().await.unwrap().config.is_none());
}

async fn edit_widgets_from_setup(window: &AppWindow, core: &CoreHandle, profile: &Path) {
    window.invoke_place_selected(Place::Setup);
    let setup = window.global::<SetupUi>();
    let overlay = window.global::<OverlayUi>();
    let copies = Rc::new(RefCell::new(Vec::new()));
    let captured = Rc::clone(&copies);
    // Capture the route in the test window without invoking the system clipboard.
    overlay.on_copy_url(move |id| captured.borrow_mut().push(id));
    core.settings_set(
        "overlay_widgets.chat-fixture",
        json!({"name": "Existing chat", "layout": "chat"}),
    )
    .await
    .unwrap();
    eventually("the existing widget row", || {
        setup.get_widgets().row_count() == 1
    })
    .await;
    let configured = setup.get_widgets().row_data(0).unwrap();
    assert_eq!(configured.status.as_str(), "Configured");
    assert!(!configured.connected);

    click(window, "Add widget");
    assert_eq!(window.get_place(), Place::Overlays);
    // The catalog opens with the chat overlay picked; other types are listed but not creatable.
    assert!(overlay.get_adding());
    let catalog = overlay.get_catalog();
    assert_eq!(catalog.row_count(), 36);
    assert_eq!(overlay.get_choice(), 0);
    assert!(catalog.row_data(0).unwrap().available);
    assert_eq!(catalog.iter().filter(|item| item.available).count(), 1);
    overlay.set_catalog_query("vote".into());
    overlay.invoke_filter_catalog();
    assert_eq!(overlay.get_catalog().row_count(), 1);
    overlay.set_catalog_query("".into());
    overlay.invoke_filter_catalog();
    overlay.set_choice(0);
    assert_eq!(overlay.get_new_name(), "Chat overlay");
    click(window, "Add widget");
    eventually("the newly saved widget row", || {
        setup.get_widgets().row_count() == 2 && !overlay.get_busy() && !overlay.get_adding()
    })
    .await;
    let created = setup
        .get_widgets()
        .iter()
        .find(|row| row.title == "Chat overlay")
        .unwrap();
    assert_eq!(overlay.get_selected(), created.id);
    // Widget settings on its row renames it.
    row_action(window, "Widget settings", "Chat overlay");
    assert!(overlay.get_menu_open());
    field(window, "Name")
        .unwrap()
        .set_accessible_value("Break chat");
    click(window, "Save name");
    eventually("the renamed new widget", || {
        !overlay.get_busy()
            && setup
                .get_widgets()
                .iter()
                .any(|row| row.id == created.id && row.title == "Break chat")
    })
    .await;
    assert_ne!(created.id, configured.id);
    assert_eq!(overlay.get_selected(), created.id);
    let key = format!("overlay_widgets.{}", created.id);
    let saved = core.settings_get(&key).await.unwrap();
    assert_eq!(saved["name"], "Break chat");
    assert_eq!(saved["layout"], "chat");

    window.invoke_place_selected(Place::Setup);
    click(window, "Edit Break chat");
    assert_eq!(window.get_place(), Place::Overlays);
    assert!(!overlay.get_adding());
    assert_eq!(overlay.get_selected(), created.id);
    eventually("the widget inspector", || {
        window
            .global::<gdv_app::EditorUi>()
            .get_fields()
            .row_count()
            > 0
    })
    .await;
    // View is a setting of the Overlay element: Cards 0, Log 1.
    click(window, "Overlay");
    window
        .global::<gdv_app::EditorUi>()
        .invoke_change("chat".into(), "view".into(), "1".into());
    eventually("the Log view", || {
        window.global::<gdv_app::EditorUi>().get_view() == 1
    })
    .await;
    assert_eq!(
        core.settings_get(&key).await.unwrap()["chat"]["view"],
        "Log"
    );
    let editor = window.global::<gdv_app::EditorUi>();
    let mut preset = core.settings_get(&key).await.unwrap();
    preset["typography"]["sidePadding"] = json!(8);
    preset["canvas"]["padding"] = json!(6);
    preset["style"]["padding"] = json!(3);
    core.settings_set(&key, preset).await.unwrap();
    editor.invoke_load();
    click(window, "Overlay");
    let axes = |horizontal: &str, vertical: &str| {
        let fields = editor.get_fields();
        let row = |group: &str, key: &str| fields.iter().find(|f| f.group == group && f.key == key);
        let (Some(x), Some(y)) = (row("typography", "sidePadding"), row("canvas", "padding"))
        else {
            return false;
        };
        x.group == "typography"
            && x.key == "sidePadding"
            && x.kind == "range"
            && x.low == 0.0
            && x.high == 48.0
            && x.value == horizontal
            && y.group == "canvas"
            && y.key == "padding"
            && y.kind == "range"
            && y.low == 0.0
            && y.high == 40.0
            && y.value == vertical
    };
    eventually("ordered padding controls with saved values", || {
        axes("8", "6")
    })
    .await;
    // A released slider sends `EditorUi.change` with its group and key. The testing
    // element query stops at the first Select popup, so the test sends the same call.
    let slide = |group: &str, key: &str, value: &str| {
        editor.invoke_change(group.into(), key.into(), value.into());
    };
    slide("typography", "sidePadding", "31");
    eventually("only the horizontal padding changed", || axes("31", "6")).await;
    let saved = core.settings_get(&key).await.unwrap();
    assert_eq!(saved["typography"]["sidePadding"], 31);
    assert_eq!(saved["canvas"]["padding"], 6);
    slide("canvas", "padding", "17");
    eventually("only the vertical padding changed", || axes("31", "17")).await;
    let saved = core.settings_get(&key).await.unwrap();
    assert_eq!(saved["typography"]["sidePadding"], 31);
    assert_eq!(saved["canvas"]["padding"], 17);
    assert_eq!(saved["style"]["padding"], 3);

    // Width and height set the overlay size: saved, shown in the field and in the size note.
    let size = |w: &str, h: &str| {
        let fields = editor.get_fields();
        let field = |key: &str| {
            fields
                .iter()
                .find(|f| f.group == "dimensions" && f.key == key)
                .map(|f| f.value.to_string())
        };
        field("width").as_deref() == Some(w)
            && field("height").as_deref() == Some(h)
            && editor
                .get_dimensions()
                .starts_with(&format!("{w} × {h} px"))
    };
    slide("dimensions", "width", "640");
    eventually("the width changed", || size("640", "720")).await;
    slide("dimensions", "height", "360");
    eventually("the height changed", || size("640", "360")).await;
    let saved = core.settings_get(&key).await.unwrap();
    assert_eq!(saved["width"], 640);
    assert_eq!(saved["height"], 360);

    // The eye of the Badges row hides and shows the badges.
    let badges = |hidden: bool| {
        editor
            .get_elements()
            .iter()
            .any(|element| element.id == "badges" && element.can_hide && element.hidden == hidden)
    };
    eventually("badges enabled by default", || badges(false)).await;
    editor.invoke_action("toggle".into(), "badges".into());
    eventually("badges hidden", || badges(true) && !overlay.get_busy()).await;
    assert_eq!(
        core.settings_get(&key).await.unwrap()["chat"]["showBadges"],
        false
    );
    editor.invoke_action("toggle".into(), "badges".into());
    eventually("badges restored", || badges(false) && !overlay.get_busy()).await;
    assert_eq!(
        core.settings_get(&key).await.unwrap()["chat"]["showBadges"],
        true
    );

    click(window, "Text");
    let rows = || {
        editor
            .get_fields()
            .iter()
            .filter(|f| f.group == "platforms")
            .map(|f| {
                let swatch = f.swatch.as_argb_encoded();
                format!(
                    "{} {} {} {} {swatch:08x}",
                    f.kind, f.key, f.value, f.placeholder
                )
            })
            .collect::<Vec<_>>()
    };
    let inherited = [
        "platform *   00000000",
        "color *.nameColor  Platform 00000000",
        "color *.textColor  #faf1cc fffaf1cc",
        "platform test   00000000",
        "color test.nameColor  Platform 00000000",
        "color test.textColor  #faf1cc fffaf1cc",
    ];
    eventually("one row per adapter after All platforms", || {
        rows() == inherited
    })
    .await;
    // A picked color reaches the editor as hex text. The swatch sits after the font
    // Select, where the testing element query does not reach.
    let picked = editor.invoke_hex(slint::Color::from_rgb_u8(0x12, 0x34, 0x56));
    editor.invoke_change("platforms".into(), "test.nameColor".into(), picked);
    eventually("the saved name color", || !overlay.get_busy()).await;
    editor.invoke_change("platforms".into(), "*.textColor".into(), "#abc".into());
    eventually("the inherited text color of All platforms", || {
        rows()[5] == "color test.textColor  #abc ffaabbcc"
    })
    .await;
    assert_eq!(
        core.settings_get(&key).await.unwrap()["platforms"],
        json!({"test": {"nameColor": "#123456"}, "*": {"textColor": "#abc"}})
    );
    assert_eq!(rows()[3], "platform test set  00000000");
    assert_eq!(rows()[4], "color test.nameColor #123456 Platform ff123456");
    editor.invoke_change("platforms".into(), "test".into(), "".into());
    eventually("the reset platform row", || rows()[3] == inherited[3]).await;
    assert_eq!(
        core.settings_get(&key).await.unwrap()["platforms"],
        json!({"*": {"textColor": "#abc"}})
    );
    // The name color picker sets a custom color; a reset returns to the theme rule.
    let typography = || async { core.settings_get(&key).await.unwrap()["typography"].clone() };
    editor.invoke_change("name".into(), "nameColor".into(), "#654321".into());
    eventually("the custom name color", || !overlay.get_busy()).await;
    let saved = typography().await;
    assert_eq!(
        (&saved["nameColorMode"], &saved["customNameColor"]),
        (&json!("Custom"), &json!("#654321"))
    );
    editor.invoke_change("name".into(), "nameColor".into(), "".into());
    eventually("the theme name color", || !overlay.get_busy()).await;
    assert_eq!(typography().await["nameColorMode"], "Theme");
    row_action(window, "Widget settings", "Break chat");
    let name = field(window, "Name").unwrap();
    assert_eq!(name.accessible_value().as_deref(), Some("Break chat"));
    name.set_accessible_value("Intermission chat");
    click(window, "Save name");
    eventually("the renamed widget row", || {
        !overlay.get_busy()
            && setup
                .get_widgets()
                .iter()
                .any(|row| row.id == created.id && row.title == "Intermission chat")
    })
    .await;
    let persisted = SettingsStore::open(profile).unwrap();
    assert_eq!(persisted.get(&key)["name"], "Intermission chat");
    assert_eq!(
        persisted.get("overlay_widgets.chat-fixture")["name"],
        "Existing chat"
    );
    assert!(copies.borrow().is_empty());
    click(window, "Copy URL");
    assert_eq!(copies.borrow().as_slice(), [created.id]);
}

async fn edit_ports_and_rotate_links(window: &AppWindow, core: &CoreHandle, profile: &Path) {
    let ports = window.global::<PortsUi>();
    eventually("the local ports", || ports.get_loaded()).await;
    window.invoke_place_selected(Place::Settings);
    click(window, "Local ports and OBS links");

    let key = "localMediaLibrary.port";
    let initial = core.settings_get(key).await.unwrap();
    let token_key = "localMediaLibrary.token";
    let old_token = core.settings_get(token_key).await.unwrap();
    assert!(old_token.as_str().is_some_and(|token| !token.is_empty()));
    let active = core.overlay_status().await.unwrap().port;
    let input = field(window, "Overlay port").unwrap();
    input.set_accessible_value("0");
    click(window, "Apply · Overlay port");
    eventually("the invalid port error", || {
        ports.get_notice() == "Enter a port from 1024 to 65535." && !ports.get_busy()
    })
    .await;
    assert_eq!(core.settings_get(key).await.unwrap(), initial);

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let requested = listener.local_addr().unwrap().port();
    let requested_text = requested.to_string();
    input.set_accessible_value(requested_text.as_str());
    click(window, "Apply · Overlay port");
    eventually("the occupied port error", || {
        ports.get_notice() == "That port is in use. Choose a different port." && !ports.get_busy()
    })
    .await;
    assert_eq!(core.settings_get(key).await.unwrap(), initial);
    drop(listener);

    input.set_accessible_value(requested_text.as_str());
    click(window, "Apply · Overlay port");
    eventually("the saved overlay port", || {
        ports.get_overlay().saved == requested_text.as_str() && !ports.get_busy()
    })
    .await;
    assert!(ports.get_overlay().restart);
    assert_eq!(core.overlay_status().await.unwrap().port, active);
    let persisted = SettingsStore::open(profile).unwrap();
    assert_eq!(persisted.get(key), requested);
    assert!(persisted.get(token_key) == old_token);

    click(window, "Reset OBS links");
    assert!(ports.get_confirm_rotate());
    click(window, "Cancel");
    assert!(!ports.get_confirm_rotate());
    assert!(core.settings_get(token_key).await.unwrap() == old_token);
    click(window, "Reset OBS links");
    click(window, "Reset OBS links");
    eventually("the successful link reset", || {
        ports.get_notice() == "OBS links reset. Copy the new widget URLs in Overlays."
            && !ports.get_busy()
    })
    .await;
    let new_token = core.settings_get(token_key).await.unwrap();
    assert!(new_token.as_str().is_some_and(|token| !token.is_empty()));
    assert!(new_token != old_token);
    assert!(SettingsStore::open(profile).unwrap().get(token_key) == new_token);
}

#[test]
fn setup_routes_and_models_follow_core_state() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    slint::spawn_local(async {
        let profile = temp_profile("app-setup-platforms");
        let adapter = Arc::new(TestAdapter::default());
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(profile.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(profile.clone()),
                ..CoreConfig::default()
            },
            vec![adapter.clone()],
        )
        .unwrap();
        let first = core
            .source_add("test", SourceMode::Api, "fixture_first", true, true)
            .await
            .unwrap();
        let second = core
            .source_add_named(
                "test",
                SourceMode::Api,
                "fixture_second",
                false,
                false,
                "Backup chat",
            )
            .await
            .unwrap();
        let second_id = second.0.to_string();
        let window = window(&core, "en");
        let source = window.global::<SourceUi>();
        eventually("both source rows", || source.get_rows().row_count() == 2).await;
        let disabled = source
            .get_rows()
            .iter()
            .find(|row| row.id == second_id.as_str())
            .unwrap();
        assert_eq!(disabled.title.as_str(), "Backup chat");
        assert_eq!(disabled.channel.as_str(), "fixture_second");
        assert_eq!(disabled.chat.label.as_str(), "Disabled");
        assert!(!disabled.enabled && disabled.chat.tone == gdv_app::ChatTone::Inactive);

        click(&window, "Add platform");
        assert_eq!(window.get_place(), Place::Settings);
        assert!(window.get_settings_sources());
        assert_eq!(source.get_editor(), 1);
        assert!(field(&window, "Find a platform").is_some());
        click(&window, "Cancel");
        click(&window, "Add platform");
        assert_eq!(source.get_editor(), 1);
        assert!(field(&window, "Find a platform").is_some());
        search_the_platform_picker(&window);
        click(&window, "Cancel");

        window.invoke_place_selected(Place::Setup);
        click(&window, "Edit Backup chat");
        assert_eq!(window.get_place(), Place::Settings);
        assert!(window.get_settings_sources());
        assert_eq!(source.get_editor(), 2);
        assert_eq!(source.get_editor_source().as_str(), second_id);
        eventually("the quick edit draft", || {
            field(&window, "Row name (optional)")
                .and_then(|input| input.accessible_value())
                .is_some_and(|name| name == "Backup chat")
        })
        .await;
        click(&window, "Cancel");
        click(&window, "Edit Backup chat");
        assert_eq!(source.get_editor(), 2);
        assert_eq!(source.get_editor_source().as_str(), second_id);
        eventually("the Settings edit draft", || {
            field(&window, "Row name (optional)")
                .and_then(|input| input.accessible_value())
                .is_some_and(|name| name == "Backup chat")
        })
        .await;
        click(&window, "Cancel");

        click(&window, "Remove Backup chat");
        assert_eq!(source.get_editor(), 3);
        assert_eq!(source.get_editor_source().as_str(), second_id);
        assert_eq!(core.sources().await.unwrap().len(), 2);
        click(&window, "Cancel");
        assert_eq!(source.get_editor(), 0);
        assert_eq!(core.sources().await.unwrap().len(), 2);
        click(&window, "Remove Backup chat");
        click(&window, "Remove");
        eventually("the confirmed removal", || {
            source.get_rows().row_count() == 1
        })
        .await;
        let [remaining]: [_; 1] = core.sources().await.unwrap().try_into().unwrap();
        assert_eq!(remaining.id, first);

        let russian = self::window(&core, "ru");
        russian.invoke_place_selected(Place::Settings);
        let locale = Locale::new("ru");
        let platforms = locale.t("shell.platforms");
        let search = field(&russian, &locale.t("settings.find_a_setting_2")).unwrap();
        search.set_accessible_value("  PLATFORMS  ");
        let topic = || {
            ElementQuery::from_root(&russian)
                .match_descendants()
                .match_accessible_role(AccessibleRole::Button)
                .match_accessible_label(platforms.as_str())
                .find_first()
        };
        assert!(topic().is_none());
        search.set_accessible_value(format!("  {}  ", platforms.to_uppercase()));
        assert!(topic().is_some());
        assert!(window.invoke_matches_settings_topic("  PLATFORMS  ".into(), true));
        russian.hide().unwrap();
        configure_obs_from_setup(&window, &core).await;
        edit_widgets_from_setup(&window, &core, &profile).await;
        edit_ports_and_rotate_links(&window, &core, &profile).await;
        window.invoke_place_selected(Place::Stream);
        core.session_start().await.unwrap();
        let stream = window.global::<gdv_app::StreamUi>();
        eventually("the writable stream", || stream.get_can_send()).await;
        window.set_session_running(true);
        assert_eq!(stream.get_enabled_count(), 1);
        assert_eq!(stream.get_connected(), 1);
        let chat = stream.get_sources().iter().find(|row| row.enabled).unwrap();
        assert_eq!(chat.chat.tone, gdv_app::ChatTone::Connected);
        assert_eq!(chat.chat.label.as_str(), "Chat connected");
        click(&window, &format!("{} · Chat connected", chat.platform_name));
        assert_eq!(window.get_place(), Place::Settings);
        assert_eq!(source.get_editor_source().as_str(), first.0.to_string());
        click(&window, "Cancel");
        window.invoke_place_selected(Place::Stream);
        click(&window, "Summary");
        assert!(stream.get_details_open());
        stream.set_details_open(false);
        stream_warning_opens_on_pointer_move(&window).await;
        stream_editor_follows_permissions(&window);
        adapter
            .capture(json!({"type":"test","chatname":"Sample","chatmessage":"hello"}))
            .unwrap();
        eventually("a captured chat row", || stream.get_rows().row_count() == 1).await;
        let row = stream.get_rows().row_data(0).unwrap();
        stream.invoke_pin(row.id.clone());
        assert!(stream.get_rows().row_data(0).unwrap().pinned);
        stream.invoke_reply(row.id);
        stream.set_draft("thanks".into());
        stream.invoke_send();
        eventually("a completed reply", || !stream.get_sending()).await;
        assert!(adapter
            .take_sends_now()
            .iter()
            .any(|sent| sent.to_string().contains("@Sample thanks")));
        assert!(stream.get_draft().is_empty());
        partial_reply_keeps_unsent_text(core.sources().await.unwrap()).await;
        let other = core
            .source_add("test", SourceMode::Api, "fixture_other", true, true)
            .await
            .unwrap();
        core.source_restart(other).await.unwrap();
        eventually("two writable channels", || {
            stream.get_targets().row_count() == 3
        })
        .await;
        stream.invoke_reply(stream.get_rows().row_data(0).unwrap().id);
        assert_ne!(stream.get_target_index(), 0);
        stream.invoke_cancel_reply();
        stream.set_target_index(0);
        stream_destination_rows_have_equal_width(&window);
        stream.set_draft("both channels".into());
        stream.invoke_send();
        eventually("a normal broadcast", || !stream.get_sending()).await;
        let broadcast = adapter.take_sends_now();
        assert_eq!(broadcast.len(), 2);
        assert!(broadcast
            .iter()
            .all(|sent| sent.to_string().contains("both channels")));
        stream.invoke_reply(stream.get_rows().row_data(0).unwrap().id);
        stream.set_draft("only for the first source".into());
        core.source_remove(first).await.unwrap();
        eventually("the first source to disappear", || {
            stream.get_sources().row_count() == 1
        })
        .await;
        stream.invoke_send();
        eventually("a refused reply", || !stream.get_sending()).await;
        assert!(
            adapter.take_sends_now().is_empty(),
            "reply leaked to another channel"
        );
        assert_eq!(stream.get_draft(), "only for the first source");
        assert!(stream.get_notice_error());
        stream.invoke_cancel_reply();
        stream.invoke_reply(stream.get_rows().row_data(0).unwrap().id);
        stream.invoke_send();
        assert!(!stream.get_sending());
        assert!(adapter.take_sends_now().is_empty());
        stream.set_target_index(0);
        stream.invoke_send();
        assert!(!stream.get_sending());
        assert!(adapter.take_sends_now().is_empty());
        stream.invoke_cancel_reply();
        stream.invoke_send();
        eventually("an explicit send to all", || !stream.get_sending()).await;
        assert_eq!(adapter.take_sends_now().len(), 1);
        core.session_stop().await.unwrap();
        window.hide().unwrap();
        core.shutdown().await.unwrap();
        std::fs::remove_dir_all(profile).unwrap();
        slint::quit_event_loop().unwrap();
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
