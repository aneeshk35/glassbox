//! Pictures of what an agent makes in Blender.
//!
//! Blender's own window cannot be shown here, but its MCP servers answer with pictures of the
//! viewport, and renders are saved as files. Both are picked up as they pass:
//!
//! * the image items of a Blender tool's result ([`from_result`]),
//! * the image files a Blender call names in its arguments or its result ([`paths_in`]), read
//!   from disk by the normaliser's image reader when they were written during the call.
//!
//! Only Blender's: pictures other tools return (a browser's or the desktop's screenshots) are
//! never decoded or kept, since they can show anything on the user's screen.
//!
//! Pictures live in memory only. The model holds the last few ([`crate::model::MAX_PICTURES`]);
//! its event log only points at them ([`ImageRef::release`]), so a picture never pushes older
//! events out of the log, and one the model has let go of is gone.

use std::sync::{Arc, Weak};

use serde_json::Value;

use crate::paths::is_plain_local_path;

/// Largest picture taken (encoded, as the tool sent or saved it).
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Most pictures taken from one call.
pub const MAX_PER_CALL: usize = 4;
/// Most text looked through for file names, per argument or result string.
const MAX_SCAN_BYTES: usize = 256 * 1024;
/// Most text looked through for file names in all the strings of one value.
const MAX_SCAN_TOTAL_BYTES: usize = 1024 * 1024;
/// Most text of a shell command looked through for the programs it runs.
const MAX_COMMAND_SCAN_BYTES: usize = 64 * 1024;
/// Most ways one file name in a text is read (see [`Named`]).
const MAX_READINGS: usize = 4;
/// Longest file name taken for one.
const MAX_PATH_BYTES: usize = 1024;

/// How a picture is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
}

/// One encoded picture.
#[derive(PartialEq, Eq)]
pub struct Image {
    format: ImageFormat,
    bytes: Box<[u8]>,
}

impl Image {
    /// The picture in `bytes`, told by its first bytes; `None` for anything but PNG and JPEG and
    /// for one over [`MAX_IMAGE_BYTES`].
    pub fn new(bytes: Vec<u8>) -> Option<Image> {
        if bytes.len() > MAX_IMAGE_BYTES {
            return None;
        }
        let format = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            ImageFormat::Png
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            ImageFormat::Jpeg
        } else {
            return None;
        };
        Some(Image {
            format,
            bytes: bytes.into_boxed_slice(),
        })
    }

    pub fn format(&self) -> ImageFormat {
        self.format
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Image({:?}, {} bytes)", self.format, self.bytes.len())
    }
}

/// A picture as an event carries it: held on the way in, only pointed at once it is in a log.
#[derive(Clone, Debug)]
pub enum ImageRef {
    Held(Arc<Image>),
    Kept(Weak<Image>),
}

impl ImageRef {
    /// The picture, while something still holds it.
    pub fn get(&self) -> Option<Arc<Image>> {
        match self {
            ImageRef::Held(i) => Some(Arc::clone(i)),
            ImageRef::Kept(w) => w.upgrade(),
        }
    }

    /// Lets go of the picture: whoever else holds it decides how long it stays.
    pub fn release(&mut self) {
        if let ImageRef::Held(i) = self {
            *self = ImageRef::Kept(Arc::downgrade(i));
        }
    }
}

impl From<Image> for ImageRef {
    fn from(i: Image) -> Self {
        ImageRef::Held(Arc::new(i))
    }
}

/// A picture that is gone (events read back from JSON carry none).
impl Default for ImageRef {
    fn default() -> Self {
        ImageRef::Kept(Weak::new())
    }
}

impl PartialEq for ImageRef {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

/// Whether `tool` belongs to a Blender MCP server (`mcp__blender__…`, `mcp__blender-mcp__…`, a
/// plugin's or a connector's).
pub fn is_blender_tool(tool: &str) -> bool {
    tool.strip_prefix("mcp__")
        .is_some_and(|rest| rest.to_ascii_lowercase().contains("blender"))
}

/// Whether a shell command runs Blender (`blender -b scene.blend -P build.py`): the program is
/// what counts, not the text, so that `cd blender-site && npx playwright screenshot` is none.
pub fn is_blender_command(command: &str) -> bool {
    let mut end = command.len().min(MAX_COMMAND_SCAN_BYTES);
    while !command.is_char_boundary(end) {
        end -= 1;
    }
    let command = &command[..end];
    // `\"` in quotes is a quote for a Unix shell, and a folder's end for PowerShell.
    [false, true]
        .iter()
        .any(|&escapes| runs_blender(command, escapes, 0, &mut Vec::new()))
}

/// `vars`: the variables that hold Blender's path so far.
fn runs_blender(command: &str, escapes: bool, depth: usize, vars: &mut Vec<String>) -> bool {
    commands(command, escapes)
        .iter()
        .any(|words| starts_blender(words, escapes, depth, vars))
}

/// Whether one simple command starts Blender.
fn starts_blender(words: &[String], escapes: bool, depth: usize, vars: &mut Vec<String>) -> bool {
    let is_blender = |w: &str| is_blender_program(&program_name(w));
    // PowerShell's `$b = "C:/…/blender.exe"` only names it; `$p = Start-Process blender` runs it.
    let mut words = words;
    if let [name, eq, rest @ ..] = words
        && name.starts_with('$')
        && eq == "="
    {
        if let [value] = rest {
            if is_blender(value) {
                vars.push(variable(name));
            }
            return false;
        }
        words = rest;
    }
    let mut declares = false;
    let mut wrapped = false;
    let mut shell = false;
    // `start` and `cmd` take options such as `/wait`.
    let mut dos = false;
    let mut skip = false;
    for w in words {
        if std::mem::take(&mut skip) {
            continue;
        }
        // `X=1 blender`: the program comes after it.
        if let Some((name, value)) = w.split_once('=').filter(|(k, _)| is_variable(k)) {
            if is_blender(value) {
                vars.push(variable(name));
            }
            continue;
        }
        if declares {
            return false;
        }
        if w.starts_with(['$', '%']) {
            return vars.contains(&variable(w));
        }
        // `bash -c "blender -b scene.blend"`; a program's own path may have spaces too.
        if shell && w.contains(char::is_whitespace) {
            let program = w.get(1..3).is_some_and(|c| c == ":\\" || c == ":/")
                && w.to_ascii_lowercase().ends_with(".exe")
                && is_blender(w);
            return program || (depth < 2 && runs_blender(w, escapes, depth + 1, vars));
        }
        if is_blender(w) {
            return true;
        }
        let option = w.to_ascii_lowercase();
        match program_name(w).as_str() {
            "do" | "then" | "else" | "elif" | "if" | "while" | "until" | "!" if !wrapped => {}
            "export" | "set" | "declare" | "local" | "readonly" if !wrapped => declares = true,
            "sudo" | "env" | "nohup" | "time" | "timeout" | "nice" | "exec" | "command"
            | "xvfb-run" | "start-process" | "flatpak" | "snap" | "open" | "call" => {
                wrapped = true;
            }
            "start" => (wrapped, dos) = (true, true),
            "cmd" => (wrapped, shell, dos) = (true, true, true),
            "bash" | "sh" | "zsh" | "powershell" | "pwsh" => (wrapped, shell) = (true, true),
            // A wrapper's own options and values.
            _ if shell
                && matches!(
                    option.as_str(),
                    "-executionpolicy" | "-ep" | "-ex" | "-windowstyle" | "-w"
                ) =>
            {
                skip = true;
            }
            _ if wrapped
                && (w.is_empty()
                    || w == "run"
                    || w.starts_with('-')
                    || w.starts_with(|c: char| c.is_ascii_digit())
                    || (dos
                        && w.strip_prefix('/')
                            .is_some_and(|o| o.chars().all(|c| c.is_ascii_alphanumeric())))) => {}
            _ => return false,
        }
    }
    false
}

/// Whether `k` can be a variable's name before a `=` (PowerShell's with its `$`).
fn is_variable(k: &str) -> bool {
    let k = k.strip_prefix('$').unwrap_or(k);
    !k.is_empty()
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
}

/// The name in `$NAME`, `${NAME}`, `$env:NAME` and `%NAME%`.
fn variable(w: &str) -> String {
    let name = w
        .trim_matches(|c| matches!(c, '$' | '{' | '}' | '%'))
        .to_ascii_lowercase();
    name.strip_prefix("env:").map_or(name.clone(), String::from)
}

/// The simple commands of a shell command line, each as its words, unquoted, without comments
/// and the text given to a program (here-documents). `escapes`: `\"` in quotes is a quote.
fn commands(line: &str, escapes: bool) -> Vec<Vec<String>> {
    let c: Vec<char> = line.chars().collect();
    let mut all: Vec<Vec<String>> = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    // The word that ends the text which starts on the next line.
    let mut here: Option<String> = None;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let next = c.get(i + 1).copied();
        i += 1;
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                let escaped = escapes && q == '"' && ch == '\\' && next == Some('"');
                word.get_or_insert_default()
                    .push(if escaped { '"' } else { ch });
                i += usize::from(escaped);
            }
            continue;
        }
        match ch {
            '#' if word.is_none() => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            // PowerShell's `@'…'@`, whose text starts and ends on lines of their own.
            '@' if matches!(next, Some('"' | '\''))
                && matches!(c.get(i + 1), Some('\n' | '\r')) =>
            {
                let end = [next.unwrap_or('\''), '@'];
                let close =
                    (i + 1..c.len()).find(|&k| c[k - 1] == '\n' && c[k..].starts_with(&end));
                match close {
                    Some(k) => {
                        i = k + 2;
                        word.get_or_insert_default();
                    }
                    None => word.get_or_insert_default().push(ch),
                }
            }
            '<' if next == Some('<') && c.get(i + 1) != Some(&'<') => {
                i += 1;
                if c.get(i) == Some(&'-') {
                    i += 1;
                }
                while matches!(c.get(i), Some(' ' | '\t')) {
                    i += 1;
                }
                let mut end = String::new();
                while let Some(&k) = c.get(i)
                    && !k.is_whitespace()
                    && !matches!(k, ';' | '|' | '&' | '>' | ')')
                {
                    if !matches!(k, '"' | '\'' | '\\') {
                        end.push(k);
                    }
                    i += 1;
                }
                // What a shell is given are commands.
                let shell = all
                    .last()
                    .and_then(|w| w.first())
                    .is_some_and(|w| matches!(program_name(w).as_str(), "bash" | "sh" | "zsh"));
                here = Some(end).filter(|e| !e.is_empty() && !shell);
            }
            '"' | '\'' => {
                quote = Some(ch);
                word.get_or_insert_default();
            }
            '\\' if next == Some(' ') => {
                i += 1;
                word.get_or_insert_default().push(' ');
            }
            // `${NAME}`.
            '{' if word.as_deref().is_some_and(|w| w.ends_with('$')) => {
                while i < c.len() && c[i] != '}' && !c[i].is_whitespace() {
                    word.get_or_insert_default().push(c[i]);
                    i += 1;
                }
                i += usize::from(c.get(i) == Some(&'}'));
            }
            '\n' | ';' | '|' | '&' | '(' | ')' | '{' | '}' => {
                if let (Some(w), Some(words)) = (word.take(), all.last_mut()) {
                    words.push(w);
                }
                all.push(Vec::new());
                if ch == '\n'
                    && let Some(end) = here.take()
                {
                    i = after_here(&c, i, &end);
                }
            }
            _ if ch.is_whitespace() => {
                if let (Some(w), Some(words)) = (word.take(), all.last_mut()) {
                    words.push(w);
                }
            }
            _ => word.get_or_insert_default().push(ch),
        }
    }
    if let (Some(w), Some(words)) = (word, all.last_mut()) {
        words.push(w);
    }
    all
}

/// Where the line after the one that is `end` starts, from the line at `from`; `from` when there
/// is none (then it was no here-document).
fn after_here(c: &[char], from: usize, end: &str) -> usize {
    let mut at = from;
    while at < c.len() {
        let stop = (at..c.len()).find(|&k| c[k] == '\n').unwrap_or(c.len());
        let line: String = c[at..stop].iter().collect();
        if line.trim() == end {
            return (stop + 1).min(c.len());
        }
        at = stop + 1;
    }
    from
}

/// The name of the program `word` starts, in lower case, without its folder and `.exe`.
fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    [".exe", ".appimage", ".app"]
        .iter()
        .find_map(|e| name.strip_suffix(e))
        .map_or_else(|| name.clone(), str::to_string)
}

/// `blender`, its launchers, and one named with its version (`blender-5.1`, `blender4.2`).
fn is_blender_program(name: &str) -> bool {
    if name == "org.blender.blender" {
        return true;
    }
    name.strip_prefix("blender").is_some_and(|rest| {
        matches!(rest, "" | "-launcher" | "-softwaregl")
            || rest
                .strip_prefix(['-', '_', '.'])
                .unwrap_or(rest)
                .starts_with(|c: char| c.is_ascii_digit())
    })
}

/// Whether `item` of a tool's result is a picture (Codex calls it `input_image`).
fn is_image_item(item: &Value) -> bool {
    matches!(
        item.get("type").and_then(Value::as_str),
        Some("image" | "input_image")
    )
}

/// The pictures in a tool's result, in order (at most [`MAX_PER_CALL`]): MCP items
/// (`{type:"image", data, mimeType}`), the Claude API's (`{type:"image", source:{data}}`),
/// Claude Code's `Read` of an image (`{type:"image", file:{base64}}`) and Codex's
/// (`{type:"input_image", image_url:"data:…"}`).
pub fn from_result(result: &Value) -> Vec<Image> {
    let items = match result {
        Value::Array(a) => a.as_slice(),
        Value::Object(o) => match o.get("content").and_then(Value::as_array) {
            Some(a) => a.as_slice(),
            None => std::slice::from_ref(result),
        },
        _ => return Vec::new(),
    };
    items
        .iter()
        .filter(|i| is_image_item(i))
        .filter_map(|i| {
            i.get("data")
                .or_else(|| i.get("source")?.get("data"))
                .or_else(|| i.get("file")?.get("base64"))
                .or_else(|| i.get("image_url"))
                .and_then(Value::as_str)
        })
        .filter_map(base64)
        .filter_map(Image::new)
        .take(MAX_PER_CALL)
        .collect()
}

/// Takes the picture items out of a tool's result (so that the rest of it can be cut to size),
/// at most [`MAX_PER_CALL`], each no larger than a picture that is shown; the others are dropped.
/// [`put_back`] returns them.
pub fn take_items(result: &mut Value) -> Vec<Value> {
    let Some(items) = items_mut(result) else {
        return Vec::new();
    };
    let mut taken = Vec::new();
    items.retain_mut(|i| {
        if !is_image_item(i) {
            return true;
        }
        if taken.len() < MAX_PER_CALL && crate::normalize::json_len(i) <= MAX_ENCODED_BYTES {
            taken.push(i.take());
        }
        false
    });
    taken
}

/// Returns what [`take_items`] took.
pub fn put_back(result: &mut Value, taken: Vec<Value>) {
    if taken.is_empty() {
        return;
    }
    match items_mut(result) {
        Some(items) => items.extend(taken),
        None => *result = Value::Array(taken),
    }
}

fn items_mut(result: &mut Value) -> Option<&mut Vec<Value>> {
    match result {
        Value::Array(a) => Some(a),
        Value::Object(o) => o.get_mut("content")?.as_array_mut(),
        _ => None,
    }
}

/// Largest picture item, in base64.
const MAX_ENCODED_BYTES: usize = MAX_IMAGE_BYTES / 3 * 4 + 4096;

/// One image file named in a text, in the ways it can be read, the likeliest first. A name
/// without quotes may start at any of the paths before its extension: in
/// `blender -b C:/a.blend -- C:/out/r.png` the longest reading is no file, the last one is.
pub type Named = Vec<String>;

/// The absolute paths of image files named in the strings of `v` (a call's arguments, code
/// included, or its result), each once, at most [`MAX_PER_CALL`]; the last ones named win, since
/// scripts set up first and save last.
pub fn paths_in(v: &Value) -> Vec<Named> {
    let (mut out, mut left) = (Vec::new(), MAX_SCAN_TOTAL_BYTES);
    collect(v, 0, &mut left, &mut out);
    out
}

/// The image files a call names in its `input` and then its `result`, each once, the last
/// [`MAX_PER_CALL`].
pub fn paths_of_call(mut input: Vec<Named>, result: &Value) -> Vec<Named> {
    for n in paths_in(result) {
        add(&mut input, n);
    }
    input
}

/// Adds `n` as the last one named.
fn add(out: &mut Vec<Named>, n: Named) {
    out.retain(|o| *o != n);
    if out.len() >= MAX_PER_CALL {
        out.remove(0);
    }
    out.push(n);
}

fn collect(v: &Value, depth: usize, left: &mut usize, out: &mut Vec<Named>) {
    match v {
        Value::String(s) => {
            let text = tail(s, MAX_SCAN_BYTES.min(*left));
            *left -= text.len();
            paths_in_text(text, out);
        }
        Value::Array(a) if depth < 6 => a.iter().for_each(|v| collect(v, depth + 1, left, out)),
        // The picture itself is no text to look through.
        Value::Object(o) if depth < 6 && !is_image_item(v) => {
            o.values().for_each(|v| collect(v, depth + 1, left, out));
        }
        _ => {}
    }
}

/// `text` cut at what ends a name. An apostrophe between two letters is a name's own (`O'Brien`).
fn parts(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut from, mut before) = (0, ' ');
    let mut it = text.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let own = c == '\''
            && before.is_alphanumeric()
            && it.peek().is_some_and(|(_, n)| n.is_alphanumeric());
        let cuts = matches!(
            c,
            '"' | '\'' | '`' | '\n' | '\r' | '<' | '>' | '|' | '*' | '?'
        );
        if cuts && !own {
            out.push(&text[from..i]);
            from = i + c.len_utf8();
        }
        before = c;
    }
    out.push(&text[from..]);
    out
}

/// Adds the image files `text` names, in one pass over it.
fn paths_in_text(text: &str, out: &mut Vec<Named>) {
    // A name ends where its quotes, its line or its bracket do; without any, at its extension.
    for part in parts(text) {
        let b = part.as_bytes();
        // Where a path may start, since the last name ended: the first, and the last few.
        let mut starts: Vec<usize> = Vec::new();
        let mut fresh = true;
        let mut i = 0;
        while i < b.len() {
            if starts_path(b, i, fresh) {
                if starts.len() == MAX_READINGS {
                    starts.remove(1);
                }
                starts.push(i);
            }
            fresh = false;
            let Some(len) = image_extension(&b[i..]).filter(|_| !starts.is_empty()) else {
                i += 1;
                continue;
            };
            i += len;
            fresh = true;
            let named: Named = starts
                .drain(..)
                // Python and JSON source write `\` twice.
                .map(|s| part[s..i].replace("\\\\", "\\"))
                .filter(|p| p.len() <= MAX_PATH_BYTES && is_plain_local_path(p))
                .collect();
            if !named.is_empty() {
                add(out, named);
            }
        }
    }
}

/// Whether an absolute path can start at `i` (`fresh`: nothing before it counts).
fn starts_path(b: &[u8], i: usize, fresh: bool) -> bool {
    let before = if fresh || i == 0 { b' ' } else { b[i - 1] };
    let drive = b[i].is_ascii_alphabetic()
        && b.get(i + 1) == Some(&b':')
        && matches!(b.get(i + 2), Some(b'/' | b'\\'))
        && !before.is_ascii_alphanumeric();
    // `//x` is a path relative to the .blend file, and `a/b` no absolute one.
    let root = !cfg!(windows)
        && b[i] == b'/'
        && b.get(i + 1) != Some(&b'/')
        && matches!(before, b' ' | b'\t' | b'=' | b'(' | b':' | b',');
    drive || root
}

/// The length of the image extension `b` starts with, when a word ends after it.
fn image_extension(b: &[u8]) -> Option<usize> {
    if b.first() != Some(&b'.') {
        return None;
    }
    ["png", "jpg", "jpeg"].iter().find_map(|e| {
        let end = 1 + e.len();
        let same = b.get(1..end)?.eq_ignore_ascii_case(e.as_bytes());
        // A letter outside ASCII goes on with the word too.
        let goes_on = b
            .get(end)
            .is_some_and(|c| c.is_ascii_alphanumeric() || !c.is_ascii());
        (same && !goes_on).then_some(end)
    })
}

/// The last `most` bytes of `s`, on a character: what was saved is said at the end.
fn tail(s: &str, most: usize) -> &str {
    let mut at = s.len().saturating_sub(most);
    while !s.is_char_boundary(at) {
        at += 1;
    }
    &s[at..]
}

/// Whether two paths name the same file, as they are written: `\` or `/`, and on Windows and
/// macOS in any case.
pub fn same_path(a: &str, b: &str) -> bool {
    let plain = |s: &str| {
        let s = s.replace('\\', "/");
        if cfg!(any(windows, target_os = "macos")) {
            s.to_lowercase()
        } else {
            s
        }
    };
    plain(a) == plain(b)
}

/// Decodes standard base64 (padding optional, line breaks skipped); `None` when it is not, or
/// decodes to more than [`MAX_IMAGE_BYTES`].
fn base64(s: &str) -> Option<Vec<u8>> {
    // A data URL's own head.
    let s = match s.strip_prefix("data:") {
        Some(rest) => rest.split_once(',')?.1,
        None => s,
    };
    if s.len() / 4 * 3 > MAX_IMAGE_BYTES + MAX_IMAGE_BYTES / 16 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 3);
    let (mut acc, mut bits) = (0_u32, 0_u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            b'\r' | b'\n' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A 1 x 1 PNG.
    const DOT: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    #[test]
    fn base64_decodes() {
        assert_eq!(base64("aGVsbG8="), Some(b"hello".to_vec()));
        assert_eq!(base64("aGVs\r\nbG8"), Some(b"hello".to_vec()));
        assert_eq!(base64("data:image/png;base64,aGk="), Some(b"hi".to_vec()));
        assert_eq!(base64(""), Some(vec![]));
        assert_eq!(base64("a b"), None);
        assert_eq!(base64("data:nothing"), None);
        assert_eq!(base64(&"A".repeat(MAX_IMAGE_BYTES * 2)), None);
    }

    #[test]
    fn pictures_in_results_of_every_shape() {
        let mcp = json!({"content": [{"type": "text", "text": "ok"},
            {"type": "image", "data": DOT, "mimeType": "image/png"}]});
        let bare = json!([{"type": "image", "data": DOT}]);
        let api = json!([{"type": "image", "source": {"type": "base64", "data": DOT}}]);
        let read = json!({"type": "image", "file": {"base64": DOT, "type": "image/png"}});
        for r in [mcp, bare, api, read] {
            let got = from_result(&r);
            assert_eq!(got.len(), 1, "{r}");
            assert_eq!(got[0].format(), ImageFormat::Png);
        }
        for r in [
            json!("text"),
            json!(null),
            json!({"content": []}),
            json!([{"type": "image"}]),
            json!([{"type": "image", "data": "bm90IGFuIGltYWdl"}]),
            json!([{"type": "image", "data": 7}]),
        ] {
            assert!(from_result(&r).is_empty(), "{r}");
        }
        let many = Value::Array(vec![json!({"type": "image", "data": DOT}); 9]);
        assert_eq!(from_result(&many).len(), MAX_PER_CALL);
    }

    #[test]
    fn only_png_and_jpeg() {
        assert!(Image::new(b"GIF89a".to_vec()).is_none());
        assert!(Image::new(Vec::new()).is_none());
        let j = Image::new(vec![0xff, 0xd8, 0xff, 0xe0]).expect("jpeg");
        assert_eq!(j.format(), ImageFormat::Jpeg);
        let mut big = b"\x89PNG\r\n\x1a\n".to_vec();
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(Image::new(big).is_none());
    }

    #[test]
    #[cfg(windows)]
    fn paths_named_in_code_and_results() {
        let paths_in = |v: &Value| super::paths_in(v).concat();
        let code = json!({"code": "import bpy\nbpy.context.scene.render.filepath = \"C:\\\\out\\\\sky line.png\"\nbpy.ops.render.render(write_still=True)"});
        assert_eq!(paths_in(&code), ["C:\\out\\sky line.png"]);
        assert_eq!(
            paths_in(&json!({"stdout": "Fra:1 Mem:9M\nSaved: 'C:/out/a.JPG'\n Time: 00:01"})),
            ["C:/out/a.JPG"]
        );
        assert_eq!(
            paths_in(&json!([{"type": "text", "text": "Wrote C:/a/1.png and D:\\b\\2.jpeg."}])),
            ["C:/a/1.png", "D:\\b\\2.jpeg"]
        );
        // The same one once, and the last ones when there are many.
        let many: String = (0..9)
            .map(|i| format!("C:/r/{i}.png\nC:/r/0.png\n"))
            .collect();
        let got = paths_in(&json!(many));
        assert_eq!(got.len(), MAX_PER_CALL);
        assert_eq!(got.last().map(String::as_str), Some("C:/r/0.png"));
    }

    #[test]
    #[cfg(windows)]
    fn a_name_without_quotes_is_read_every_way() {
        let line = json!("blender -b C:/p/scene.blend -P C:/p/b.py -- C:/out/r.png > log.txt");
        assert_eq!(
            paths_in(&line),
            [[
                "C:/p/scene.blend -P C:/p/b.py -- C:/out/r.png",
                "C:/p/b.py -- C:/out/r.png",
                "C:/out/r.png",
            ]]
        );
        let said = json!("Rendered C:/p/a.blend to C:/out/r 1.png and C:/out/r 2.png.");
        let got = paths_in(&said);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].last().map(String::as_str), Some("C:/out/r 1.png"));
        assert_eq!(got[1], ["C:/out/r 2.png"]);
        // Many starts and no end, and many names, in one long line: one pass each.
        let begun = std::time::Instant::now();
        assert!(paths_in(&json!("C:/a ".repeat(200_000))).is_empty());
        assert_eq!(
            paths_in(&json!(vec!["C:/a.jpg ".repeat(100_000); 40])).len(),
            1
        );
        assert!(begun.elapsed().as_secs() < 5, "{:?}", begun.elapsed());
    }

    #[test]
    fn picture_items_travel_apart_from_a_result_cut_to_size() {
        let shot =
            json!({"type": "input_image", "image_url": format!("data:image/png;base64,{DOT}")});
        let text = json!({"type": "text", "text": "ok"});
        for mut r in [
            json!([shot, text]),
            json!({"content": [text, shot], "isError": false}),
        ] {
            assert_eq!(from_result(&r).len(), 1);
            let taken = take_items(&mut r);
            assert_eq!(taken.len(), 1);
            assert!(from_result(&r).is_empty());
            put_back(&mut r, taken);
            assert_eq!(from_result(&r).len(), 1, "{r}");
        }
        assert!(take_items(&mut json!("text")).is_empty());
    }

    #[test]
    fn the_same_file_in_other_words() {
        assert!(same_path("C:\\out\\a.png", "C:/out/a.png"));
        assert!(!same_path("C:/out/a.png", "C:/out/b.png"));
        assert_eq!(
            same_path("/a/B.png", "/a/b.png"),
            cfg!(any(windows, target_os = "macos"))
        );
    }

    #[test]
    fn what_is_no_local_picture_path() {
        for t in [
            "//render.png",
            "render.png",
            "\\\\host\\share\\x.png",
            "https://example.com/a.png",
            "C:/x.pngx",
            "C:/scene.blend",
            "C:",
            "",
            "é.png C:é",
        ] {
            assert!(paths_in(&json!(t)).is_empty(), "{t}");
        }
        // The picture's own data is not looked through.
        assert!(paths_in(&json!({"type": "image", "data": "C:/a.png"})).is_empty());
    }

    #[test]
    fn blender_calls() {
        for t in [
            "mcp__blender__execute_blender_code",
            "mcp__Blender_Lab__get_screenshot",
            "mcp__plugin_x_blender__run",
        ] {
            assert!(is_blender_tool(t), "{t}");
        }
        for t in ["Read", "blender", "mcp__browser__screenshot", "Bash"] {
            assert!(!is_blender_tool(t), "{t}");
        }
        for c in [
            "blender -b scene.blend -P build.py",
            "\"C:/Blender/blender.exe\" -b -P x.py",
            "& 'C:\\Program Files\\Blender Foundation\\Blender 5.1\\blender.exe' -b",
            "cd /w && DISPLAY=:1 xvfb-run -a blender -b x.blend",
            "timeout 60 blender-4.2 -b",
            "/Applications/Blender.app/Contents/MacOS/Blender -b x.blend",
            "/opt/My\\ Apps/blender -b",
            "flatpak run org.blender.Blender -b",
            "open -a Blender",
            "$p = Start-Process -FilePath blender-launcher.exe -Wait",
            "bash -c 'cd x; blender -b y.blend'",
            "echo x | tee y\nblender --version",
        ] {
            assert!(is_blender_command(c), "{c}");
        }
        for c in [
            "npm test",
            "",
            "cd C:/work/blender-site && npx playwright screenshot https://x.y C:/shots/inbox.png",
            "grep -rn blender src",
            "git commit -m \"blender docs\"",
            "git commit -m 'run; blender'",
            "python blender_tools.py",
            "blender-site/run.sh",
            "blenderize x",
            "bash build.sh blender",
        ] {
            assert!(!is_blender_command(c), "{c}");
        }
    }

    #[test]
    fn blender_is_found_in_scripts_loops_and_variables() {
        for c in [
            "cat > build.py <<'EOF'\n# don't clear the scene\nimport bpy\nEOF\nblender -b -P build.py",
            "# don't\nblender -b x.blend",
            "@'\nit isn't\n'@ | Set-Content b.py\nblender -b -P b.py",
            "powershell -Command \"& \\\"C:\\Program Files\\Blender Foundation\\Blender 5.1\\blender.exe\\\" -b x.blend\"",
            "powershell -NoProfile -ExecutionPolicy Bypass -Command \"blender -b x.blend\"",
            "for f in a b; do blender -b $f.blend -P render.py; done",
            "if [ -f x ]; then blender -b x.blend; fi",
            "! blender -b x",
            "start /wait blender -b x.blend",
            "cmd /c start /wait blender -b x.blend",
            "cmd /c \"C:\\Program Files\\Blender\\blender.exe\" -b x.blend",
            "BLENDER=/opt/blender/blender\n\"$BLENDER\" -b x",
            "export B=/opt/blender-4.2/blender; ${B} -b x",
            "$b = \"C:\\Program Files\\Blender\\blender.exe\"; & $b -b x.blend",
            "$p = Start-Process blender -PassThru",
            "$out = blender -b x.blend",
            "bash <<EOF\nblender -b x\nEOF",
            "cd \"C:\\work\\\"; blender -b x",
            "echo $((1<<2))\nblender -b x",
            "out=$(blender -b x)",
        ] {
            assert!(is_blender_command(c), "{c}");
            // Cut anywhere (it is, when long), and with other letters: no panic, no endless loop.
            for (i, _) in c.char_indices() {
                is_blender_command(&c[..i]);
                is_blender_command(&c[i..].replace('b', "é"));
            }
        }
        for c in [
            "PROJECT_DIR=C:/work/blender npx playwright screenshot https://a.example C:/shots/a.png",
            "$d = \"C:/work/blender\"; npx playwright screenshot a C:/shots/a.png",
            "bash -c \"ls C:/work/blender\"",
            "export B=/opt/blender; ls $B",
            "cat > notes.md <<EOF\nblender -b x\nEOF\nnpx playwright screenshot",
            "# blender -b x\nls",
            "for blender in a b; do echo $blender; done",
            "if grep -q blender x; then ls; fi",
            "${",
            "<<",
            "@'",
            "cat <<EOF",
        ] {
            assert!(!is_blender_command(c), "{c}");
        }
    }

    #[test]
    fn an_apostrophe_in_a_folders_name_is_kept() {
        let of = |t: &str| paths_in(&Value::String(t.into()));
        assert_eq!(
            of("Saved: 'C:/Users/O'Brien/r.png'"),
            [vec!["C:/Users/O'Brien/r.png".to_string()]]
        );
        assert_eq!(
            of("p = r'C:/out/a.png'; q = 'C:/out/b.png'"),
            [
                vec!["C:/out/a.png".to_string()],
                vec!["C:/out/b.png".to_string()]
            ]
        );
    }

    #[test]
    fn a_released_picture_lasts_as_long_as_its_holder() {
        let mut r: ImageRef = Image::new(vec![0xff, 0xd8, 0xff]).expect("jpeg").into();
        let held = r.get().expect("held");
        r.release();
        assert!(r.get().is_some());
        drop(held);
        assert!(r.get().is_none());
        assert_eq!(r, ImageRef::default());
    }
}
