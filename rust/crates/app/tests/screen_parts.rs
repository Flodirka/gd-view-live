//! Screens are built from the shared components only (DESIGN.md Components:
//! "Each component exists once"). A screen file places components and lays
//! them out; drawing (borders, radii, shadows, type styles) and input handling
//! belong to `ui/parts.slint`.

use std::path::Path;

/// Files that hold screens. `parts.slint` holds the components; `tokens.slint`
/// and `icons.slint` are generated.
const SCREENS: [&str; 7] = [
    "app.slint",
    "overlays.slint",
    "settings.slint",
    "stream.slint",
    "sources.slint",
    "ports.slint",
    "preferences.slint",
];

/// What only a component may do, and why.
const COMPONENT_ONLY: [(&str, &str); 8] = [
    ("std-widgets", "stock widget"),
    ("border-radius", "corner radius"),
    ("border-width", "border"),
    ("drop-shadow", "shadow"),
    ("font-size", "type style"),
    ("font-weight", "type style"),
    ("TouchArea", "pointer input"),
    ("FocusScope", "keyboard input"),
];

#[test]
fn screens_use_only_shared_components() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut found = Vec::new();
    for file in SCREENS {
        let text = std::fs::read_to_string(ui.join(file)).unwrap();
        for (number, line) in text.lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            for (word, what) in COMPONENT_ONLY {
                // A style is a property set with `name:`; input is an element.
                let used = if word.contains('-') && word != "std-widgets" {
                    code.match_indices(&format!("{word}:")).any(|(at, _)| {
                        !code[..at].ends_with(|c: char| c.is_alphanumeric() || c == '-' || c == '.')
                    })
                } else {
                    code.contains(word)
                };
                if used {
                    found.push(format!("{file}:{}: {what} ({word})", number + 1));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "{} drawings outside the shared components:\n{}",
        found.len(),
        found.join("\n")
    );
}
