<p align="center">
  <img src="assets/readme/hero.svg" alt="GD View Live. Run your stream in one place. Multichat, OBS overlays, bots and automation." width="1200">
</p>

<p align="center">
  <strong>One window for chat, overlays and stream automation.</strong><br>
  Read Twitch and YouTube chat in one list, reply to both, and send a styled chat overlay to OBS.
</p>

<p align="center">
  <a href="https://github.com/Flodirka/gd-view-live/releases/tag/v0.2.5"><img src="assets/readme/download.svg" alt="Download GD View Live for Windows" height="36"></a>
  <a href="#get-started"><img src="assets/readme/documentation.svg" alt="Documentation" height="36"></a>
  <a href="#support-the-project"><img src="assets/readme/support.svg" alt="Support the project" height="36"></a>
</p>

<p align="center">
  <a href="#one-chat-for-every-platform">How it works</a> ·
  <a href="#what-it-does">Features</a> ·
  <a href="#chat-overlay">Chat overlay</a> ·
  <a href="#data-and-limits">Data and limits</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="README.ru.md">Русский</a>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-x64-23074B?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/Electron-44-23074B?style=flat-square" alt="Electron 44">
  <a href="https://github.com/Flodirka/gd-view-live/releases/tag/v0.2.5"><img src="https://img.shields.io/badge/Release-0.2.5-EE9A3A?style=flat-square" alt="Release 0.2.5"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-EE9A3A?style=flat-square" alt="GPL-3.0 license"></a>
</p>

## One chat for every platform

Connect your channels in **Setup**, then click **Start session**. **Stream** shows the combined chat. Reply from the composer, feature a message on the overlay, or open the action menu on a message. **Overlays** holds the widgets you add to OBS as browser sources. **Automation** holds bots, commands, counters, quotes and Event Flow.

<p align="center">
  <img src="assets/readme/stream-preview.png" alt="GD View Live Stream section with sample chat messages from several platforms" width="1200">
</p>

_The shipped Windows interface with sample messages. Names and messages are demonstration data._

**0.2.5 is the first release from this repository.** GD View Live is under active development and has not reached 1.0.

## What it does

- Read chat from Twitch and YouTube in one list. Other platforms from the upstream engine are available and less tested.
- Reply once, and the reply goes to every connected chat. A reply or a bot post shows once in the list.
- Send a chat overlay, featured message, event alerts, poll, timer, ticker, giveaway and other widgets to OBS as browser sources.
- Answer chat commands with counters and quotes. Write the bot's messages in its own language or from your own templates.
- Build Event Flow scenarios with triggers and actions, and connect OBS, Stream Deck, MIDI or webhooks.
- Read messages aloud with system voices or local voice models.
- Use the interface in English or Russian.

## Chat overlay

The chat overlay has one renderer. The editor preview and OBS load the same page, so the preview is what your viewers see.

<p align="center">
  <img src="assets/readme/overlay-preview.png" alt="GD View Live chat overlay editor with style settings and a live preview" width="1200">
</p>

- Start from a style preset. Your changes are saved as overrides, and **Reset to preset** clears them.
- Draw each message as a line or a dialog box. Fill the panel with an image, and frame it with a stretched or 9-slice image.
- Show a portrait: the viewer's avatar or an image from your set. Pick images by rule: the same for everyone, random per message, fixed per viewer, or by platform.
- Images are local media. They stay on your computer and the local server sends them to OBS.

## Get started

1. Download `GDViewLive-setup-0.2.5.exe` from the [release page](https://github.com/Flodirka/gd-view-live/releases/tag/v0.2.5) and run it. The portable `GDViewLive-portable.exe` keeps its data in a folder beside the EXE.
2. Open **Setup**, click **Add platform** and add your Twitch or YouTube channel. Sign in on the platform to send messages.
3. Click **Start session**. Chat appears in **Stream**.
4. Open **Overlays**, choose **Chat overlay**, set the style, and copy the browser-source URL into OBS.
5. Optional: click **Connect OBS** in **Setup** to start and stop the session with your OBS stream.

The installer targets Windows 10 and 11 x64. It can add a firewall rule for the local overlay server, and it asks before it does.

## Data and limits

Settings, browser sessions for the platforms, chat history and local media are stored on your computer. The standard settings export contains no passwords or tokens. Cloud AI, translation and voice providers are used only when you configure them.

Tested on a live stream: Twitch and YouTube chat in Website mode, reading and sending. Not yet tested on a live stream: Platform API mode, the other platforms, TikTok, and most upstream overlay pages other than the chat overlay. Some Automation and Settings pages are prototypes and say so on the page. TikTok WebSocket signing is not included, so TikTok uses the website connection.

## Build from source

Install Node.js 20.9 or later and Git. In PowerShell, run:

```powershell
git clone https://github.com/Flodirka/gd-view-live.git
cd gd-view-live\desktop
npm install
npm run start2
```

`npm run start2` runs the app from the source tree. To build the Windows installer and the portable EXE:

```powershell
npx electron-builder --win --publish never
```

The output is in `desktop\dist`. Checks that run without a desktop session:

```powershell
npm run test:i18n
npm run test:local-media
```

### Repository layout

| Folder | Contents |
|---|---|
| `app/` | Runtime pages and engine: the background hub, OBS overlay pages, platform capture scripts in `app/sources/`, shared libraries, sounds and fonts |
| `desktop/` | Electron shell: the window, main process, local server, installer scripts and locales |
| `assets/` | README and brand images |
| `docs/` | Release notes |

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
