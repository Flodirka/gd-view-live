# Resources Folder Notes

## App-core source

The canonical shared app-core source is the repository root. There is no second checkout and no external upstream copy to maintain.

- Running from source reads the repository root directly.
- Packaged builds place that tree inside the ASAR at `resources/social_stream_fallback/main`.
- `resources/social_stream_fallback/` is a generated artifact and is not the source of truth.
- Do not edit generated copies; make changes in the canonical tree.

Validate the canonical tree with `npm run validate:app-core`.
