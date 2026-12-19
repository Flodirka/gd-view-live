//! Edits use the same schema as the browser source. Only saved values go to OBS.
use super::{is_chat, is_widget_id, CoreError, CoreErrorCode, CoreHandle, WIDGETS};
use serde_json::{json, Value};
use std::sync::LazyLock;

pub const STYLES: &str = "overlay_styles";
pub static FIELDS: LazyLock<Value> = LazyLock::new(|| {
    let mut fields: Value = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/overlay-fields.json"
    )))
    .expect("validated at build time");
    // A group written as the name of another group has the same fields (gdv-schema.js).
    let groups = fields.as_object().expect("overlay fields object").clone();
    for (name, alias) in &groups {
        if let Some(source) = alias.as_str() {
            fields[name] = groups[source].clone();
        }
    }
    fields
});

/// Built-in templates as `{ id, name, group, values }`, read from the table in
/// `app/overlays/templates.txt`.
pub static TEMPLATES: LazyLock<Vec<Value>> =
    LazyLock::new(|| parse_templates(include_str!("../../../../../app/overlays/templates.txt")));

/// Groups searched for a key written without its group, in this order.
const TEMPLATE_GROUPS: [&str; 6] = ["style", "typography", "chat", "log", "canvas", "root"];

/// One line per template: `id | name | group | key=value; ...`. A value
/// takes the type of its schema field; a line that does not parse is skipped.
fn parse_templates(table: &str) -> Vec<Value> {
    table
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut cells = line.splitn(4, '|').map(str::trim);
            let (id, name, group) = (cells.next()?, cells.next()?, cells.next()?);
            let mut values = json!({});
            for pair in cells.next()?.split(';').filter(|p| !p.trim().is_empty()) {
                let (key, raw) = pair.split_once('=')?;
                let (group, key) = match key.trim().split_once('.') {
                    Some((group, key)) => (group, key),
                    None => {
                        let key = key.trim();
                        (
                            TEMPLATE_GROUPS
                                .into_iter()
                                .find(|g| FIELDS[*g].get(key).is_some())?,
                            key,
                        )
                    }
                };
                let field = FIELDS[group].get(key)?;
                let raw = raw.trim();
                let value = match field[0].as_str()? {
                    "number" => raw
                        .parse::<i64>()
                        .map(|n| json!(n))
                        .or_else(|_| raw.parse::<f64>().map(|n| json!(n)))
                        .ok()?,
                    "boolean" => json!(raw.parse::<bool>().ok()?),
                    _ => json!(raw),
                };
                if !accepts(field, &value) {
                    return None;
                }
                if group == "root" {
                    values[key] = value;
                } else {
                    values[group][key] = value;
                }
            }
            Some(json!({ "id": id, "name": name, "group": group, "values": values }))
        })
        .collect()
}

/// Parts of a template that can be applied alone; `design` applies all of it.
pub const PARTS: [&str; 4] = ["design", "colors", "typography", "panel"];

fn in_part(part: &str, group: &str, key: &str) -> bool {
    match (part, group) {
        ("colors", "style") => matches!(
            key,
            "foreground" | "glowColor" | "panelColor" | "borderColor" | "authorColor"
        ),
        ("colors", "typography") => {
            matches!(key, "nameColorMode" | "customNameColor" | "strokeColor")
        }
        ("colors", "canvas") => matches!(key, "canvasColor" | "borderColor" | "glowColor"),
        ("typography", "style") => {
            matches!(key, "font" | "fontFamily" | "textCase" | "italic")
        }
        ("typography", "typography" | "log" | "nameText" | "timeText") => true,
        ("panel", "parts" | "header" | "body" | "namePlate" | "timePlate" | "iconBadge") => true,
        ("panel", "style") => matches!(
            key,
            "panelColor"
                | "panelAlpha"
                | "background"
                | "borderWidth"
                | "borderColor"
                | "shape"
                | "radius"
                | "padding"
                | "paddingY"
                | "spacing"
                | "shadow"
        ),
        _ => false,
    }
}

fn invalid() -> CoreError {
    CoreError::new(CoreErrorCode::InvalidSetting)
}

fn media(value: &Value) -> bool {
    value["id"]
        .as_str()
        .and_then(|id| id.strip_prefix("asset_"))
        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn color(v: &Value) -> bool {
    v.as_str()
        .and_then(|s| s.strip_prefix('#'))
        .is_some_and(|s| matches!(s.len(), 3 | 6) && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn accepts(field: &Value, value: &Value) -> bool {
    match field[0].as_str().unwrap_or_default() {
        "number" => value.as_f64().is_some_and(|v| {
            field[2].as_f64().is_none_or(|min| v >= min)
                && field[3].as_f64().is_none_or(|max| v <= max)
        }),
        "enum" => field[2]
            .as_array()
            .is_some_and(|choices| choices.contains(value)),
        "string" | "platformId" => value.is_string(),
        "boolean" => value.is_boolean(),
        "list" => value
            .as_array()
            .is_some_and(|v| v.iter().all(Value::is_string)),
        "color" => color(value),
        "media" => value.is_null() || media(value),
        "mediaSet" => value.as_array().is_some_and(|set| {
            set.iter()
                .all(|item| media(&item["media"]) && item["platform"].is_string())
        }),
        "platformColors" => value.as_object().is_some_and(|map| {
            map.values().all(|entry| {
                entry.as_object().is_some_and(|pair| {
                    pair.iter().all(|(k, v)| {
                        matches!(k.as_str(), "nameColor" | "textColor") && (v == "" || color(v))
                    })
                })
            })
        }),
        _ => false,
    }
}

pub struct Editor {
    id: String,
    values: Value,
}

impl Editor {
    pub async fn open(core: &CoreHandle, id: &str) -> Result<Self, CoreError> {
        if !is_widget_id(id) {
            return Err(invalid());
        }
        let values = core.settings_get(&format!("{WIDGETS}.{id}")).await?;
        if !is_chat(&values) {
            return Err(invalid());
        }
        Ok(Self {
            id: id.into(),
            values,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn value(&self, group: &str, key: &str) -> &Value {
        let map = if group == "root" {
            &self.values
        } else {
            &self.values[group]
        };
        map.get(key).unwrap_or(&FIELDS[group][key][1])
    }

    pub fn set(&mut self, group: &str, key: &str, value: Value) -> Result<(), CoreError> {
        if !accepts(&FIELDS[group][key], &value) {
            return Err(invalid());
        }
        let target = if group == "root" {
            &mut self.values
        } else {
            &mut self.values[group]
        };
        if !target.is_null() && !target.is_object() {
            return Err(invalid());
        }
        target[key] = value;
        if group == "style" && key == "font" {
            target.as_object_mut().unwrap().remove("fontFamily");
        }
        Ok(())
    }

    pub fn set_dimensions(&mut self, width: u32, height: u32) -> Result<(), CoreError> {
        if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
            return Err(invalid());
        }
        self.values["width"] = json!(width);
        self.values["height"] = json!(height);
        Ok(())
    }

    pub fn dimensions(&self) -> (u32, u32) {
        let dimension = |key: &str, fallback| {
            self.values[key]
                .as_u64()
                .filter(|n| (1..=8192).contains(n))
                .map_or(fallback, |n| n as u32)
        };
        (dimension("width", 480), dimension("height", 720))
    }

    pub async fn save(&self, core: &CoreHandle) -> Result<(), CoreError> {
        let key = format!("{WIDGETS}.{}", self.id);
        let current = core.settings_get(&key).await?;
        if !is_chat(&current) {
            return Err(invalid());
        }
        let mut values = self.values.clone();
        if let Some(name) = current.get("name") {
            values["name"] = name.clone();
        }
        core.settings_set(&key, values).await
    }

    pub async fn duplicate(&self, core: &CoreHandle, name: &str) -> Result<String, CoreError> {
        let mut copy = self.values.clone();
        copy["name"] = json!(name);
        super::create_widget(core, copy).await
    }

    pub fn reset(&mut self) {
        self.values
            .as_object_mut()
            .unwrap()
            .retain(|k, _| !visual_key(k));
    }

    pub fn apply_style(&mut self, style: &Value) -> Result<(), CoreError> {
        let values = style["values"].as_object().ok_or_else(invalid)?;
        if !values.keys().all(|key| visual_key(key)) {
            return Err(invalid());
        }
        self.reset();
        self.values.as_object_mut().unwrap().extend(values.clone());
        Ok(())
    }

    /// Apply a template, or one part of it, over the current values.
    pub fn apply_template(&mut self, template: &Value, part: &str) -> Result<(), CoreError> {
        if part == "design" {
            return self.apply_style(template);
        }
        if !PARTS.contains(&part) {
            return Err(invalid());
        }
        let values = template["values"].as_object().ok_or_else(invalid)?;
        for (group, map) in values {
            for (key, value) in map.as_object().into_iter().flatten() {
                if in_part(part, group, key) && FIELDS[group.as_str()].get(key).is_some() {
                    self.set(group, key, value.clone())?;
                }
            }
        }
        Ok(())
    }

    /// The values with a template, or one part of it, applied; the editor keeps its own.
    pub fn with_template(&self, template: &Value, part: &str) -> Result<Value, CoreError> {
        let mut next = Self {
            id: self.id.clone(),
            values: self.values.clone(),
        };
        next.apply_template(template, part)?;
        Ok(next.values)
    }

    pub async fn save_style(&self, core: &CoreHandle, name: &str) -> Result<Value, CoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid());
        }
        let styles = core.settings_get(STYLES).await?;
        let id = (1..=usize::MAX)
            .map(|n| format!("style-{n}"))
            .find(|id| styles.get(id).is_none())
            .ok_or_else(invalid)?;
        let mut values = self.values.clone();
        values.as_object_mut().unwrap().retain(|k, _| visual_key(k));
        let style = json!({"id":id, "name":name, "values":values});
        core.settings_set(&format!("{STYLES}.{id}"), style.clone())
            .await?;
        Ok(style)
    }
}

fn visual_key(key: &str) -> bool {
    key == "messageStyles"
        || FIELDS["root"].get(key).is_some()
        || (key != "root" && FIELDS.get(key).is_some())
}

pub async fn remove(core: &CoreHandle, id: &str) -> Result<(), CoreError> {
    let mut widgets = core.settings_get(WIDGETS).await?;
    if !is_widget_id(id) || !is_chat(&widgets[id]) {
        return Err(invalid());
    }
    widgets.as_object_mut().unwrap().remove(id);
    core.settings_set(WIDGETS, widgets).await
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn every_template_line_parses_into_schema_values() {
        let table = include_str!("../../../../../app/overlays/templates.txt");
        let lines = table
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
            .count();
        assert_eq!(TEMPLATES.len(), lines);
        let mut ids: Vec<_> = TEMPLATES
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), lines);
        assert!(TEMPLATES
            .iter()
            .all(|t| matches!(t["group"].as_str(), Some("chat" | "game"))));
        assert!(TEMPLATES
            .iter()
            .any(|t| t["values"]["chat"]["view"] == "Log"));
    }

    #[test]
    fn a_template_key_takes_its_group_and_type() {
        let parsed = parse_templates(
            "a | A | game | radius=3; canvas.radius=5; view=Log; nameColon=true\nbad | B | game | radius=99",
        );
        assert_eq!(parsed.len(), 1);
        let values = &parsed[0]["values"];
        assert_eq!(values["style"]["radius"], json!(3));
        assert_eq!(values["canvas"]["radius"], json!(5));
        assert_eq!(values["chat"]["view"], json!("Log"));
        assert_eq!(values["log"]["nameColon"], json!(true));
    }

    #[test]
    fn a_part_applies_only_its_keys_and_design_replaces_the_look() {
        let template = json!({ "values": {
            "style": { "foreground": "#111111", "font": "Georgia", "radius": 2, "italic": true },
            "typography": { "fontWeight": 700, "nameColorMode": "Custom", "customNameColor": "#222222" },
            "chat": { "view": "Log" },
        }});
        let mut editor = Editor {
            id: "w1".into(),
            values: json!({ "style": { "radius": 9, "font": "Serif" }, "chat": { "limit": 4 } }),
        };
        editor.apply_template(&template, "colors").unwrap();
        assert_eq!(editor.value("style", "foreground"), &json!("#111111"));
        assert_eq!(editor.value("style", "font"), &json!("Serif"));
        assert_eq!(editor.value("style", "radius"), &json!(9));
        assert_eq!(
            editor.value("typography", "nameColorMode"),
            &json!("Custom")
        );
        assert_eq!(
            editor.value("typography", "customNameColor"),
            &json!("#222222")
        );
        editor.apply_template(&template, "typography").unwrap();
        assert_eq!(editor.value("style", "font"), &json!("Georgia"));
        assert_eq!(editor.value("style", "italic"), &json!(true));
        assert_eq!(editor.value("typography", "fontWeight"), &json!(700));
        assert_eq!(editor.value("chat", "view"), &json!("Cards"));
        editor.apply_template(&template, "design").unwrap();
        assert_eq!(editor.value("chat", "view"), &json!("Log"));
        assert_eq!(editor.value("style", "radius"), &json!(2));
        assert!(editor.apply_template(&template, "other").is_err());
    }
}
