#!/usr/bin/env node
// PreToolUse hook for Claude Code and Codex: every Cargo build on this PC uses
// one build cache, the `build.target-dir` of the user's ~/.cargo/config.toml, and
// that cache stays under a size cap. Denies shell commands that send Cargo output
// to another folder; empties the cache before a build when it is over the cap
// and no other build is running.
// Prints a deny decision as JSON; otherwise silent.
'use strict';

const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const CAP_BYTES = 5 * 1024 ** 3;

const VALUE = String.raw`("[^"]*"|'[^']*'|[^\s;&|)]+)`;
const SETTERS = [
  new RegExp(String.raw`--target-dir(?:=|\s+)` + VALUE, 'g'),
  new RegExp(String.raw`CARGO_TARGET_DIR['"]?\s*[=,]\s*` + VALUE, 'g'),
];
const BUILD = /\bcargo(?:\.exe)?\b[^\n;&|]*?\s(build|b|test|t|run|r|check|c|bench|clippy|doc|d|rustc|fix)(?=\s|$)/;

function normalize(p, cwd) {
  if (process.platform === 'win32') p = p.replace(/^\/([a-zA-Z])(?=\/|$)/, '$1:');
  if (p === '~' || p.startsWith('~/')) p = path.join(os.homedir(), p.slice(1));
  let full = path.resolve(cwd, p).replace(/[\\/]+$/, '');
  if (process.platform === 'win32') full = full.toLowerCase();
  return full;
}

function sharedDir() {
  const home = process.env.CARGO_HOME || path.join(os.homedir(), '.cargo');
  let text;
  try { text = fs.readFileSync(path.join(home, 'config.toml'), 'utf8'); } catch { return null; }
  const m = text.match(/^\s*target-dir\s*=\s*["']([^"']+)["']/m);
  return m ? m[1] : null;
}

function sizeOf(dir) {
  let total = 0;
  const stack = [dir];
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

function deny(reason) {
  process.stdout.write(JSON.stringify({
    hookSpecificOutput: {
      hookEventName: 'PreToolUse',
      permissionDecision: 'deny',
      permissionDecisionReason: reason,
    },
  }));
  process.exit(0);
}

let raw = '';
process.stdin.on('data', (chunk) => { raw += chunk; });
process.stdin.on('end', () => {
  let input;
  try { input = JSON.parse(raw); } catch { return; }
  const ti = input.tool_input || {};
  const cmd = ti.command || ti.cmd || '';
  const command = Array.isArray(cmd) ? cmd.join(' ') : String(cmd);
  if (!BUILD.test(command)) return;

  const cwd = input.cwd || process.cwd();
  const dir = sharedDir();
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

  if (sizeOf(shared) > CAP_BYTES && !buildRunning()) {
    fs.rmSync(shared, { recursive: true, force: true });
  }
});
