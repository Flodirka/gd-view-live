#!/usr/bin/env node
// PreToolUse hook for Claude Code and Codex: an agent writes only inside the
// folders its task may use (AGENTS.md):
//   - the checkout it works in and the main checkout,
//   - the task worktrees folder `<main checkout>-worktrees`,
//   - the system temp folder (run outputs, the agent's scratch folder),
//   - the agent's project memory folder (~/.claude/projects/<project>/memory),
//   - the shared Rust build cache (`build.target-dir` of ~/.cargo/config.toml).
// File tools (Write, Edit, NotebookEdit, apply_patch) are checked by path. A
// shell command that writes (redirect, copy, move, delete, new folder, ...) is
// denied when it names a path outside those folders or runs outside them.
// Prints a deny decision as JSON; otherwise silent.
'use strict';

const os = require('os');
const path = require('path');
const { git, normalize, inside, deny, onInput, shellCommand, sharedCargoDir } = require('./common');

const FILE_TOOLS = /^(Write|Edit|MultiEdit|NotebookEdit)$/;
const SHELL_TOOLS = /^(Bash|PowerShell|shell|shell_command|exec_command|local_shell)$/;
const NULL_PATHS = /^(\/dev\/null|nul|\$null)$/i;

// Words and operators that make a shell command change files.
const WRITES = new RegExp([
  String.raw`(?<![\d&])>{1,2}(?!&)`,
  String.raw`(?:^|[\s;&|(])(?:tee|cp|mv|rm|rmdir|mkdir|touch|ln|install|rsync|dd|unzip|tar|7z|robocopy|xcopy`
    + String.raw`|New-Item|ni|Set-Content|sc|Add-Content|ac|Out-File|Copy-Item|cpi|copy|Move-Item|mi|move`
    + String.raw`|Remove-Item|ri|del|erase|rd|Rename-Item|ren|Expand-Archive|Compress-Archive|Export-\w+|Start-Transcript)(?=\s)`,
  String.raw`\bgit\s+(?:-C\s+\S+\s+)?(?:worktree\s+add|clone|init)\b`,
  String.raw`-OutFile\b|--output\b|\bWriteAll(?:Text|Bytes|Lines)\b|\bCreateDirectory\b|\.Save\(`,
].join('|'), 'i');

const QUOTED = /"([^"]+)"|'([^']+)'/g;
const PATHS = [
  /(?:^|[\s=(,"'])([A-Za-z]:[\\/][^\s"'`;|&<>()]*)/g,
  /(?:^|[\s=(,"'])(\/[A-Za-z]\/[^\s"'`;|&<>()]*)/g,
  /(?:^|[\s=(,"'])(\/tmp(?:\/[^\s"'`;|&<>()]*)?)/g,
  /(?:^|[\s=(,"'])(~(?:[\\/][^\s"'`;|&<>()]*)?)(?=[\s"'`;|&<>()]|$)/g,
  /(?:^|[\s=(,"'])((?:\.\.[\\/])+[^\s"'`;|&<>()]*|\.\.)(?=[\s"'`;|&<>()]|$)/g,
  /(?:^|[\s=(,"'])((?:\$env:|\$|%)(?:USERPROFILE|HOME|TEMP|TMP|APPDATA|LOCALAPPDATA|ProgramData|SystemRoot|windir)%?(?:[\\/][^\s"'`;|&<>()]*)?)/gi,
];

function expandVars(p) {
  const home = os.homedir();
  const vars = {
    userprofile: home, home, temp: os.tmpdir(), tmp: os.tmpdir(),
    appdata: process.env.APPDATA || path.join(home, 'AppData', 'Roaming'),
    localappdata: process.env.LOCALAPPDATA || path.join(home, 'AppData', 'Local'),
    programdata: process.env.ProgramData || 'C:\\ProgramData',
    systemroot: process.env.SystemRoot || 'C:\\Windows',
    windir: process.env.SystemRoot || 'C:\\Windows',
  };
  return p
    .replace(/^\/tmp(?=\/|$)/, os.tmpdir().replace(/\\/g, '/'))
    .replace(/^(?:\$env:|\$|%)(\w+)%?/i, (m, name) => vars[name.toLowerCase()] || m);
}

function pathsIn(command) {
  const found = [];
  // Unquoting keeps every index, so a match in either text has its place in the command.
  const text = command.replace(QUOTED, (m, a, b) => ` ${a || b} `);
  for (const source of [command, text]) {
    for (const re of PATHS) {
      for (const m of source.matchAll(re)) found.push({ p: m[1], at: m.index + m[0].indexOf(m[1]) });
    }
  }
  return found;
}

const CD = /(?:^|[\s;&|(])(?:cd|chdir|pushd|Set-Location|sl|Push-Location)\s+(?:-(?:Literal)?Path\s+)?("[^"]+"|'[^']+'|[^\s;&|)]+)/gi;

// The folder a relative path at a place in the command is resolved from: the
// session folder, changed by every `cd` that ends before that place.
function folderAt(command, at, cwd) {
  let base = cwd;
  for (const m of command.matchAll(CD)) {
    if (m.index + m[0].length > at) break;
    base = path.resolve(base, expandVars(m[1].replace(/^["']|["']$/g, '').replace(/^\/([a-zA-Z])(?=\/|$)/, '$1:')));
  }
  return base;
}

function allowedRoots(cwd) {
  const roots = [normalize(os.tmpdir(), cwd)];
  const top = git(cwd, ['rev-parse', '--show-toplevel']);
  const common = git(cwd, ['rev-parse', '--path-format=absolute', '--git-common-dir']);
  for (const checkout of [top, common && path.dirname(common)]) {
    if (!checkout) continue;
    roots.push(normalize(checkout, cwd));
    roots.push(normalize(path.join(os.homedir(), '.claude', 'projects',
      checkout.replace(/[:\\/]/g, '-'), 'memory'), cwd));
  }
  if (common) roots.push(normalize(path.dirname(common) + '-worktrees', cwd));
  const cargo = sharedCargoDir();
  if (cargo) roots.push(normalize(cargo, cwd));
  return [...new Set(roots)];
}

function rule(roots) {
  return 'Agents write only inside: ' + roots.join(', ')
    + '. Anything else needs the owner\'s OK (AGENTS.md). Reading other folders is allowed:'
    + ' a command that writes must not name an outside path, so read it in a separate call.';
}

onInput((input) => {
  const tool = input.tool_name || '';
  const cwd = input.cwd || process.cwd();
  const ti = input.tool_input || {};
  const roots = allowedRoots(cwd);
  const outside = (p, from = cwd) => {
    if (NULL_PATHS.test(p)) return false;
    const full = normalize(expandVars(p), from);
    return !roots.some((root) => inside(full, root));
  };

  if (FILE_TOOLS.test(tool)) {
    const p = ti.file_path || ti.notebook_path || ti.path;
    if (p && outside(p)) deny(`Blocked: ${tool} of "${p}". ${rule(roots)}`);
    return;
  }

  const patch = JSON.stringify(ti);
  if (/\*\*\* (?:Add|Update|Delete) File:/.test(patch)) {
    for (const m of patch.matchAll(/\*\*\* (?:Add File|Update File|Delete File|Move to): ([^\\\n"]+)/g)) {
      if (outside(m[1].trim())) deny(`Blocked: patch of "${m[1].trim()}". ${rule(roots)}`);
    }
    return;
  }

  if (!SHELL_TOOLS.test(tool)) return;
  const command = shellCommand(input);
  if (!WRITES.test(command)) return;
  if (outside(cwd)) deny(`Blocked: a command that writes, run in "${cwd}". ${rule(roots)}`);
  for (const { p, at } of pathsIn(command)) {
    if (outside(p, folderAt(command, at, cwd))) deny(`Blocked: a command that writes names "${p}". ${rule(roots)}`);
  }
});
