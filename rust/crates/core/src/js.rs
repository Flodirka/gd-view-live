//! Small JavaScript value rules shared by the relay, overlay and settings.
//!
//! One implementation per rule. Callers add only their own domain checks,
//! such as the relay's falsy rule or the overlay's port range.

use serde_json::Value;

/// `parseInt(text, 10)`: skip leading white space, read an optional sign and
/// leading decimal digits, then parse them. A query string is ignored by the
/// digit scan, as in `desktop/main.js:7628-7637`.
pub(crate) fn js_parse_int(text: &str) -> Option<f64> {
    let text = text.trim_start();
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
    fn lookup_reads_nested_keys() {
        let data = json!({ "localWebSocket": { "port": 3100 } });
        assert_eq!(lookup(&data, "localWebSocket.port"), Some(&json!(3100)));
        assert_eq!(lookup(&data, "localWebSocket.missing"), None);
    }
}
