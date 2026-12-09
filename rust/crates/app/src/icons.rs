// Lucide SVG files to Slint path data.
//
// `design/icons/` holds the vendored Lucide icons the window uses, one unchanged
// SVG file per icon; that folder is the list of icons. This file converts them into
// `ui/icons.slint`: the `IconName` enum and the `Icons.path` function. `build.rs`
// includes this file and regenerates the output on every build; the tests keep the
// checked-in file current.
//
// Slint draws a path from commands only, so each SVG element becomes path commands:
// `path` as it is, `circle`, `rect`, `line`, `polyline` and `polygon` converted.

const ICONS_HEADER: &str = "\
// Generated from design/icons/*.svg (Lucide) by build.rs. Do not edit.
// Regenerate with GDV_UPDATE_TOKENS=1 cargo build.
// The `Icon` component in parts.slint draws these paths.

";

/// The drawing box of a Lucide icon, in grid units.
const GRID: &str = "24";

/// Converts `(name, svg text)` pairs, sorted by name, into the Slint icon file.
pub fn generate_icons(icons: &[(String, String)]) -> Result<String, String> {
    if icons.is_empty() {
        return Err("design/icons: no SVG files".to_string());
    }
    let mut paths = Vec::new();
    for (name, svg) in icons {
        check_name(name)?;
        let path = svg_to_path(svg).map_err(|error| format!("design/icons/{name}.svg: {error}"))?;
        paths.push((name.as_str(), path));
    }
    let names: Vec<&str> = paths.iter().map(|(name, _)| *name).collect();

    let mut out = String::from(ICONS_HEADER);
    out.push_str(&format!(
        "export enum IconName {{ {} }}\n\n",
        names.join(", ")
    ));
    out.push_str("export global Icons {\n");
    out.push_str("    // The drawing box of every icon, in grid units.\n");
    out.push_str(&format!("    out property <float> grid: {GRID};\n\n"));
    out.push_str("    public pure function path(name: IconName) -> string {\n");
    let (last, others) = paths.split_last().expect("at least one icon");
    for (name, path) in others {
        out.push_str(&format!(
            "        if name == IconName.{name} {{\n            return \"{path}\";\n        }}\n"
        ));
    }
    out.push_str(&format!(
        "        // {}\n        return \"{}\";\n",
        last.0, last.1
    ));
    out.push_str("    }\n}\n");
    Ok(out)
}

// A Lucide file name is lowercase words joined by dashes, which is also a valid
// Slint enum value.
fn check_name(name: &str) -> Result<(), String> {
    let valid = name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if valid {
        Ok(())
    } else {
        Err(format!("design/icons: bad icon name {name:?}"))
    }
}

/// The path commands of one SVG icon: every drawing element, in file order.
pub fn svg_to_path(svg: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    let mut seen_svg = false;
    for element in elements(svg)? {
        match element.tag.as_str() {
            "svg" => {
                let view_box = element.attr("viewBox")?;
                let expected = format!("0 0 {GRID} {GRID}");
                if view_box.split_whitespace().collect::<Vec<_>>().join(" ") != expected {
                    return Err(format!("viewBox {view_box:?}, expected {expected:?}"));
                }
                seen_svg = true;
            }
            "path" => parts.push(path_data(element.attr("d")?)?),
            "circle" => parts.push(circle(&element)?),
            "rect" => parts.push(rect(&element)?),
            "line" => parts.push(line(&element)?),
            "polyline" => parts.push(poly(&element, false)?),
            "polygon" => parts.push(poly(&element, true)?),
            other => return Err(format!("unsupported element <{other}>")),
        }
    }
    if !seen_svg {
        return Err("no <svg> element".to_string());
    }
    if parts.is_empty() {
        return Err("no drawing element".to_string());
    }
    Ok(parts.join(""))
}

// The `d` of one `path` element, ready to follow another element's commands.
// SVG reads the first moveto of a path as absolute even when it is a relative
// `m`, and the pairs after it as relative lines; joined to a previous element, a
// leading `m` would move from that element's end. So it becomes `M`, and its
// further pairs get an explicit `l`.
fn path_data(d: &str) -> Result<String, String> {
    let d = d.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some(rest) = d.strip_prefix('m') else {
        return Ok(d);
    };
    let (x, rest) = take_number(rest).ok_or("path starts with m and no x")?;
    let (y, rest) = take_number(rest).ok_or("path starts with m and no y")?;
    let rest = rest.trim_start_matches([' ', ',']);
    let lines = if take_number(rest).is_some() { "l" } else { "" };
    Ok(format!("M{x} {y}{lines}{rest}"))
}

// One SVG number at the start of `text` (after spaces or a comma), and the rest.
fn take_number(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start_matches([' ', ',']);
    let bytes = text.as_bytes();
    let mut end = 0;
    if end < bytes.len() && (bytes[end] == b'-' || bytes[end] == b'+') {
        end += 1;
    }
    let mut digits = false;
    let mut dot = false;
    while end < bytes.len() {
        match bytes[end] {
            b'0'..=b'9' => digits = true,
            b'.' if !dot => dot = true,
            _ => break,
        }
        end += 1;
    }
    digits.then(|| (&text[..end], &text[end..]))
}

struct Element {
    tag: String,
    attrs: Vec<(String, String)>,
}

impl Element {
    fn attr(&self, name: &str) -> Result<&str, String> {
        self.attr_opt(name)
            .ok_or_else(|| format!("<{}> has no {name}", self.tag))
    }

    fn attr_opt(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn number(&self, name: &str) -> Result<f64, String> {
        let text = self.attr(name)?;
        text.trim()
            .parse()
            .map_err(|_| format!("<{}> {name}={text:?} is not a number", self.tag))
    }

    fn number_or(&self, name: &str, default: f64) -> Result<f64, String> {
        if self.attr_opt(name).is_some() {
            self.number(name)
        } else {
            Ok(default)
        }
    }
}

// The opening tags of the file, in order. Comments and closing tags are skipped.
fn elements(svg: &str) -> Result<Vec<Element>, String> {
    let mut out = Vec::new();
    let mut rest = svg;
    while let Some(start) = rest.find('<') {
        rest = &rest[start + 1..];
        if let Some(comment) = rest.strip_prefix("!--") {
            let end = comment.find("-->").ok_or("unclosed comment")?;
            rest = &comment[end + 3..];
            continue;
        }
        if rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('!') {
            let end = rest.find('>').ok_or("unclosed tag")?;
            rest = &rest[end + 1..];
            continue;
        }
        let end = rest.find('>').ok_or("unclosed tag")?;
        let body = rest[..end].trim_end_matches('/');
        rest = &rest[end + 1..];
        let tag_end = body.find(|c: char| c.is_whitespace()).unwrap_or(body.len());
        out.push(Element {
            tag: body[..tag_end].to_string(),
            attrs: attributes(&body[tag_end..])?,
        });
    }
    Ok(out)
}

fn attributes(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let eq = rest
            .find('=')
            .ok_or_else(|| format!("attribute without a value: {rest:?}"))?;
        let name = rest[..eq].trim().to_string();
        let after = rest[eq + 1..].trim_start();
        let quote = after
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
            .ok_or_else(|| format!("attribute {name} is not quoted"))?;
        let close = after[1..]
            .find(quote)
            .ok_or_else(|| format!("attribute {name} is not closed"))?;
        out.push((name, after[1..1 + close].to_string()));
        rest = after[close + 2..].trim_start();
    }
    Ok(out)
}

// Shortest decimal text of a number, as SVG writes it.
fn num(value: f64) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if rounded == 0.0 {
        "0".to_string()
    } else {
        format!("{rounded}")
    }
}

// Two half arcs, as SVG draws a circle: start at the left, clockwise is irrelevant
// for a stroke.
fn circle(element: &Element) -> Result<String, String> {
    let (cx, cy, r) = (
        element.number("cx")?,
        element.number("cy")?,
        element.number("r")?,
    );
    Ok(format!(
        "M{} {}a{r} {r} 0 1 0 {} 0a{r} {r} 0 1 0 {} 0z",
        num(cx - r),
        num(cy),
        num(2.0 * r),
        num(-2.0 * r),
        r = num(r),
    ))
}

// SVG rules: a missing rx or ry takes the other one; each is at most half the side.
fn rect(element: &Element) -> Result<String, String> {
    let (x, y) = (element.number_or("x", 0.0)?, element.number_or("y", 0.0)?);
    let (w, h) = (element.number("width")?, element.number("height")?);
    let rx_given = element
        .attr_opt("rx")
        .map(|_| element.number("rx"))
        .transpose()?;
    let ry_given = element
        .attr_opt("ry")
        .map(|_| element.number("ry"))
        .transpose()?;
    let rx = rx_given.or(ry_given).unwrap_or(0.0).min(w / 2.0);
    let ry = ry_given.or(rx_given).unwrap_or(0.0).min(h / 2.0);
    if rx <= 0.0 || ry <= 0.0 {
        return Ok(format!(
            "M{} {}h{}v{}h{}z",
            num(x),
            num(y),
            num(w),
            num(h),
            num(-w)
        ));
    }
    let arc = |dx: f64, dy: f64| format!("a{} {} 0 0 1 {} {}", num(rx), num(ry), num(dx), num(dy));
    Ok(format!(
        "M{} {}h{}{}v{}{}h{}{}v{}{}z",
        num(x + rx),
        num(y),
        num(w - 2.0 * rx),
        arc(rx, ry),
        num(h - 2.0 * ry),
        arc(-rx, ry),
        num(-(w - 2.0 * rx)),
        arc(-rx, -ry),
        num(-(h - 2.0 * ry)),
        arc(rx, -ry),
    ))
}

fn line(element: &Element) -> Result<String, String> {
    Ok(format!(
        "M{} {}L{} {}",
        num(element.number_or("x1", 0.0)?),
        num(element.number_or("y1", 0.0)?),
        num(element.number_or("x2", 0.0)?),
        num(element.number_or("y2", 0.0)?),
    ))
}

fn poly(element: &Element, closed: bool) -> Result<String, String> {
    let numbers: Vec<f64> = element
        .attr("points")?
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .map(|part| {
            part.parse()
                .map_err(|_| format!("<{}> point {part:?} is not a number", element.tag))
        })
        .collect::<Result<_, _>>()?;
    if numbers.len() < 4 || !numbers.len().is_multiple_of(2) {
        return Err(format!(
            "<{}> needs pairs of at least two points",
            element.tag
        ));
    }
    let mut out = String::new();
    for (index, pair) in numbers.chunks(2).enumerate() {
        out.push(if index == 0 { 'M' } else { 'L' });
        out.push_str(&format!("{} {}", num(pair[0]), num(pair[1])));
    }
    if closed {
        out.push('z');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn manifest() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    }

    fn wrap(body: &str) -> String {
        format!(
            "<!-- @license lucide-static - ISC -->\n<svg\n  xmlns=\"http://www.w3.org/2000/svg\"\n  width=\"24\"\n  height=\"24\"\n  viewBox=\"0 0 24 24\"\n  fill=\"none\"\n>\n{body}\n</svg>\n"
        )
    }

    fn vendored() -> Vec<(String, String)> {
        let mut icons = Vec::new();
        for entry in std::fs::read_dir(manifest().join("design/icons")).expect("read design/icons")
        {
            let path = entry.expect("entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("svg") {
                let name = path.file_stem().unwrap().to_str().unwrap().to_string();
                icons.push((name, std::fs::read_to_string(&path).expect("read svg")));
            }
        }
        icons.sort();
        icons
    }

    #[test]
    fn path_passes_through_with_its_spaces_folded() {
        assert_eq!(
            svg_to_path(&wrap(
                "  <path d=\"M18 6 6 18\" />\n  <path d=\"m6 6\n 12 12\" />"
            ))
            .unwrap(),
            "M18 6 6 18M6 6l12 12"
        );
    }

    #[test]
    fn a_leading_relative_move_is_absolute() {
        // Lucide x: the second path must not start from the end of the first.
        assert_eq!(
            svg_to_path(&wrap(
                "<path d=\"M18 6 6 18\" />\n<path d=\"m6 6 12 12\" />"
            ))
            .unwrap(),
            "M18 6 6 18M6 6l12 12"
        );
        assert_eq!(path_data("m-.5,2.5").unwrap(), "M-.5 2.5");
        assert_eq!(path_data("m1 2h3").unwrap(), "M1 2h3");
    }

    #[test]
    fn circle_becomes_two_arcs() {
        assert_eq!(
            svg_to_path(&wrap("<circle cx=\"12\" cy=\"12\" r=\"2.5\" />")).unwrap(),
            "M9.5 12a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0 -5 0z"
        );
    }

    #[test]
    fn rect_with_and_without_corners() {
        assert_eq!(
            svg_to_path(&wrap("<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" />")).unwrap(),
            "M3 3h18v18h-18z"
        );
        assert_eq!(
            svg_to_path(&wrap(
                "<rect width=\"18\" height=\"14\" x=\"3\" y=\"5\" rx=\"2\" />"
            ))
            .unwrap(),
            "M5 5h14a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-10a2 2 0 0 1 2 -2z"
        );
        // ry alone sets rx; a radius over half the side is clamped.
        assert_eq!(
            svg_to_path(&wrap("<rect width=\"4\" height=\"4\" ry=\"3\" />")).unwrap(),
            "M2 0h0a2 2 0 0 1 2 2v0a2 2 0 0 1 -2 2h0a2 2 0 0 1 -2 -2v0a2 2 0 0 1 2 -2z"
        );
    }

    #[test]
    fn line_becomes_move_and_line() {
        assert_eq!(
            svg_to_path(&wrap("<line x1=\"8\" x2=\"16\" y1=\"21\" y2=\"21\" />")).unwrap(),
            "M8 21L16 21"
        );
    }

    #[test]
    fn polyline_stays_open_and_polygon_closes() {
        assert_eq!(
            svg_to_path(&wrap("<polyline points=\"4 17 10 11 4 5\" />")).unwrap(),
            "M4 17L10 11L4 5"
        );
        assert_eq!(
            svg_to_path(&wrap("<polygon points=\"6,3 20,12 6,21\" />")).unwrap(),
            "M6 3L20 12L6 21z"
        );
    }

    #[test]
    fn elements_keep_file_order() {
        assert_eq!(
            svg_to_path(&wrap(
                "<path d=\"M12 8V4\" />\n<line x1=\"2\" y1=\"14\" x2=\"4\" y2=\"14\" />"
            ))
            .unwrap(),
            "M12 8V4M2 14L4 14"
        );
    }

    #[test]
    fn unknown_elements_and_other_grids_are_refused() {
        let error =
            svg_to_path(&wrap("<ellipse cx=\"1\" cy=\"1\" rx=\"1\" ry=\"2\" />")).unwrap_err();
        assert!(error.contains("unsupported element <ellipse>"), "{error}");
        let error =
            svg_to_path("<svg viewBox=\"0 0 16 16\"><path d=\"M1 1\" /></svg>").unwrap_err();
        assert!(error.contains("viewBox"), "{error}");
        let error = svg_to_path(&wrap("<polyline points=\"1 2 3\" />")).unwrap_err();
        assert!(error.contains("pairs"), "{error}");
        let error =
            generate_icons(&[("Bad_Name".into(), wrap("<path d=\"M1 1\" />"))]).unwrap_err();
        assert!(error.contains("bad icon name"), "{error}");
    }

    #[test]
    fn crlf_files_convert_as_lf_files() {
        let lf = wrap("<rect width=\"14\" height=\"14\" x=\"8\" y=\"8\" rx=\"2\" ry=\"2\" />");
        assert_eq!(
            svg_to_path(&lf.replace('\n', "\r\n")).unwrap(),
            svg_to_path(&lf).unwrap()
        );
    }

    #[test]
    fn every_vendored_icon_reaches_the_output() {
        let icons = vendored();
        let out = generate_icons(&icons).expect("convert design/icons");
        let names: Vec<&str> = icons.iter().map(|(name, _)| name.as_str()).collect();
        assert!(out.contains(&format!("export enum IconName {{ {} }}", names.join(", "))));
        for (name, svg) in &icons {
            assert!(
                out.contains(&svg_to_path(svg).unwrap()),
                "missing path of {name}"
            );
        }
    }

    #[test]
    fn checked_in_icons_are_current() {
        let generated = generate_icons(&vendored()).expect("convert design/icons");
        let committed = std::fs::read_to_string(manifest().join("ui/icons.slint"))
            .expect("read ui/icons.slint");
        assert_eq!(
            committed, generated,
            "ui/icons.slint is stale: run GDV_UPDATE_TOKENS=1 cargo build"
        );
    }
}
