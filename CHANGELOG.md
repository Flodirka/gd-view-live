# Changelog

## Unreleased

## 0.3.0-rc4 - 2026-12-28

- Closing the minimized Windows app through a process manager now completes shutdown and saves the final diagnostic sample.
- The chat preview shows sample badges, avatars, times, emoji and long messages. The editor limits placement choices to those supported by the selected layout. Stacked cards use the selected portrait size.
- The Windows app uses port 17831 for overlays and 17833 for chat by default. It ignores Social Stream Ninja port variables and leaves ports 3000, 3001 and 3003 free. After upgrading, copy fresh OBS links for sources that used those ports.
- YouTube looks for the signed-in channel's current broadcast at each session start. It waits for the broadcast and chat to become available and retries temporary connection failures. The source dialog shows the chat state separately from account information.
- A saved copy of the official Google client ID without a secret uses the built-in sign-in service after upgrade. A different client ID keeps its own configuration.
- The installer, startup log and local diagnostic report show the release candidate version. The log and report include the manifest's build identifier.
- Stream shows each enabled chat's status during collection. The footer counts connected chats out of enabled chats. Select a status to open that source or Summary to see the current broadcast.
- RC4 has two Windows installers. Public keeps the standard log. Diagnostic also records chat delivery, retry timing and resource use locally with the same sign-in and channel selection rules.

## 0.3.0-rc3 - 2026-12-24

- YouTube API sign-in works on a clean installation. A GD View Live service adds the client secret that Google requires; the app still ships only the public client ID. Your own client in Platform apps keeps the direct exchange. Until Google verifies the app's permissions, its sign-in page shows a warning and up to 100 people can sign in.
- YouTube Website asks for a new sign-in at once when YouTube no longer accepts the saved session. Before, the source waited 60 seconds and showed Connection failed.
- YouTube API reads the video details when the broadcast list has no chat field. Before, it stopped and reported that the stream was not live.
- The local connection log shows sign-in, the saved mode, source startup, the first chat payload and stream metadata availability. YouTube reports separate API and Website steps. These records exclude account details, message text, URLs and credentials.
- Cards use the exact overlay padding again. Before, a message shadow raised it to at least 8 px, or 14 px with Glow.
- The overlay keeps the messages queued during a settings change when another change follows at once. Before, it dropped them.

## 0.3.0-rc2 - 2026-12-23

- Fixed overlapping chat rows in Stream. Messages start at the top and scroll in arrival order.
- Added a fallback for YouTube Website channel discovery, a second chat list selector and separate log entries for page startup failures and timeouts.

See the [RC2 release notes](docs/releases/0.3.0-rc2.md) for installation and live testing.

## 0.2.6 - 2026-11-29

First public release.

- Chat overlay inspector tabs: Presets, Messages, Chat panel and Advanced. Each setting is in one place: Maximum messages was in two tabs and is now only in Chat panel. The inspector is never narrower than its tab row, so the tabs stay on one line.
- 9-slice panel images. The 9-slice fit trims the transparent margins of the panel image, then draws it with per-side cuts and a scale. The corners keep their shape, and the text sits in the center part. A dialog-box portrait sits in the left part when that part is wide enough.
- Frame images take per-side cuts and a Stretch or Repeat edge, so a strip can be the top or the bottom edge only.
- Hint buttons explain which images fit the message background and the border.
- Inspector spacing uses the design-system space steps. Fields in the collapsible sections no longer touch each other.
- No network requests the app does not need. The startup account check asks Twitch or YouTube only when a channel of that platform is added; before, every start loaded the YouTube account page. The Velora icon is local. The upstream guard also blocks VDO.Ninja servers and covers WebSocket URLs.

Known limits: see [release notes](docs/releases/0.2.6.md).

## 0.2.5 - 2026-11-29

First build from this repository, not published. It is the base of the stable stream build: new features are tested one at a time on top of it.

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
