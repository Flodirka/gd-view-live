//! Edits use the same schema as the browser source. Only saved values go to OBS.
use super::{is_chat, is_widget_id, CoreError, CoreErrorCode, CoreHandle, WIDGETS};
use serde_json::{json, Value};
use std::sync::LazyLock;

pub const STYLES: &str = "overlay_styles";
pub static FIELDS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/overlay-fields.json"
    )))
    .expect("validated at build time")
});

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
        || (!matches!(key, "root" | "filters") && FIELDS.get(key).is_some())
}

pub async fn remove(core: &CoreHandle, id: &str) -> Result<(), CoreError> {
    let mut widgets = core.settings_get(WIDGETS).await?;
    if !is_widget_id(id) || !is_chat(&widgets[id]) {
        return Err(invalid());
    }
    widgets.as_object_mut().unwrap().remove(id);
    core.settings_set(WIDGETS, widgets).await
}
