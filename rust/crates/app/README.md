# gdv-app

The GD View Live window crate: `gdv-live.exe`, one process that starts the core and opens the main window.

## Design tokens

`design/tokens.json` is the design-system token source named in `docs/DESIGN.md`.
`build.rs` converts it into `ui/tokens.slint` (`Theme`, `Tokens`, `Shadow`), which is the
file screens import.

- After editing `design/tokens.json`: `GDV_UPDATE_TOKENS=1 cargo build`, then commit
  `ui/tokens.slint`.
- A build fails when `ui/tokens.slint` does not match the token source.
- `cargo test` checks the conversion, the checked-in file, and that no other `.slint`
  file under `ui/` (recursively) carries a raw color or a size in any unit.

- Slint takes a dash pattern only as literals, so `DashedOutline` (the `.empty` border) is
  generated into `ui/tokens.slint` from the `dash-length` size token.

## Window shell

| File | Holds |
|---|---|
| `ui/app.slint` | The frameless window: the 0.2.7 dock (tabs, session group, settings button), the caption buttons, the place view |
| `ui/parts.slint` | `Button`, `Tab`, `EmptyState`, `CaptionButton` with the 0.2.7 class values |
| `ui/icons.slint` | The Lucide paths of the 0.2.7 window |
| `src/shell.rs` | Places and the `Screen` trait; a screen registers into one place; `TestScreen` fills a place until its screen is ported |
| `src/locale.rs` | `desktop/locales/*.json`, flat keys, English fallback |
| `src/platform_look.rs` | The platform look table, generated from `app/shared/platform-look.js` |
| `src/main.rs` | Core start, window state (`app_window`), theme (`app_theme`, default dark), language (`app_language`, default English) |

Run from `rust/`: `cargo run -p gdv-app`. `GDV_PROFILE_DIR` selects the profile folder.
