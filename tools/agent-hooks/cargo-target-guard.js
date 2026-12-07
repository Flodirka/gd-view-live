#!/usr/bin/env node
// PreToolUse hook for Claude Code and Codex: keep one Cargo build cache,
// rust/target in the main checkout. Denies shell commands that send Cargo
// output to any other folder. Prints a deny decision as JSON; otherwise silent.
'use strict';

const { execFileSync } = require('child_process');
const os = require('os');
const path = require('path');

const VALUE = String.raw`("[^"]*"|'[^']*'|[^\s;&|)]+)`;
const SETTERS = [
  new RegExp(String.raw`--target-dir(?:=|\s+)` + VALUE, 'g'),
  new RegExp(String.raw`CARGO_TARGET_DIR['"]?\s*[=,]\s*` + VALUE, 'g'),
];
const BUILD = /\bcargo(?:\.exe)?\b[^\n;&|]*?\s(build|b|test|t|run|r|check|c|bench|clippy|doc|d|rustc|fix)(?=\s|$)/;

function git(cwd, args) {
  try {
    return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  } catch {
    return null;
  }
}

function normalize(p, cwd) {
  if (process.platform === 'win32') p = p.replace(/^\/([a-zA-Z])(?=\/|$)/, '$1:');
  if (p === '~' || p.startsWith('~/')) p = path.join(os.homedir(), p.slice(1));
  let full = path.resolve(cwd, p).replace(/[\\/]+$/, '');
  if (process.platform === 'win32') full = full.toLowerCase();
  return full;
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
  const commonDir = git(cwd, ['rev-parse', '--path-format=absolute', '--git-common-dir']);
  if (!commonDir) return;
  const shared = normalize(path.join(path.dirname(commonDir), 'rust', 'target'), cwd);
  const rule = `One Cargo build cache: ${path.join(path.dirname(commonDir), 'rust', 'target')}. `
    + 'A private target dir rebuilds every dependency and costs 7-11 GB each time (AGENTS.md). '
    + 'To build another commit, use a worktree and set CARGO_TARGET_DIR to that path.';

  let sharedSet = false;
  for (const re of SETTERS) {
    for (const m of command.matchAll(re)) {
      const value = m[1].replace(/^["']|["']$/g, '');
      if (/[$%]/.test(value) || normalize(value, cwd) !== shared) {
        deny(`Blocked: Cargo target dir "${value}". ${rule}`);
      }
      sharedSet = true;
    }
  }

  const gitDir = git(cwd, ['rev-parse', '--path-format=absolute', '--git-dir']);
  const inWorktree = gitDir && normalize(gitDir, cwd) !== normalize(commonDir, cwd);
  const envShared = process.env.CARGO_TARGET_DIR && normalize(process.env.CARGO_TARGET_DIR, cwd) === shared;
  if (inWorktree && BUILD.test(command) && !sharedSet && !envShared) {
    deny(`Blocked: a Cargo build in a worktree creates a second build cache. ${rule}`);
  }
});
