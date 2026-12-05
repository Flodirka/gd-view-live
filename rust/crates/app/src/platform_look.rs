//! Platform look: display name, colors, icon and channel field hint per adapter
//! id. Presentation data only (`docs/PLATFORMS.md`, Layers): the window reads
//! it, the core and the adapters never do. Ported from
//! `app/shared/platform-look.js`; the overlays keep reading that file.

/// The look of one platform. Colors are `0xRRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub id: &'static str,
    pub name: &'static str,
    /// Color in the dark theme.
    pub color: u32,
    /// Color in the light theme, when it differs.
    pub light: Option<u32>,
    pub hint: &'static str,
    pub example: Option<&'static str>,
    /// SVG path data on a 24 grid, filled.
    pub icon: Option<&'static str>,
}

impl Look {
    /// The color for a theme.
    pub fn color_for(&self, dark: bool) -> u32 {
        if dark {
            self.color
        } else {
            self.light.unwrap_or(self.color)
        }
    }
}

/// The color of a platform without its own.
pub const NEUTRAL_COLOR: u32 = 0xc9bd9a;

/// The neutral icon (a globe), stroked, for a platform without its own.
pub const NEUTRAL_ICON: &str = "<circle cx=\"12\" cy=\"12\" r=\"9\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"/><path d=\"M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18\" fill=\"none\" stroke=\"currentColor\" stroke-width=\"2\"/>";

const TABLE: &[Look] = &[
    Look { id: "twitch", name: "Twitch", color: 0xa970ff, light: Some(0x7135ac), hint: "Channel name", example: Some("yourchannel"), icon: Some("M4 2h18v13l-6 6h-5l-3 3v-3H4V2zm2 2v15h4v2l2-2h4l4-4V4H6zm4 3h2v7h-2zm5 0h2v7h-2z") },
    Look { id: "youtube", name: "YouTube", color: 0xff4444, light: Some(0xae2525), hint: "Channel or live stream URL", example: None, icon: Some("M22 7s-.2-2-2-2.5C18 4 12 4 12 4S6 4 4 4.5C2.2 5 2 7 2 7s-.5 2-.5 5S2 17 2 17s.2 2 2 2.5c2 .5 8 .5 8 .5s6 0 8-.5c1.8-.5 2-2.5 2-2.5s.5-2 .5-5S22 7 22 7zM10 8l6 4-6 4z") },
    Look { id: "kick", name: "Kick", color: 0x53d62c, light: Some(0x276b15), hint: "Channel name", example: Some("yourchannel"), icon: Some("M3 3h7v7h2V8h2V5h3V3h5v6h-3v3h-3v1h3v3h3v5h-7v-3h-3v-3h-2v6H3z") },
    Look { id: "tiktok", name: "TikTok", color: 0xee8389, light: None, hint: "Channel name or live URL", example: None, icon: Some("M15 2h3c0 3 2 5 5 5v4a9 9 0 0 1-5-2v8a6 6 0 1 1-6-6v4a2 2 0 1 0 2 2V2z") },
    Look { id: "facebook", name: "Facebook Live", color: 0x6e8bef, light: None, hint: "Live stream URL", example: None, icon: Some("M14 22v-9h3l1-4h-4V7c0-1 .4-2 2-2h2V2h-4c-4 0-5 2-5 5v2H6v4h3v9z") },
    Look { id: "discord", name: "Discord", color: 0x8a94ee, light: Some(0x5057a6), hint: "Channel URL or ID", example: None, icon: Some("M5 5a18 18 0 0 1 5-2l.5 2h3L14 3a18 18 0 0 1 5 2c2 4 3 8 2 12a20 20 0 0 1-5 3l-1-2c2-.5 3-1 4-2-4 2-10 2-14 0 1 1 2 1.5 4 2l-1 2a20 20 0 0 1-5-3c-1-4 0-8 2-12zm3 6a2 2 0 1 0 0 4 2 2 0 0 0 0-4zm8 0a2 2 0 1 0 0 4 2 2 0 0 0 0-4z") },
    Look { id: "trovo", name: "Trovo", color: 0x3fa37a, light: None, hint: "Channel name", example: None, icon: None },
    Look { id: "other", name: "Custom URL", color: 0xc9bd9a, light: None, hint: "Chat URL", example: None, icon: None },
    Look { id: "instagramlive", name: "Instagram", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "x", name: "X", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "rumble", name: "Rumble", color: 0xc9bd9a, light: None, hint: "Channel or live URL", example: None, icon: None },
    Look { id: "vklive", name: "VK Live", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "bilibili", name: "Bilibili", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "zoom", name: "Zoom", color: 0xc9bd9a, light: None, hint: "Meeting URL", example: None, icon: None },
    Look { id: "teams", name: "Teams", color: 0xc9bd9a, light: None, hint: "Meeting URL", example: None, icon: None },
    Look { id: "telegram", name: "Telegram", color: 0xc9bd9a, light: None, hint: "Chat URL", example: None, icon: None },
    Look { id: "steam", name: "Steam", color: 0xc9bd9a, light: None, hint: "Broadcast URL", example: None, icon: None },
    Look { id: "linkedinlive", name: "LinkedIn Live", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "dlive", name: "DLive", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "owncast", name: "Owncast", color: 0xc9bd9a, light: None, hint: "Instance URL", example: None, icon: None },
    Look { id: "altstream", name: "Altstream", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "meet", name: "Google Meet", color: 0xc9bd9a, light: None, hint: "Meeting URL", example: None, icon: None },
    Look { id: "slack", name: "Slack", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "whatsapp", name: "WhatsApp", color: 0xc9bd9a, light: None, hint: "Chat URL", example: None, icon: None },
    Look { id: "irc", name: "IRC", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "webex", name: "Webex", color: 0xc9bd9a, light: None, hint: "Meeting URL", example: None, icon: None },
    Look { id: "odysee", name: "Odysee", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "picarto", name: "Picarto", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "chzzk", name: "CHZZK", color: 0xc9bd9a, light: None, hint: "Channel URL", example: None, icon: None },
    Look { id: "sooplive", name: "SOOP", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "nimo", name: "Nimo TV", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "restreamchat", name: "Restream Chat", color: 0xc9bd9a, light: None, hint: "Chat URL", example: None, icon: None },
    Look { id: "amazonlive", name: "Amazon Live", color: 0xc9bd9a, light: None, hint: "Live URL", example: None, icon: None },
    Look { id: "crowdcast", name: "Crowdcast", color: 0xc9bd9a, light: None, hint: "Event URL", example: None, icon: None },
    Look { id: "vkvideo", name: "VK Video", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "niconico", name: "NicoNico", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "patreon", name: "Patreon", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "ebaylive", name: "eBay Live", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "whatnot", name: "Whatnot", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "piczel", name: "Piczel", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "restream", name: "Restream", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "ytshorts", name: "YouTube Shorts", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "linkedin", name: "LinkedIn", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "mixcloud", name: "Mixcloud", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "parti", name: "Parti", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "locals", name: "Locals", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "arena", name: "Arena", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "loco", name: "Loco", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "bitchute", name: "Bitchute", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "iglive", name: "Instagram Live", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "favorited", name: "Favorited", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
    Look { id: "beamstream", name: "Beamstream", color: 0xc9bd9a, light: None, hint: "Channel or live stream URL", example: None, icon: None },
];

/// Payload types that draw with another platform's look.
const TYPE_LOOK: &[(&str, &str)] = &[
    ("youtubeshorts", "youtube"),
    ("instagram", "instagramlive"),
    ("bilibilicom", "bilibili"),
    ("bilibilitv", "bilibili"),
];

/// The look of an adapter id, a payload type or a stored display name; `None`
/// when none matches.
pub fn get(key: &str) -> Option<&'static Look> {
    let by_id = |id: &str| TABLE.iter().find(|look| look.id == id);
    let lower = key.to_lowercase();
    by_id(key)
        .or_else(|| {
            TYPE_LOOK
                .iter()
                .find(|(kind, _)| *kind == lower)
                .and_then(|(_, id)| by_id(id))
        })
        .or_else(|| by_id(&lower))
        .or_else(|| TABLE.iter().find(|look| look.name == key))
}

/// A display name for any key: its look name, else the key with a capital
/// first letter.
pub fn name_of(key: &str) -> String {
    match get(key) {
        Some(look) => look.name.to_string(),
        None => {
            let mut chars = key.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().chain(chars).collect(),
                None => String::new(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_resolve_by_id_type_and_name() {
        assert_eq!(get("twitch").unwrap().name, "Twitch");
        assert_eq!(get("youtubeshorts").unwrap().id, "youtube");
        assert_eq!(get("YouTube").unwrap().id, "youtube");
        assert_eq!(get("TWITCH").unwrap().id, "twitch");
        assert!(get("unknown").is_none());
        assert_eq!(name_of("unknown"), "Unknown");
        assert_eq!(get("twitch").unwrap().color_for(false), 0x7135ac);
        assert_eq!(get("trovo").unwrap().color_for(false), 0x3fa37a);
    }

    #[test]
    fn the_table_matches_the_overlay_table() {
        let source = include_str!("../../../../app/shared/platform-look.js");
        for look in TABLE {
            let entry = format!("\t\t{}: ['{}', ", look.id, look.name);
            assert!(
                source.contains(&entry),
                "{} differs from platform-look.js",
                look.id
            );
        }
        let rows = source
            .lines()
            .filter(|line| line.starts_with("\t\t") && line.contains(": ['"))
            .count();
        assert_eq!(TABLE.len(), rows);
    }
}
