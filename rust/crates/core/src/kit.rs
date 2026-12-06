//! The kit: core parts that adapters and engines share, made once per
//! process. The app builds it, hands a clone to each adapter it registers and
//! the same kit to the core. A part a later task builds (the page host, the
//! Website sign-in flow) is set here, in one place for every platform.

use crate::credentials::oauth::SigninTexts;
use crate::credentials::{Credentials, WebsiteSigninFlow};
use crate::settings::SettingsStore;
use crate::transport::PageHost;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

/// Read-only settings for adapters. The core attaches its settings store at
/// start; an adapter reads the current value when it needs one. Before the
/// core starts every value reads as unset.
#[derive(Clone, Default)]
pub struct SettingsView {
    store: Arc<OnceLock<Arc<SettingsStore>>>,
}

impl SettingsView {
    /// Attach the core's store. The first store attached stays.
    pub(crate) fn attach(&self, store: Arc<SettingsStore>) {
        let _ = self.store.set(store);
    }

    /// The stored value of a key; a dotted key reads a nested value.
    pub fn get(&self, key: &str) -> Value {
        self.store
            .get()
            .map(|store| store.get(key))
            .unwrap_or(Value::Null)
    }

    /// A toggle as the engine reads it (`getSettingFlag`): `true`, or an
    /// object with `setting: true`.
    pub fn flag(&self, key: &str) -> bool {
        self.store.get().is_some_and(|store| store.flag(key))
    }

    /// A text as the engine reads it (`getSettingTextValue`).
    pub fn text(&self, key: &str) -> String {
        self.store
            .get()
            .map(|store| store.text(key))
            .unwrap_or_default()
    }
}

/// Texts that adapters put into payloads (event lines such as "{name} has
/// started following", labels such as "Subscriber"), in the interface
/// language. The app sets them; an adapter passes its own English text as
/// the fallback for a key the app did not set, as 0.2.7 does
/// (`getTranslation`, `formatTranslation`).
#[derive(Clone, Default)]
pub struct PayloadTexts {
    texts: Arc<Mutex<HashMap<String, String>>>,
}

impl PayloadTexts {
    /// Replace every text.
    pub fn set(&self, texts: HashMap<String, String>) {
        if let Ok(mut current) = self.texts.lock() {
            *current = texts;
        }
    }

    /// True when the app set texts. 0.2.7 then prints its own text for a
    /// notice instead of the platform's (`useTranslatedNoticeText`).
    pub fn is_set(&self) -> bool {
        self.texts.lock().is_ok_and(|texts| !texts.is_empty())
    }

    /// The text of `key`, else `fallback`.
    pub fn get(&self, key: &str, fallback: &str) -> String {
        self.texts
            .lock()
            .ok()
            .and_then(|texts| texts.get(key).cloned())
            .unwrap_or_else(|| fallback.to_string())
    }

    /// The text of `key` (else `fallback`) with each `{name}` replaced by
    /// its value.
    pub fn format(&self, key: &str, fallback: &str, values: &[(&str, &str)]) -> String {
        values
            .iter()
            .fold(self.get(key, fallback), |text, (name, value)| {
                text.replace(&format!("{{{name}}}"), value)
            })
    }
}

#[derive(Clone)]
pub struct Kit {
    /// Token vault and Website session store.
    pub credentials: Credentials,
    /// The host of hidden pages for the page engine, when one is built.
    pub page_host: Option<Arc<dyn PageHost>>,
    /// The Website sign-in flow, when one is built.
    pub website_signin: Option<Arc<dyn WebsiteSigninFlow>>,
    /// The texts the browser shows when an API sign-in ends. The app sets
    /// them in the interface language; without them the page is blank.
    signin_texts: Arc<Mutex<SigninTexts>>,
    /// The core's settings, read-only, attached when the core starts.
    pub settings: SettingsView,
    /// Texts adapters put into payloads, in the interface language.
    pub payload_texts: PayloadTexts,
}

impl Kit {
    /// The kit of a profile, with no page host and no Website sign-in flow.
    pub fn open(profile: &Path) -> Self {
        Self {
            credentials: Credentials::open(profile),
            page_host: None,
            website_signin: None,
            signin_texts: Arc::default(),
            settings: SettingsView::default(),
            payload_texts: PayloadTexts::default(),
        }
    }

    /// Set the sign-in page texts for every clone of the kit.
    pub fn set_signin_texts(&self, texts: SigninTexts) {
        if let Ok(mut current) = self.signin_texts.lock() {
            *current = texts;
        }
    }

    pub fn signin_texts(&self) -> SigninTexts {
        self.signin_texts
            .lock()
            .map(|texts| texts.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_settings_view_reads_the_attached_store() {
        let dir = crate::settings::temp_profile("kit-settings");
        let _ = std::fs::remove_dir_all(&dir);
        let kit = Kit::open(&dir);
        assert!(!kit.settings.flag("textonlymode"));
        assert_eq!(kit.settings.get("textonlymode"), Value::Null);
        let store = Arc::new(SettingsStore::open(&dir).unwrap());
        store
            .set("textonlymode", json!({ "setting": true }))
            .unwrap();
        store.set("hideevents", json!(true)).unwrap();
        store
            .set("customtwitchaccount", json!({ "textsetting": " chan " }))
            .unwrap();
        kit.clone().settings.attach(Arc::clone(&store));
        assert!(kit.settings.flag("textonlymode"));
        assert!(kit.settings.flag("hideevents"));
        assert_eq!(kit.settings.text("customtwitchaccount"), "chan");
        store.set("hideevents", json!(false)).unwrap();
        assert!(!kit.settings.flag("hideevents"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn payload_texts_fall_back_and_fill_values() {
        let texts = PayloadTexts::default();
        assert_eq!(
            texts.format("follow", "{name} follows {name}", &[("name", "viewer_one")]),
            "viewer_one follows viewer_one"
        );
        texts.set(HashMap::from([(
            "follow".to_string(),
            "{name} folgt".to_string(),
        )]));
        assert_eq!(
            texts.format("follow", "{name} follows", &[("name", "viewer_one")]),
            "viewer_one folgt"
        );
        assert_eq!(texts.get("other", "Other"), "Other");
        assert!(texts.is_set());
        assert!(!PayloadTexts::default().is_set());
    }
}
