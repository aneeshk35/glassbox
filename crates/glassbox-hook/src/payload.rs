//! Reading the hook payload from stdin and turning it into an [`Envelope`].
//!
//! The happy path forwards the exact JSON Claude Code wrote. Two degenerate cases are handled
//! without ever failing:
//!
//! * the input is larger than [`MAX_STDIN_BYTES`] (or would encode to a frame the app rejects):
//!   the rest of stdin is drained and discarded, and a small summary object is forwarded instead
//!   (see [`truncated_payload`]),
//! * the input is not valid JSON: unpaired UTF-16 surrogate escapes (which Node writes for a
//!   string cut inside an emoji) are repaired first (see [`crate::json_repair`]); anything still
//!   invalid is forwarded as a JSON string, like [`Envelope::from_raw`] does.

use std::io::{self, Read, Write};
use std::time::Duration;

use glassbox_core::protocol::{Envelope, MAX_FRAME_BYTES, Source};
use serde_json::{Map, Value};

/// Most stdin bytes kept in memory. Anything beyond is read and discarded so Claude Code never
/// blocks writing to a full pipe.
pub const MAX_STDIN_BYTES: usize = MAX_FRAME_BYTES;

/// Bytes of the original input kept (lossily, as text) in a truncated summary.
pub const TRUNCATED_HEAD_BYTES: usize = 256 * 1024;

/// Send deadline when `GLASSBOX_HOOK_TIMEOUT_MS` is unset or unparsable.
pub const DEFAULT_DEADLINE: Duration = Duration::from_millis(150);
/// Smallest accepted deadline, in milliseconds.
pub const MIN_DEADLINE_MS: u64 = 10;
/// Largest accepted deadline, in milliseconds.
pub const MAX_DEADLINE_MS: u64 = 2000;

/// Top-level string fields of a Claude Code hook payload worth salvaging from a truncated input,
/// so the app can still attribute the event to a session and a tool call.
const SALVAGE_KEYS: &[&str] = &[
    "hook_event_name",
    "session_id",
    "transcript_path",
    "cwd",
    "permission_mode",
    "tool_name",
    "tool_use_id",
    "agent_id",
    "agent_type",
];

/// What was read from stdin.
#[derive(Debug, Default)]
pub struct Input {
    /// The first (at most `cap`) bytes.
    pub data: Vec<u8>,
    /// Total number of bytes seen, including discarded ones.
    pub total: u64,
    /// True if bytes were discarded.
    pub truncated: bool,
}

/// Reads `reader` to EOF, keeping at most `cap` bytes. Read errors end the input early; they are
/// never reported (a hook has nobody to report them to).
pub fn read_capped<R: Read>(reader: &mut R, cap: usize) -> Input {
    let mut data = Vec::with_capacity(16 * 1024);
    let cap_u64 = u64::try_from(cap).unwrap_or(u64::MAX);
    let _ = reader.by_ref().take(cap_u64).read_to_end(&mut data);
    let mut total = data.len() as u64;
    let mut truncated = false;
    if data.len() >= cap {
        // Drain the rest so the writer (Claude Code) never sees a broken or full pipe.
        let extra = io::copy(reader, &mut io::sink()).unwrap_or(0);
        if extra > 0 {
            truncated = true;
            total = total.saturating_add(extra);
        }
    }
    Input {
        data,
        total,
        truncated,
    }
}

/// Builds the envelope to forward for `input`.
pub fn build_envelope(input: &Input) -> Envelope {
    if input.truncated {
        return Envelope::new(Source::Hook, truncated_payload(&input.data, input.total));
    }
    let payload = crate::json_repair::parse(&input.data)
        .unwrap_or_else(|| Value::String(String::from_utf8_lossy(&input.data).into_owned()));
    let env = Envelope::new(Source::Hook, payload);
    // A frame the app would reject is useless, so check the encoded size whenever it can exceed
    // the cap. Re-serialising parsed JSON grows it by less than 4x (the worst case is a short
    // float such as `1e15,` printed as `1000000000000000.0,`), so a JSON input up to a quarter of
    // the cap always fits. The string fallback escapes every quote, backslash and control
    // character (up to 6x), so it is always checked.
    let may_overflow = env.payload.is_string() || input.data.len() > MAX_FRAME_BYTES / 4;
    if may_overflow && encoded_len(&env) > MAX_FRAME_BYTES {
        return Envelope::new(Source::Hook, truncated_payload(&input.data, input.total));
    }
    env
}

/// Length of `env` as one frame, without the trailing newline, computed without allocating it.
fn encoded_len(env: &Envelope) -> usize {
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    match serde_json::to_writer(&mut counter, env) {
        Ok(()) => counter.0,
        // Serialising a `Value` cannot fail; if it ever did, the frame would be empty and useless.
        Err(_) => usize::MAX,
    }
}

/// The summary forwarded instead of an oversized payload:
/// `{"glassbox_truncated": true, "original_bytes": N, "head": "<first 256 KiB, lossy>", ...}`
/// plus whichever of [`SALVAGE_KEYS`] could be recovered from the raw bytes.
pub fn truncated_payload(data: &[u8], total: u64) -> Value {
    let mut obj = Map::new();
    obj.insert("glassbox_truncated".into(), Value::Bool(true));
    obj.insert("original_bytes".into(), Value::from(total));
    for (key, value) in salvage_strings(data, SALVAGE_KEYS) {
        obj.insert(key.to_string(), Value::String(value));
    }
    let head = &data[..data.len().min(TRUNCATED_HEAD_BYTES)];
    obj.insert(
        "head".into(),
        Value::String(String::from_utf8_lossy(head).into_owned()),
    );
    Value::Object(obj)
}

/// Best-effort recovery of `"key": "string"` pairs from possibly truncated JSON. The first
/// unescaped occurrence of each key wins; Claude Code writes the common fields first, before any
/// large `tool_input`, so this finds the top-level ones in practice.
pub fn salvage_strings<'k>(data: &[u8], keys: &[&'k str]) -> Vec<(&'k str, String)> {
    let mut found: Vec<(&'k str, String)> = Vec::new();
    let mut i = 0;
    while i < data.len() && found.len() < keys.len() {
        let Some(off) = data[i..].iter().position(|b| *b == b'"') else {
            break;
        };
        let q = i + off;
        i = q + 1;
        if q > 0 && data[q - 1] == b'\\' {
            continue;
        }
        let rest = &data[q + 1..];
        for key in keys {
            if found.iter().any(|(k, _)| k == key) {
                continue;
            }
            let kb = key.as_bytes();
            if rest.len() > kb.len() && rest.starts_with(kb) && rest[kb.len()] == b'"' {
                if let Some(value) = string_after_colon(&rest[kb.len() + 1..]) {
                    found.push((key, value));
                }
                break;
            }
        }
    }
    found
}

/// Parses `<ws> : <ws> "<json string>"` at the start of `s`.
fn string_after_colon(s: &[u8]) -> Option<String> {
    let s = skip_ws(s);
    let s = skip_ws(s.strip_prefix(b":")?);
    if s.first() != Some(&b'"') {
        return None;
    }
    let mut stream = serde_json::Deserializer::from_slice(s).into_iter::<String>();
    stream.next()?.ok()
}

fn skip_ws(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\r' | b'\n', rest @ ..] = s {
        s = rest;
    }
    s
}

/// The send deadline from the raw `GLASSBOX_HOOK_TIMEOUT_MS` value: default 150 ms, clamped to
/// `10..=2000` ms.
pub fn deadline_from(raw: Option<&str>) -> Duration {
    raw.and_then(|v| v.trim().parse::<u64>().ok())
        .map(|ms| Duration::from_millis(ms.clamp(MIN_DEADLINE_MS, MAX_DEADLINE_MS)))
        .unwrap_or(DEFAULT_DEADLINE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    #[test]
    fn deadline_parsing() {
        assert_eq!(deadline_from(None), Duration::from_millis(150));
        assert_eq!(deadline_from(Some("abc")), Duration::from_millis(150));
        assert_eq!(deadline_from(Some("")), Duration::from_millis(150));
        assert_eq!(deadline_from(Some("-5")), Duration::from_millis(150));
        assert_eq!(deadline_from(Some("0")), Duration::from_millis(10));
        assert_eq!(deadline_from(Some(" 300 ")), Duration::from_millis(300));
        assert_eq!(deadline_from(Some("999999")), Duration::from_millis(2000));
    }

    #[test]
    fn read_within_cap() {
        let input = read_capped(&mut Cursor::new(b"hello".to_vec()), 10);
        assert_eq!(input.data, b"hello");
        assert_eq!(input.total, 5);
        assert!(!input.truncated);
        let exact = read_capped(&mut Cursor::new(b"0123456789".to_vec()), 10);
        assert_eq!(exact.data.len(), 10);
        assert!(!exact.truncated);
    }

    #[test]
    fn read_over_cap_drains() {
        let mut cur = Cursor::new(vec![b'x'; 25]);
        let input = read_capped(&mut cur, 10);
        assert_eq!(input.data.len(), 10);
        assert_eq!(input.total, 25);
        assert!(input.truncated);
        assert_eq!(cur.position(), 25, "the rest of the input must be consumed");
    }

    #[test]
    fn envelope_for_valid_and_invalid_json() {
        let ok = build_envelope(&Input {
            data: br#"{"hook_event_name":"Stop","session_id":"s"}"#.to_vec(),
            total: 0,
            truncated: false,
        });
        assert_eq!(ok.src, Source::Hook);
        assert_eq!(
            ok.payload,
            json!({"hook_event_name":"Stop","session_id":"s"})
        );
        let bad = build_envelope(&Input {
            data: b"not json".to_vec(),
            total: 8,
            truncated: false,
        });
        assert_eq!(bad.payload, json!("not json"));
    }

    #[test]
    fn lone_surrogate_keeps_the_event_an_object() {
        let data = br#"{"session_id":"sur","hook_event_name":"PostToolUse","tool_name":"Write","tool_input":{"content":"x\ud83dy"}}"#;
        let env = build_envelope(&Input {
            data: data.to_vec(),
            total: data.len() as u64,
            truncated: false,
        });
        assert_eq!(env.payload["session_id"], "sur");
        assert_eq!(env.payload["hook_event_name"], "PostToolUse");
        assert_eq!(env.payload["tool_input"]["content"], "x\u{FFFD}y");
    }

    #[test]
    fn invalid_json_that_escapes_past_the_cap_is_summarised() {
        // 20 MiB of quotes is invalid JSON; as a JSON string every quote becomes `\"`, which
        // would be a ~40 MiB frame the app rejects.
        let mut data =
            br#"{"session_id":"big","hook_event_name":"PostToolUse","tool_response":""#.to_vec();
        data.extend(std::iter::repeat_n(b'"', 20 * 1024 * 1024));
        let total = data.len() as u64;
        let env = build_envelope(&Input {
            data,
            total,
            truncated: false,
        });
        assert_eq!(env.payload["glassbox_truncated"], json!(true));
        assert_eq!(env.payload["original_bytes"], json!(total));
        assert_eq!(env.payload["session_id"], "big");
        assert_eq!(env.payload["hook_event_name"], "PostToolUse");
        assert!(encoded_len(&env) <= MAX_FRAME_BYTES);
    }

    #[test]
    fn large_invalid_json_that_fits_stays_a_string() {
        let data = vec![b'a'; 20 * 1024 * 1024];
        let env = build_envelope(&Input {
            total: data.len() as u64,
            data,
            truncated: false,
        });
        assert_eq!(env.payload.as_str().map(str::len), Some(20 * 1024 * 1024));
    }

    #[test]
    fn encoded_len_matches_encode_line() {
        let env = Envelope::new(
            Source::Hook,
            json!({"a": "\"quoted\" \u{1F600}", "n": [1, 2.5]}),
        );
        assert_eq!(encoded_len(&env) + 1, env.encode_line().len());
    }

    #[test]
    fn salvage_finds_top_level_fields() {
        let data = br#"{"session_id":"abc","cwd" : "C:\\x y","hook_event_name":"PostToolUse","tool_name":"Write","tool_input":{"content":"say \"tool_use_id\": \"fake\" and more"#;
        let got = salvage_strings(data, SALVAGE_KEYS);
        let get = |k: &str| {
            got.iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("session_id"), Some("abc"));
        assert_eq!(get("cwd"), Some(r"C:\x y"));
        assert_eq!(get("hook_event_name"), Some("PostToolUse"));
        assert_eq!(get("tool_name"), Some("Write"));
        assert_eq!(
            get("tool_use_id"),
            None,
            "escaped quotes inside strings are not keys"
        );
    }

    #[test]
    fn salvage_ignores_cut_values_and_non_strings() {
        let got = salvage_strings(br#"{"agent_id": 5, "session_id":"unterminat"#, SALVAGE_KEYS);
        assert!(got.is_empty(), "{got:?}");
    }

    #[test]
    fn truncated_payload_shape() {
        let mut data =
            br#"{"hook_event_name":"PreToolUse","session_id":"s1","tool_input":{"content":""#
                .to_vec();
        data.extend(std::iter::repeat_n(b'a', TRUNCATED_HEAD_BYTES * 2));
        let env = build_envelope(&Input {
            total: 10_000_000,
            data,
            truncated: true,
        });
        assert_eq!(env.payload["glassbox_truncated"], json!(true));
        assert_eq!(env.payload["original_bytes"], json!(10_000_000));
        assert_eq!(env.payload["hook_event_name"], json!("PreToolUse"));
        assert_eq!(env.payload["session_id"], json!("s1"));
        assert_eq!(
            env.payload["head"].as_str().map(str::len),
            Some(TRUNCATED_HEAD_BYTES)
        );
    }
}
