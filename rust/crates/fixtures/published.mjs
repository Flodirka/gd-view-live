// What the 0.2.7 hub publishes for one page message, for the fixture
// generators of the platform adapters: the relay sanitizer of the 0.2.7 hub
// (app/libs/objects.js; app/background.js 8418-8445, 8578), loaded from the
// shipped file. Run the generators from the repository root.

import fs from 'node:fs';

const sanitizer = new Function(
  fs.readFileSync('app/libs/objects.js', 'utf8') + '\nreturn { filterXSS, sanitizeRelayPayloadFields };',
)();

export function published(message) {
  const out = { ...message };
  if (out.chatname) out.chatname = sanitizer.filterXSS(out.chatname);
  if (out.chatmessage && !out.textonly) out.chatmessage = sanitizer.filterXSS(out.chatmessage);
  return sanitizer.sanitizeRelayPayloadFields(out);
}

// The window listener every platform fixture reads.
export const listeners = [{ id: 'window', in: 4, join: '$room', out: 3 }];
// The hub sets these on every message: the dock channel and the source id.
export const ignore = ['$.out', '$.tid'];

// The `.out.jsonl` rows of a parity case as the window listener receives them.
export function expectSteps(rows) {
  return rows.map((row) => ({
    expect_next: { listener: 'window', frame: row.message ? published(row.message) : { delete: row.delete } },
  }));
}
