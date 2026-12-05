//! Small JavaScript value rules shared by the relay, overlay and settings.
//!
//! One implementation per rule. Callers add only their own domain checks,
//! such as the relay's falsy rule or the overlay's port range.

use serde_json::Value;

/// The WhiteSpace and LineTerminator set that JS trims in `ToNumber` and at
/// the start of `parseInt`. It is not Rust's `White_Space` set: it holds
/// U+FEFF and not U+0085.
pub(crate) const JS_SPACE: &[char] = &[
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{00A0}', '\u{1680}',
    '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}',
    '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    '\u{FEFF}',
];

/// JavaScript truthiness of a parsed JSON value, as in `msg.out || out`
/// (`desktop/main.js:7688`) or `message.hasDonation || message.host`
/// (`app/shared/chat-filters.js:27`).
pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(number) => number.as_f64().unwrap_or(0.0) != 0.0,
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// `parseInt(text, 10)`: skip leading white space, read an optional sign and
/// leading decimal digits, then parse them. A query string is ignored by the
/// digit scan, as in `desktop/main.js:7628-7637`.
pub(crate) fn js_parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start_matches(JS_SPACE);
    let (sign, digits) = match text.as_bytes().first() {
        Some(b'+') => (1.0, &text[1..]),
        Some(b'-') => (-1.0, &text[1..]),
        _ => (1.0, text),
    };
    let length = digits
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if length == 0 {
        return None;
    }
    digits[..length]
        .parse::<f64>()
        .ok()
        .map(|value| value * sign)
}

/// `value + ""` for a parsed JSON value: how JS prints a number, a flag, null
/// or an array element. An integer-valued number loses `.0` (`1.0` -> `"1"`),
/// booleans and null become words, and an array joins its items with `,`.
/// An array item that is null prints nothing, at any depth, because JS
/// `Array.prototype.join` turns a null or undefined item into an empty
/// string. An object prints `[object Object]` in JS but stays JSON here; the
/// relay report lists that difference.
pub(crate) fn js_to_string(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number(number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        other => other.to_string(),
    }
}

fn js_number(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_f64() {
        if value.fract() == 0.0 && value.abs() < 1e21 {
            // `{value:.0}` keeps the sign of negative zero; JS prints `0`.
            if value == 0.0 {
                return "0".into();
            }
            return format!("{value:.0}");
        }
    }
    number.to_string()
}

/// Read a dotted key from nested JSON objects.
pub(crate) fn lookup<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
    let mut current = data;
    for part in key.split('.') {
        current = current.get(part)?;
    }
    Some(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_int_follows_the_js_digit_scan() {
        assert_eq!(js_parse_int("  4abc?x=1"), Some(4.0));
        assert_eq!(js_parse_int("-3x"), Some(-3.0));
        assert_eq!(js_parse_int("+2"), Some(2.0));
        assert_eq!(js_parse_int("abc"), None);
    }

    #[test]
    fn parse_int_trims_js_space_not_rust_white_space() {
        // JS trims a byte-order mark; Rust's `trim_start` does not.
        assert_eq!(js_parse_int("\u{FEFF}4"), Some(4.0));
        // JS does not trim U+0085 (NEL); Rust's `trim_start` does.
        assert_eq!(js_parse_int("\u{0085}4"), None);
    }

    #[test]
    fn to_string_follows_js_concatenation() {
        assert_eq!(js_to_string(&json!(1.0)), "1");
        assert_eq!(js_to_string(&json!([1, 2])), "1,2");
        assert_eq!(js_to_string(&json!(true)), "true");
        assert_eq!(js_to_string(&json!(false)), "false");
        assert_eq!(js_to_string(&json!(null)), "null");
        assert_eq!(js_to_string(&json!("room")), "room");
        assert_eq!(js_to_string(&json!(["a", [1.0, null]])), "a,1,");
        assert_eq!(js_to_string(&json!([null])), "");
        assert_eq!(js_to_string(&json!(1.5)), "1.5");
    }

    #[test]
    fn to_string_prints_negative_zero_as_zero() {
        // `parse_join` keeps the number form when it reads `join` from a frame.
        let zero: Value = serde_json::from_str("{\"join\":-0.0}").unwrap();
        let join = zero.get("join").unwrap();
        assert!(join.is_f64(), "the fixture must keep -0.0 as a float");
        assert_eq!(js_to_string(join), "0");
        let integer_zero: Value = serde_json::from_str("{\"join\":-0}").unwrap();
        assert_eq!(js_to_string(integer_zero.get("join").unwrap()), "0");
    }

    #[test]
    fn lookup_reads_nested_keys() {
        let data = json!({ "localWebSocket": { "port": 3100 } });
        assert_eq!(lookup(&data, "localWebSocket.port"), Some(&json!(3100)));
        assert_eq!(lookup(&data, "localWebSocket.missing"), None);
    }
}
