# Boundary contract assets

`schema/` holds the JSON Schemas (draft 2020-12) from T145. `fixtures/` holds the
synthetic fixtures from T146. The runner lives in `rust/crates/fixtures` and builds
as `gdv-fixtures`.

Build from the repository root:

```sh
cd rust
cargo build --workspace
cd ..
```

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

Other flags: `--schema-dir <dir>`, `--fixtures <dir>`, `--filter <name>` and
`--keep-profile`. `--target rust` is a stub until T147: every fixture fails with
`target not implemented`.
