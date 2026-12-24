<p align="center">
  <img src="assets/readme/hero.svg" alt="GD View Live. Run your stream in one place. Twitch and YouTube chat, OBS chat overlay." width="1200">
</p>

<p align="center">
  <strong>One window for your stream chat and its OBS overlay.</strong><br>
  Read Twitch and YouTube chat in one list, reply to both, and send a styled chat overlay to OBS.
</p>

<p align="center">
  <a href="https://github.com/Flodirka/gd-view-live/releases"><img src="assets/readme/download.svg" alt="Download GD View Live for Windows" height="36"></a>
  <a href="#get-started"><img src="assets/readme/documentation.svg" alt="Documentation" height="36"></a>
  <a href="#support-the-project"><img src="assets/readme/support.svg" alt="Support the project" height="36"></a>
</p>

<p align="center">
  <a href="#what-it-does">Features</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#data-and-limits">Data and limits</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-x64-23074B?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Rust-native-23074B?style=flat-square" alt="Native Rust app">
  <a href="https://github.com/Flodirka/gd-view-live/releases"><img src="https://img.shields.io/badge/Release-0.3.0%20RC-EE9A3A?style=flat-square" alt="Release 0.3.0 RC"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-EE9A3A?style=flat-square" alt="GPL-3.0 license"></a>
</p>

GD View Live 0.3.0 is a native Windows app written in Rust. It replaces the Electron app of versions 0.2.x. It is a release candidate in live testing and has not reached 1.0.

## What it does

- Read Twitch and YouTube chat in one list on the **Stream** screen.
- Write once to every connected chat that can send, or to one chat. A reply to a message goes to the chat of that message.
- Connect each channel in Website mode or in API mode. Website mode signs in through Microsoft Edge and needs no developer app. API mode uses the official platform API.
- Show the stream title, category and viewer count of each channel, and edit them where the platform allows it.
- Send the chat overlay to OBS as a browser source. Choose Cards or Log, set the look per platform and filter the messages the overlay shows.
- Connect to OBS and start the session together with your OBS stream.
- Use the interface in English or Russian, in a light or dark theme.

## Get started

1. Download the newest `GDViewLive-setup-0.3.0-…-x64.exe` from the [releases page](https://github.com/Flodirka/gd-view-live/releases) and run it. The installer installs the app for the current Windows user. It installs Microsoft WebView2 only when Windows does not have it.
2. Open **Setup** and click **Add platform**. Choose Twitch or YouTube and the mode. Website mode is recommended. Sign-in opens in your browser, never inside the app.
3. Click **Start session**. Chat appears in **Stream**.
4. Open **Overlays**, set up the chat overlay and copy its browser-source URL into OBS.
5. Optional: connect OBS in **Settings** to start the session with your OBS stream.

The app runs on Windows 10 and 11 x64.

## Data and limits

Settings, logs and platform sign-ins stay on your computer, in `%APPDATA%\GD View Live`. Tokens and website sessions are encrypted with Windows DPAPI for your Windows user. Uninstall keeps this folder. The app sends account data only to the platform it belongs to. The one exception is YouTube API sign-in, described below.

Twitch API and YouTube API use the GD View Live apps by default, so no setup is needed. For YouTube, Google requires a client secret to issue access. A small [GD View Live service](https://github.com/Flodirka/gd-view-live/blob/develop/services/google-auth/README.md) adds it to the sign-in and renewal requests and stores nothing. Google has not verified the app's permissions yet: the sign-in page shows a warning, where you choose Advanced and continue, and up to 100 people can sign in. To sign in to Google directly, enter your own Google desktop client ID and client secret in **Settings > Platform apps**. Website mode uses a separate sign-in.

Not in 0.3.0: Automation, overlay widgets other than the chat overlay, and platforms other than Twitch and YouTube.

## Build from source

Until the final 0.3.0 release, its source is in the [`develop`](https://github.com/Flodirka/gd-view-live/tree/develop) branch. Install the Rust toolchain and Git. In PowerShell, run:

```powershell
git clone -b develop https://github.com/Flodirka/gd-view-live.git
cd gd-view-live\rust
cargo build --release -p gdv-app
cargo test --workspace
```

The build produces `gdv-live.exe`. The installer script is `tools/package/build-installer.ps1`.

### Repository layout (`develop`)

| Folder | Contents |
|---|---|
| `rust/` | The app: core, platform adapters, window and tests |
| `app/` | Overlay pages for OBS and the chat capture scripts of Website mode |
| `desktop/locales/` | Interface strings in English and Russian |
| `tools/package/` | Installer script |
| `assets/` | README and brand images |
| `docs/` | Product, design and release documents |

## Attribution and license

GD View Live is a fork of [Social Stream Ninja](https://github.com/steveseguin/social_stream) and [Social Stream Ninja Desktop](https://github.com/steveseguin/ssn_app) by Steve Seguin. Upstream code stays under GPL-3.0 with its notices. See [third-party notices](THIRD_PARTY_NOTICES.md) and [desktop/UPSTREAM.md](desktop/UPSTREAM.md).

## Support the project

If GD View Live helps your streams, you can support the time spent building and maintaining it.

<p align="center">
  <a href="https://boosty.to/gdview_gdbrain/donate"><img src="assets/readme/boosty.svg" alt="Support on Boosty" height="36"></a>
  <a href="https://dalink.to/flodirka"><img src="assets/readme/donation-alerts.svg" alt="Support on DonationAlerts" height="36"></a>
  <a href="https://www.patreon.com/15806620/join"><img src="assets/readme/patreon.svg" alt="Support on Patreon" height="36"></a>
</p>

Support is voluntary. Choose the external service that works for you.

[More projects by GD View](https://github.com/Flodirka) · [README asset notices](assets/readme/NOTICES.md)
