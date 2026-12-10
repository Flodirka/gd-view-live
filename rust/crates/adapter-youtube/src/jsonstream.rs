//! The body of `liveChatMessages.streamList` arrives in parts: a JSON array
//! of response objects, written one object at a time. [`JsonStream`] takes
//! the parts and gives each complete object (`extractCompleteJsonFromBuffer`,
//! `app/sources/websocket/youtube.html` 3826-3895). Structural characters are
//! ASCII, so the scan works on bytes and never splits a UTF-8 character.

use serde_json::Value;

/// The longest incomplete object kept between parts.
const BUFFER_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Default)]
pub struct JsonStream {
    buffer: Vec<u8>,
}

impl JsonStream {
    /// Add one part and return every object it completes, in order. A top
    /// level array gives its items. A complete value that is not JSON is
    /// skipped. `None` when the incomplete rest grows past the limit.
    pub fn push(&mut self, part: &[u8]) -> Option<Vec<Value>> {
        self.buffer.extend_from_slice(part);
        let mut values = Vec::new();
        let mut index = 0;
        let buffer = &self.buffer;
        let mut keep_from = buffer.len();
        'scan: while index < buffer.len() {
            while index < buffer.len()
                && matches!(
                    buffer[index],
                    b' ' | b'\t' | b'\r' | b'\n' | b',' | b'[' | b']'
                )
            {
                index += 1;
            }
            if index >= buffer.len() {
                break;
            }
            let start = index;
            if !matches!(buffer[index], b'{' | b'[') {
                index += 1;
                continue;
            }
            let mut depth = 0usize;
            let mut in_string = false;
            let mut escaped = false;
            while index < buffer.len() {
                let byte = buffer[index];
                index += 1;
                if in_string {
                    match (escaped, byte) {
                        (true, _) => escaped = false,
                        (false, b'\\') => escaped = true,
                        (false, b'"') => in_string = false,
                        _ => {}
                    }
                    continue;
                }
                match byte {
                    b'"' => in_string = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            match serde_json::from_slice::<Value>(&buffer[start..index]) {
                                Ok(Value::Array(items)) => values.extend(items),
                                Ok(value) => values.push(value),
                                Err(_) => log::warn!("code=protocol_error part=chat_stream"),
                            }
                            continue 'scan;
                        }
                    }
                    _ => {}
                }
            }
            // The object is not complete yet.
            keep_from = start;
            break;
        }
        self.buffer.drain(..keep_from.min(self.buffer.len()));
        (self.buffer.len() <= BUFFER_LIMIT).then_some(values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn objects_split_across_parts_come_out_whole_and_in_order() {
        let mut stream = JsonStream::default();
        assert_eq!(
            stream.push(b"[{\"a\":1},\n{\"b\":\"x}").unwrap(),
            vec![json!({"a":1})]
        );
        assert_eq!(
            stream.push(b"\\\"]\"}").unwrap(),
            vec![json!({"b":"x}\"]"})]
        );
        assert_eq!(
            stream.push(b",{\"c\":[1,2]}]").unwrap(),
            vec![json!({"c":[1,2]})]
        );
        assert!(stream.push(b"").unwrap().is_empty());
    }

    #[test]
    fn a_character_split_between_parts_survives() {
        let text = "{\"t\":\"héllo\"}".as_bytes();
        let mut stream = JsonStream::default();
        assert!(stream.push(&text[..8]).unwrap().is_empty());
        assert_eq!(stream.push(&text[8..]).unwrap(), vec![json!({"t":"héllo"})]);
    }
}
