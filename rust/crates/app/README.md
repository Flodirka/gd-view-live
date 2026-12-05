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
| `src/shell.rs` | Places, the `Screen` trait and `ScreenContext`; `TestScreen` fills a place until its screen is ported |
| `src/locale.rs` | `desktop/locales/*.json`, flat keys, English fallback |
| `src/theme.rs` | The theme choice: a saved `app_theme`, else the Windows app theme |
| `src/main.rs` | Core start, window state (`app_window`), theme, language (`app_language`, default English) |

## Screen contract

- A screen is a type that implements `Screen`. `main.rs` registers it into one place with
  `Shell::register(place, screen)`. A second screen for a taken place is refused with
  `ShellError::PlaceTaken`.
- At registration the shell calls `Screen::attach` once with a `ScreenContext`:
  - `core`: the `CoreHandle`. A screen reads and calls the core only through it: commands
    for data and actions, `core.subscribe()` for events (`message`, `source_state`,
    `sources_changed` and the rest of `contract/schema/core-handle.schema.json`).
  - `locale`: the interface language. Every text a screen shows comes from
    `desktop/locales`.
  - `publish(view)`: the one path to show something in the screen's place. Any thread may
    call it. The shell keeps the last view of each place and passes it to the window on
    its event loop; the window shows it when the place is the current one.
- `attach` publishes the first view before it returns. A screen that waits for events
  subscribes before that first view, so no event falls between them.
- The shell holds no screen logic: it stores views and switches places.
- `TestScreen` shows its empty state, then the count of `message` events and the text of
  the last one.

Run from `rust/`: `cargo run -p gdv-app`. `GDV_PROFILE_DIR` selects the profile folder.
