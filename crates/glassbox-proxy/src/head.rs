//! Finds the JSON-RPC id of a response from the start of its line, without parsing the rest.
//!
//! Used for lines that are not mirrored whole (over the size cap, or dropped because the app is
//! behind), so GlassBox can still end the call they answer. Every MCP SDK writes `id` before
//! `result` / `error`, so the first bytes of the line are enough; a line whose `id` comes after
//! a long value is simply not recognised.

use serde_json::Value;

/// Most bytes of a line looked at.
pub const SCAN_BYTES: usize = 64 * 1024;

/// What the start of a response line says.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseHead {
    /// The response's `id` (a number or a string).
    pub id: Value,
    /// True for an `error` response, false for a `result`.
    pub error: bool,
}

/// The id and kind of the JSON-RPC response that `line` starts with (only its first
/// [`SCAN_BYTES`] are read). `None` for requests, notifications, batches, non-JSON lines, and
/// responses whose top-level `id` is not within the scanned bytes.
pub fn response_head(line: &[u8]) -> Option<ResponseHead> {
    let mut s = Scan {
        b: &line[..line.len().min(SCAN_BYTES)],
        i: 0,
    };
    s.ws();
    s.eat(b'{')?;
    let mut id: Option<Value> = None;
    let mut error: Option<bool> = None;
    loop {
        s.ws();
        let (start, end) = s.string()?;
        let key = &s.b[start + 1..end - 1];
        s.ws();
        s.eat(b':')?;
        s.ws();
        match key {
            b"id" => id = Some(s.scalar()?),
            b"method" => return None,
            b"result" | b"error" => {
                error = Some(key == b"error");
                if id.is_some() {
                    break;
                }
                s.skip_value()?;
            }
            _ => s.skip_value()?,
        }
        if id.is_some() && error.is_some() {
            break;
        }
        s.ws();
        match s.next()? {
            b',' => {}
            b'}' => break,
            _ => return None,
        }
    }
    let id = id.filter(|v| v.is_number() || v.is_string())?;
    Some(ResponseHead { id, error: error? })
}

/// A cursor over possibly cut JSON. Every method returns `None` when the bytes run out.
struct Scan<'a> {
    b: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        (self.next()? == c).then_some(())
    }

    fn ws(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
            self.i += 1;
        }
    }

    /// A string at the cursor; returns its span including the quotes.
    fn string(&mut self) -> Option<(usize, usize)> {
        let start = self.i;
        self.eat(b'"')?;
        loop {
            match self.next()? {
                b'\\' => {
                    self.next()?;
                }
                b'"' => return Some((start, self.i)),
                _ => {}
            }
        }
    }

    /// A string, number or `null` at the cursor. A number must be followed by another byte, so a
    /// number cut by the end of the scanned bytes is never taken for a shorter one.
    fn scalar(&mut self) -> Option<Value> {
        let start = self.i;
        match self.peek()? {
            b'"' => {
                let (s, e) = self.string()?;
                serde_json::from_slice(&self.b[s..e]).ok()
            }
            b'n' => {
                let end = start + 4;
                (self.b.get(start..end)? == b"null").then(|| {
                    self.i = end;
                    Value::Null
                })
            }
            _ => {
                while self.peek().is_some_and(|c| {
                    c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E')
                }) {
                    self.i += 1;
                }
                self.peek()?;
                serde_json::from_slice::<Value>(&self.b[start..self.i])
                    .ok()
                    .filter(Value::is_number)
            }
        }
    }

    /// Skips one value, stopping before the `,` or `}` that follows it.
    fn skip_value(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            match self.peek()? {
                b'"' => {
                    self.string()?;
                    if depth == 0 {
                        return Some(());
                    }
                }
                b'{' | b'[' => {
                    depth += 1;
                    self.i += 1;
                }
                b'}' | b']' => {
                    if depth == 0 {
                        return Some(());
                    }
                    depth -= 1;
                    self.i += 1;
                    if depth == 0 {
                        return Some(());
                    }
                }
                b',' if depth == 0 => return Some(()),
                _ => self.i += 1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn head(s: &str) -> Option<ResponseHead> {
        response_head(s.as_bytes())
    }

    #[test]
    fn finds_ids_of_responses() {
        assert_eq!(
            head(r#"{"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"x"#),
            Some(ResponseHead {
                id: json!(7),
                error: false
            })
        );
        assert_eq!(
            head(r#" { "jsonrpc" : "2.0" , "id" : "a\"b" , "error" : {"code":-1"#),
            Some(ResponseHead {
                id: json!("a\"b"),
                error: true
            })
        );
        // `id` after a short result.
        assert_eq!(
            head(r#"{"result":{"a":[1,{"id":3}],"s":"}"},"id":12,"jsonrpc":"2.0"}"#),
            Some(ResponseHead {
                id: json!(12),
                error: false
            })
        );
    }

    #[test]
    fn ignores_everything_else() {
        // Requests and notifications.
        assert_eq!(
            head(r#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#),
            None
        );
        assert_eq!(head(r#"{"jsonrpc":"2.0","method":"x"}"#), None);
        // `id` after a result that is cut.
        assert_eq!(head(r#"{"jsonrpc":"2.0","result":{"text":"aaaa"#), None);
        // A number cut by the end of the bytes could be a longer one.
        assert_eq!(head(r#"{"jsonrpc":"2.0","result":1,"id":12"#), None);
        // Null and missing ids, batches, non-JSON.
        assert_eq!(head(r#"{"jsonrpc":"2.0","id":null,"error":{}}"#), None);
        assert_eq!(head(r#"{"jsonrpc":"2.0","result":{}}"#), None);
        assert_eq!(head(r#"[{"jsonrpc":"2.0","id":1,"result":{}}]"#), None);
        assert_eq!(head("Server started"), None);
        assert_eq!(head(""), None);
    }
}
