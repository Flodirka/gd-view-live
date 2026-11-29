# Changelog

## 0.2.5 - 2026-11-29

First release from this repository. It is the stable stream build: new features are tested one at a time on top of it.

- One window with four sections: Stream, Setup, Overlays and Automation, plus Settings.
- Multichat for Twitch and YouTube in Website mode: read chat in one list and reply to both chats from the app. A reply or a bot post shows once.
- Chat overlay with one renderer for the editor preview and OBS. Style presets with overrides, a message panel with fill and frame images (stretch or 9-slice), dialog boxes, and portraits from local media.
- Bot language, message templates, counters and quotes.
- English and Russian interface.
- Repository layout: the runtime pages and engine are in `app/`, the Electron shell is in `desktop/`. The build packs only the files that the app loads, so the unpacked Windows build is about 970 MB instead of 1.6 GB.
- The build now includes `desktop/flow-bridge.js` and `desktop/select-menu.js`. `desktop/index.html` loads both, and earlier builds ran without them.
- Engine test messages (**Send to OBS**) are GD View Live samples: the app icon, neutral viewer names, local images, and two messages from the author: one with Boosty, DonationAlerts and Patreon support links, one with the GD View Telegram channel. Upstream names, links and remote avatars are gone.
- The overlay server serves app files under `media/`, such as the Tip jar images. Before, every `media/<file>` request was read as a local media library ID and failed with 404.

Known limits: see [release notes](docs/releases/0.2.5.md).
