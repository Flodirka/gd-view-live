//! Generates the Slint design-token globals, refuses a stale checked-in file,
//! and compiles the window markup.
//!
//! The token source is `design/tokens.json`; the generator is `src/design_tokens.rs`,
//! included here so the build script and the tests share one implementation.

include!("src/design_tokens.rs");

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=design/tokens.json");
    println!("cargo:rerun-if-changed=ui/tokens.slint");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(manifest.join("design/tokens.json"))
        .expect("read design/tokens.json");
    let generated = generate(&source).expect("design/tokens.json does not convert");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    std::fs::write(out_dir.join("tokens.slint"), &generated).expect("write generated tokens");

    let committed_path = manifest.join("ui/tokens.slint");
    let committed = std::fs::read_to_string(&committed_path).unwrap_or_default();
    if std::env::var_os("GDV_UPDATE_TOKENS").is_some() {
        std::fs::write(&committed_path, &generated).expect("write ui/tokens.slint");
        println!("cargo:warning=ui/tokens.slint regenerated from design/tokens.json");
    } else if committed != generated {
        panic!(
            "ui/tokens.slint is out of date with design/tokens.json. \
             Run `GDV_UPDATE_TOKENS=1 cargo build` and commit the result."
        );
    }

    slint_build::compile("ui/app.slint").expect("ui/app.slint compiles");
}
