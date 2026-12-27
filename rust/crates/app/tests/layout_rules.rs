// Element geometry requires the Slint metadata enabled by build.rs in debug builds.
#![cfg(debug_assertions)]
//! Layout rules for every screen at every window size: nothing leaves the
//! window or its parent, no two items of one layout overlap, and items of one
//! kind that start on one line have one height.

use gdv_app::{
    AppWindow, EditorUi, OverlayUi, Place, PortsUi, SetupUi, SetupWidgetView, SourceRowView,
    SourceStrings, SourceUi, StreamUi,
};
use gdv_core::runtime::start_with_adapters;
use gdv_core::testkit::TestAdapter;
use gdv_core::{temp_profile, CoreConfig, SourceMode};
use i_slint_backend_testing::{ElementHandle, ElementRoot};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::ops::ControlFlow;
use std::sync::Arc;

mod common;
use common::{eventually, window};

const SIZES: [(f32, f32); 3] = [(960.0, 600.0), (1280.0, 800.0), (1920.0, 1080.0)];
/// Sub-pixel differences from rounding are not a defect.
const SLACK: f32 = 0.5;

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn of(e: &ElementHandle) -> Self {
        let p = e.absolute_position();
        let s = e.size();
        Self {
            x: p.x,
            y: p.y,
            w: s.width,
            h: s.height,
        }
    }
    fn inside(&self, outer: &Rect) -> bool {
        self.x >= outer.x - SLACK
            && self.y >= outer.y - SLACK
            && self.x + self.w <= outer.x + outer.w + SLACK
            && self.y + self.h <= outer.y + outer.h + SLACK
    }
    fn overlaps(&self, other: &Rect) -> bool {
        let w = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let h = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        w > SLACK && h > SLACK
    }
    fn same(&self, other: &Rect) -> bool {
        (self.x - other.x).abs() < 0.01
            && (self.y - other.y).abs() < 0.01
            && (self.w - other.w).abs() < 0.01
            && (self.h - other.h).abs() < 0.01
    }
}

impl std::fmt::Display for Rect {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "[{:.0},{:.0} {:.0}×{:.0}]",
            self.x, self.y, self.w, self.h
        )
    }
}

/// One drawn item: the elements Slint merged into it, in tree order.
struct Node {
    elements: Vec<ElementHandle>,
    rect: Rect,
    children: Vec<usize>,
    shown: bool,
}

impl Node {
    fn name(&self) -> String {
        self.elements
            .iter()
            .filter_map(|e| e.id().filter(|id| !id.is_empty()).or_else(|| e.type_name()))
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join("/")
    }
    fn is(&self, type_name: &str) -> bool {
        self.elements.iter().any(|e| {
            e.type_name().as_deref() == Some(type_name)
                || e.bases().is_some_and(|mut b| b.any(|t| t == type_name))
        })
    }
    /// Drawn on screen: not only input areas, focus scopes or empty items,
    /// which may reach past what they belong to (a splitter's grip).
    fn drawn(&self) -> bool {
        self.elements.iter().any(|e| {
            !matches!(
                e.type_name().as_deref().unwrap_or(""),
                "" | "TouchArea" | "FocusScope" | "Empty" | "PopupWindow"
            ) || e
                .id()
                .is_some_and(|id| !id.is_empty() && !id.contains("touch") && !id.contains("focus"))
        }) && !self.is("TouchArea")
    }
    /// A component of the app, not a base element.
    fn component(&self) -> bool {
        let kind = self.elements[0].type_name().unwrap_or_default();
        !matches!(
            kind.as_str(),
            "" | "Rectangle"
                | "Text"
                | "Image"
                | "Path"
                | "TouchArea"
                | "FocusScope"
                | "Flickable"
                | "Empty"
                | "Window"
                | "PopupWindow"
                | "TextInput"
                | "Clip"
        )
    }
    fn layout(&self) -> bool {
        self.elements.iter().any(|e| e.layout_kind().is_some())
    }
}

fn count(e: &ElementHandle) -> usize {
    let mut n = 0;
    e.visit_descendants(|_| {
        n += 1;
        ControlFlow::<()>::Continue(())
    });
    n
}

/// The element tree below the window, rebuilt from the pre-order walk and the
/// size of each subtree. Elements Slint merged into one item share their place
/// and their subtree size; they form one node.
fn tree(window: &AppWindow) -> Vec<Node> {
    let root = window.root_element();
    let mut all = Vec::new();
    root.visit_descendants(|e| {
        all.push(e);
        ControlFlow::<()>::Continue(())
    });
    let sizes: Vec<usize> = all.iter().map(count).collect();
    let mut nodes: Vec<Node> = Vec::new();
    // (node, index in `all` after its subtree)
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let rect = Rect::of(&all[i]);
        let mut j = i + 1;
        while j < all.len() && sizes[j] == sizes[i] && Rect::of(&all[j]).same(&rect) {
            j += 1;
        }
        let end = j + sizes[i];
        while open.last().is_some_and(|&(_, e)| i >= e) {
            open.pop();
        }
        let elements = all[i..j].to_vec();
        let shown = rect.w > SLACK
            && rect.h > SLACK
            && elements.iter().all(|e| e.computed_opacity() > 0.01);
        let id = nodes.len();
        if let Some(&(parent, _)) = open.last() {
            nodes[parent].children.push(id);
        }
        nodes.push(Node {
            elements,
            rect,
            children: Vec::new(),
            shown,
        });
        open.push((id, end));
        i = j;
    }
    nodes
}

/// Prints the rebuilt tree, to check what the rules see.
fn dump(nodes: &[Node]) {
    fn walk(nodes: &[Node], i: usize, depth: usize) {
        let n = &nodes[i];
        let types: Vec<String> = n
            .elements
            .iter()
            .map(|e| {
                format!(
                    "{}#{}",
                    e.type_name().unwrap_or_default(),
                    e.id().unwrap_or_default()
                )
            })
            .collect();
        eprintln!(
            "{}{} {} shown={}",
            "  ".repeat(depth),
            types.join("+"),
            n.rect,
            n.shown
        );
        for &c in &n.children {
            walk(nodes, c, depth + 1);
        }
    }
    let mut child = vec![false; nodes.len()];
    for n in nodes {
        for &c in &n.children {
            child[c] = true;
        }
    }
    for i in (0..nodes.len()).filter(|&i| !child[i]) {
        walk(nodes, i, 0);
    }
}

/// Every rule broken in the current state of the window.
fn violations(window: &AppWindow, state: &str) -> Vec<String> {
    let size = window
        .window()
        .size()
        .to_logical(window.window().scale_factor());
    let frame = Rect {
        x: 0.0,
        y: 0.0,
        w: size.width,
        h: size.height,
    };
    let nodes = tree(window);
    if std::env::var("GDV_LAYOUT_DUMP").is_ok_and(|want| state.contains(&want)) {
        dump(&nodes);
    }
    let mut found = Vec::new();
    // Roots: nodes that are nobody's child.
    let mut child = vec![false; nodes.len()];
    for n in &nodes {
        for &c in &n.children {
            child[c] = true;
        }
    }
    let mut stack: Vec<(usize, bool)> = (0..nodes.len())
        .filter(|&i| !child[i])
        .map(|i| (i, false))
        .collect();
    // A modal and the page behind it can share a y coordinate without sharing a row.
    let mut layer = vec![None; nodes.len()];
    while let Some((i, scrolled)) = stack.pop() {
        let n = &nodes[i];
        if !n.shown {
            continue;
        }
        if !scrolled && n.drawn() && !n.rect.inside(&frame) {
            found.push(format!(
                "{state}: {} {} leaves the window",
                n.name(),
                n.rect
            ));
        }
        let shown: Vec<usize> = n
            .children
            .iter()
            .copied()
            .filter(|&c| nodes[c].shown && nodes[c].drawn())
            .collect();
        // A Flickable's content is larger than the Flickable by design.
        if !n.layout() && !n.is("Flickable") {
            for &c in &shown {
                // A dialog's scrim may cover the whole window, the dock included.
                if !nodes[c].rect.inside(&n.rect) && !nodes[c].is("Dialog") {
                    found.push(format!(
                        "{state}: {} {} leaves its parent {} {}",
                        nodes[c].name(),
                        nodes[c].rect,
                        n.name(),
                        n.rect
                    ));
                }
            }
        }
        if n.layout() {
            for &c in &shown {
                if !nodes[c].rect.inside(&n.rect) {
                    found.push(format!(
                        "{state}: {} {} leaves its layout {} {}",
                        nodes[c].name(),
                        nodes[c].rect,
                        n.name(),
                        n.rect
                    ));
                }
            }
            for (k, &a) in shown.iter().enumerate() {
                for &b in &shown[k + 1..] {
                    if nodes[a].rect.overlaps(&nodes[b].rect) {
                        found.push(format!(
                            "{state}: {} {} overlaps {} {} in {}",
                            nodes[a].name(),
                            nodes[a].rect,
                            nodes[b].name(),
                            nodes[b].rect,
                            n.name()
                        ));
                    }
                }
            }
        }
        let inner = scrolled || n.is("Flickable");
        for &c in &n.children {
            layer[c] = if n.is("Dialog") { Some(i) } else { layer[i] };
            stack.push((c, inner));
        }
    }
    // A summary row keeps its design height (control height plus tab gap).
    for n in &nodes {
        if n.shown && n.name() == "SummaryRow" && n.rect.h + SLACK < 52.0 {
            found.push(format!(
                "{state}: SummaryRow {} is shorter than its design height",
                n.rect
            ));
        }
    }
    // One kind of item starting on one line has one height (rows of a summary,
    // segments of a group, fields of a form row).
    let mut lines = std::collections::BTreeMap::new();
    for (i, n) in nodes.iter().enumerate() {
        let kind = n.name();
        if n.shown && !n.layout() && n.component() {
            lines
                .entry((layer[i], kind, n.rect.y.round() as i32))
                .or_insert_with(Vec::new)
                .push(i);
        }
    }
    for ((_, kind, _), items) in lines {
        let heights: Vec<f32> = items.iter().map(|&i| nodes[i].rect.h).collect();
        let (low, high) = heights
            .iter()
            .fold((f32::MAX, 0f32), |(l, h), &v| (l.min(v), h.max(v)));
        if high - low > SLACK {
            found.push(format!(
                "{state}: {kind} items on one line differ in height: {}",
                items
                    .iter()
                    .map(|&i| nodes[i].rect.to_string())
                    .collect::<Vec<_>>()
                    .join(" ")
            ));
        }
    }
    found
}

async fn settle() {
    // Two frames: one to lay out the new size, one for bindings that follow it.
    eventually("a frame", || true).await;
    let (resume, next) = tokio::sync::oneshot::channel();
    slint::Timer::single_shot(std::time::Duration::from_millis(30), move || {
        let _ = resume.send(());
    });
    next.await.unwrap();
}

/// The sections of each inspector tab (overlays.slint Inspector).
/// Editor elements; header and body exist in the Stacked and Dialog cards only.
const ELEMENTS: [&str; 10] = [
    "overlay", "message", "portrait", "header", "icon", "badges", "name", "time", "body", "text",
];

fn press(window: &AppWindow, label: &str) {
    i_slint_backend_testing::ElementQuery::from_root(window)
        .match_descendants()
        .match_accessible_role(i_slint_backend_testing::AccessibleRole::Button)
        .match_accessible_label(label)
        .find_first()
        .unwrap_or_else(|| panic!("button {label:?} is missing"))
        .invoke_accessible_default_action();
}

async fn check_every_screen(window: &AppWindow, language: &str, found: &mut Vec<String>) {
    let overlay = window.global::<OverlayUi>();
    let editor = window.global::<EditorUi>();
    let mut check = |state: String| found.extend(violations(window, &state));
    for (width, height) in SIZES {
        let at = format!("{language} {width}×{height}");
        window
            .window()
            .set_size(slint::LogicalSize::new(width, height));
        for place in [
            Place::Stream,
            Place::Setup,
            Place::Automation,
            Place::Settings,
        ] {
            window.invoke_place_selected(place);
            settle().await;
            check(format!("{at} {place:?}"));
        }
        let stream = window.global::<StreamUi>();
        window.invoke_place_selected(Place::Stream);
        let saved = stream.get_sources();
        let locale = gdv_app::locale::Locale::new(language);
        let mut rows = vec![];
        for (name, tone, key) in [
            (
                "YouTube",
                gdv_app::ChatTone::Pending,
                "id.status.waiting_for_stream",
            ),
            (
                "Twitch",
                gdv_app::ChatTone::Connected,
                "id.status.chat_connected",
            ),
        ] {
            rows.push(gdv_app::StreamSourceView {
                platform_name: name.into(),
                channel_name: name.into(),
                enabled: true,
                chat: gdv_app::ChatStatus {
                    tone,
                    label: locale.t(key).into(),
                    ..Default::default()
                },
                ..Default::default()
            });
        }
        stream.set_sources(slint::ModelRc::new(slint::VecModel::from(rows)));
        stream.set_enabled_count(2);
        stream.set_connected(1);
        window.set_session_running(true);
        settle().await;
        check(format!("{at} Stream waiting and connected"));
        stream.set_sources(saved);
        stream.set_enabled_count(0);
        stream.set_connected(0);
        window.set_session_running(false);
        for count in 1..=3 {
            stream.invoke_test_message();
            eventually("a test message", || stream.get_rows().row_count() == count).await;
        }
        settle().await;
        let nodes = tree(window);
        let rows: Vec<_> = nodes
            .iter()
            .filter(|node| node.is("MessageRow") && node.shown)
            .map(|node| &node.rect)
            .collect();
        assert_eq!(rows.len(), 3, "{at} visible chat rows");
        assert!(
            rows.windows(2)
                .all(|pair| pair[0].y + pair[0].h <= pair[1].y + SLACK),
            "{at} chat messages must stack in arrival order"
        );
        stream.invoke_clear_chat();
        stream.set_details_open(true);
        settle().await;
        check(format!("{at} Stream overview"));
        stream.set_details_open(false);
        stream.set_filters_open(true);
        settle().await;
        check(format!("{at} Stream filters"));
        stream.set_filters_open(false);
        window.invoke_place_selected(Place::Settings);
        press(window, &window.global::<SourceStrings>().get_platforms());
        let sources = window.global::<SourceUi>();
        for step in 1..=3 {
            sources.set_editor(step);
            settle().await;
            check(format!("{at} Settings source dialog step {step}"));
        }
        sources.set_editor(0);
        // Loaded summaries: empty, then one source and one widget.
        let setup = window.global::<SetupUi>();
        sources.set_loaded(true);
        for filled in [false, true] {
            let rows: Vec<SourceRowView> = if filled {
                vec![SourceRowView {
                    title: "Channel".into(),
                    mode: "Website".into(),
                    chat: gdv_app::ChatStatus {
                        label: "Chat connected".into(),
                        tone: gdv_app::ChatTone::Connected,
                        ..Default::default()
                    },
                    enabled: true,
                    ..Default::default()
                }]
            } else {
                Vec::new()
            };
            let widgets: Vec<SetupWidgetView> = if filled {
                vec![SetupWidgetView {
                    id: "chat".into(),
                    title: "Chat".into(),
                    status: "Connected".into(),
                    connected: true,
                }]
            } else {
                Vec::new()
            };
            sources.set_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
            setup.set_widgets(slint::ModelRc::new(slint::VecModel::from(widgets)));
            settle().await;
            check(format!("{at} Settings platforms loaded {filled}"));
            window.invoke_place_selected(Place::Setup);
            settle().await;
            check(format!("{at} Setup loaded {filled}"));
            window.invoke_place_selected(Place::Settings);
            press(window, &window.global::<SourceStrings>().get_platforms());
        }
        sources.set_loaded(false);
        sources.set_rows(slint::ModelRc::default());
        setup.set_widgets(slint::ModelRc::default());
        let ports = window.global::<PortsUi>();
        ports.set_confirm_rotate(true);
        settle().await;
        check(format!("{at} Settings rotate dialog"));
        ports.set_confirm_rotate(false);
        window.invoke_place_selected(Place::Overlays);
        press(window, &editor.invoke_t("widgetsTab".into()));
        overlay.invoke_open("chat-fixture".into());
        settle().await;
        // Option indexes: view Cards 0, Log 1; layout Line 0, Stacked 1.
        for (view, choice) in [("Cards", "1"), ("Log", "0")] {
            let index = if view == "Log" { "1" } else { "0" };
            editor.invoke_change("chat".into(), "view".into(), index.into());
            editor.invoke_change("images".into(), "layout".into(), choice.into());
            settle().await;
            for element in ELEMENTS {
                if !editor.get_elements().iter().any(|e| e.id == element) {
                    continue;
                }
                editor.set_section(element.into());
                settle().await;
                check(format!("{at} Overlays {view} {element}"));
            }
        }
        overlay.set_menu_open(true);
        settle().await;
        check(format!("{at} Overlays widget settings"));
        overlay.set_menu_open(false);
        overlay.invoke_open("".into());
        settle().await;
        check(format!("{at} Overlays add widget"));
        overlay.invoke_close();
        press(window, &editor.invoke_t("templates".into()));
        settle().await;
        check(format!("{at} Overlays templates"));
        press(window, &editor.invoke_t("compositions".into()));
        settle().await;
        check(format!("{at} Overlays compositions"));
    }
}

#[test]
fn no_screen_clips_overlaps_or_leaves_the_window() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    slint::spawn_local(async {
        let profile = temp_profile("app-layout-rules");
        let adapter = Arc::new(TestAdapter::default());
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(profile.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(profile.clone()),
                ..CoreConfig::default()
            },
            vec![adapter],
        )
        .unwrap();
        core.source_add("test", SourceMode::Api, "fixture_channel", true, true)
            .await
            .unwrap();
        core.settings_set(
            "overlay_widgets.chat-fixture",
            json!({"name": "Chat overlay", "layout": "chat"}),
        )
        .await
        .unwrap();
        let mut found = Vec::new();
        for language in ["en", "ru"] {
            let window = window(&core, language);
            check_every_screen(&window, language, &mut found).await;
            window.hide().unwrap();
        }
        found.sort();
        found.dedup();
        core.shutdown().await.unwrap();
        std::fs::remove_dir_all(profile).unwrap();
        slint::quit_event_loop().unwrap();
        assert!(
            found.is_empty(),
            "{} layout problems:\n{}",
            found.len(),
            found.join("\n")
        );
    })
    .unwrap();
    slint::run_event_loop_until_quit().unwrap();
}
