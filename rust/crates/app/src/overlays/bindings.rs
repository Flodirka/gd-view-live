use super::editor::{self, Editor, FIELDS, STYLES};
use super::*;
use crate::{EditorField, EditorUi};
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
    bounds: Cell<Option<(f32, f32, f32, f32)>>,
    url: RefCell<Option<Url>>,
    #[cfg(windows)]
    preview: RefCell<Option<preview::Preview>>,
    adapters: RefCell<Vec<String>>,
    styles: RefCell<Vec<Value>>,
    assets: RefCell<Vec<MediaAsset>>,
    editor: RefCell<Option<Editor>>,
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn fields(section: &str) -> (&'static str, &'static str) {
    match section {
        "text" => ("style","font size foreground accentColor authorColor"),
        "panel" => ("style","background panelColor panelAlpha borderWidth borderColor shape radius padding spacing shadow showPlatform showBadges showAuthor"),
        "typography" => ("typography","fontWeight nameWeight nameColorMode customNameColor strokeWidth strokeColor textShadow"),
        "chat" => ("chat","limit showtime animation"),
        "filters" => ("filters","source content hideBots hideCommands muted words minLength"),
        "log" => ("log","lineSpacing lineHeight nameFormat nameColon"),
        "layout" => ("chat","alignment scale"),
        "dimensions" => ("dimensions","width height"),
        "canvas" => ("canvas","sidePadding padding canvasColor bgOpacity opacity bgImage bgFit bgPosition bgImageOpacity bgSlice borderWidth borderColor radius shadow frameImage frameSlice frameRepeat"),
        "boxes" => ("images","layout boxRule boxes boxFit boxSlice boxScale"),
        "frames" => ("images","frameRule frames frameSlice frameEdge frameRepeat frameCenter"),
        "portraits" => ("images","portraitRule portraits portraitSize portraitShape portraitPlace"),
        "customCss" => ("root","customCss"),
        _ => ("","")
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

fn options(key: &str, field: &Value) -> Vec<String> {
    let choices = match key {
        "font" => {
            "Inter / system|Serif|Monospace|Georgia|Trebuchet MS|Roboto|Courier Prime|Merriweather"
        }
        "authorColor" => "Platform|Accent|Text",
        "background" => "bubble|transparent",
        "shape" => "Rounded|Rectangle|Pill|Speech bubble",
        "shadow" | "textShadow" => "None|Soft|Glow",
        "nameColorMode" => "Theme|Custom",
        "alignment" => "Bottom|Top",
        "animation" => "None|Fade",
        "content" => "All|Chat only|Alerts only",
        "bgPosition" => "Center|Top|Bottom|Left|Right",
        "layout" => "Line|Dialog",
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
        let section = ui.get_section();
        let (group, keys) = fields(&section);
        let mut rows = Vec::new();
        if section == "platforms" {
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
        for key in keys.split_whitespace() {
            let group = match key {
                "size" => "root",
                "sidePadding" => "typography",
                "source" | "content" | "showAuthor" | "showPlatform" | "showBadges" => "chat",
                _ => group,
            };
            let per_platform = group == "images"
                && image_rule(key).is_some_and(|rule| editor.value(group, rule) == "By platform");
            let field = &FIELDS[group][key];
            let mut kind = field[0].as_str().unwrap_or("number");
            let value = editor.value(group, key);
            let mut choices = options(key, field);
            let mut current = choices
                .iter()
                .position(|v| value == v.as_str())
                .unwrap_or_default();
            let mut labels: Vec<SharedString> = choices
                .drain(..)
                .map(|name| {
                    self.locale
                        .lookup(&format!("editor.option.{}", option_key(&name)))
                        .unwrap_or(&name)
                        .into()
                })
                .collect();
            let text = match kind {
                "media" | "mediaSet" => {
                    labels.push(self.t("none"));
                    for (i, asset) in self.assets.borrow().iter().enumerate() {
                        if value["id"] == asset.id {
                            current = i + 1;
                        }
                        labels.push(asset.file_name.as_str().into());
                    }
                    if per_platform {
                        String::new()
                    } else {
                        value
                            .as_array()
                            .map(|list| {
                                list.iter()
                                    .filter_map(|v| {
                                        self.assets
                                            .borrow()
                                            .iter()
                                            .find(|a| v["media"]["id"] == a.id)
                                            .map(|a| a.file_name.clone())
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            })
                            .unwrap_or_default()
                    }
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
                title: self.t(if group == "canvas" && key == "padding" {
                    "verticalPadding"
                } else {
                    key
                }),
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
        ui.set_fields(model(rows));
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
        let choices = options(key, field);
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
            "reset" => editor.reset(),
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
                let adapters = self.adapters.borrow();
                if view
                    .test_message(adapters.first().map_or("", String::as_str), &self.t("test"))
                    .is_err()
                {
                    window.global::<EditorUi>().set_failed(true);
                }
            }
            return;
        }
        if action == "retry" {
            self.load();
            return;
        }
        if ui.get_busy() {
            return;
        }
        let id = ui.get_selected();
        ui.set_busy(true);
        ui.set_notice(SharedString::default());
        let this = Rc::clone(self);
        let _ = slint::spawn_local(async move {
            let result = this.apply(&id, &action, &value, field).await;
            if matches!(result, Ok(Some(_))) {
                refresh(&this.window, &this.core, &this.locale).await;
            }
            let Some(window) = this.window.upgrade() else {
                return;
            };
            let ui = window.global::<OverlayUi>();
            ui.set_busy(false);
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
        let live = view.get_live();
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
                    live,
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
            .with_winit_window(|parent| preview::Preview::open(parent, &self.profile, bounds, &url))
            .and_then(Result::ok);
        window.global::<EditorUi>().set_failed(child.is_none());
        if self.bounds.get().is_some() && window.get_place() == Place::Overlays {
            self.preview.replace(child);
        }
    }

    #[cfg(not(windows))]
    fn draw(&self, _: bool) {}
}

fn swatch(value: &str) -> Color {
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
        bounds: Cell::default(),
        url: RefCell::default(),
        adapters: RefCell::default(),
        styles: RefCell::default(),
        assets: RefCell::default(),
        editor: RefCell::default(),
        #[cfg(windows)]
        preview: RefCell::default(),
    });
    let ui = window.global::<EditorUi>();
    let p = Rc::clone(&panel);
    ui.on_t(move |key| p.t(&key));
    let p = Rc::clone(&panel);
    ui.on_controls(move || p.controls());
    let p = Rc::clone(&panel);
    ui.on_load(move || p.load());
    let p = Rc::clone(&panel);
    ui.on_action(move |action, value| p.dispatch(action, value, None));
    let p = Rc::clone(&panel);
    ui.on_change(move |group, key, value| p.dispatch("change".into(), value, Some((group, key))));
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
    ui.on_dismiss(move || panel.dismiss());
}

#[cfg(test)]
mod tests {
    use super::*;
    use gdv_core::runtime::start_with_adapters;
    use gdv_core::{temp_profile, CoreConfig};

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
            bounds: Cell::default(),
            url: RefCell::default(),
            #[cfg(windows)]
            preview: RefCell::default(),
            adapters: RefCell::new(vec!["twitch".into(), "youtube".into()]),
            styles: RefCell::default(),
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
            bounds: Cell::default(),
            url: RefCell::default(),
            #[cfg(windows)]
            preview: RefCell::default(),
            adapters: RefCell::new(vec!["twitch".into(), "youtube".into()]),
            styles: RefCell::default(),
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
