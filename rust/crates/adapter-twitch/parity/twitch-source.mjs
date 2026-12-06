// The shipped twitch.js page script, read from app/, and a cutter that takes
// one function out of it by name. Run the harnesses from the repository root.

import fs from 'node:fs';
import path from 'node:path';

export const root = process.cwd();
export const read = (file) => fs.readFileSync(path.join(root, file), 'utf8');
export const twitchSource = read('app/sources/websocket/twitch.js');

export function cut(name) {
  const match = new RegExp(`(?:async\\s+)?function\\s+${name}\\s*\\(`).exec(twitchSource);
  if (!match) throw new Error(`missing ${name}`);
  // The body starts after the parameter list, which may hold `= {}`.
  let depth = 0;
  let body = match.index + match[0].length;
  for (let parens = 1; parens > 0; body++) {
    if (twitchSource[body] === '(') parens++;
    if (twitchSource[body] === ')') parens--;
  }
  for (let i = twitchSource.indexOf('{', body); i < twitchSource.length; i++) {
    if (twitchSource[i] === '{') depth++;
    if (twitchSource[i] === '}' && --depth === 0) return twitchSource.slice(match.index, i + 1);
  }
  throw new Error(`unbalanced ${name}`);
}
