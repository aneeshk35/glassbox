//! Lenient JSON parsing for producer input.
//!
//! Claude Code (and most MCP servers) are Node programs, and `JSON.stringify` writes an unpaired
//! UTF-16 surrogate as a `\udXXX` escape. That happens whenever a JS string is cut in the middle
//! of a surrogate pair, for example tool output truncated by length that splits an emoji.
//! `serde_json` rejects such escapes ("lone leading surrogate"), which would turn a whole hook
//! event or MCP message into an opaque JSON string that the app cannot interpret. [`parse`]
//! replaces every unpaired surrogate escape with `\ufffd` (U+FFFD REPLACEMENT CHARACTER) and
//! parses again.
//!
//! The same module exists in `glassbox-hook` and `glassbox-proxy` (the two producers that forward
//! foreign JSON verbatim); keep them identical.

use serde_json::Value;

/// Length of one `\uXXXX` escape.
const ESCAPE_LEN: usize = 6;
/// The escape written in place of an unpaired surrogate; the same length as the one it replaces.
const REPLACEMENT: &[u8; ESCAPE_LEN] = b"\\ufffd";

/// Parses `raw` as JSON. If that fails and `raw` contains unpaired surrogate escapes, they are
/// replaced with `\ufffd` and the repaired copy is parsed. Returns `None` if the input is not
/// JSON either way. The input is copied only when a repair is needed.
pub fn parse(raw: &[u8]) -> Option<Value> {
    if let Ok(value) = serde_json::from_slice(raw) {
        return Some(value);
    }
    let lone = lone_surrogate_escapes(raw);
    if lone.is_empty() {
        return None;
    }
    let mut fixed = raw.to_vec();
    for at in lone {
        fixed[at..at + ESCAPE_LEN].copy_from_slice(REPLACEMENT);
    }
    serde_json::from_slice(&fixed).ok()
}

/// Byte offsets of every `\uD800`-`\uDFFF` escape in `raw` that is not part of a high + low
/// surrogate pair. Escapes are recognised by walking backslash sequences from left to right, so
/// an escaped backslash (`\\ud800`, literal text) is never mistaken for the start of an escape.
fn lone_surrogate_escapes(raw: &[u8]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut i = 0;
    while let Some(off) = raw
        .get(i..)
        .and_then(|rest| rest.iter().position(|b| *b == b'\\'))
    {
        i += off;
        match unit_at(raw, i) {
            Some(0xD800..=0xDBFF) => {
                if matches!(unit_at(raw, i + ESCAPE_LEN), Some(0xDC00..=0xDFFF)) {
                    i += 2 * ESCAPE_LEN;
                } else {
                    found.push(i);
                    i += ESCAPE_LEN;
                }
            }
            Some(0xDC00..=0xDFFF) => {
                found.push(i);
                i += ESCAPE_LEN;
            }
            Some(_) => i += ESCAPE_LEN,
            // `\\`, `\"`, `\n`, ...: skip the escaped character as well.
            None => i += 2,
        }
    }
    found
}

/// The UTF-16 code unit of a `\uXXXX` escape starting at `at`, if there is one.
fn unit_at(raw: &[u8], at: usize) -> Option<u16> {
    let esc = raw.get(at..at.checked_add(ESCAPE_LEN)?)?;
    if esc[0] != b'\\' || esc[1] != b'u' {
        return None;
    }
    esc[2..].iter().try_fold(0u16, |acc, b| {
        let digit = char::from(*b).to_digit(16)?;
        Some((acc << 4) | u16::try_from(digit).ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn valid_json_is_untouched() {
        assert_eq!(
            parse(br#"{"a":"\ud83d\ude00"}"#),
            Some(json!({"a": "\u{1F600}"}))
        );
        assert_eq!(parse(br#"{"a":"\\ud800"}"#), Some(json!({"a": "\\ud800"})));
    }

    #[test]
    fn lone_high_surrogate_inside_a_string() {
        let raw = br#"{"session_id":"sur","hook_event_name":"PreToolUse","tool_name":"Write","tool_input":{"content":"x\ud83dy"}}"#;
        let v = parse(raw).expect("repaired");
        assert_eq!(v["session_id"], "sur");
        assert_eq!(v["tool_input"]["content"], "x\u{FFFD}y");
    }

    #[test]
    fn every_kind_of_unpaired_surrogate() {
        // High at the end of a string, low alone, high followed by high, upper-case hex, and a
        // valid pair that must survive between them.
        let raw = br#"["a\ud800","\udc00b","\ud800\ud800\ude00","\uD83D","ok \ud83d\ude00"]"#;
        assert_eq!(
            parse(raw),
            Some(json!([
                "a\u{FFFD}",
                "\u{FFFD}b",
                "\u{FFFD}\u{10200}",
                "\u{FFFD}",
                "ok \u{1F600}"
            ]))
        );
    }

    #[test]
    fn escaped_backslashes_are_not_escapes() {
        // `\\ud800` is the literal text `\ud800`; only the real escape after it is repaired.
        let raw = br#"{"p":"C:\\ud800 \ud800 \\\ud800"}"#;
        assert_eq!(
            parse(raw),
            Some(json!({"p": "C:\\ud800 \u{FFFD} \\\u{FFFD}"}))
        );
    }

    #[test]
    fn non_json_stays_unparsed() {
        assert_eq!(parse(b"not json"), None);
        assert_eq!(
            parse(br#"{"a":"\ud800"#),
            None,
            "truncated JSON stays invalid"
        );
        assert_eq!(parse(b"\\u+800 \\u12"), None);
        assert!(lone_surrogate_escapes(b"\\").is_empty());
        assert!(lone_surrogate_escapes(b"\\ud80").is_empty());
    }
}
