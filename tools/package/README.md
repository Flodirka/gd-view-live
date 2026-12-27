# Windows package

The Windows x64 package uses NSIS 3 with solid LZMA compression and a per-user install. It follows the unsigned Windows packaging used in 0.2.x. The program and its uninstall entry use a fixed Rust-specific identity so an Electron installation can stay in place.

## Build

Use the x64 MSVC Rust toolchain, PowerShell and NSIS 3. Apply the repository's shared Cargo cache procedure before building from a different checkout. Download the Evergreen Bootstrapper from [Microsoft Edge WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) and keep it outside the checkout.

```powershell
$package = @{
    Version = '0.3.0'
    Bootstrapper = '<path to MicrosoftEdgeWebview2Setup.exe>'
    OutputDirectory = '<artifact directory outside the checkout>'
}
.\tools\package\build-installer.ps1 @package -Variant Test
.\tools\package\build-installer.ps1 @package -Variant Diagnostic
.\tools\package\build-installer.ps1 @package -Variant Public
```

Set `-Makensis` to the compiler path when it is outside `PATH`. The script checks the bootstrapper signature, builds `gdv-live` from the selected checkout, and writes the installer and its SHA-256 manifest. The test build enables diagnostics and the other-channel test feature in both adapters. The public build verifies that all three features are absent. The public build also stops unless `GDV_TWITCH_CLIENT_ID`, `GDV_GOOGLE_CLIENT_ID` and `GDV_GOOGLE_TOKEN_SERVICE` are set; the manifest records that they are set, never their values. Each build replaces the Cargo, build and repository folders with neutral names in the executable, and stops if a packaged file still contains the user folder, the repository path or the build folder. The last one is the `/token` address of the Google sign-in service (`services/google-auth/README.md`).

Use `-CheckOnly -AppExecutable <path>` to verify the payload and build definition with a previous x64 build. With the signed bootstrapper, this compiles a temporary installer and leaves only a dry-run manifest. Without it, NSIS preprocesses the definition. This mode does not attest to the prebuilt executable's version or features.

Pass the candidate suffix in `-Version`, for example `-Version 0.3.0-rc4 -Variant Diagnostic`. The installer, manifest, startup log and diagnostic samples then use `0.3.0-rc4-diagnostic`. Windows keeps the numeric file version `0.3.0.0`.

Match the manifest's `build_id` to `build` on the `app_start` log line and `build_id` in the diagnostic samples. It includes a UTC timestamp and, when available, the Git revision with a modified-tree marker. The report shows this identifier next to the version and falls back to the revision for older recordings. Check-only manifests have no build identifier.

## Local stream diagnostics

Run `./tools/package/test-exit.ps1` on an interactive Windows desktop with the Diagnostic executable in `build/`. To test the installed copy, pass `-App` and its executable path. The check uses a temporary profile and automatic ports. It posts a close request to each possible target while minimized, then checks autostart and normal launch. Each run must exit successfully, release both listeners and end its own recording with exactly one final sample.

Use `-Variant Diagnostic` for a live test with the official clients. It has the same sign-in and channel selection as Public and requires the same build settings. Packaging checks that `gdv-core/live-diagnostics` enables the recorder and both other-channel features stay off. Test still requires `GDV_DIAGNOSTICS=1` for recording.

Start the diagnostic application normally. Start a session before the broadcast, leave the session running and send a new chat message after connection. Stop the session and close the app normally to flush the final sample. Keep the matching `gdv-core.log` and newest `diagnostics/run-*.jsonl` in the GD View Live profile. Recording stays on this PC. The recorder keeps up to 16 runs. It limits regular samples to 4 MiB per run and adds a final summary.

## Payload and setup

`overlay-files.txt` lists the local dependencies of the chat overlay and preview. Verify changes against both HTML entries and the font URLs from `app/shared/gdv-schema.js`. The two Website capture scripts are compiled into the application from the Twitch and YouTube adapter crates. Their source hashes are in the manifest. The manifest also records each payload file and the installer-only bootstrapper.

Setup writes to `%LOCALAPPDATA%\Programs\GD View Live Rust`. The Rust app owns its profile under `%APPDATA%\GD View Live`. Setup and uninstall make no changes to that profile. Setup runs the WebView2 bootstrapper only if the runtime is missing. Uninstall removes the program files listed at build time and the Rust Start menu shortcut. If a later revision removes payload files, include their names in the installer upgrade path before releasing that revision.

A profile that used ports 3000, 3001 or 3003 now uses the GD View Live defaults, 17831 for overlays and 17833 for chat. The saved files remain intact. Replace OBS links that used the reserved ports.

Measure the exact installed candidate and complete the clean install, upgrade, coexistence, and uninstall checks in T166. Use the same candidate for the T12 shipped-file gate and the T167 installed test.
