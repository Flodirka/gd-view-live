#!/usr/bin/env node
// PreToolUse hook for Claude Code and Codex: every Cargo build on this PC uses
// one build cache, the `build.target-dir` of the user's ~/.cargo/config.toml, and
// that cache stays under a size cap. Denies shell commands that send Cargo output
// to another folder; empties the cache before a build when it is over the cap
// and no other build is running.
// Cleans the repository's own crates when the build comes from another checkout
// than the last one (see checkoutSwitch).
// Prints a deny decision as JSON; otherwise silent.
'use strict';

const { execFileSync } = require('child_process');
const fs = require('fs');
const path = require('path');
const { git, normalize, deny, onInput, shellCommand, sharedCargoDir } = require('./common');

const CAP_BYTES = 5 * 1024 ** 3;

const VALUE = String.raw`("[^"]*"|'[^']*'|[^\s;&|)]+)`;
const SETTERS = [
  new RegExp(String.raw`--target-dir(?:=|\s+)` + VALUE, 'g'),
  new RegExp(String.raw`CARGO_TARGET_DIR['"]?\s*[=,]\s*` + VALUE, 'g'),
];
const BUILD = /\bcargo(?:\.exe)?\b[^\n;&|]*?\s(build|b|test|t|run|r|check|c|bench|clippy|doc|d|rustc|fix)(?=\s|$)/;

// Other projects can have unrelated folders here. Never follow a junction
// or treat a directory without Cargo's profile lock as build output.
function cargoProfiles(shared) {
  return ['debug', 'release'].map(name => path.join(shared, name)).filter(dir =>
    fs.lstatSync(dir, { throwIfNoEntry: false })?.isDirectory()
    && fs.lstatSync(path.join(dir, '.cargo-lock'), { throwIfNoEntry: false })?.isFile()
  );
}

function sizeOf(profiles) {
  let total = 0;
  const stack = [...profiles];
  while (stack.length) {
    let entries;
    try { entries = fs.readdirSync(stack.pop(), { withFileTypes: true }); } catch { continue; }
    for (const e of entries) {
      const full = path.join(e.parentPath || e.path, e.name);
      if (e.isDirectory()) stack.push(full);
      else if (e.isFile()) { try { total += fs.statSync(full).size; } catch { /* gone */ } }
      if (total > CAP_BYTES) return total;
    }
  }
  return total;
}

// Another task's build may hold files in the cache; deleting it then leaves a
// half-deleted cache and breaks that build.
function buildRunning() {
  try {
    if (process.platform === 'win32') {
      const out = execFileSync('tasklist', ['/FO', 'CSV', '/NH'], { encoding: 'utf8' });
      return /^"(cargo|rustc)\.exe"/im.test(out);
    }
    execFileSync('pgrep', ['-x', 'cargo|rustc'], { stdio: 'ignore' });
    return true;
  } catch {
    return false;
  }
}

// The folder the Cargo command runs in: its --manifest-path, else the last cd
// before it, else the hook's cwd.
function commandDir(command, cwd) {
  const at = command.search(BUILD);
  const manifests = [...command.matchAll(new RegExp(String.raw`--manifest-path(?:=|\s+)` + VALUE, 'g'))];
  if (manifests.length) return path.dirname(normalize(manifests.pop()[1].replace(/^["']|["']$/g, ''), cwd));
  const cds = [...command.slice(0, at).matchAll(new RegExp(String.raw`(?:^|[\s;&|(])(?:cd|pushd|Set-Location|sl)\s+(?:-Path\s+)?` + VALUE, 'gi'))];
  return cds.length ? normalize(cds.pop()[1].replace(/^["']|["']$/g, ''), cwd) : cwd;
}

// Cargo names a workspace crate's artifacts by its path inside the workspace, not
// by the checkout, and trusts them while the sources are older. A build in one
// checkout then reuses the crates another checkout built: their code and their
// env!("CARGO_MANIFEST_DIR"). So when the checkout changes, clean the crates of
// every workspace in it; dependencies stay shared.
function checkoutSwitch(dir, shared) {
  const repo = (d) => git(d, ['rev-parse', '--path-format=absolute', '--git-common-dir']);
  const top = git(dir, ['rev-parse', '--show-toplevel']);
  // Only checkouts of this repository: the main one and its worktrees.
  if (!top || repo(dir) !== repo(__dirname)) return;
  const checkout = normalize(top, dir);
  const marker = path.join(shared, '.gd-view-live-checkout');
  let last = null;
  try { last = fs.readFileSync(marker, 'utf8').trim(); } catch { /* first build, or the cache was emptied */ }
  if (last === checkout) return;
  if (buildRunning()) {
    deny(`Blocked: the shared Rust build cache last built ${last || 'another checkout'}, and a Cargo build is running. `
      + 'Wait until it ends, then retry: the hook then cleans this checkout\'s crates (AGENTS.md).');
  }
  const manifests = (git(top, ['ls-files', '*Cargo.toml']) || '').split('\n').filter(Boolean);
  const cleaned = new Set();
  try {
    for (const rel of manifests) {
      const manifest = path.join(top, rel);
      const meta = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest],
        { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }));
      if (cleaned.has(meta.workspace_root)) continue;
      cleaned.add(meta.workspace_root);
      const args = meta.packages.flatMap((p) => ['-p', p.name]);
      execFileSync('cargo', ['clean', '--manifest-path', manifest, ...args], { stdio: 'ignore' });
    }
  } catch (e) {
    deny(`Blocked: could not clean this checkout's crates in the shared Rust build cache (${e.message.split('\n')[0]}). `
      + `Run cargo clean -p for each workspace crate, then retry (AGENTS.md).`);
  }
  fs.mkdirSync(shared, { recursive: true });
  fs.writeFileSync(marker, checkout + '\n');
}

onInput((input) => {
  const command = shellCommand(input);
  if (!BUILD.test(command)) return;

  const cwd = input.cwd || process.cwd();
  const dir = sharedCargoDir();
  if (!dir) {
    deny('Blocked: no shared Rust build cache. Set [build] target-dir in ~/.cargo/config.toml (AGENTS.md).');
  }
  const shared = normalize(dir, cwd);
  const rule = `One Rust build cache for the PC: ${dir} (~/.cargo/config.toml), at most 5 GB (AGENTS.md). `
    + 'Do not set --target-dir or CARGO_TARGET_DIR to another folder.';

  for (const re of SETTERS) {
    for (const m of command.matchAll(re)) {
      const value = m[1].replace(/^["']|["']$/g, '');
      if (/[$%]/.test(value) || normalize(value, cwd) !== shared) {
        deny(`Blocked: Cargo target dir "${value}". ${rule}`);
      }
    }
  }
  if (process.env.CARGO_TARGET_DIR && normalize(process.env.CARGO_TARGET_DIR, cwd) !== shared) {
    deny(`Blocked: CARGO_TARGET_DIR is "${process.env.CARGO_TARGET_DIR}". ${rule}`);
  }

  const profiles = cargoProfiles(shared);
  if (sizeOf(profiles) > CAP_BYTES && !buildRunning()) {
    for (const dir of profiles) fs.rmSync(dir, { recursive: true, force: true });
  }

  checkoutSwitch(commandDir(command, cwd), shared);
});
