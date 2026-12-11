# Boundary contract assets

`schema/` holds the JSON Schemas (draft 2020-12) from T145 and the `CoreHandle` catalog from T161 (`core-handle.schema.json`). `fixtures/` holds the
synthetic fixtures from T146. The runner lives in `rust/crates/fixtures` and builds
as `gdv-fixtures`.

Build from the repository root:

```sh
cd rust
cargo build --workspace
cd ..
```

The commands below use Cargo's default build folders (`rust/target`,
`rust/crates/fixture-host/target`). If `build.target-dir` is set in your Cargo
config, the executables are in that folder instead.

Validate all schemas and their root `examples` entries:

```sh
./rust/target/debug/gdv-fixtures.exe validate
```

Run every fixture against the current Electron engine:

```sh
./rust/target/debug/gdv-fixtures.exe run \
  --target electron \
  --app ./desktop \
  --cdp-port 23501 \
  --relay-port 23601
```

`--app` is the Electron project directory with `package.json`. The runner launches
`node_modules/electron/dist/electron.exe` with a temporary profile, enables
`--remote-debugging-port`, and reaches the hub through the page's `background.html`
context. `--electron <exe>` overrides the executable path. `--cdp-port` and
`--relay-port` must be free on 127.0.0.1; the runner refuses to start if either is
occupied.

Record frames into `expect` fields of one or more fixtures:

```sh
./rust/target/debug/gdv-fixtures.exe record --target electron --app ./desktop \
  --cdp-port 23501 --relay-port 23601 --filter twitch-chat-plain
```

After recording, review each fixture by hand. Replace volatile values such as
`id`, `timestamp` and the room id (`$room`) and put volatile paths in `ignore`.
Do not commit real channel names, user names, ids or tokens.

Record mode fills only `expect`, `expect_next`, `expect_response` and `expect_send` steps that
have no `frame`, and writes a fixture back only when it passes.

Every fixture passes alone (`--filter <name>`) and in any order. The hub sends
broadcasts of its own (for example `monetization_update`) to every listener in
the room. `expect` searches for a matching subset and can pass over those
broadcasts. `expect_none` with a `frame` fails only on a frame that matches
that subset; `expect_none` without a `frame` fails on any frame that no earlier
step consumed, including unrelated hub broadcasts. `expect_next` checks the
oldest unconsumed frame and fails if it differs from the expected subset.

A fixture with `"target": "electron"` or `"target": "rust"` runs only on that
target. The three legacy viewer fixtures run on Electron. The Rust stream
fixtures use `relay-stream.schema.json` and the test adapter's stream reports.

## Rust-only fixtures

`fixtures-rust/` holds fixtures for rules that the Electron harness cannot show,
because it has no chat page behind a source. They use the same format and run
against the Rust core only:

```sh
./rust/target/debug/gdv-fixtures.exe run --target rust --app app \
  --core rust/target/debug/gdv-core.exe --fixtures contract/fixtures-rust
```

## Twitch fixtures

`fixtures-twitch/` feeds raw IRC and EventSub frames to a local Twitch stand-in
and expects what 0.2.7 publishes for them, through the real adapter and hub.
`rust/crates/adapter-twitch/parity/fixtures.mjs` generates them from the parity
cases and the 0.2.7 code; regenerate them when a case changes. A `platform`
step (`{"platform": {"method", "params"}}`) calls the host's stand-in, and its
answer is the response that `expect_response` checks. They run against
`gdv-fixture-host`, a test core that links the Twitch and YouTube adapters. It is a
workspace of its own, so its test control never reaches an app build:

```sh
cargo build --manifest-path rust/crates/fixture-host/Cargo.toml
./rust/target/debug/gdv-fixtures.exe run --target rust --app app \
  --core rust/crates/fixture-host/target/debug/gdv-fixture-host.exe \
  --fixtures contract/fixtures-twitch
```

## YouTube fixtures

`fixtures-youtube/` hands Data API chat answers to a local YouTube stand-in and
expects what 0.2.7 publishes for them, in the same way.
`rust/crates/adapter-youtube/parity/fixtures.mjs` generates them from the
parity cases, which `parity/youtube.mjs` records from the 0.2.7 page code. The
same `gdv-fixture-host` runs them; replace `<target>` with Cargo's build
folder:

```sh
<target>/debug/gdv-fixtures.exe run --target rust --app app \
  --core <target>/debug/gdv-fixture-host.exe --fixtures contract/fixtures-youtube
```

## Covers labels

`covers` names the `docs/CONTRACT.md` row a fixture proves:

| Label | Contract row |
|---|---|
| `B1:join-by-frame`, `B1:join-by-path` | B1 Frames, Join |
| `B1:room-isolation`, `B1:routing-1` … `B1:routing-4`, `B1:routing-99`, `B1:no-in-client` | B1 Join and routing; Channels |
| `B1:message` | B1 Frames, Chat and event payloads |
| `B1:relay-reply`, `B1:relay-reply-tid`, `B1:relay-reply-echo` | B1 Frames, Reply |
| `B1:relay-reply-copy` | B1 Frames, Own-reply copy (`fixtures-rust/` only) |
| `B1:relay-bot` | B1 Frames, Bot |
| `B1:featured-message`, `B1:featured-clear` | B1 Frames, Featured message |
| `B1:relay-viewers-update`, `B1:relay-viewers-snapshot` | B1 Frames, legacy Electron viewer counts |
| `B1:stream-snapshot` | B1 Frames, Rust stream subscriptions and snapshots |
| `B1:callback-unknown-fallback` | B1 Frames, Callback result (unknown id) |
| `B2:capture-message`, `B2:capture-html`, `B2:capture-badges`, `B2:capture-textonly`, `B2:capture-donation`, `B2:capture-membership`, `B2:capture-events`, `B2:capture-shorts` | B2 Events, message fields |
| `B2:id-allocation`, `B2:id-preserved` | B2 request dispatch, message branch (`id`) |
| `B2:duplicate-window` | B2 request dispatch, message branch (duplicate check, setting `noduplicates`) |
| `B2:filter-bots`, `B2:filter-blocked-words`, `B2:filter-muted-users` | Settings rows `gdvhidebots`, `gdvblockedwords`, `gdvmutedusers` |
| `B3:<cmd>` | B3 Commands, the row of that `cmd` |
| `B7:send-route`, `B7:send-route-bot` | B7 send route (`sendMessageToTabs`) |

Other flags: `--schema-dir <dir>`, `--fixtures <dir>`, `--filter <name>` and
`--keep-profile`. `--target rust` is a stub until T147: every fixture fails with
`target not implemented`.
