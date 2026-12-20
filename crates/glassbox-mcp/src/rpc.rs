//! JSON-RPC 2.0 over newline-delimited stdio: bounded line reading, message validation, batch
//! handling and error objects. Method semantics live in [`crate::server`].

use std::io::{self, BufRead};
use std::panic::AssertUnwindSafe;

use glassbox_core::panic_guard::catch;

use serde_json::{Map, Value, json};

/// Invalid JSON was received.
pub const PARSE_ERROR: i64 = -32700;
/// The JSON is not a valid request object.
pub const INVALID_REQUEST: i64 = -32600;
/// The method does not exist.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Invalid method parameters.
pub const INVALID_PARAMS: i64 = -32602;
/// Internal error.
pub const INTERNAL_ERROR: i64 = -32603;

/// Largest accepted message (one line). Matches the app's frame limit, since every tool call is
/// forwarded as one frame.
pub const MAX_MESSAGE_BYTES: usize = glassbox_core::protocol::MAX_FRAME_BYTES;
/// Most messages accepted in one batch array.
pub const MAX_BATCH: usize = 256;
/// Bytes kept from the start of an oversized line, to recover its `id` for the error response.
const OVERSIZE_PREFIX: usize = 4 * 1024;
/// Bytes kept from the end of an oversized line: the MCP TypeScript SDK serialises `id` last
/// (`{"method":..,"params":{..},"jsonrpc":"2.0","id":N}`), after the huge `params`.
const OVERSIZE_TAIL: usize = 256;

/// A JSON-RPC error object.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    /// Error code.
    pub code: i64,
    /// Short description.
    pub message: String,
    /// Optional structured details.
    pub data: Option<Value>,
}

impl RpcError {
    /// Builds an error without data.
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// `-32602 Invalid params`.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    /// `-32601 Method not found`.
    pub fn method_not_found(method: &str) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("Method not found: {method}"))
    }

    fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("code".into(), json!(self.code));
        obj.insert("message".into(), json!(self.message));
        if let Some(data) = &self.data {
            obj.insert("data".into(), data.clone());
        }
        Value::Object(obj)
    }
}

/// Implemented by the MCP server: handles one validated request or notification.
pub trait Handler {
    /// Handles a request (it has an `id`); the return value becomes `result` or `error`.
    fn call(&mut self, method: &str, params: Option<&Value>) -> Result<Value, RpcError>;
    /// Handles a notification (no `id`); never answered.
    fn notify(&mut self, method: &str, params: Option<&Value>);
}

/// Builds an error response.
pub fn error_response(id: Value, err: &RpcError) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": err.to_value()})
}

fn success_response(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// Handles one line from stdin. Returns the response to write (a single object or a batch
/// array), or `None` when nothing must be written (notifications, responses, blank lines).
pub fn handle_line<H: Handler>(h: &mut H, line: &[u8]) -> Option<Value> {
    let trimmed = line.trim_ascii();
    if trimmed.is_empty() {
        return None;
    }
    let msg: Value = match serde_json::from_slice(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(error_response(
                Value::Null,
                &RpcError::new(PARSE_ERROR, format!("Parse error: {e}")),
            ));
        }
    };
    match msg {
        Value::Array(items) => {
            if items.is_empty() {
                return Some(error_response(
                    Value::Null,
                    &RpcError::new(INVALID_REQUEST, "Invalid Request: empty batch"),
                ));
            }
            if items.len() > MAX_BATCH {
                return Some(error_response(
                    Value::Null,
                    &RpcError::new(
                        INVALID_REQUEST,
                        format!(
                            "Invalid Request: batch of {} exceeds {MAX_BATCH}",
                            items.len()
                        ),
                    ),
                ));
            }
            let out: Vec<Value> = items
                .into_iter()
                .filter_map(|m| handle_message(h, m))
                .collect();
            (!out.is_empty()).then_some(Value::Array(out))
        }
        other => handle_message(h, other),
    }
}

/// Handles one message object (possibly an element of a batch).
pub fn handle_message<H: Handler>(h: &mut H, msg: Value) -> Option<Value> {
    let invalid = |id: Value, why: &str| {
        Some(error_response(
            id,
            &RpcError::new(INVALID_REQUEST, format!("Invalid Request: {why}")),
        ))
    };
    let Value::Object(mut obj) = msg else {
        return invalid(Value::Null, "expected a JSON object");
    };
    let id = match obj.remove("id") {
        None => None,
        Some(v @ (Value::String(_) | Value::Number(_) | Value::Null)) => Some(v),
        Some(_) => return invalid(Value::Null, "id must be a string, number or null"),
    };
    let Some(method) = obj.remove("method") else {
        // A response to a server-initiated request; this server never sends any, so ignore it.
        if obj.contains_key("result") || obj.contains_key("error") {
            return None;
        }
        return invalid(id.unwrap_or(Value::Null), "missing method");
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return invalid(id.unwrap_or(Value::Null), "jsonrpc must be \"2.0\"");
    }
    let Value::String(method) = method else {
        return invalid(id.unwrap_or(Value::Null), "method must be a string");
    };
    let params = obj.remove("params");
    if let Some(p) = &params
        && !(p.is_object() || p.is_array())
    {
        return invalid(
            id.unwrap_or(Value::Null),
            "params must be an object or array",
        );
    }
    let Some(id) = id else {
        // Notification: never answered, even when it fails.
        let outcome = catch(AssertUnwindSafe(|| h.notify(&method, params.as_ref())));
        if outcome.is_err() {
            crate::diag(&format!(
                "internal error while handling notification {method}"
            ));
        }
        return None;
    };
    let outcome = catch(AssertUnwindSafe(|| h.call(&method, params.as_ref())));
    Some(match outcome {
        Ok(Ok(result)) => success_response(id, result),
        Ok(Err(err)) => error_response(id, &err),
        Err(_) => {
            crate::diag(&format!("internal error while handling {method}"));
            error_response(
                id,
                &RpcError::new(
                    INTERNAL_ERROR,
                    format!("Internal error while handling {method}"),
                ),
            )
        }
    })
}

/// The error response for a line longer than [`MAX_MESSAGE_BYTES`]. `prefix` and `tail` hold
/// the line's first and last bytes; the top-level `id` is recovered from them when possible so
/// the client can match the error to its request.
pub fn oversized_response(prefix: &[u8], tail: &[u8]) -> Value {
    let id = scan_top_level_id(prefix)
        .or_else(|| scan_trailing_id(tail))
        .unwrap_or(Value::Null);
    error_response(
        id,
        &RpcError::new(
            INVALID_REQUEST,
            format!(
                "Invalid Request: message exceeds {} MiB; send less data per call",
                MAX_MESSAGE_BYTES / (1024 * 1024)
            ),
        ),
    )
}

/// Outcome of [`read_line_bounded`].
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// `buf` holds one complete line without its `\n`.
    Complete,
    /// The line exceeded the limit and was skipped; `buf` holds its first few KiB and `tail`
    /// its last bytes (without the `\n`).
    Oversized {
        /// Up to the last [`OVERSIZE_TAIL`] bytes of the line.
        tail: Vec<u8>,
    },
    /// End of input.
    Eof,
}

/// Reads one `\n`-terminated line into `buf` (cleared first), never buffering more than `max`
/// bytes. A final line without a newline is returned as [`Line::Complete`] before [`Line::Eof`].
pub fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> io::Result<Line> {
    buf.clear();
    let mut oversized = false;
    let mut tail: Vec<u8> = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if available.is_empty() {
            return Ok(if oversized {
                Line::Oversized { tail }
            } else if buf.is_empty() {
                Line::Eof
            } else {
                Line::Complete
            });
        }
        let (chunk, newline) = match available.iter().position(|b| *b == b'\n') {
            Some(i) => (&available[..i], true),
            None => (available, false),
        };
        let consumed = chunk.len() + usize::from(newline);
        if !oversized {
            if buf.len() + chunk.len() > max {
                oversized = true;
                push_tail(&mut tail, buf);
                push_tail(&mut tail, chunk);
                let need = OVERSIZE_PREFIX.saturating_sub(buf.len());
                buf.truncate(OVERSIZE_PREFIX);
                buf.extend_from_slice(&chunk[..need.min(chunk.len())]);
            } else {
                buf.extend_from_slice(chunk);
            }
        } else {
            push_tail(&mut tail, chunk);
        }
        reader.consume(consumed);
        if newline {
            return Ok(if oversized {
                Line::Oversized { tail }
            } else {
                Line::Complete
            });
        }
    }
}

/// Appends `bytes` to `tail`, keeping only the last [`OVERSIZE_TAIL`] bytes.
fn push_tail(tail: &mut Vec<u8>, bytes: &[u8]) {
    let bytes = &bytes[bytes.len().saturating_sub(OVERSIZE_TAIL)..];
    tail.extend_from_slice(bytes);
    let excess = tail.len().saturating_sub(OVERSIZE_TAIL);
    tail.drain(..excess);
}

/// Recovers the `id` when it is the last member of the top-level object, i.e. the line ends
/// with `[,{] "id" : <string|number|null> }`. Exactly one closing brace may follow the value, so
/// an `"id"` that ends a nested object (`..{"id":2}}`) never matches.
fn scan_trailing_id(b: &[u8]) -> Option<Value> {
    let mut end = rskip_ws(b, b.len());
    if end == 0 || b[end - 1] != b'}' {
        return None;
    }
    end = rskip_ws(b, end - 1);
    if end == 0 {
        return None;
    }
    // The value occupies b[start..end].
    let start = if b[end - 1] == b'"' {
        // The opening quote is the nearest earlier quote not escaped by an odd run of '\'.
        let mut q = end - 1;
        loop {
            q = b[..q].iter().rposition(|c| *c == b'"')?;
            let backslashes = b[..q].iter().rev().take_while(|c| **c == b'\\').count();
            if backslashes % 2 == 0 {
                break q;
            }
        }
    } else {
        let len = b[..end]
            .iter()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'-'))
            .count();
        end - len
    };
    if start == end {
        return None;
    }
    let colon = rskip_ws(b, start);
    if colon == 0 || b[colon - 1] != b':' {
        return None;
    }
    let key_end = rskip_ws(b, colon - 1);
    if key_end < 4 || &b[key_end - 4..key_end] != b"\"id\"" {
        return None;
    }
    let before = rskip_ws(b, key_end - 4);
    if before == 0 || !matches!(b[before - 1], b',' | b'{') {
        return None;
    }
    let v: Value = serde_json::from_slice(&b[start..end]).ok()?;
    matches!(v, Value::String(_) | Value::Number(_) | Value::Null).then_some(v)
}

/// Index just after the last non-whitespace byte before `end`.
fn rskip_ws(b: &[u8], mut end: usize) -> usize {
    while end > 0 && b[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end
}

/// Finds the value of the top-level `"id"` member in a (possibly truncated) JSON object.
/// Returns it only if it is a string, number or null.
fn scan_top_level_id(b: &[u8]) -> Option<Value> {
    let mut i = 0;
    let mut depth = 0usize;
    let mut expect_key = false;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let end = string_end(b, i)?;
                let is_key = depth == 1 && expect_key;
                expect_key = false;
                if is_key && &b[i + 1..end - 1] == b"id" {
                    let mut j = skip_ws(b, end);
                    if b.get(j) != Some(&b':') {
                        return None;
                    }
                    j = skip_ws(b, j + 1);
                    let value_end = if b.get(j) == Some(&b'"') {
                        string_end(b, j)?
                    } else {
                        let len = b[j..].iter().position(|c| {
                            matches!(c, b',' | b'}' | b' ' | b'\t' | b'\r' | b'\n')
                        })?;
                        j + len
                    };
                    let v: Value = serde_json::from_slice(&b[j..value_end]).ok()?;
                    return matches!(v, Value::String(_) | Value::Number(_) | Value::Null)
                        .then_some(v);
                }
                i = end;
                continue;
            }
            b'{' | b'[' => {
                depth += 1;
                expect_key = depth == 1 && b[i] == b'{';
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 1 => expect_key = true,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Index just past the closing quote of the string starting at `start`.
fn string_end(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    /// Echo handler: `echo` returns its params, `fail` errors, `boom` panics.
    #[derive(Default)]
    struct Echo {
        notified: Vec<String>,
    }

    impl Handler for Echo {
        fn call(&mut self, method: &str, params: Option<&Value>) -> Result<Value, RpcError> {
            match method {
                "echo" => Ok(params.cloned().unwrap_or(Value::Null)),
                "boom" => panic!("boom"),
                other => Err(RpcError::method_not_found(other)),
            }
        }
        fn notify(&mut self, method: &str, _params: Option<&Value>) {
            self.notified.push(method.to_string());
        }
    }

    fn run(line: &str) -> Option<Value> {
        handle_line(&mut Echo::default(), line.as_bytes())
    }

    #[test]
    fn request_and_notification() {
        let r = run(r#"{"jsonrpc":"2.0","id":7,"method":"echo","params":{"a":1}}"#).unwrap();
        assert_eq!(r, json!({"jsonrpc":"2.0","id":7,"result":{"a":1}}));
        let mut h = Echo::default();
        assert!(handle_line(&mut h, br#"{"jsonrpc":"2.0","method":"note"}"#).is_none());
        assert!(handle_line(&mut h, br#"{"jsonrpc":"2.0","method":"nope"}"#).is_none());
        assert_eq!(h.notified, ["note", "nope"]);
    }

    #[test]
    fn errors() {
        let r = run("{not json").unwrap();
        assert_eq!(r["error"]["code"], PARSE_ERROR);
        assert_eq!(r["id"], Value::Null);

        let r = run(r#"{"jsonrpc":"2.0","id":"x","method":"missing"}"#).unwrap();
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
        assert_eq!(r["id"], "x");

        for bad in [
            r#"{"id":1,"method":"echo"}"#,
            r#"{"jsonrpc":"1.0","id":1,"method":"echo"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":5}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"echo","params":3}"#,
            r#"{"jsonrpc":"2.0","id":1}"#,
        ] {
            let r = run(bad).unwrap();
            assert_eq!(r["error"]["code"], INVALID_REQUEST, "{bad}");
            assert_eq!(r["id"], 1, "{bad}");
        }
        let r = run(r#"{"jsonrpc":"2.0","id":{"x":1},"method":"echo"}"#).unwrap();
        assert_eq!(r["error"]["code"], INVALID_REQUEST);
        assert_eq!(r["id"], Value::Null);
        let r = run("42").unwrap();
        assert_eq!(r["error"]["code"], INVALID_REQUEST);

        let r = run(r#"{"jsonrpc":"2.0","id":3,"method":"boom"}"#).unwrap();
        assert_eq!(r["error"]["code"], INTERNAL_ERROR);
        assert_eq!(r["id"], 3);
    }

    #[test]
    fn responses_and_blank_lines_are_ignored() {
        assert!(run(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).is_none());
        assert!(run("   \r").is_none());
    }

    #[test]
    fn batches() {
        let r = run("[]").unwrap();
        assert_eq!(r["error"]["code"], INVALID_REQUEST);
        assert_eq!(r["id"], Value::Null);

        let r = run(r#"[{"jsonrpc":"2.0","id":1,"method":"echo","params":[1]},
                {"jsonrpc":"2.0","method":"note"},
                5,
                {"jsonrpc":"2.0","id":2,"method":"missing"}]"#)
        .unwrap();
        let arr = r.as_array().unwrap();
        assert_eq!(arr.len(), 3);
        assert_eq!(arr[0]["result"], json!([1]));
        assert_eq!(arr[1]["error"]["code"], INVALID_REQUEST);
        assert_eq!(arr[2]["error"]["code"], METHOD_NOT_FOUND);

        assert!(run(r#"[{"jsonrpc":"2.0","method":"note"}]"#).is_none());
    }

    #[test]
    fn bounded_reader() {
        let data = b"short\n0123456789abcdef\nlast".to_vec();
        let mut r = BufReader::with_capacity(4, Cursor::new(data));
        let mut buf = Vec::new();
        assert_eq!(
            read_line_bounded(&mut r, &mut buf, 10).unwrap(),
            Line::Complete
        );
        assert_eq!(buf, b"short");
        assert_eq!(
            read_line_bounded(&mut r, &mut buf, 10).unwrap(),
            Line::Oversized {
                tail: b"0123456789abcdef".to_vec()
            }
        );
        assert!(buf.starts_with(b"0123"));
        assert_eq!(
            read_line_bounded(&mut r, &mut buf, 10).unwrap(),
            Line::Complete
        );
        assert_eq!(buf, b"last");
        assert_eq!(read_line_bounded(&mut r, &mut buf, 10).unwrap(), Line::Eof);
    }

    #[test]
    fn oversized_keeps_prefix_from_single_chunk() {
        let mut line =
            br#"{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{"x":""#.to_vec();
        line.extend(std::iter::repeat_n(b'a', 100_000));
        line.extend_from_slice(b"\"}}\n");
        let mut r = BufReader::with_capacity(1 << 20, Cursor::new(line));
        let mut buf = Vec::new();
        let Line::Oversized { tail } = read_line_bounded(&mut r, &mut buf, 1000).unwrap() else {
            panic!("expected an oversized line");
        };
        assert_eq!(buf.len(), OVERSIZE_PREFIX);
        assert!(tail.ends_with(b"\"}}"));
        let resp = oversized_response(&buf, &tail);
        assert_eq!(resp["id"], 99);
        assert_eq!(resp["error"]["code"], INVALID_REQUEST);
    }

    /// The MCP TypeScript SDK puts `id` after `params`, so it is only in the line's tail.
    #[test]
    fn oversized_recovers_trailing_id() {
        for (id_json, want) in [
            ("42", json!(42)),
            (r#""req-\"7\"""#, json!("req-\"7\"")),
            ("null", Value::Null),
        ] {
            let mut line = br#"{"method":"tools/call","params":{"arguments":{"x":""#.to_vec();
            line.extend(std::iter::repeat_n(b'a', 200_000));
            line.extend_from_slice(format!(r#""}}}},"jsonrpc":"2.0","id":{id_json}}}"#).as_bytes());
            line.extend_from_slice(b"\r\n");
            // Small reader buffer: the tail spans several chunks.
            let mut r = BufReader::with_capacity(100, Cursor::new(line));
            let mut buf = Vec::new();
            let Line::Oversized { tail } = read_line_bounded(&mut r, &mut buf, 1000).unwrap()
            else {
                panic!("expected an oversized line");
            };
            assert!(tail.len() <= OVERSIZE_TAIL);
            assert_eq!(oversized_response(&buf, &tail)["id"], want, "{id_json}");
        }
    }

    #[test]
    fn trailing_id_scan() {
        let cases: [(&str, Value); 8] = [
            (r#","jsonrpc":"2.0","id":5}"#, json!(5)),
            (r#", "id" : "a\\" } "#, json!("a\\")),
            (r#",{"id":-1.5e3}"#, json!(-1500.0)),
            // A nested object ending in "id" is not the top-level member.
            (r#""params":{"id":2}}"#, Value::Null),
            // Key merely ending in "id".
            (r#","xid":3}"#, Value::Null),
            // Inside a string value.
            (r#""text":"x\",\"id\":3}"}"#, Value::Null),
            (r#","id":{"a":1}}"#, Value::Null),
            ("", Value::Null),
        ];
        for (src, want) in cases {
            assert_eq!(
                scan_trailing_id(src.as_bytes()).unwrap_or(Value::Null),
                want,
                "{src}"
            );
        }
    }

    #[test]
    fn id_scan() {
        let cases: [(&str, Value); 6] = [
            (r#"{"jsonrpc":"2.0","id":"abc","method":"x"#, json!("abc")),
            (r#"{ "id" : 12 , "x"#, json!(12)),
            (r#"{"params":{"id":5},"id":6,"#, json!(6)),
            (
                r#"{"method":"tools/call","params":{"arguments":{"id":"inner"#,
                Value::Null,
            ),
            (r#"{"a":"id","id":null,"#, Value::Null),
            (r#"{"a":"\"id\"","id":"q\"x","#, json!("q\"x")),
        ];
        for (src, want) in cases {
            assert_eq!(
                scan_top_level_id(src.as_bytes()).unwrap_or(Value::Null),
                want,
                "{src}"
            );
        }
        assert_eq!(scan_top_level_id(br#"{"id":{"#), None);
    }
}
