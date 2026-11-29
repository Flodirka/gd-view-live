# Upstream attribution — desktop layer

The `desktop/` folder is a vendored copy of `steveseguin/ssn_app` at commit `c45da6f` (`main`), licensed GPLv3. Source: https://github.com/steveseguin/ssn_app

It is included so this single repository can carry the Electron-specific know-how: window management, IPC preload, source isolation, OBS-facing docks and overlays, packaging with electron-builder, local MCP/HTTP control, and settings persistence.

Two upstream items are intentionally not copied:

- `Kokoro-82M-ONNX/onnx/model_quantized.onnx` (~88 MiB) is a downloaded model artifact; `download-model.js` can fetch it if needed.
- `tiktok-signing` is a submodule gitlink pointing to `steveseguin/ssn-tiktok-signer` and is not available here.

The `AGENTS.md` and `CLAUDE.md` files inside `desktop/` are upstream notes. They describe the original project's workflow and do not override this repository's root `AGENTS.md`.

Related upstream: https://github.com/steveseguin/social_stream — shared capture code, browser extension, lite web, and overlays.
