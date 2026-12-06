//! Generates the Slint design-token globals and the icon paths, refuses a stale
//! checked-in file, and compiles the window markup.
//!
//! The token source is `design/tokens.json`; the generator is `src/design_tokens.rs`.
//! The icon source is `design/icons/*.svg`; the generator is `src/icons.rs`. Both are
//! included here so the build script and the tests share one implementation.

include!("src/design_tokens.rs");

mod icons {
    include!("src/icons.rs");
}

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=design/tokens.json");
    println!("cargo:rerun-if-changed=design/icons");
    println!("cargo:rerun-if-changed=ui/tokens.slint");
    println!("cargo:rerun-if-changed=ui/icons.slint");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(manifest.join("design/tokens.json"))
        .expect("read design/tokens.json");
    let generated = generate(&source).expect("design/tokens.json does not convert");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out_dir.join("tokens.slint"), &generated).expect("write generated tokens");

    keep_current(
        &manifest,
        "ui/tokens.slint",
        "design/tokens.json",
        &generated,
    );

    let icons = icons::generate_icons(&read_icons(&manifest.join("design/icons")))
        .expect("design/icons does not convert");
    keep_current(&manifest, "ui/icons.slint", "design/icons", &icons);

    slint_build::compile("ui/app.slint").expect("ui/app.slint compiles");
}

/// The vendored icons as `(name, svg text)`, sorted by name.
fn read_icons(dir: &Path) -> Vec<(String, String)> {
    let mut icons = Vec::new();
    for entry in std::fs::read_dir(dir).expect("read design/icons") {
        let path = entry.expect("read design/icons entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("svg") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("icon file name is UTF-8")
            .to_string();
        let svg = std::fs::read_to_string(&path).expect("read icon file");
        icons.push((name, svg));
    }
    icons.sort();
    icons
}

/// Writes the generated file when `GDV_UPDATE_TOKENS` is set; otherwise refuses a
/// checked-in file that differs from it.
fn keep_current(manifest: &Path, file: &str, source: &str, generated: &str) {
    let path = manifest.join(file);
    if std::env::var_os("GDV_UPDATE_TOKENS").is_some() {
        std::fs::write(&path, generated).unwrap_or_else(|error| panic!("write {file}: {error}"));
        println!("cargo:warning={file} regenerated from {source}");
    } else if std::fs::read_to_string(&path).unwrap_or_default() != generated {
        panic!(
            "{file} is out of date with {source}. \
             Run `GDV_UPDATE_TOKENS=1 cargo build` and commit the result."
        );
    }
}
