use super::editor::{self, Editor, FIELDS, PARTS, STYLES, TEMPLATES};
use super::*;
use crate::{EditorElement, EditorField, EditorUi, IconName, TemplateView, TemplatesUi};
use gdv_core::media::MediaAsset;
use slint::{Color, Weak};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

struct Panel {
    window: Weak<AppWindow>,
    core: CoreHandle,
    locale: Arc<Locale>,
    profile: PathBuf,
    request: Cell<u64>,
    /// The next sample of the Test message round.
    test: Cell<usize>,
    bounds: Cell<Option<(f32, f32, f32, f32)>>,
    url: RefCell<Option<Url>>,
    /// Changes made while another one was saving, the last value per setting:
    /// they run in order after that one.
    pending: RefCell<Vec<(SharedString, (SharedString, SharedString))>>,
    #[cfg(windows)]
    preview: RefCell<Option<preview::Preview>>,
    adapters: RefCell<Vec<String>>,
    styles: RefCell<Vec<Value>>,
    /// Built-in templates, then the saved styles.
    templates: RefCell<Vec<Value>>,
    assets: RefCell<Vec<MediaAsset>>,
    editor: RefCell<Option<Editor>>,
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

/// The Test message round: sample viewer names (the same in every language) and string keys.
const TEST_MESSAGES: [(&str, &str); 7] = [
    ("GD View Live", "testWorking"),
    ("Mika", "testGg"),
    ("Nik · GD View", "testSupport"),
    ("NewGuest", "testFirst"),
    ("Dev Patel", "testQuestion"),
    ("Nik · GD View", "testTelegram"),
    ("QuietFox", "testGiveaway"),
];

/// The settings of one box: the message and every part box share them (gdv-render.js `box`).
const BOX: &str = "#shape {g}.shape {g}.radius {g}.cut {g}.tail #fill {g}.background {g}.panelColor {g}.panelColor2 {g}.panelAlpha {g}.borderWidth {g}.borderColor {g}.shadow {g}.glowColor #space {g}.paddingSides {g}.padding {g}.paddingY {g}.paddingTop {g}.paddingRight {g}.paddingBottom {g}.paddingLeft";

/// How the messages come and go: shown with the message element they apply to.
const MESSAGES: &str = "#messages chat.view chat.limit chat.showtime chat.animation";

/// The settings of one element of the widget (the inspector's element list), as
/// `group.key` tokens; `#name` starts a heading.
fn fields(element: &str, log: bool) -> String {
    let boxed = |group: &str| BOX.replace("{g}", group);
    match element {
        "overlay" => "#size dimensions.width dimensions.height chat.scale chat.alignment #space canvas.padding typography.sidePadding #background canvas.canvasColor canvas.bgOpacity canvas.opacity canvas.bgImage canvas.bgFit canvas.bgPosition canvas.bgImageOpacity canvas.bgSlice #border canvas.borderWidth canvas.borderColor canvas.radius canvas.shadow canvas.glowColor canvas.frameImage canvas.frameSlice canvas.frameRepeat #advanced root.customCss".into(),
        "message" if log => format!("{MESSAGES} #layout log.lineSpacing"),
        "message" => format!("{MESSAGES} #layout images.layout parts.width style.spacing parts.innerGap {} #images images.boxRule images.boxes images.boxFit images.boxSlice images.boxScale images.frameRule images.frames images.frameSlice images.frameEdge images.frameRepeat images.frameCenter", boxed("style")),
        "portrait" => "images.portraitRule images.portraits images.portraitSize images.portraitShape images.portraitPlace".into(),
        "header" | "body" => boxed(element),
        "icon" => format!("parts.iconSize #placement parts.iconLine parts.iconAlign #badge parts.iconStyle {}", boxed("iconBadge").replacen("#shape ", "", 1)),
        "badges" => "#placement parts.badgesLine parts.badgesAlign".into(),
        "name" => format!("#text name.nameColor nameText.font nameText.size typography.nameWeight nameText.textCase nameText.italic log.nameFormat log.nameColon #placement parts.nameAlign #plate {}", boxed("namePlate").replacen("#shape ", "", 1)),
        "time" => format!("#text timeText.font timeText.size timeText.fontWeight timeText.color timeText.textCase timeText.italic #placement parts.timeLine parts.timeAlign #plate {}", boxed("timePlate").replacen("#shape ", "", 1)),
        "text" => "#text style.font root.size style.foreground typography.fontWeight style.textCase style.italic log.lineHeight #readability typography.strokeWidth typography.strokeColor typography.textShadow #platforms".into(),
        _ => String::new(),
    }
}

/// The setting the eye of an element toggles in the element list.
fn visibility(element: &str) -> Option<(&'static str, &'static str)> {
    match element {
        "portrait" => Some(("images", "portraitRule")),
        "icon" => Some(("chat", "showPlatform")),
        "badges" => Some(("chat", "showBadges")),
        "name" => Some(("chat", "showAuthor")),
        "time" => Some(("parts", "showTime")),
        _ => None,
    }
}

fn shown(editor: &Editor, group: &str, key: &str) -> bool {
    match editor.value(group, key) {
        Value::Bool(on) => *on,
        value => value != "Off",
    }
}

fn has_header(editor: &Editor) -> bool {
    editor.value("chat", "view") != "Log" && editor.value("images", "layout") != "Line"
}

/// Whether a setting applies with the current values: a setting that changes
/// nothing on screen is left out, so the panel shows only what works.
fn applies(editor: &Editor, group: &str, key: &str) -> bool {
    let is = |k: &str, v: &str| editor.value(group, k) == v;
    let number = |g: &str, k: &str| editor.value(g, k).as_f64().unwrap_or_default();
    match key {
        "radius" if group != "canvas" => is("shape", "Rounded") || is("shape", "Speech bubble"),
        "cut" => is("shape", "Slanted") || is("shape", "Notched"),
        "tail" => is("shape", "Speech bubble"),
        "panelColor" | "panelAlpha" => !is("background", "transparent"),
        "panelColor2" => is("background", "gradient"),
        "borderColor" => number(group, "borderWidth") > 0.0,
        "glowColor" => is("shadow", "Glow"),
        "padding" | "paddingY" if group != "canvas" => editor.value(group, "paddingSides") != true,
        "paddingTop" | "paddingRight" | "paddingBottom" | "paddingLeft" => {
            editor.value(group, "paddingSides") == true
        }
        "innerGap" | "iconLine" | "badgesLine" | "timeLine" => has_header(editor),
        "nameColon" => editor.value("log", "nameFormat") != "Plain",
        _ if group == "iconBadge" => editor.value("parts", "iconStyle") == "Badge",
        "boxes" | "boxFit" | "boxScale" => editor.value("images", "boxRule") != "Off",
        "boxSlice" => {
            editor.value("images", "boxRule") != "Off"
                && editor.value("images", "boxFit") == "Slice"
        }
        "frames" | "frameSlice" | "frameEdge" | "frameCenter" | "frameRepeat"
            if group == "images" =>
        {
            editor.value("images", "frameRule") != "Off"
        }
        "portraits" => !matches!(
            editor.value("images", "portraitRule").as_str(),
            Some("Off" | "Avatar")
        ),
        "portraitSize" | "portraitPlace" => {
            editor.value("images", "portraitRule") != "Off"
                && editor.value("chat", "view") != "Log"
                && (key == "portraitPlace" || has_header(editor) || is("portraitPlace", "Outside"))
        }
        "portraitShape" => editor.value("images", "portraitRule") != "Off",
        "bgFit" | "bgPosition" | "bgImageOpacity" => !editor.value("canvas", "bgImage").is_null(),
        "bgSlice" => {
            !editor.value("canvas", "bgImage").is_null()
                && editor.value("canvas", "bgFit") == "Slice"
        }
        "frameSlice" | "frameRepeat" => !editor.value("canvas", "frameImage").is_null(),
        "strokeColor" => number("typography", "strokeWidth") > 0.0,
        _ => true,
    }
}

/// The label of a setting where one key name means different things by group.
fn label<'a>(group: &str, key: &'a str) -> &'a str {
    match (group, key) {
        // The overlay keeps its vertical space as `padding` (gdv-render.js `.gdv-viewport`).
        ("canvas", "padding") => "verticalPadding",
        ("timeText" | "nameText", "size") => "partSize",
        _ => key,
    }
}

fn image_rule(key: &str) -> Option<&'static str> {
    match key {
        "boxes" => Some("boxRule"),
        "frames" => Some("frameRule"),
        "portraits" => Some("portraitRule"),
        _ => None,
    }
}

fn options(group: &str, key: &str, header: bool) -> Vec<String> {
    let field = &FIELDS[group][key];
    let choices = match key {
        "iconAlign" | "badgesAlign" | "nameAlign" | "timeAlign" if !header => "Left|Right",
        // A part font may stay empty: the part uses the message text font.
        "font" if group != "style" => {
            "|Inter / system|Serif|Monospace|Georgia|Trebuchet MS|Roboto|Courier Prime|Merriweather"
        }
        "font" => {
            "Inter / system|Serif|Monospace|Georgia|Trebuchet MS|Roboto|Courier Prime|Merriweather"
        }
        "authorColor" => "Platform|Text",
        "background" => "bubble|gradient|transparent",
        "shape" => "Rounded|Rectangle|Pill|Speech bubble|Slanted|Notched",
        "shadow" | "textShadow" => "None|Soft|Glow",
        "nameColorMode" => "Theme|Custom",
        "alignment" => "Bottom|Top",
        "animation" => "None|Fade",
        "content" => "All|Chat only|Alerts only",
        "bgPosition" => "Center|Top|Bottom|Left|Right",
        "layout" => "Line|Stacked|Dialog",
        "boxRule" | "frameRule" => "Off|Same for all|By platform|Random per message",
        "portraitRule" => "Off|Avatar|Same for all|By platform|Random per message",
        "boxFit" => "Stretch|Cover|Tile|Slice",
        "frameRepeat" => "Stretch|Repeat",
        "portraitShape" => "Square|Rounded|Circle",
        "portraitPlace" => "Inside|Outside",
        _ if field[0] == "enum" => {
            return field[2]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        }
        _ => return vec![],
    };
    choices.split('|').map(str::to_owned).collect()
}

fn invalid() -> CoreError {
    CoreError::new(CoreErrorCode::InvalidSetting)
}

impl Panel {
    fn t(&self, key: &str) -> SharedString {
        self.locale.t(&format!("editor.{key}")).into()
    }

    /// The next test message: each press sends the next sample, on the next platform in turn.
    fn next_sample(&self) -> serde_json::Value {
        let adapters = self.adapters.borrow();
        let n = self.test.get();
        self.test.set(n + 1);
        let (name, key) = TEST_MESSAGES[n % TEST_MESSAGES.len()];
        let adapter = adapters
            .get(n % adapters.len().max(1))
            .map_or("", String::as_str);
        serde_json::json!({"type":adapter,"chatname":name,"chatmessage":self.t(key).as_str(),"textonly":true})
    }

    fn controls(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<EditorUi>();
        let editor = self.editor.borrow();
        let Some(editor) = editor.as_ref() else {
            return;
        };
        let (w, h) = editor.dimensions();
        ui.set_dimensions(format!("{w} × {h} px").into());
        ui.set_view(i32::from(editor.value("chat", "view") == "Log"));
        let log = editor.value("chat", "view") == "Log";
        // Header and body are boxes of the Stacked and Dialog cards only.
        let stacked = has_header(editor);
        let elements: Vec<_> = [
            ("overlay", 0, IconName::Monitor),
            ("message", 1, IconName::MessageSquare),
            ("portrait", 2, IconName::ImageUp),
            ("header", 2, IconName::AlignLeft),
            ("icon", 3, IconName::Radio),
            ("badges", 3, IconName::Star),
            ("name", 3, IconName::Tags),
            ("time", 3, IconName::Clock),
            ("body", 2, IconName::Square),
            ("text", 3, IconName::Type),
        ]
        .into_iter()
        .filter(|(id, _, _)| stacked || !matches!(*id, "header" | "body"))
        .map(|(id, depth, icon)| EditorElement {
            id: id.into(),
            title: self.t(&format!("el.{id}")),
            depth: if stacked || depth < 3 { depth } else { 2 },
            icon,
            can_hide: visibility(id).is_some(),
            hidden: visibility(id).is_some_and(|(group, key)| !shown(editor, group, key)),
        })
        .collect();
        if !elements.iter().any(|e| e.id == ui.get_section()) {
            ui.set_section("message".into());
        }
        let element = ui.get_section();
        ui.set_elements(model(elements));
        let mut rows: Vec<EditorField> = Vec::new();
        for token in fields(&element, log).split_whitespace() {
            if let Some(heading) = token.strip_prefix('#') {
                rows.push(EditorField {
                    group: "heading".into(),
                    key: heading.into(),
                    title: self.t(&format!("h.{heading}")),
                    kind: "heading".into(),
                    ..Default::default()
                });
                if heading == "platforms" {
                    self.platform_rows(editor, &mut rows);
                }
                continue;
            }
            let Some((group, key)) = token.split_once('.') else {
                continue;
            };
            if !applies(editor, group, key) {
                continue;
            }
            if group == "name" {
                rows.push(self.name_color(editor));
                continue;
            }
            let per_platform = group == "images"
                && image_rule(key).is_some_and(|rule| editor.value(group, rule) == "By platform");
            let field = &FIELDS[group][key];
            let mut kind = field[0].as_str().unwrap_or("number");
            let value = editor.value(group, key);
            let mut choices = options(group, key, stacked);
            let mut current = choices
                .iter()
                .position(|v| value == v.as_str())
                .unwrap_or_default();
            let mut labels: Vec<SharedString> = choices
                .drain(..)
                .map(|name| {
                    if name.is_empty() {
                        return self.t("sameAsText");
                    }
                    self.locale
                        .lookup(&format!("editor.option.{}", option_key(&name)))
                        .unwrap_or(&name)
                        .into()
                })
                .collect();
            let text = match kind {
                "media" | "mediaSet" => {
                    // The picked files, one row each; a set lists its images in order.
                    let assets = self.assets.borrow();
                    let name = |id: &Value| {
                        assets.iter().find(|a| *id == a.id).map_or_else(
                            || id.as_str().unwrap_or_default().to_owned(),
                            |a| a.file_name.clone(),
                        )
                    };
                    labels = if kind == "media" {
                        value.get("id").map(name).into_iter().collect::<Vec<_>>()
                    } else {
                        value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|item| name(&item["media"]["id"]))
                            .collect()
                    }
                    .into_iter()
                    .map(SharedString::from)
                    .collect();
                    String::new()
                }
                "platformId" => {
                    labels.push(self.t("any"));
                    for (i, id) in self.adapters.borrow().iter().enumerate() {
                        if value == id.as_str() {
                            current = i + 1;
                        }
                        labels.push(crate::sources::platform(id).0);
                    }
                    String::new()
                }
                "list" => value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                _ if group == "dimensions" => if key == "width" { w } else { h }.to_string(),
                _ => value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string()),
            };
            let high = if key == "sidePadding" {
                48.0
            } else {
                field[3].as_f64().unwrap_or_default()
            };
            if kind == "number" && (key == "sidePadding" || field[3].is_number()) {
                kind = "range";
            }
            rows.push(EditorField {
                group: group.into(),
                key: key.into(),
                title: self.t(label(group, key)),
                kind: kind.into(),
                value: text.as_str().into(),
                choices: model(labels),
                current: current as i32,
                swatch: swatch(&text),
                low: field[2].as_f64().unwrap_or_default() as f32,
                high: high as f32,
                ..Default::default()
            });
            if per_platform {
                let adapters = self.adapters.borrow();
                let assets = self.assets.borrow();
                let names: Vec<_> = adapters
                    .iter()
                    .map(|id| crate::sources::platform(id).0)
                    .collect();
                let choices = model(
                    std::iter::once(self.t("any"))
                        .chain(names.iter().cloned())
                        .collect(),
                );
                for (index, item) in value.as_array().into_iter().flatten().enumerate() {
                    let id = item["media"]["id"].as_str().unwrap_or_default();
                    let name = assets
                        .iter()
                        .find(|asset| asset.id == id)
                        .map_or(id, |asset| asset.file_name.as_str());
                    let platform = item["platform"].as_str().unwrap_or_default();
                    let current = adapters
                        .iter()
                        .zip(&names)
                        .position(|(id, name)| {
                            id.eq_ignore_ascii_case(platform) || name.as_str() == platform
                        })
                        .map_or(0, |i| i + 1);
                    rows.push(EditorField {
                        group: "imagePlatform".into(),
                        key: format!("{key}.{index}").into(),
                        title: format!("{} · {name}", self.t("imagePlatform")).into(),
                        kind: "platformId".into(),
                        choices: choices.clone(),
                        current: current as i32,
                        ..Default::default()
                    });
                }
            }
        }
        // A heading with no setting under it is left out.
        let mut shown: Vec<EditorField> = Vec::new();
        for row in rows.into_iter().rev() {
            if row.kind == "heading" && shown.last().is_none_or(|next| next.kind == "heading") {
                continue;
            }
            shown.push(row);
        }
        shown.reverse();
        ui.set_fields(model(shown));
        #[cfg(windows)]
        if let Some(view) = self.preview.borrow().as_ref() {
            let _ = view.select(&element);
        }
    }

    /// The platform colors table: one row per platform, then its name and text colors.
    fn platform_rows(&self, editor: &Editor, rows: &mut Vec<EditorField>) {
        // The same fallback order as `lookOf` in gdv-render.js: own color, then `*`, then
        // the built-in name color or the style text color.
        let colors = editor.value("root", "platforms");
        let color = |id: &str, key: &str| colors[id][key].as_str().unwrap_or_default();
        let foreground = editor
            .value("style", "foreground")
            .as_str()
            .unwrap_or_default();
        let adapters = self.adapters.borrow();
        for id in std::iter::once("*").chain(adapters.iter().map(String::as_str)) {
            let (name, mark) = if id == "*" {
                (self.t("allPlatforms"), Default::default())
            } else {
                crate::sources::platform(id)
            };
            let built_in = if mark.path.is_empty() {
                self.t("option.platform").to_string()
            } else {
                let c = mark.dark;
                format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
            };
            let inherited = |key: &str, last: &str| match color("*", key) {
                any if id != "*" && !any.is_empty() => any.to_owned(),
                _ => last.to_owned(),
            };
            let set = ["nameColor", "textColor"]
                .iter()
                .any(|k| !color(id, k).is_empty());
            rows.push(EditorField {
                group: "platforms".into(),
                key: id.into(),
                title: name.clone(),
                kind: "platform".into(),
                value: if set { "set" } else { "" }.into(),
                mark,
                ..Default::default()
            });
            for (key, label, placeholder) in [
                (
                    "nameColor",
                    "authorColor",
                    inherited("nameColor", &built_in),
                ),
                (
                    "textColor",
                    "foreground",
                    inherited("textColor", foreground),
                ),
            ] {
                let value = color(id, key);
                rows.push(EditorField {
                    group: "platforms".into(),
                    key: format!("{id}.{key}").into(),
                    title: format!("{name} · {}", self.t(label)).into(),
                    kind: "color".into(),
                    value: value.into(),
                    swatch: swatch(if value.is_empty() {
                        &placeholder
                    } else {
                        value
                    }),
                    placeholder: placeholder.into(),
                    ..Default::default()
                });
            }
        }
    }

    /// The name color row: the custom color when it is set, else the theme rule
    /// (`nameColor` in gdv-render.js) as its placeholder.
    fn name_color(&self, editor: &Editor) -> EditorField {
        let custom = editor.value("typography", "nameColorMode") == "Custom";
        let value = if custom {
            editor
                .value("typography", "customNameColor")
                .as_str()
                .unwrap_or_default()
        } else {
            ""
        };
        let rule = editor
            .value("style", "authorColor")
            .as_str()
            .unwrap_or("Platform");
        let shown = match rule {
            "Platform" => None,
            _ => editor.value("style", "foreground").as_str(),
        };
        EditorField {
            group: "name".into(),
            key: "nameColor".into(),
            title: self.t("authorColor"),
            kind: "color".into(),
            value: value.into(),
            swatch: swatch(if custom {
                value
            } else {
                shown.unwrap_or_default()
            }),
            placeholder: if custom {
                Default::default()
            } else {
                self.locale
                    .lookup(&format!("editor.option.{}", option_key(rule)))
                    .unwrap_or(rule)
                    .into()
            },
            ..Default::default()
        }
    }

    fn change(
        &self,
        editor: &mut Editor,
        group: &str,
        key: &str,
        text: &str,
    ) -> Result<(), CoreError> {
        if group == "dimensions" {
            let (w, h) = editor.dimensions();
            let n = text.parse().map_err(|_| invalid())?;
            return if key == "width" {
                editor.set_dimensions(n, h)
            } else {
                editor.set_dimensions(w, n)
            };
        }
        if group == "platforms" {
            let (id, part) = key.split_once('.').unwrap_or((key, ""));
            if id != "*" && !self.adapters.borrow().iter().any(|a| a == id) {
                return Err(invalid());
            }
            let mut colors = editor.value("root", "platforms").clone();
            if part.is_empty() {
                colors.as_object_mut().ok_or_else(invalid)?.remove(id);
            } else {
                colors[id][part] = json!(text);
            }
            return editor.set("root", "platforms", colors);
        }
        if group == "name" {
            // A picked name color sets the custom color; an empty one returns to the theme rule.
            if text.is_empty() {
                return editor.set("typography", "nameColorMode", json!("Theme"));
            }
            editor.set("typography", "customNameColor", json!(text))?;
            return editor.set("typography", "nameColorMode", json!("Custom"));
        }
        if group == "imagePlatform" {
            let (key, row) = key.split_once('.').ok_or_else(invalid)?;
            let rule = image_rule(key).ok_or_else(invalid)?;
            if editor.value("images", rule) != "By platform" {
                return Err(invalid());
            }
            let row = row.parse::<usize>().map_err(|_| invalid())?;
            let choice = text.parse::<usize>().map_err(|_| invalid())?;
            let adapters = self.adapters.borrow();
            let platform = match choice.checked_sub(1) {
                Some(index) => adapters.get(index).ok_or_else(invalid)?.as_str(),
                None => "*",
            };
            let mut items = editor.value("images", key).clone();
            let item = items
                .get_mut(row)
                .and_then(Value::as_object_mut)
                .ok_or_else(invalid)?;
            item.insert("platform".into(), json!(platform));
            return editor.set("images", key, items);
        }
        let field = &FIELDS[group][key];
        let choices = options(group, key, has_header(editor));
        let index = || text.parse::<usize>().map_err(|_| invalid());
        let value = match field[0].as_str().ok_or_else(invalid)? {
            "list" => json!(text
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()),
            "number" | "boolean" => serde_json::from_str(text).map_err(|_| invalid())?,
            "platformId" => {
                if index()? == 0 {
                    json!("")
                } else {
                    json!(self
                        .adapters
                        .borrow()
                        .get(index()? - 1)
                        .ok_or_else(invalid)?)
                }
            }
            "mediaSet" if text.starts_with('-') => {
                let row = text[1..].parse::<usize>().map_err(|_| invalid())?;
                let mut items = editor
                    .value(group, key)
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                if row >= items.len() {
                    return Err(invalid());
                }
                items.remove(row);
                Value::Array(items)
            }
            kind @ ("media" | "mediaSet") => {
                let i = index()?;
                if i == 0 {
                    if kind == "media" {
                        Value::Null
                    } else {
                        json!([])
                    }
                } else {
                    let asset = json!({"id":self.assets.borrow().get(i-1).ok_or_else(invalid)?.id});
                    if kind == "media" {
                        asset
                    } else {
                        let mut items = editor
                            .value(group, key)
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        items.push(json!({"media":asset,"platform":"*"}));
                        Value::Array(items)
                    }
                }
            }
            _ if !choices.is_empty() => json!(choices.get(index()?).ok_or_else(invalid)?),
            _ => json!(text),
        };
        editor.set(group, key, value)
    }

    async fn apply(
        &self,
        id: &str,
        action: &str,
        value: &str,
        field: Option<(SharedString, SharedString)>,
    ) -> Result<Option<String>, CoreError> {
        let mut editor = Editor::open(&self.core, id).await?;
        match action {
            "delete" => {
                editor::remove(&self.core, id).await?;
                return Ok(Some(String::new()));
            }
            "duplicate" => {
                return editor
                    .duplicate(&self.core, &format!("{} (2)", value.trim()))
                    .await
                    .map(Some)
            }
            "save" => {
                editor.save_style(&self.core, value).await?;
                return Ok(None);
            }
            "template" => {
                let (index, part) = value.split_once(':').ok_or_else(invalid)?;
                let part = part.parse::<usize>().ok().and_then(|i| PARTS.get(i));
                let template = index
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| self.templates.borrow().get(i).cloned());
                editor.apply_template(&template.ok_or_else(invalid)?, part.ok_or_else(invalid)?)?;
            }
            "reset" => editor.reset(),
            "toggle" => {
                // The eye of the element list; a portrait shows the chat avatar when it turns on.
                let (group, key) = visibility(value).ok_or_else(invalid)?;
                let on = !shown(&editor, group, key);
                let next = match key {
                    "portraitRule" => json!(if on { "Avatar" } else { "Off" }),
                    _ => json!(on),
                };
                editor.set(group, key, next)?;
            }
            "apply" => editor.apply_style(
                self.styles
                    .borrow()
                    .get(value.parse::<usize>().map_err(|_| invalid())?)
                    .ok_or_else(invalid)?,
            )?,
            "add" => {
                self.core.media_add(Path::new(value.trim())).await?;
                return Ok(None);
            }
            "pick" => {
                // A picked file joins the library, then fills the field.
                let (group, key) = field.ok_or_else(invalid)?;
                let asset = self.core.media_add(Path::new(value)).await?;
                let media = json!({ "id": asset.id });
                let picked = if FIELDS[group.as_str()][key.as_str()][0] == "mediaSet" {
                    let mut items = editor
                        .value(&group, &key)
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    items.push(json!({ "media": media, "platform": "*" }));
                    Value::Array(items)
                } else {
                    media
                };
                editor.set(&group, &key, picked)?;
            }
            "change" => {
                let (group, key) = field.ok_or_else(invalid)?;
                self.change(&mut editor, &group, &key, value)?;
            }
            _ => {
                let index = action
                    .strip_prefix("relink-")
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or_else(invalid)?;
                let asset = self
                    .assets
                    .borrow()
                    .get(index)
                    .ok_or_else(invalid)?
                    .id
                    .clone();
                self.core
                    .media_relink(&asset, Path::new(value.trim()))
                    .await?;
                return Ok(None);
            }
        }
        editor.save(&self.core).await?;
        Ok(None)
    }

    fn dispatch(
        self: &Rc<Self>,
        action: SharedString,
        value: SharedString,
        field: Option<(SharedString, SharedString)>,
    ) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<OverlayUi>();
        if action == "test" {
            #[cfg(windows)]
            if let Some(view) = self.preview.borrow().as_ref() {
                if view.test_message(&self.next_sample()).is_err() {
                    window.global::<EditorUi>().set_failed(true);
                }
            }
            return;
        }
        if action == "obs-test" {
            let (core, payload) = (self.core.clone(), self.next_sample());
            let _ = slint::spawn_local(async move {
                if let Err(error) = core.test_message(payload).await {
                    log::warn!("code={} part=obs_test", error.code.as_str());
                }
            });
            return;
        }
        if action == "retry" {
            self.load();
            return;
        }
        if ui.get_busy() {
            // A change typed or picked while the last one saves is kept, not lost.
            if let (true, Some(field)) = (action == "change", field) {
                let mut pending = self.pending.borrow_mut();
                pending.retain(|(_, queued)| *queued != field);
                pending.push((value, field));
            }
            return;
        }
        let id = ui.get_selected();
        ui.set_busy(true);
        ui.set_notice(SharedString::default());
        let this = Rc::clone(self);
        let _ = slint::spawn_local(async move {
            let result = this.apply(&id, &action, &value, field).await;
            if action == "save" && result.is_ok() {
                this.load_templates();
            }
            if matches!(result, Ok(Some(_))) {
                refresh(&this.window, &this.core, &this.locale).await;
            }
            let Some(window) = this.window.upgrade() else {
                return;
            };
            let ui = window.global::<OverlayUi>();
            ui.set_busy(false);
            let pending = this.pending.take();
            if id != ui.get_selected() {
                return;
            }
            match result {
                Ok(Some(next)) if next.is_empty() => {
                    ui.set_selected(SharedString::default());
                    ui.set_draft_name(SharedString::default());
                    super::open_first(&window);
                }
                Ok(Some(next)) => select_widget(&window, next.into()),
                Ok(None) => this.load(),
                Err(_) => {
                    ui.set_notice(this.t("invalid"));
                    this.controls();
                }
            }
            // The first runs now; the others wait in the queue again until it ends.
            for (value, field) in pending {
                this.dispatch("change".into(), value, Some(field));
            }
        });
    }

    fn load(self: &Rc<Self>) {
        let request = self.request.get() + 1;
        self.request.set(request);
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<OverlayUi>();
        let view = window.global::<EditorUi>();
        let id = ui.get_selected();
        if window.get_place() != Place::Overlays || ui.get_adding() || id.is_empty() {
            view.set_ready(false);
            self.dismiss();
            return;
        }
        let fit = view.get_fit();
        let this = Rc::clone(self);
        let _ = slint::spawn_local(async move {
            let result = Editor::open(&this.core, &id).await;
            let adapters: Vec<String> = this
                .core
                .adapters_list()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|a| a.id)
                .collect();
            let styles = this.core.settings_get(STYLES).await.unwrap_or_default();
            let styles: Vec<_> = styles
                .as_object()
                .into_iter()
                .flat_map(|m| m.values().filter(|v| v["name"].is_string()).cloned())
                .collect();
            let assets = this.core.media_list().await.unwrap_or_default();
            let samples: Vec<String> = (1..=5)
                .map(|i| this.t(&format!("sample{i}")).to_string())
                .collect();
            #[cfg(windows)]
            let url = if let Ok(editor) = &result {
                preview::address(
                    &this.core,
                    &id,
                    editor.dimensions(),
                    fit,
                    &samples,
                    &adapters,
                )
                .await
                .ok()
            } else {
                None
            };
            #[cfg(not(windows))]
            let url = None;
            let Some(window) = this.window.upgrade() else {
                return;
            };
            if request != this.request.get()
                || window.get_place() != Place::Overlays
                || window.global::<OverlayUi>().get_selected() != id
            {
                return;
            }
            let ui = window.global::<EditorUi>();
            ui.set_styles(model(
                styles
                    .iter()
                    .filter_map(|s| s["name"].as_str().map(SharedString::from))
                    .collect(),
            ));
            ui.set_assets(model(
                assets.iter().map(|a| a.file_name.as_str().into()).collect(),
            ));
            this.styles.replace(styles);
            this.assets.replace(assets);
            this.adapters.replace(adapters);
            this.editor.replace(result.ok());
            this.controls();
            this.url.replace(url);
            ui.set_failed(this.url.borrow().is_none());
            ui.set_ready(this.url.borrow().is_some());
            this.draw(true);
        });
    }

    fn dismiss(&self) {
        self.bounds.set(None);
        #[cfg(windows)]
        let _ = self.preview.take();
    }

    #[cfg(windows)]
    fn draw(&self, reload: bool) {
        use slint::winit_030::WinitWindowAccessor;
        use wry::dpi::{LogicalPosition, LogicalSize};
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let Some((x, y, w, h)) = self.bounds.get() else {
            return;
        };
        let Some(url) = self.url.borrow().clone() else {
            return;
        };
        if window.get_place() != Place::Overlays || w < 1. || h < 1. {
            self.dismiss();
            return;
        }
        let (x, y, w, h) = if window.global::<EditorUi>().get_fit() {
            let (width, height) = self
                .editor
                .borrow()
                .as_ref()
                .map(Editor::dimensions)
                .unwrap_or_default();
            let scale = (w / width as f32).min(h / height as f32).min(1.0);
            let scaled_w = (width as f32 * scale).round();
            let scaled_h = (height as f32 * scale).round();
            window
                .global::<EditorUi>()
                .set_dimensions(format!("{width} × {height} px · {:.1}%", scale * 100.).into());
            (
                x + ((w - scaled_w) * 0.5).floor(),
                y + ((h - scaled_h) * 0.5).floor(),
                scaled_w,
                scaled_h,
            )
        } else {
            (x, y, w, h)
        };
        let bounds = wry::Rect {
            position: LogicalPosition::new(x as f64, y as f64).into(),
            size: LogicalSize::new(w as f64, h as f64).into(),
        };
        let old = self.preview.take();
        if let Some(mut view) = old {
            if view.set_bounds(bounds).is_ok()
                && (!reload || view.refresh(&url).is_some_and(|r| r.is_ok()))
            {
                self.preview.replace(Some(view));
                return;
            }
        }
        let child = window
            .window()
            .with_winit_window(|parent| {
                // A click on a part of the preview selects its element; a loaded page asks for
                // the current selection again.
                let weak = self.window.clone();
                preview::Preview::open(parent, &self.profile, bounds, &url, move |body| {
                    let (Some(window), Ok(message)) =
                        (weak.upgrade(), serde_json::from_str::<Value>(body))
                    else {
                        return;
                    };
                    let ui = window.global::<EditorUi>();
                    match message["select"].as_str() {
                        Some(id) if ui.get_elements().iter().any(|e| e.id == id) => {
                            ui.set_section(id.into())
                        }
                        Some(_) => {}
                        None => {
                            ui.invoke_controls();
                            // A new page draws the saved settings: show the tried template again.
                            let templates = window.global::<TemplatesUi>();
                            if templates.get_tried() >= 0 {
                                templates
                                    .invoke_preview(templates.get_tried(), templates.get_part());
                            }
                        }
                    }
                })
            })
            .and_then(Result::ok);
        window.global::<EditorUi>().set_failed(child.is_none());
        if self.bounds.get().is_some() && window.get_place() == Place::Overlays {
            self.preview.replace(child);
        }
    }

    #[cfg(not(windows))]
    fn draw(&self, _: bool) {}
}

impl Panel {
    fn load_templates(self: &Rc<Self>) {
        let this = Rc::clone(self);
        let _ = slint::spawn_local(async move {
            let saved = this.core.settings_get(STYLES).await.unwrap_or_default();
            let mut list = TEMPLATES.clone();
            list.extend(saved.as_object().into_iter().flat_map(|m| {
                m.values().filter(|v| v["name"].is_string()).map(|v| {
                    let mut v = v.clone();
                    v["group"] = json!("saved");
                    v
                })
            }));
            this.templates.replace(list);
            this.publish_templates();
        });
    }

    /// Show a template, or one part of it, on the open widget in the preview without saving it;
    /// a negative index shows the saved settings again.
    fn try_template(&self, index: i32, part: i32) {
        #[cfg(windows)]
        {
            let settings = usize::try_from(index).ok().and_then(|index| {
                let template = self.templates.borrow().get(index).cloned()?;
                let part = PARTS.get(usize::try_from(part).ok()?)?;
                self.editor
                    .borrow()
                    .as_ref()?
                    .with_template(&template, part)
                    .ok()
            });
            if let Some(view) = self.preview.borrow().as_ref() {
                let _ = view.try_settings(settings.as_ref());
            }
        }
        #[cfg(not(windows))]
        let _ = (index, part);
    }

    /// Show the templates that match the search and the All or Saved choice.
    fn publish_templates(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let ui = window.global::<TemplatesUi>();
        let query = ui.get_query().to_lowercase();
        let shown = ["", "chat", "game", "saved"][ui.get_group().clamp(0, 3) as usize];
        let group = |id: &str| match id {
            "game" => self.t("groupGame"),
            "saved" => self.t("groupSaved"),
            _ => self.t("groupChat"),
        };
        let rows = self
            .templates
            .borrow()
            .iter()
            .enumerate()
            .filter(|(_, t)| shown.is_empty() || t["group"] == shown)
            .filter(|(_, t)| {
                t["name"]
                    .as_str()
                    .is_some_and(|name| name.to_lowercase().contains(&query))
            })
            .map(|(index, t)| {
                let kind = t["group"].as_str().unwrap_or_default();
                TemplateView {
                    index: index as i32,
                    name: t["name"].as_str().unwrap_or_default().into(),
                    group: group(kind),
                    kind: kind.into(),
                    about: features(&t["values"])
                        .iter()
                        .map(|key| self.t(&format!("feature.{key}")).to_string())
                        .collect::<Vec<_>>()
                        .join(" · ")
                        .into(),
                }
            })
            .collect();
        ui.set_items(model(rows));
        ui.set_parts(model(vec![
            self.t("partDesign"),
            self.t("partColors"),
            self.t("partTypography"),
            self.t("partPanel"),
        ]));
        let widgets = window.global::<SetupUi>().get_widgets();
        let selected = window.global::<OverlayUi>().get_selected();
        ui.set_targets(model(widgets.iter().map(|w| w.title).collect()));
        ui.set_target(widgets.iter().position(|w| w.id == selected).unwrap_or(0) as i32);
    }
}

/// The view of a template and the functions its values show, as `feature.*` string keys.
fn features(values: &Value) -> Vec<&'static str> {
    let text = |g: &str, k: &str| values[g][k].as_str().unwrap_or_default().to_owned();
    let boxes = [
        "style",
        "header",
        "body",
        "namePlate",
        "timePlate",
        "iconBadge",
    ];
    let any =
        |k: &str, wanted: &[&str]| boxes.iter().any(|g| wanted.contains(&text(g, k).as_str()));
    let mut list = vec![if text("chat", "view") == "Log" {
        "log"
    } else {
        "cards"
    }];
    match text("images", "layout").as_str() {
        "Stacked" => list.push("stacked"),
        "Dialog" => list.push("dialog"),
        _ => {}
    }
    if !matches!(text("images", "portraitRule").as_str(), "" | "Off") {
        list.push("portraits");
    }
    if values["parts"]["showTime"] == true {
        list.push("time");
    }
    if ["namePlate", "timePlate", "iconBadge"]
        .iter()
        .any(|g| values[g]["background"].is_string())
    {
        list.push("plates");
    }
    if any("shape", &["Speech bubble"]) {
        list.push("bubble");
    }
    if any("shape", &["Slanted", "Notched"]) {
        list.push("cuts");
    }
    if any("background", &["gradient"]) {
        list.push("gradient");
    }
    if text("style", "shadow") == "Glow" {
        list.push("glow");
    }
    list
}

pub(crate) fn hex(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.red(), c.green(), c.blue())
}

pub(crate) fn swatch(value: &str) -> Color {
    let hex = value.strip_prefix('#').unwrap_or_default();
    let hex = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_owned(),
        _ => String::new(),
    };
    u32::from_str_radix(&hex, 16).map_or(Color::default(), |rgb| {
        Color::from_argb_encoded(0xff000000 | rgb)
    })
}

fn option_key(name: &str) -> String {
    name.to_ascii_lowercase().replace(' ', "_")
}

pub(super) fn bind(window: &AppWindow, core: CoreHandle, locale: Arc<Locale>, profile: PathBuf) {
    let panel = Rc::new(Panel {
        window: window.as_weak(),
        core,
        locale,
        profile,
        request: Cell::default(),
        test: Cell::default(),
        bounds: Cell::default(),
        url: RefCell::default(),
        pending: RefCell::default(),
        adapters: RefCell::default(),
        styles: RefCell::default(),
        templates: RefCell::default(),
        assets: RefCell::default(),
        editor: RefCell::default(),
        #[cfg(windows)]
        preview: RefCell::default(),
    });
    let ui = window.global::<EditorUi>();
    let p = Rc::clone(&panel);
    ui.on_t(move |key| p.t(&key));
    ui.on_hex(|c| hex(c).into());
    let p = Rc::clone(&panel);
    ui.on_controls(move || p.controls());
    let p = Rc::clone(&panel);
    ui.on_load(move || p.load());
    let p = Rc::clone(&panel);
    ui.on_action(move |action, value| p.dispatch(action, value, None));
    let p = Rc::clone(&panel);
    ui.on_change(move |group, key, value| p.dispatch("change".into(), value, Some((group, key))));
    let p = Rc::clone(&panel);
    ui.on_pick(move |group, key| {
        let Some(window) = p.window.upgrade() else {
            return;
        };
        let Some(path) = crate::file_pick::image(
            crate::file_pick::owner(&window),
            &p.locale.t("stream.images"),
            crate::file_pick::MEDIA_IMAGE,
        ) else {
            return;
        };
        p.dispatch(
            "pick".into(),
            path.to_string_lossy().as_ref().into(),
            Some((group, key)),
        );
    });
    let p = Rc::clone(&panel);
    ui.on_viewport(move |x, y, w, h| {
        let bounds = (x, y, w, h);
        if p.bounds.replace(Some(bounds)) == Some(bounds) {
            return;
        }
        let next = Rc::clone(&p);
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if next.bounds.get() == Some(bounds) {
                next.draw(false);
            }
        });
    });
    let templates = window.global::<TemplatesUi>();
    let p_try = Rc::clone(&panel);
    let p = Rc::clone(&panel);
    templates.on_filter(move || p.publish_templates());
    let p = Rc::clone(&panel);
    templates.on_preview(move |index, part| p_try.try_template(index, part));
    templates.on_apply(move |index, part| {
        p.dispatch("template".into(), format!("{index}:{part}").into(), None)
    });
    panel.load_templates();
    ui.on_dismiss(move || panel.dismiss());
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::runtime::start_with_adapters;
    use gdv_core::{temp_profile, CoreConfig};

    #[test]
    fn inline_marks_only_offer_positions_the_renderer_can_draw() {
        for key in ["iconAlign", "badgesAlign", "nameAlign", "timeAlign"] {
            assert_eq!(options("parts", key, false), ["Left", "Right"]);
            assert_eq!(options("parts", key, true), ["Left", "Center", "Right"]);
        }
    }

    #[tokio::test]
    async fn image_platform_choices_save_adapter_ids_and_keep_other_images() {
        let profile = temp_profile("app-overlay-image-platform");
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(profile.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(profile.clone()),
                ..CoreConfig::default()
            },
            Vec::new(),
        )
        .unwrap();
        let widget = "chat-test";
        core.settings_set(
            &format!("{WIDGETS}.{widget}"),
            json!({"name":"Fixture", "layout":"chat"}),
        )
        .await
        .unwrap();
        let panel = Panel {
            window: Weak::default(),
            core: core.clone(),
            locale: Arc::new(Locale::new("en")),
            profile: profile.clone(),
            request: Cell::default(),
            test: Cell::default(),
            bounds: Cell::default(),
            url: RefCell::default(),
            pending: RefCell::default(),
            #[cfg(windows)]
            preview: RefCell::default(),
            adapters: RefCell::new(vec!["twitch".into(), "youtube".into()]),
            styles: RefCell::default(),
            templates: RefCell::default(),
            assets: RefCell::default(),
            editor: RefCell::default(),
        };
        let images = json!([
            {"media":{"id":"asset_00000000000000000000000000000001"}, "platform":"*"},
            {"media":{"id":"asset_00000000000000000000000000000002"}, "platform":"Twitch"}
        ]);
        for (key, rule) in [
            ("boxes", "boxRule"),
            ("frames", "frameRule"),
            ("portraits", "portraitRule"),
        ] {
            let mut editor = Editor::open(&core, widget).await.unwrap();
            editor.set("images", key, images.clone()).unwrap();
            let first = format!("{key}.0");
            assert!(panel
                .change(&mut editor, "imagePlatform", &first, "2")
                .is_err());
            editor.set("images", rule, json!("By platform")).unwrap();
            assert!(panel
                .change(&mut editor, "imagePlatform", &first, "3")
                .is_err());
            assert!(panel
                .change(&mut editor, "imagePlatform", &format!("{key}.2"), "1")
                .is_err());
            panel
                .change(&mut editor, "imagePlatform", &first, "2")
                .unwrap();
            editor.save(&core).await.unwrap();
            let mut saved = Editor::open(&core, widget).await.unwrap();
            assert_eq!(saved.value("images", key)[0]["platform"], "youtube");
            assert_eq!(saved.value("images", key)[0]["media"], images[0]["media"]);
            assert_eq!(saved.value("images", key)[1], images[1]);
            panel
                .change(&mut saved, "imagePlatform", &first, "0")
                .unwrap();
            saved.save(&core).await.unwrap();
            let saved = Editor::open(&core, widget).await.unwrap();
            assert_eq!(saved.value("images", key), &images);
        }
        core.shutdown().await.unwrap();
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[tokio::test]
    async fn platform_colors_accept_registered_adapters_and_reset_one_row() {
        let profile = temp_profile("app-overlay-platform-colors");
        let core = start_with_adapters(
            CoreConfig {
                profile: Some(profile.clone()),
                relay_port: Some(0),
                overlay_port: Some(0),
                overlay_root: Some(profile.clone()),
                ..CoreConfig::default()
            },
            Vec::new(),
        )
        .unwrap();
        let widget = "chat-test";
        core.settings_set(
            &format!("{WIDGETS}.{widget}"),
            json!({"name":"Fixture", "layout":"chat"}),
        )
        .await
        .unwrap();
        let panel = Panel {
            window: Weak::default(),
            core: core.clone(),
            locale: Arc::new(Locale::new("en")),
            profile: profile.clone(),
            request: Cell::default(),
            test: Cell::default(),
            bounds: Cell::default(),
            url: RefCell::default(),
            pending: RefCell::default(),
            #[cfg(windows)]
            preview: RefCell::default(),
            adapters: RefCell::new(vec!["twitch".into(), "youtube".into()]),
            styles: RefCell::default(),
            templates: RefCell::default(),
            assets: RefCell::default(),
            editor: RefCell::default(),
        };
        let mut editor = Editor::open(&core, widget).await.unwrap();
        for (key, text) in [
            ("kick.nameColor", "#123456"),
            ("kick", ""),
            ("twitch.nameColor", "red"),
            ("twitch.size", "#123456"),
        ] {
            assert!(
                panel.change(&mut editor, "platforms", key, text).is_err(),
                "{key}"
            );
        }
        for (key, text) in [
            ("twitch.nameColor", "#123456"),
            ("twitch.textColor", "#654321"),
            ("youtube.textColor", "#0f0"),
            ("*.textColor", "#abc"),
        ] {
            panel.change(&mut editor, "platforms", key, text).unwrap();
        }
        panel
            .change(&mut editor, "platforms", "youtube", "")
            .unwrap();
        editor.save(&core).await.unwrap();
        let saved = Editor::open(&core, widget).await.unwrap();
        assert_eq!(
            saved.value("root", "platforms"),
            &json!({
                "twitch": {"nameColor": "#123456", "textColor": "#654321"},
                "*": {"textColor": "#abc"}
            })
        );
        assert_eq!(swatch("#abc"), Color::from_rgb_u8(0xaa, 0xbb, 0xcc));
        assert_eq!(swatch(""), Color::default());
        core.shutdown().await.unwrap();
        std::fs::remove_dir_all(profile).unwrap();
    }
}
