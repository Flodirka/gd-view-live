# Interface languages

The V18 interface (`app.js`) reads every visible string from a locale file in this folder. `i18n.js` loads it and exposes `gdvI18n`; `app.js` calls it as `_t(key, values)`.

## Files

- `en.json`: the source language. Every key that `app.js` uses must exist here.
- `languages.json`: the list of locale files the language picker offers, for example `["en", "ru"]`.
- `<code>.json`: one file per extra language, with the same keys as `en.json`.

Each file starts with `"_meta": {"name": "<language name in that language>", "dir": "ltr"}`. Use `"dir": "rtl"` for right-to-left languages.

## Adding a language

1. Copy `en.json` to `<code>.json`, for example `ru.json`.
2. Set `_meta.name` to the language's own name, for example `"Русский"`.
3. Translate the values. Do not change the keys.
4. Add the code to `languages.json`.
5. Run `cargo test -p gdv-app --test i18n_keys` in `rust/`. It fails on unknown keys and on placeholders or plural branches that differ from English.

A key that is missing from a locale falls back to English, so a partial translation still works.

## Message format

- Placeholders: `Connect {platform}`. Keep every placeholder that the English text has.
- Plurals: `{count, plural, one {# source} other {# sources}}`. Give the branches your language needs (`one`, `few`, `many`, `other`, or exact `=0`). `#` prints the number. `other` is required.
- Some values contain inline markup such as `<strong>` or `<code>`. Keep the tags.

## Ids and display text

Some English texts are also saved values or comparison ids: settings topics, widget types, select options, status labels. They stay English in `app.js` and in saved settings. `ID_KEYS` in `app.js` maps each id to an `id.*` key, and `idLabel(id)` shows the translation. Never compare or match on displayed text.

## Checks

- `cargo test -p gdv-app --test i18n_keys` in `rust/`: every used key exists, every key is used, ICU syntax is valid, other locales match English.
- `npm run test:i18n:e2e`: starts the app with the pseudo-locale and visits every page. Every visible string must be marked; anything unmarked is hard-coded.

The pseudo-locale (`qps`) is generated from English at runtime. The picker offers it only when the app runs from source, or when `localStorage['gdv-i18n-dev']` is `'1'`.

## Not covered

Overlay pages in the repository root keep their own `translations/` files. The engine (`app-core.js`), engine toasts and native menus and dialogs in `main.js` are not localized yet.
