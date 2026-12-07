// Design tokens to Slint.
//
// `design/tokens.json` is the design-system token source named in docs/DESIGN.md.
// This file converts it into the `Theme` and `Tokens` globals of `ui/tokens.slint`;
// every other `.slint` file uses those globals instead of raw colors and pixel sizes.
// `build.rs` includes this file and regenerates the globals on every build. The tests
// at the end keep the checked-in file current and catch raw values elsewhere.
//
// Slint has no CSS font stack and no drop-shadow spread, so a family token carries the
// first family of its stack and a shadow token carries its spread as data.

use serde_json::{Map, Value};

const HEADER: &str = "\
// Generated from design/tokens.json by build.rs. Do not edit.
// Regenerate with GDV_UPDATE_TOKENS=1 cargo build.
// Colors are #rrggbbaa, the Slint order; themed colors follow Theme.dark.
// A shadow is its CSS ring plus one drop shadow. `spread` is data because Slint
// drop shadows have no spread.

";

pub fn generate(source: &str) -> Result<String, String> {
    let root: Value =
        serde_json::from_str(source).map_err(|error| format!("design/tokens.json: {error}"))?;

    let mut out = String::new();
    out.push_str(HEADER);
    out.push_str("export struct Shadow {\n");
    out.push_str("    ring-width: length,\n");
    out.push_str("    ring-color: color,\n");
    out.push_str("    offset-y: length,\n");
    out.push_str("    blur: length,\n");
    out.push_str("    spread: length,\n");
    out.push_str("    color: color,\n");
    out.push_str("}\n\n");
    out.push_str("export global Theme {\n");
    out.push_str("    in-out property <bool> dark: true;\n");
    out.push_str("}\n\n");
    out.push_str("export global Tokens {\n");
    out.push_str("    // Color\n");
    out.push_str(&colors(&root)?);
    out.push_str("\n    // Spacing\n");
    out.push_str(&lengths(&root, "/spacing/tokens")?);
    out.push_str("\n    // Radius\n");
    out.push_str(&lengths(&root, "/radius/tokens")?);
    out.push_str("\n    // Size\n");
    out.push_str(&lengths(&root, "/size/tokens")?);
    out.push_str("\n    // Typography\n");
    out.push_str(&typography(&root)?);
    out.push_str("\n    // Motion\n");
    out.push_str(&motion(&root)?);
    out.push_str("\n    // Shadows and glows\n");
    out.push_str(&shadows(&root)?);
    out.push_str("}\n");
    out.push_str(&dashed_path(&root)?);
    Ok(out)
}

// Slint takes a dash pattern only as literals, and turns a length into path
// units only by dividing by a literal. So the dashed outline of `.empty` is
// generated here, with the `dash-length` and `dash-gap` size tokens as its pattern.
fn dashed_path(root: &Value) -> Result<String, String> {
    let size = |name: &str| {
        array_at(root, "/size/tokens")?
            .iter()
            .find(|token| token.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|token| token.get("value"))
            .and_then(Value::as_str)
            .and_then(css_px)
            .ok_or_else(|| format!("design/tokens.json: size token {name} is missing"))
    };
    Ok(DASHED_OUTLINE
        .replace("{dash}", &fmt_px(size("dash-length")?))
        .replace("{gap}", &fmt_px(size("dash-gap")?)))
}

// A rounded rectangle with a dashed line, as a browser draws a dashed CSS border:
// the line takes whole physical pixels, at least one, and lies inside the edge.
// The renderer multiplies the dash pattern by the scale factor, so it is exact at
// 100 % (owner decision 2026-12-07). Slint fits the viewbox into the size minus the
// stroke, shifted by half the stroke, so the path runs along the stroke's center
// line from 0 to the size minus the stroke.
const DASHED_OUTLINE: &str = r#"
export component DashedOutline inherits Path {
    in property <length> radius;
    in property <length> line-width;
    // The drawn line width; content inside the outline starts after it.
    out property <length> line: max(1phx, floor(self.line-width / 1phx) * 1phx);
    property <float> w: (self.width - self.line) / 1px;
    property <float> h: (self.height - self.line) / 1px;
    property <float> r: (self.radius - self.line / 2) / 1px;
    stroke-width: self.line;
    viewbox-width: self.w;
    viewbox-height: self.h;
    stroke-dash-array: [{dash}, {gap}];
    commands: "M " + self.r + " 0 H " + (self.w - self.r)
        + " A " + self.r + " " + self.r + " 0 0 1 " + self.w + " " + self.r
        + " V " + (self.h - self.r)
        + " A " + self.r + " " + self.r + " 0 0 1 " + (self.w - self.r) + " " + self.h
        + " H " + self.r
        + " A " + self.r + " " + self.r + " 0 0 1 0 " + (self.h - self.r)
        + " V " + self.r
        + " A " + self.r + " " + self.r + " 0 0 1 " + self.r + " 0 Z";
}
"#;

fn array_at<'a>(root: &'a Value, pointer: &str) -> Result<&'a Vec<Value>, String> {
    root.pointer(pointer)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("design/tokens.json: {pointer} is missing or not a list"))
}

fn name_of<'a>(token: &'a Value, section: &str) -> Result<&'a str, String> {
    token
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("design/tokens.json: {section} token without a name"))
}

fn colors(root: &Value) -> Result<String, String> {
    let tokens = array_at(root, "/color/tokens")?;
    let mut definitions: Map<String, Value> = Map::new();
    for token in tokens {
        let name = name_of(token, "color")?;
        let value = token
            .get("value")
            .ok_or_else(|| format!("color {name}: no value"))?;
        definitions.insert(name.to_string(), value.clone());
    }

    let mut out = String::new();
    for token in tokens {
        let name = name_of(token, "color")?;
        let value = token
            .get("value")
            .ok_or_else(|| format!("color {name}: no value"))?;
        let literal = if value.is_object() {
            let dark = value
                .get("dark")
                .ok_or_else(|| format!("color {name}: no dark value"))?;
            let light = value
                .get("light")
                .ok_or_else(|| format!("color {name}: no light value"))?;
            let dark = resolve_color(dark, &definitions, &mut Vec::new())?;
            let light = resolve_color(light, &definitions, &mut Vec::new())?;
            format!("Theme.dark ? {dark} : {light}")
        } else {
            resolve_color(value, &definitions, &mut Vec::new())?
        };
        out.push_str(&format!("    out property <color> {name}: {literal};\n"));
    }
    Ok(out)
}

fn resolve_color(
    value: &Value,
    definitions: &Map<String, Value>,
    stack: &mut Vec<String>,
) -> Result<String, String> {
    let text = value
        .as_str()
        .ok_or_else(|| "color value: expected a string".to_string())?;
    if let Some(reference) = text
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
    {
        if stack.iter().any(|seen| seen == reference) {
            return Err(format!("color reference cycle at {reference}"));
        }
        let target = definitions
            .get(reference)
            .ok_or_else(|| format!("color reference to unknown token {reference}"))?;
        stack.push(reference.to_string());
        let resolved = resolve_color(target, definitions, stack);
        stack.pop();
        resolved
    } else {
        css_color(text)
    }
}

fn css_color(text: &str) -> Result<String, String> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let digits = hex.as_bytes();
        let (red, green, blue, alpha) = if digits.len() == 3 || digits.len() == 4 {
            let pick = |index: usize| -> Result<u8, String> {
                let value = (digits[index] as char)
                    .to_digit(16)
                    .ok_or_else(|| format!("color {text}: not hexadecimal"))?;
                Ok((value as u8) * 17)
            };
            (
                pick(0)?,
                pick(1)?,
                pick(2)?,
                if digits.len() == 4 { pick(3)? } else { 255 },
            )
        } else if digits.len() == 6 || digits.len() == 8 {
            let pick = |index: usize| -> Result<u8, String> {
                let pair = std::str::from_utf8(&digits[index..index + 2])
                    .map_err(|_| format!("color {text}: not ascii"))?;
                u8::from_str_radix(pair, 16).map_err(|_| format!("color {text}: not hexadecimal"))
            };
            (
                pick(0)?,
                pick(2)?,
                pick(4)?,
                if digits.len() == 8 { pick(6)? } else { 255 },
            )
        } else {
            return Err(format!("color {text}: unsupported hexadecimal length"));
        };
        return Ok(format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}"));
    }

    let inner = text
        .strip_prefix("rgba(")
        .or_else(|| text.strip_prefix("rgb("))
        .and_then(|rest| rest.strip_suffix(')'))
        .ok_or_else(|| format!("color {text}: unsupported format"))?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 && parts.len() != 4 {
        return Err(format!(
            "color {text}: expected three channels and one alpha"
        ));
    }
    let channel = |part: &str| -> Result<u8, String> {
        let value: u32 = part
            .parse()
            .map_err(|_| format!("color {text}: bad channel {part}"))?;
        u8::try_from(value).map_err(|_| format!("color {text}: channel out of range"))
    };
    let (red, green, blue) = (channel(parts[0])?, channel(parts[1])?, channel(parts[2])?);
    let alpha = if parts.len() == 4 {
        let value: f64 = parts[3]
            .parse()
            .map_err(|_| format!("color {text}: bad alpha {}", parts[3]))?;
        (value.clamp(0.0, 1.0) * 255.0).round() as u8
    } else {
        255
    };
    Ok(format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}"))
}

// A px string becomes a length; a plain number (a ratio on another grid, such as
// the icon stroke) becomes a float.
fn lengths(root: &Value, pointer: &str) -> Result<String, String> {
    let mut out = String::new();
    for token in array_at(root, pointer)? {
        let name = name_of(token, pointer)?;
        if let Some(number) = token.get("value").and_then(Value::as_f64) {
            out.push_str(&format!("    out property <float> {name}: {number};\n"));
            continue;
        }
        let value = token
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("{pointer}: {name} has no value"))?;
        let size =
            css_px(value).ok_or_else(|| format!("{pointer}: {name} is not a px value: {value}"))?;
        out.push_str(&format!(
            "    out property <length> {name}: {};\n",
            fmt_px(size)
        ));
    }
    Ok(out)
}

fn typography(root: &Value) -> Result<String, String> {
    let families = root
        .pointer("/type/families")
        .and_then(Value::as_object)
        .ok_or_else(|| "design/tokens.json: /type/families is missing".to_string())?;

    let mut out = String::new();
    for (key, stack) in families {
        let stack = stack
            .as_str()
            .ok_or_else(|| format!("font family {key}: not a string"))?;
        out.push_str(&format!(
            "    out property <string> font-{key}: \"{}\";\n",
            first_family(stack)?
        ));
    }

    for group in array_at(root, "/type/groups")? {
        let family_key = group
            .get("family")
            .and_then(Value::as_str)
            .ok_or_else(|| "type group without a family".to_string())?;
        let styles = group
            .get("styles")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("type group {family_key}: no styles"))?;
        for style in styles {
            let name = style
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "type style without a name".to_string())?;
            let style_family = style
                .get("family")
                .and_then(Value::as_str)
                .unwrap_or(family_key);
            let family = family_value(families, style_family)?;
            let size = px(
                style.get("fontSize"),
                &format!("type style {name} fontSize"),
            )?;
            let line = match style.get("lineHeight") {
                Some(Value::Number(number)) => {
                    let factor = number
                        .as_f64()
                        .ok_or_else(|| format!("type style {name}: bad lineHeight"))?;
                    size * factor
                }
                Some(value) => px(Some(value), &format!("type style {name} lineHeight"))?,
                None => return Err(format!("type style {name}: no lineHeight")),
            };
            let weight = style
                .get("fontWeight")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("type style {name}: no fontWeight"))?;
            out.push_str(&format!(
                "    out property <string> font-family-{name}: \"{family}\";\n"
            ));
            out.push_str(&format!(
                "    out property <length> font-size-{name}: {};\n",
                fmt_px(size)
            ));
            out.push_str(&format!(
                "    out property <length> line-height-{name}: {};\n",
                fmt_px(line)
            ));
            out.push_str(&format!(
                "    out property <int> font-weight-{name}: {weight};\n"
            ));
            if let Some(spacing) = style.get("letterSpacing").and_then(Value::as_str) {
                let value = letter_spacing(spacing, size).ok_or_else(|| {
                    format!("type style {name}: unsupported letterSpacing {spacing}")
                })?;
                out.push_str(&format!(
                    "    out property <length> letter-spacing-{name}: {};\n",
                    fmt_px(value)
                ));
            }
            let italic = style.get("fontStyle").and_then(Value::as_str) == Some("italic");
            out.push_str(&format!(
                "    out property <bool> font-italic-{name}: {italic};\n"
            ));
        }
    }
    Ok(out)
}

fn first_family(stack: &str) -> Result<String, String> {
    let first = stack
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches('"')
        .trim();
    if first.is_empty() {
        Err(format!("font family {stack}: no family name"))
    } else {
        Ok(first.to_string())
    }
}

fn family_value(families: &Map<String, Value>, key: &str) -> Result<String, String> {
    let stack = families
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("type group uses unknown family {key}"))?;
    first_family(stack)
}

fn px(value: Option<&Value>, field: &str) -> Result<f64, String> {
    let text = value
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{field}: expected a px string"))?;
    css_px(text).ok_or_else(|| format!("{field}: expected a px value, got {text}"))
}

fn css_px(text: &str) -> Option<f64> {
    let text = text.trim();
    if text == "0" {
        return Some(0.0);
    }
    text.strip_suffix("px")?.trim().parse().ok()
}

fn letter_spacing(text: &str, font_size: f64) -> Option<f64> {
    if let Some(em) = text.strip_suffix("em") {
        Some(em.trim().parse::<f64>().ok()? * font_size)
    } else {
        css_px(text)
    }
}

fn fmt_px(value: f64) -> String {
    if (value - value.round()).abs() < 0.005 {
        format!("{}px", value.round() as i64)
    } else {
        let text = format!("{value:.2}");
        format!("{}px", text.trim_end_matches('0').trim_end_matches('.'))
    }
}

fn motion(root: &Value) -> Result<String, String> {
    let mut out = String::new();
    for token in array_at(root, "/duration/tokens")? {
        let name = name_of(token, "duration")?;
        let value = token
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("duration {name}: no value"))?;
        let milliseconds = value
            .strip_suffix("ms")
            .and_then(|number| number.parse::<u32>().ok())
            .ok_or_else(|| format!("duration {name}: unsupported value {value}"))?;
        out.push_str(&format!(
            "    out property <duration> {name}: {milliseconds}ms;\n"
        ));
    }
    for token in array_at(root, "/easing/tokens")? {
        let name = name_of(token, "easing")?;
        let value = token
            .get("value")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("easing {name}: no value"))?;
        if !value.starts_with("cubic-bezier(") || !value.ends_with(')') {
            return Err(format!("easing {name}: unsupported value {value}"));
        }
        out.push_str(&format!("    out property <easing> {name}: {value};\n"));
    }
    Ok(out)
}

struct ShadowValue {
    ring_width: f64,
    ring_color: String,
    offset_y: f64,
    blur: f64,
    spread: f64,
    color: String,
}

impl ShadowValue {
    fn slint(&self) -> String {
        format!(
            "{{ ring-width: {}, ring-color: {}, offset-y: {}, blur: {}, spread: {}, color: {} }}",
            fmt_px(self.ring_width),
            self.ring_color,
            fmt_px(self.offset_y),
            fmt_px(self.blur),
            fmt_px(self.spread),
            self.color
        )
    }
}

fn shadows(root: &Value) -> Result<String, String> {
    let mut out = String::new();
    for token in array_at(root, "/shadow/tokens")? {
        let name = name_of(token, "shadow")?;
        let value = token
            .get("value")
            .ok_or_else(|| format!("shadow {name}: no value"))?;
        let dark = value
            .get("dark")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("shadow {name}: no dark value"))?;
        let light = value
            .get("light")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("shadow {name}: no light value"))?;
        let dark = parse_shadow(dark).map_err(|error| format!("shadow {name} dark: {error}"))?;
        let light = parse_shadow(light).map_err(|error| format!("shadow {name} light: {error}"))?;
        out.push_str(&format!(
            "    out property <Shadow> {name}: Theme.dark ? {} : {};\n",
            dark.slint(),
            light.slint()
        ));
    }
    Ok(out)
}

fn parse_shadow(css: &str) -> Result<ShadowValue, String> {
    let mut ring: Option<(f64, String)> = None;
    let mut drop: Option<(f64, f64, f64, String)> = None;
    for layer in split_layers(css)? {
        let parts = split_ws(&layer);
        let color = parts
            .iter()
            .find(|part| part.starts_with('#') || part.starts_with("rgb"))
            .ok_or_else(|| format!("layer {layer}: no color"))?;
        let mut lengths = Vec::new();
        for part in &parts {
            if part == color {
                continue;
            }
            match css_px(part) {
                Some(value) => lengths.push(value),
                None => return Err(format!("layer {layer}: unsupported part {part}")),
            }
        }
        if lengths.len() < 3 || lengths.len() > 4 {
            return Err(format!("layer {layer}: expected three or four lengths"));
        }
        let (x, y, blur) = (lengths[0], lengths[1], lengths[2]);
        let spread = lengths.get(3).copied().unwrap_or(0.0);
        let color = css_color(color)?;
        if x == 0.0 && y == 0.0 && blur == 0.0 {
            ring = Some((spread, color));
        } else if drop.is_none() {
            drop = Some((y, blur, spread, color));
        } else {
            return Err(format!("{css}: more than one drop layer"));
        }
    }
    let (ring_width, ring_color) = ring.unwrap_or((0.0, "#00000000".to_string()));
    let (offset_y, blur, spread, color) = drop.ok_or_else(|| format!("{css}: no drop layer"))?;
    Ok(ShadowValue {
        ring_width,
        ring_color,
        offset_y,
        blur,
        spread,
        color,
    })
}

fn split_layers(text: &str) -> Result<Vec<String>, String> {
    let mut layers = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for character in text.chars() {
        match character {
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| format!("{text}: unbalanced parentheses"))?;
                current.push(character);
            }
            ',' if depth == 0 => {
                layers.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(character),
        }
    }
    if depth != 0 {
        return Err(format!("{text}: unbalanced parentheses"));
    }
    layers.push(current.trim().to_string());
    if layers.iter().any(String::is_empty) {
        return Err(format!("{text}: empty shadow layer"));
    }
    Ok(layers)
}

fn split_ws(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    for character in text.chars() {
        match character {
            '(' => {
                depth += 1;
                current.push(character);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ' ' | '\t' if depth == 0 => {
                if !current.is_empty() {
                    parts.push(current.clone());
                    current.clear();
                }
            }
            _ => current.push(character),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn manifest() -> std::path::PathBuf {
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn source() -> String {
        std::fs::read_to_string(manifest().join("design/tokens.json"))
            .expect("read design/tokens.json")
    }

    #[test]
    fn checked_in_tokens_are_current() {
        let generated = generate(&source()).expect("convert design/tokens.json");
        let committed = std::fs::read_to_string(manifest().join("ui/tokens.slint"))
            .expect("read ui/tokens.slint");
        assert_eq!(
            committed, generated,
            "ui/tokens.slint is stale: run GDV_UPDATE_TOKENS=1 cargo build"
        );
    }

    #[test]
    fn every_token_section_reaches_the_output() {
        let out = generate(&source()).expect("convert design/tokens.json");
        for property in [
            "out property <color> surface-base: Theme.dark ?",
            "out property <length> space-4: 16px;",
            "out property <length> radius-md: 8px;",
            "out property <length> dock-height: 48px;",
            "out property <length> icon-ui: 18px;",
            "out property <length> icon-empty-block: 24px;",
            "out property <length> icon-empty-pane: 28px;",
            "out property <float> icon-stroke: 2;",
            "out property <string> font-sans: \"Inter\";",
            "out property <string> font-family-mono-label: \"JetBrains Mono\";",
            "out property <length> font-size-body: 15px;",
            "out property <int> font-weight-tab-label: 550;",
            "out property <int> font-weight-label-strong: 600;",
            "out property <length> line-height-body: 24px;",
            "out property <length> letter-spacing-eyebrow: 1.68px;",
            "out property <duration> duration-fast: 120ms;",
            "out property <easing> ease-out: cubic-bezier(0.2, 0, 0, 1);",
            "out property <Shadow> shadow-anchored: Theme.dark ? { ring-width: 1px",
        ] {
            assert!(out.contains(property), "missing {property}");
        }
    }

    #[test]
    fn colors_convert_to_slint() {
        assert_eq!(css_color("#23074B").unwrap(), "#23074bff");
        assert_eq!(css_color("#abc").unwrap(), "#aabbccff");
        assert_eq!(css_color("rgba(250, 241, 204, 0.08)").unwrap(), "#faf1cc14");
        assert_eq!(css_color("rgb(255, 0, 0)").unwrap(), "#ff0000ff");
    }

    #[test]
    fn color_references_resolve_and_cycles_do_not() {
        let mut definitions: Map<String, Value> = Map::new();
        definitions.insert("base".to_string(), Value::String("#23074B".to_string()));
        definitions.insert("loop".to_string(), Value::String("{loop}".to_string()));
        assert_eq!(
            resolve_color(
                &Value::String("{base}".to_string()),
                &definitions,
                &mut Vec::new()
            )
            .unwrap(),
            "#23074bff"
        );
        assert!(resolve_color(
            &Value::String("{missing}".to_string()),
            &definitions,
            &mut Vec::new()
        )
        .is_err());
        assert!(resolve_color(
            &Value::String("{loop}".to_string()),
            &definitions,
            &mut Vec::new()
        )
        .is_err());
    }

    #[test]
    fn shadow_ring_and_drop_stay_separate() {
        let shadow =
            parse_shadow("0 0 0 1px rgba(250,241,204,0.08), 0 6px 16px rgba(250,241,204,0.06)")
                .unwrap();
        assert_eq!(fmt_px(shadow.ring_width), "1px");
        assert_eq!(shadow.ring_color, "#faf1cc14");
        assert_eq!(fmt_px(shadow.offset_y), "6px");
        assert_eq!(fmt_px(shadow.blur), "16px");
        assert_eq!(fmt_px(shadow.spread), "0px");
        assert_eq!(shadow.color, "#faf1cc0f");
    }

    #[test]
    fn only_the_generated_file_holds_raw_colors_and_sizes() {
        check_slint_tree(&manifest().join("ui")).expect("ui tree uses tokens only");
    }

    // Strings and comments are skipped: a translation or a comment may name a
    // color without drawing it. Every other byte of every .slint file under
    // ui/ is checked, recursively; only ui/tokens.slint and ui/icons.slint are
    // generated.
    fn check_slint_tree(ui: &Path) -> Result<(), String> {
        let mut files = Vec::new();
        collect_slint_files(ui, &mut files)?;
        files.sort();
        let generated = [ui.join("tokens.slint"), ui.join("icons.slint")];
        for path in files {
            if generated.contains(&path) {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            check_slint_code(&path, &strip_strings_and_comments(&text), &text)?;
        }
        Ok(())
    }

    fn collect_slint_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries =
            std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
        for entry in entries {
            let path = entry.map_err(|error| error.to_string())?.path();
            if path.is_dir() {
                collect_slint_files(&path, files)?;
            } else if path.extension().and_then(|value| value.to_str()) == Some("slint") {
                files.push(path);
            }
        }
        Ok(())
    }

    fn check_slint_code(path: &Path, code: &str, text: &str) -> Result<(), String> {
        let name = path.display();
        if value_starts(code, text, "commands").contains(&'"') {
            return Err(format!("{name}: inline path string; use Icon"));
        }
        if value_starts(code, text, "font-family").contains(&'"') {
            return Err(format!("{name}: raw font family; use Tokens"));
        }
        if value_starts(code, text, "font-weight")
            .iter()
            .any(char::is_ascii_digit)
        {
            return Err(format!("{name}: raw font weight; use Tokens"));
        }
        if has_hex_color(code) {
            return Err(format!("{name}: raw hex color; use Tokens"));
        }
        if let Some(function) = ["rgba(", "rgb(", "hsla(", "hsl("]
            .iter()
            .find(|function| code.contains(*function))
        {
            return Err(format!("{name}: raw {function} color; use Tokens"));
        }
        if let Some(at) = code.find("Colors.") {
            let color: String = code[at + "Colors.".len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !color.is_empty() {
                return Err(format!("{name}: raw Colors.{color}; use Tokens"));
            }
        }
        if let Some(color) = bare_color_name(code) {
            return Err(format!("{name}: raw color name {color}; use Tokens"));
        }
        if let Some(unit) = raw_length_unit(code) {
            return Err(format!("{name}: raw size with unit {unit}; use Tokens"));
        }
        Ok(())
    }

    // The first character of every value bound to `property`. The binding is found
    // in the stripped code, so a comment or a string does not count; the value is
    // read from the original text, where a string literal still has its quote.
    fn value_starts(code: &str, text: &str, property: &str) -> Vec<char> {
        let mut starts = Vec::new();
        for (at, _) in code.match_indices(property) {
            let before = code[..at].chars().next_back();
            if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                continue;
            }
            let after = code[at + property.len()..].trim_start();
            let Some(value) = after.strip_prefix(':') else {
                continue;
            };
            if value.starts_with('=') {
                continue;
            }
            let offset = code.len() - value.len();
            if let Some(first) = text[offset..].trim_start().chars().next() {
                starts.push(first);
            }
        }
        starts
    }

    fn has_hex_color(code: &str) -> bool {
        code.as_bytes()
            .windows(2)
            .any(|pair| pair[0] == b'#' && pair[1].is_ascii_hexdigit())
    }

    // A bare 0 and 0.0 are the only length values allowed without a unit; 0px
    // is still a pixel size and fails. `1phx` is the unit that converts between
    // logical and physical pixels, not a size, and passes.
    fn raw_length_unit(code: &str) -> Option<&'static str> {
        const UNITS: [&str; 7] = ["phx", "rem", "px", "pt", "mm", "cm", "in"];
        let bytes = code.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let starts_number = bytes[i].is_ascii_digit()
                && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'));
            if !starts_number {
                i += 1;
                continue;
            }
            let mut end = i;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                end += 1;
            }
            for unit in UNITS {
                let unit_bytes = unit.as_bytes();
                if bytes[end..].starts_with(unit_bytes) {
                    let after = end + unit_bytes.len();
                    let boundary = after == bytes.len()
                        || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
                    let conversion = unit == "phx" && &code[i..end] == "1";
                    if boundary && !conversion {
                        return Some(unit);
                    }
                }
            }
            i = end;
        }
        None
    }

    fn bare_color_name(code: &str) -> Option<String> {
        const NAMED: [&str; 149] = [
            "aliceblue",
            "antiquewhite",
            "aqua",
            "aquamarine",
            "azure",
            "beige",
            "bisque",
            "black",
            "blanchedalmond",
            "blue",
            "blueviolet",
            "brown",
            "burlywood",
            "cadetblue",
            "chartreuse",
            "chocolate",
            "coral",
            "cornflowerblue",
            "cornsilk",
            "crimson",
            "cyan",
            "darkblue",
            "darkcyan",
            "darkgoldenrod",
            "darkgray",
            "darkgreen",
            "darkgrey",
            "darkkhaki",
            "darkmagenta",
            "darkolivegreen",
            "darkorange",
            "darkorchid",
            "darkred",
            "darksalmon",
            "darkseagreen",
            "darkslateblue",
            "darkslategray",
            "darkslategrey",
            "darkturquoise",
            "darkviolet",
            "deeppink",
            "deepskyblue",
            "dimgray",
            "dimgrey",
            "dodgerblue",
            "firebrick",
            "floralwhite",
            "forestgreen",
            "fuchsia",
            "gainsboro",
            "ghostwhite",
            "gold",
            "goldenrod",
            "gray",
            "green",
            "greenyellow",
            "grey",
            "honeydew",
            "hotpink",
            "indianred",
            "indigo",
            "ivory",
            "khaki",
            "lavender",
            "lavenderblush",
            "lawngreen",
            "lemonchiffon",
            "lightblue",
            "lightcoral",
            "lightcyan",
            "lightgoldenrodyellow",
            "lightgray",
            "lightgreen",
            "lightgrey",
            "lightpink",
            "lightsalmon",
            "lightseagreen",
            "lightskyblue",
            "lightslategray",
            "lightslategrey",
            "lightsteelblue",
            "lightyellow",
            "lime",
            "limegreen",
            "linen",
            "magenta",
            "maroon",
            "mediumaquamarine",
            "mediumblue",
            "mediumorchid",
            "mediumpurple",
            "mediumseagreen",
            "mediumslateblue",
            "mediumspringgreen",
            "mediumturquoise",
            "mediumvioletred",
            "midnightblue",
            "mintcream",
            "mistyrose",
            "moccasin",
            "navajowhite",
            "navy",
            "oldlace",
            "olive",
            "olivedrab",
            "orange",
            "orangered",
            "orchid",
            "palegoldenrod",
            "palegreen",
            "paleturquoise",
            "palevioletred",
            "papayawhip",
            "peachpuff",
            "peru",
            "pink",
            "plum",
            "powderblue",
            "purple",
            "rebeccapurple",
            "red",
            "rosybrown",
            "royalblue",
            "saddlebrown",
            "salmon",
            "sandybrown",
            "seagreen",
            "seashell",
            "sienna",
            "silver",
            "skyblue",
            "slateblue",
            "slategray",
            "slategrey",
            "snow",
            "springgreen",
            "steelblue",
            "tan",
            "teal",
            "thistle",
            "tomato",
            "transparent",
            "turquoise",
            "violet",
            "wheat",
            "white",
            "whitesmoke",
            "yellow",
            "yellowgreen",
        ];
        code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .find(|token| {
                let lower = token.to_ascii_lowercase();
                NAMED.contains(&lower.as_str())
            })
            .map(str::to_string)
    }

    // Replace strings and comments with spaces so their text is not read as
    // code, keeping newlines and byte length so scans stay simple.
    fn strip_strings_and_comments(text: &str) -> String {
        let mut bytes = text.as_bytes().to_vec();
        let length = bytes.len();
        let mut i = 0;
        while i < length {
            if bytes[i] == b'/' && i + 1 < length && bytes[i + 1] == b'/' {
                while i < length && bytes[i] != b'\n' {
                    bytes[i] = b' ';
                    i += 1;
                }
            } else if bytes[i] == b'/' && i + 1 < length && bytes[i + 1] == b'*' {
                bytes[i] = b' ';
                bytes[i + 1] = b' ';
                i += 2;
                while i < length {
                    if bytes[i] == b'*' && i + 1 < length && bytes[i + 1] == b'/' {
                        bytes[i] = b' ';
                        bytes[i + 1] = b' ';
                        i += 2;
                        break;
                    }
                    if bytes[i] != b'\n' {
                        bytes[i] = b' ';
                    }
                    i += 1;
                }
            } else if bytes[i] == b'"' {
                bytes[i] = b' ';
                i += 1;
                while i < length {
                    if bytes[i] == b'\\' {
                        bytes[i] = b' ';
                        if i + 1 < length {
                            bytes[i + 1] = b' ';
                        }
                        i += 2;
                    } else if bytes[i] == b'"' {
                        bytes[i] = b' ';
                        i += 1;
                        break;
                    } else {
                        if bytes[i] != b'\n' {
                            bytes[i] = b' ';
                        }
                        i += 1;
                    }
                }
            } else {
                i += 1;
            }
        }
        String::from_utf8(bytes).expect("stripped source stays valid utf-8")
    }

    fn probe_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("gdv-token-guard-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("ui")).expect("create probe ui dir");
        std::fs::write(root.join("ui/tokens.slint"), "// generated\n")
            .expect("write generated probe");
        root
    }

    fn probe_rejects(name: &str, file: &str, body: &str, expected: &str) {
        let root = probe_root(name);
        let path = root.join("ui").join(file);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create probe subdir");
        }
        std::fs::write(&path, body).expect("write probe");
        let error = check_slint_tree(&root.join("ui")).expect_err("guard must reject the probe");
        assert!(
            error.contains(expected),
            "guard said {error:?}; expected {expected:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn probe_accepts(name: &str, body: &str) {
        let root = probe_root(name);
        std::fs::write(root.join("ui/screen.slint"), body).expect("write probe");
        check_slint_tree(&root.join("ui")).expect("probe must pass");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn guard_rejects_hex_color() {
        probe_rejects(
            "hex",
            "screen.slint",
            "export component S { background: #ff0000; }",
            "raw hex color",
        );
    }

    #[test]
    fn guard_walks_ui_recursively() {
        probe_rejects(
            "nested",
            "screens/deep/panel.slint",
            "export component S { background: #ff0000; }",
            "deep",
        );
    }

    #[test]
    fn guard_rejects_px_size() {
        probe_rejects(
            "px",
            "screen.slint",
            "export component S { width: 12px; }",
            "raw size with unit px",
        );
    }

    #[test]
    fn guard_rejects_phx_size() {
        probe_rejects(
            "phx",
            "screen.slint",
            "export component S { width: 12phx; }",
            "raw size with unit phx",
        );
    }

    #[test]
    fn guard_rejects_rem_size() {
        probe_rejects(
            "rem",
            "screen.slint",
            "export component S { width: 2rem; }",
            "raw size with unit rem",
        );
    }

    #[test]
    fn guard_rejects_pt_size() {
        probe_rejects(
            "pt",
            "screen.slint",
            "export component S { width: 10pt; }",
            "raw size with unit pt",
        );
    }

    #[test]
    fn guard_rejects_mm_size() {
        probe_rejects(
            "mm",
            "screen.slint",
            "export component S { width: 1mm; }",
            "raw size with unit mm",
        );
    }

    #[test]
    fn guard_rejects_cm_size() {
        probe_rejects(
            "cm",
            "screen.slint",
            "export component S { width: 1cm; }",
            "raw size with unit cm",
        );
    }

    #[test]
    fn guard_rejects_in_size() {
        probe_rejects(
            "in",
            "screen.slint",
            "export component S { width: 1in; }",
            "raw size with unit in",
        );
    }

    #[test]
    fn guard_rejects_colors_namespace() {
        probe_rejects(
            "colors",
            "screen.slint",
            "export component S { color: Colors.red; }",
            "raw Colors.red",
        );
    }

    #[test]
    fn guard_rejects_rgb_function() {
        probe_rejects(
            "rgb",
            "screen.slint",
            "export component S { color: rgb(255, 0, 0); }",
            "raw rgb(",
        );
    }

    #[test]
    fn guard_rejects_bare_color_name() {
        probe_rejects(
            "bare",
            "screen.slint",
            "export component S { background: white; }",
            "raw color name white",
        );
    }

    #[test]
    fn guard_rejects_an_inline_path_string() {
        probe_rejects(
            "path",
            "screen.slint",
            "export component S inherits Path { commands: \"M5 12h14\"; }",
            "inline path string",
        );
    }

    #[test]
    fn guard_rejects_a_raw_font_family() {
        probe_rejects(
            "family",
            "screen.slint",
            "export component S inherits Text { font-family: \"Segoe Fluent Icons\"; }",
            "raw font family",
        );
    }

    #[test]
    fn guard_rejects_a_raw_font_weight() {
        probe_rejects(
            "weight",
            "screen.slint",
            "export component S inherits Text { font-weight: 550; }",
            "raw font weight",
        );
    }

    #[test]
    fn guard_allows_paths_from_the_icon_file() {
        probe_accepts(
            "icon-path",
            "// commands: \"M1 1\"
export component S inherits Path { commands: Icons.path(root.name); }",
        );
    }

    #[test]
    fn guard_allows_the_physical_pixel_unit() {
        probe_accepts(
            "phx-unit",
            "export component S { out property <float> n: self.height / 1phx; }",
        );
    }

    #[test]
    fn guard_allows_zero_without_unit() {
        probe_accepts("zero", "export component S { padding: 0; margin: 0.0; }");
    }

    #[test]
    fn guard_rejects_zero_with_a_unit() {
        probe_rejects(
            "zero-px",
            "screen.slint",
            "export component S { width: 0px; }",
            "raw size with unit px",
        );
    }

    #[test]
    fn guard_ignores_values_inside_strings_and_comments() {
        probe_accepts(
            "strings",
            "// 12px white #ff0000\n/* Colors.red rgb(1,2,3) */\nexport component S { text: \"12px white #ff0000\"; }",
        );
    }
}
