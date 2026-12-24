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
.\tools\package\build-installer.ps1 @package -Variant Public
```

Set `-Makensis` to the compiler path when it is outside `PATH`. The script checks the bootstrapper signature, builds `gdv-live` from the selected checkout, and writes the installer and its SHA-256 manifest. The test build enables diagnostics and the other-channel test feature in both adapters. The public build verifies that all three features are absent. The public build also stops unless `GDV_TWITCH_CLIENT_ID`, `GDV_GOOGLE_CLIENT_ID` and `GDV_GOOGLE_TOKEN_SERVICE` are set; the manifest records that they are set, never their values. Each build replaces the Cargo, build and repository folders with neutral names in the executable, and stops if a packaged file still contains the user folder, the repository path or the build folder. The last one is the `/token` address of the Google sign-in service (`services/google-auth/README.md`).

Use `-CheckOnly -AppExecutable <path>` to verify the payload and build definition with a previous x64 build. With the signed bootstrapper, this compiles a temporary installer and leaves only a dry-run manifest. Without it, NSIS preprocesses the definition. This mode does not attest to the prebuilt executable's version or features.

## Payload and setup

`overlay-files.txt` lists the local dependencies of the chat overlay and preview. Verify changes against both HTML entries and the font URLs from `app/shared/gdv-schema.js`. The two Website capture scripts are compiled into the application from the Twitch and YouTube adapter crates. Their source hashes are in the manifest. The manifest also records each payload file and the installer-only bootstrapper.

Setup writes to `%LOCALAPPDATA%\Programs\GD View Live Rust`. The Rust app owns its profile under `%APPDATA%\GD View Live`. Setup and uninstall make no changes to that profile. Setup runs the WebView2 bootstrapper only if the runtime is missing. Uninstall removes the program files listed at build time and the Rust Start menu shortcut. If a later revision removes payload files, include their names in the installer upgrade path before releasing that revision.

Measure the exact installed candidate and complete the clean install, upgrade, coexistence, and uninstall checks in T166. Use the same candidate for the T12 shipped-file gate and the T167 installed test.
