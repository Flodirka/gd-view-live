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
    for (name, suffix) in [
        ("GDV_TWITCH_CLIENT_ID", ""),
        ("GDV_GOOGLE_CLIENT_ID", ".apps.googleusercontent.com"),
    ] {
        println!("cargo:rerun-if-env-changed={name}");
        if let Ok(value) = std::env::var(name) {
            let id = value.strip_suffix(suffix).unwrap_or_default();
            assert!(
                !id.is_empty()
                    && id.bytes().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || (!suffix.is_empty() && c == b'-')),
                "Expected a public OAuth client ID in {name}"
            );
        }
    }
    println!("cargo:rerun-if-env-changed=GDV_GOOGLE_TOKEN_SERVICE");
    if let Ok(address) = std::env::var("GDV_GOOGLE_TOKEN_SERVICE") {
        assert!(
            address.starts_with("https://") && address.ends_with("/token"),
            "Expected the https address of the token service in GDV_GOOGLE_TOKEN_SERVICE"
        );
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=design/app-icon/gdv-live.ico");
        winresource::WindowsResource::new()
            .set_icon("design/app-icon/gdv-live.ico")
            .compile()
            .expect("embed the app icon");
    }
    println!("cargo:rerun-if-changed=design/tokens.json");
    println!("cargo:rerun-if-changed=design/icons");
    println!("cargo:rerun-if-changed=ui/tokens.slint");
    println!("cargo:rerun-if-changed=ui/icons.slint");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(manifest.join("design/tokens.json"))
        .expect("read design/tokens.json");
    let generated = generate(&source).expect("design/tokens.json does not convert");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let schema = manifest.join("../../../app/shared/gdv-schema.js");
    println!("cargo:rerun-if-changed={}", schema.display());
    let script = std::fs::read_to_string(schema).expect("read overlay schema");
    let fields = script
        .split_once("var fields = ")
        .and_then(|(_, data)| data.split_once(';'))
        .expect("overlay fields declaration")
        .0;
    let _: serde_json::Value = serde_json::from_str(fields).expect("overlay fields must be JSON");
    std::fs::write(out_dir.join("overlay-fields.json"), fields).expect("write overlay fields");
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

    // One source of presentation data for the native window and the classic browser scripts.
    const CATALOG: &str = "../../../app/shared/platforms.json";
    println!("cargo:rerun-if-changed={CATALOG}");
    let catalog = std::fs::read_to_string(manifest.join(CATALOG)).expect("read platform catalog");
    let catalog = catalog.replace("\r\n", "\n");
    let entries: serde_json::Value = serde_json::from_str(&catalog).expect("platform catalog JSON");
    let entries = entries.as_object().expect("platforms by id");
    let mut native = String::from("match id {\n");
    for (id, row) in entries {
        let name = row["name"].as_str().expect("platform name");
        let path = row["path"].as_str().unwrap_or_default();
        let dark = row["color"].as_str().expect("platform color");
        let light = row["light"].as_str().unwrap_or(dark);
        let rgb = |value: &str| {
            assert!(value.len() == 7 && value.starts_with('#'));
            u32::from_str_radix(&value[1..], 16).expect("platform RGB")
        };
        native.push_str(&format!(
            "{id:?} => ({name:?}, {path:?}, {}, {}),\n",
            rgb(dark),
            rgb(light)
        ));
    }
    native.push_str("_ => (id, \"\", 0, 0),\n}");
    std::fs::write(out_dir.join("platforms.rs"), native).expect("write native platform data");
    let mut picker: Vec<_> = entries.iter().collect();
    picker.sort_by_key(|(_, row)| row["pickerOrder"].as_u64().unwrap_or(u64::MAX));
    let mut native_picker = String::from("&[\n");
    for (id, row) in picker {
        let category = row["category"].as_str().unwrap_or_default();
        native_picker.push_str(&format!("({id:?}, {category:?}),\n"));
    }
    native_picker.push(']');
    std::fs::write(out_dir.join("platform-picker.rs"), native_picker)
        .expect("write native platform picker data");
    let script = format!(
        "// Generated from platforms.json.\nwindow.GDVPlatformCatalog = {};\n",
        catalog.trim()
    );
    keep_current(
        &manifest,
        "../../../app/shared/platforms.generated.js",
        CATALOG,
        &script,
    );

    // Headless UI tests use Slint's element tree, which requires debug metadata.
    let config = slint_build::CompilerConfiguration::new().with_debug_info(cfg!(debug_assertions));
    slint_build::compile_with_config("ui/app.slint", config).expect("ui/app.slint compiles");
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
    } else if std::fs::read_to_string(&path)
        .unwrap_or_default()
        .replace("\r\n", "\n")
        != generated
    {
        panic!(
            "{file} is out of date with {source}. \
             Run `GDV_UPDATE_TOKENS=1 cargo build` and commit the result."
        );
    }
}
