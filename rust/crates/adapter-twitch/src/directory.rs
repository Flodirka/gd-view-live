//! What the mapping knows about Twitch users and badges: Helix answers kept
//! for the source's life. 0.2.7 keeps every user it looked up
//! (`userDetails`, `twitch.js` 1661); here the cache holds at most
//! [`USER_LIMIT`] users per key (owner decision R7, 2026-12-06).

use serde_json::Value;
use std::collections::{HashMap, VecDeque};

/// The most users the cache keeps per key; the oldest goes first.
pub const USER_LIMIT: usize = 1_000;

/// A Helix user (`/helix/users`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserInfo {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub profile_image_url: String,
    /// `affiliate`, `partner` or empty (Helix Get Users).
    pub broadcaster_type: String,
}

impl UserInfo {
    /// One entry of a Helix `data` list.
    pub fn from_helix(value: &Value) -> Option<Self> {
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        let user = Self {
            id: text("id"),
            login: text("login"),
            display_name: text("display_name"),
            profile_image_url: text("profile_image_url"),
            broadcaster_type: text("broadcaster_type"),
        };
        (!user.id.is_empty() || !user.login.is_empty()).then_some(user)
    }
}

/// A map that forgets its oldest entry past a limit, as `Map` with
/// `delete(keys().next().value)` does in 0.2.7 (`rememberTwitchDisplayName`).
#[derive(Debug, Clone)]
pub struct Bounded<V> {
    limit: usize,
    values: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V> Bounded<V> {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            values: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        self.values.get(key)
    }

    /// Set a value; a known key keeps its place, as `Map.set` does.
    pub fn insert(&mut self, key: &str, value: V) {
        if let Some(slot) = self.values.get_mut(key) {
            *slot = value;
            return;
        }
        self.values.insert(key.to_string(), value);
        self.order.push_back(key.to_string());
        if self.order.len() > self.limit {
            if let Some(oldest) = self.order.pop_front() {
                self.values.remove(&oldest);
            }
        }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

/// Badge images by set and version (`processBadgeData`, `twitch.js` 3571).
pub type BadgeSet = HashMap<String, HashMap<String, String>>;

/// Read a Helix badge list into `set → version → image_url_2x`.
pub fn badge_set(list: &Value) -> BadgeSet {
    let mut sets = BadgeSet::new();
    for badge in list.as_array().into_iter().flatten() {
        let Some(set) = badge.get("set_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(versions) = badge.get("versions").and_then(Value::as_array) else {
            continue;
        };
        let entry = sets.entry(set.to_string()).or_default();
        entry.clear();
        for version in versions {
            if let Some(id) = version.get("id").and_then(Value::as_str) {
                let image = version
                    .get("image_url_2x")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                entry.insert(id.to_string(), image.to_string());
            }
        }
    }
    sets
}

/// Users and badges of one source. Nothing is known while signed out.
#[derive(Debug, Clone)]
pub struct Directory {
    pub signed_in: bool,
    by_login: Bounded<Option<UserInfo>>,
    by_id: Bounded<Option<UserInfo>>,
    /// Global and channel badges, once both lists arrived.
    pub badges: Option<(BadgeSet, BadgeSet)>,
}

impl Default for Directory {
    fn default() -> Self {
        Self {
            signed_in: false,
            by_login: Bounded::new(USER_LIMIT),
            by_id: Bounded::new(USER_LIMIT),
            badges: None,
        }
    }
}

impl Directory {
    /// The user of a login, when known.
    pub fn user(&self, login: &str) -> Option<&UserInfo> {
        if !self.signed_in {
            return None;
        }
        self.by_login.get(login).and_then(Option::as_ref)
    }

    pub fn user_by_id(&self, id: &str) -> Option<&UserInfo> {
        if !self.signed_in {
            return None;
        }
        self.by_id.get(id).and_then(Option::as_ref)
    }

    /// True when a login was never asked for.
    pub fn knows_login(&self, login: &str) -> bool {
        self.by_login.get(login).is_some()
    }

    pub fn knows_id(&self, id: &str) -> bool {
        self.by_id.get(id).is_some()
    }

    /// Keep a lookup answer; `None` records a login Helix does not know.
    pub fn add_login(&mut self, login: &str, user: Option<UserInfo>) {
        if let Some(found) = &user {
            if !found.id.is_empty() {
                self.by_id.insert(&found.id, Some(found.clone()));
            }
        }
        self.by_login.insert(login, user);
    }

    pub fn add_id(&mut self, id: &str, user: Option<UserInfo>) {
        if let Some(found) = &user {
            if !found.login.is_empty() {
                self.by_login.insert(&found.login, Some(found.clone()));
            }
        }
        self.by_id.insert(id, user);
    }

    /// The badge image of `set/version`: the channel's first, then the
    /// global one (`parseBadges`, `twitch.js` 4202-4240).
    pub fn badge(&self, set: &str, version: &str) -> Option<&str> {
        let (global, channel) = self.badges.as_ref()?;
        fn find<'a>(sets: &'a BadgeSet, set: &str, version: &str) -> Option<&'a String> {
            sets.get(set).and_then(|versions| versions.get(version))
        }
        find(channel, set, version)
            .or_else(|| find(global, set, version))
            .map(String::as_str)
            .filter(|image| !image.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_cache_forgets_its_oldest_entry_past_the_limit() {
        let mut cache = Bounded::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        cache.insert("a", 3);
        cache.insert("c", 4);
        assert_eq!(cache.get("a"), None);
        assert_eq!(cache.get("b"), Some(&2));
        assert_eq!(cache.get("c"), Some(&4));
        assert_eq!(cache.len(), 2);
    }

    #[test]
    fn a_channel_badge_comes_before_the_global_one() {
        let mut directory = Directory {
            signed_in: true,
            ..Directory::default()
        };
        let global = badge_set(&json!([
            { "set_id": "subscriber", "versions": [{ "id": "0", "image_url_2x": "g0" }, { "id": "12", "image_url_2x": "g12" }] }
        ]));
        let channel = badge_set(&json!([
            { "set_id": "subscriber", "versions": [{ "id": "12", "image_url_2x": "c12" }] }
        ]));
        directory.badges = Some((global, channel));
        assert_eq!(directory.badge("subscriber", "12"), Some("c12"));
        assert_eq!(directory.badge("subscriber", "0"), Some("g0"));
        assert_eq!(directory.badge("vip", "1"), None);
    }
}
