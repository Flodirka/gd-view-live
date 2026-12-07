'use strict';
// Shared parts of the PreToolUse hooks for Claude Code and Codex.

const { execFileSync } = require('child_process');
const os = require('os');
const path = require('path');

function git(cwd, args) {
  try {
    return execFileSync('git', args, { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  } catch {
    return null;
  }
}

// An absolute, comparable path: Git Bash drive paths (/d/x) become D:/x, ~ is
// the home folder, and on Windows the case is folded.
function normalize(p, cwd) {
  if (process.platform === 'win32') p = p.replace(/^\/([a-zA-Z])(?=\/|$)/, '$1:');
  if (p === '~' || p.startsWith('~/') || p.startsWith('~\\')) p = path.join(os.homedir(), p.slice(1));
  let full = path.resolve(cwd, p).replace(/[\\/]+$/, '');
  if (process.platform === 'win32') full = full.toLowerCase();
  return full;
}

function inside(full, root) {
  return full === root || full.startsWith(root + path.sep);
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

// Calls fn(input) with the parsed hook input; ignores input that is not JSON.
function onInput(fn) {
  let raw = '';
  process.stdin.on('data', (chunk) => { raw += chunk; });
  process.stdin.on('end', () => {
    let input;
    try { input = JSON.parse(raw); } catch { return; }
    fn(input);
  });
}

// The shell command of a Bash, PowerShell or Codex shell call, as one string.
function shellCommand(input) {
  const ti = input.tool_input || {};
  const cmd = ti.command || ti.cmd || '';
  return Array.isArray(cmd) ? cmd.join(' ') : String(cmd);
}

// The shared Rust build cache: `build.target-dir` of the user's Cargo config.
function sharedCargoDir() {
  const home = process.env.CARGO_HOME || path.join(os.homedir(), '.cargo');
  let text;
  try { text = require('fs').readFileSync(path.join(home, 'config.toml'), 'utf8'); } catch { return null; }
  const m = text.match(/^\s*target-dir\s*=\s*["']([^"']+)["']/m);
  return m ? m[1] : null;
}

module.exports = { git, normalize, inside, deny, onInput, shellCommand, sharedCargoDir };
