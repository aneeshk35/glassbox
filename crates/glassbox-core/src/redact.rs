//! Masks secrets in the text GlassBox shows, so a screen share does not leak them.
//!
//! What is masked:
//!
//! * API keys and tokens of well-known shapes: Anthropic (`sk-ant-`), OpenAI (`sk-`), GitHub
//!   (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`), GitLab (`glpat-`), AWS access key
//!   ids (`AKIA`, `ASIA`), Slack (`xoxb-` and the like), Google (`AIza`), Stripe (`sk_live_`,
//!   `rk_live_`, `sk_test_`, `rk_test_`), npm (`npm_`), Hugging Face (`hf_`) and JWTs (`eyJ...`).
//!   The well-known prefix stays, so the masked shape is still readable (`ghp_•••`).
//! * `Bearer` and `Basic` credentials (`Authorization: Bearer •••`).
//! * The body of a PEM private key block (`-----BEGIN ... PRIVATE KEY-----`); its line breaks stay.
//! * Passwords in URLs (`postgres://user:•••@host`).
//! * The value of a `KEY=VALUE` / `key: value` pair whose key looks secret (`TOKEN`, `SECRET`,
//!   `PASSWORD`, `PASSWD`, `API_KEY`, `PRIVATE_KEY`, `ACCESS_KEY`, `CREDENTIAL`, ...), in env
//!   files, shell commands, JSON, YAML and code alike, when the value looks like one: a value
//!   that reads as code (a call, an index, a member or item path, a variable reference, `true`, a
//!   number) is left alone. An upper-case key set with a tight `=` (`API_KEY=abc`, in an env
//!   file, a shell command, a diff or a `--from-literal=KEY=value` flag) has its value taken
//!   whatever it is, unless the key is a member (`cfg.API_KEY=`, `self->TOKEN=`), a keyword
//!   argument set to a variable (`f(SECRET_KEY=secret_key)`), or the value is a code path (taken
//!   all the same after another assignment, `X=1 API_KEY=a.b`, or a `--flag=`; a dotted token
//!   such as `SG.<id>.<key>` is no path). So has an upper-case `KEY: value` alone on its line
//!   (compose, Kubernetes, a workflow's `env:`) and a variable set by Windows' `setx KEY value`
//!   or `SetEnvironmentVariable("KEY", "value")`. A spaced `KEY = value` (code style) has it
//!   taken only when it is quoted, looks random or starts its line (`const API_KEY =
//!   process.env.API_KEY` stays).
//! * Every value of a `.env` file ([`is_env_file`]), when that file is written, edited or shown.
//!
//! [`crate::normalize::Normalizer::normalize`] applies it to every event it makes
//! ([`redact_event`]), on the ingest thread: the model, and so every panel, the HUD and replays,
//! only ever hold the masked text. Chat titles and first prompts read from transcripts, Codex
//! chat names and the prompts the chat list shows are masked where they are read
//! ([`redact_title`]), so the watch list saves them masked. It is on by default; [`set_enabled`]
//! (the app's `[privacy] redact_secrets`) turns it off for the events that arrive afterwards.
//!
//! The scan is linear in the text and allocates nothing when nothing matches. It is a heuristic:
//! a secret with no recognisable shape and no telling key (a bare password in a prompt) is not
//! found, and a token split across two streamed assistant-text batches is not either.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

use crate::event::{EventKind, ToolDetail, WebLink};

/// What a secret is replaced with.
pub const MASK: &str = "•••";
/// The masking character (a masked value contains it, so it is never masked twice).
const MASK_CHAR: char = '•';

/// Longest value looked at for a `key = value` pair; a longer one is not taken for a secret.
const MAX_VALUE_BYTES: usize = 1024;
/// Longest key looked at for a `key = value` pair.
const MAX_KEY_BYTES: usize = 64;
/// Longest user info (`user:password`) looked at in a URL.
const MAX_USERINFO_BYTES: usize = 256;
/// Longest JWT segment looked at.
const MAX_JWT_SEGMENT: usize = 16 * 1024;

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Whether events are redacted (on unless [`set_enabled`] turned it off).
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Turns redaction on or off for every event normalised from now on (process-wide).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// A chat's title or prompt as GlassBox lists it and saves it with the watch list (a transcript's
/// title or first prompt, a Codex chat's name, the last prompt of a chat seen): masked as
/// [`redact`] does unless [`set_enabled`] turned redaction off. Masked before it is clipped, so
/// a token the clip would cut short is still found.
pub fn redact_title(title: &str) -> Cow<'_, str> {
    if enabled() {
        redact(title)
    } else {
        Cow::Borrowed(title)
    }
}

// -------------------------------------------------------------------------------------------------
// Events
// -------------------------------------------------------------------------------------------------

/// Masks the secrets in one event's text. `env_context`: the event belongs to a tool call that
/// reads or shows a `.env` file ([`payload_touches_env_file`]), so its output is masked as one.
pub fn redact_event(kind: &mut EventKind, env_context: bool) {
    match kind {
        EventKind::UserPrompt { text }
        | EventKind::AssistantText { text, .. }
        | EventKind::Status { text, .. }
        | EventKind::Attention { text, .. } => redact_string(text),
        EventKind::ToolStart { summary, input, .. } => {
            redact_string(summary);
            let env = env_context || value_names_env_file(input);
            redact_value(input, env);
        }
        EventKind::ToolEnd {
            output_preview,
            detail,
            ..
        } => {
            redact_output(output_preview, env_context);
            if let Some(d) = detail {
                // Shared with the model like a write's content: mask a copy and swap it in only
                // when something was masked.
                let mut copy = ToolDetail::clone(d);
                if redact_detail(&mut copy) {
                    *d = Arc::new(copy);
                }
            }
        }
        EventKind::FileWrite { path, content, .. } => {
            // The content is shared (one copy for every model that keeps it): a masked copy is
            // swapped in only when something was masked.
            let masked = if is_env_file(path) {
                redact_env_snippet(content)
            } else {
                redact(content)
            };
            if let Cow::Owned(text) = masked {
                *content = text.into();
            }
        }
        EventKind::FileEdit { path, edits, .. } => {
            let env = is_env_file(path);
            for e in edits {
                redact_snippet(&mut e.old, env);
                redact_snippet(&mut e.new, env);
            }
        }
        EventKind::Command {
            command,
            description,
            ..
        } => {
            redact_string(command);
            if let Some(d) = description {
                redact_string(d);
            }
        }
        EventKind::CommandOutput { stdout, stderr, .. } => {
            redact_output(stdout, env_context);
            redact_output(stderr, env_context);
        }
        EventKind::McpMessage { summary, .. } => redact_string(summary),
        EventKind::Picture { file, .. } => {
            if let Some(f) = file {
                redact_string(f);
            }
        }
        EventKind::SessionStart { .. }
        | EventKind::SessionEnd { .. }
        | EventKind::Resumed
        | EventKind::Scene { .. }
        | EventKind::SubagentStart { .. }
        | EventKind::SubagentStop { .. }
        | EventKind::Usage { .. }
        | EventKind::PreviewUpdate { .. }
        | EventKind::TurnEnd { .. }
        | EventKind::Reset => {}
    }
}

/// Masks the secrets in every string of a research tool's result (URLs with their passwords and
/// `?access_token=` parameters, queries, prompts, answers, link titles, browser steps, errors).
/// Returns whether anything was masked.
fn redact_detail(d: &mut ToolDetail) -> bool {
    let mut changed = false;
    let mut m = |s: &mut String| changed |= redact_in_place(s);
    let links = |l: &mut [WebLink], m: &mut dyn FnMut(&mut String)| {
        for link in l {
            m(&mut link.title);
            m(&mut link.url);
        }
    };
    match d {
        ToolDetail::Search(s) => {
            m(&mut s.query);
            m(&mut s.summary);
            links(&mut s.links, &mut m);
            if let Some(e) = &mut s.error {
                m(e);
            }
        }
        ToolDetail::Fetch(f) => {
            m(&mut f.url);
            m(&mut f.prompt);
            m(&mut f.answer);
            if let Some(r) = &mut f.redirect_to {
                m(r);
            }
            if let Some(e) = &mut f.error {
                m(e);
            }
        }
        ToolDetail::Browse(b) => {
            for step in &mut b.steps {
                m(&mut step.target);
                m(&mut step.excerpt);
                links(&mut step.links, &mut m);
            }
            if let Some(e) = &mut b.error {
                m(e);
            }
        }
        // An agent id and a status word.
        ToolDetail::Agent(_) => {}
    }
    changed
}

/// [`redact`] in place; whether anything was masked.
fn redact_in_place(s: &mut String) -> bool {
    match redact(s) {
        Cow::Borrowed(_) => false,
        Cow::Owned(r) => {
            *s = r;
            true
        }
    }
}

/// Whether a hook payload's tool call reads, writes or prints a `.env` file: its input names
/// one as its path, or its shell command mentions one (`cat .env`).
pub fn payload_touches_env_file(payload: &Value) -> bool {
    let Some(input) = payload.get("tool_input") else {
        return false;
    };
    if value_names_env_file(input) {
        return true;
    }
    match input.get("command").or_else(|| input.get("cmd")) {
        Some(Value::String(c)) => mentions_env_file(c),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_str)
            .any(mentions_env_file),
        _ => false,
    }
}

/// Whether a tool input's path field names a `.env` file.
fn value_names_env_file(input: &Value) -> bool {
    ["file_path", "path", "filePath", "notebook_path"]
        .iter()
        .any(|k| {
            input
                .get(k)
                .and_then(Value::as_str)
                .is_some_and(is_env_file)
        })
}

/// The keys of a tool input or result that hold a piece of the file's content (`Write`'s
/// `content`, `Edit`'s `old_string` / `new_string`, a file read's `content`, an edit result's
/// `originalFile` and its patch's `lines`).
const CONTENT_KEYS: [&str; 12] = [
    "content",
    "old_string",
    "new_string",
    "old_str",
    "new_str",
    "file_text",
    "new_source",
    "oldString",
    "newString",
    "originalFile",
    "lines",
    "structuredPatch",
];

/// How [`redact_value`] masks a string.
#[derive(Clone, Copy)]
enum Mode {
    Text,
    /// Output that shows a `.env` file ([`redact_env_file`]).
    Env,
    /// A piece of a `.env` file's content ([`redact_env_snippet`]).
    EnvContent,
}

/// Masks the strings of a JSON value in place. In an object, the string value of a key that
/// looks secret (`"password": "..."`) is masked whole. `env`: masked as `.env` file content, and
/// the file's content itself (`content`, `old_string`, `new_string`...) as
/// [`redact_env_snippet`] does.
pub fn redact_value(v: &mut Value, env: bool) {
    redact_value_as(v, if env { Mode::Env } else { Mode::Text });
}

fn redact_value_as(v: &mut Value, mode: Mode) {
    match v {
        Value::String(s) => match mode {
            Mode::Text => redact_string(s),
            Mode::Env => redact_env_string(s),
            Mode::EnvContent => redact_snippet(s, true),
        },
        Value::Array(a) => a.iter_mut().for_each(|x| redact_value_as(x, mode)),
        Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if let Value::String(s) = x
                    && secret_key(k.as_bytes())
                    && value_is_secret(s, true, true)
                {
                    *s = MASK.to_string();
                } else {
                    // Under a content key, an object is a content block or a patch hunk
                    // (`{"type": "text", "text": ...}`, `{"oldStart": 1, "lines": [...]}`): its
                    // own content (a block's `text`, an embedded resource's `text` or base64
                    // `blob`) is file content, its other fields are not.
                    let content = CONTENT_KEYS.contains(&k.as_str())
                        || (matches!(mode, Mode::EnvContent)
                            && matches!(k.as_str(), "text" | "blob" | "resource"));
                    let inner = match mode {
                        Mode::Text => Mode::Text,
                        Mode::Env | Mode::EnvContent if content => Mode::EnvContent,
                        Mode::Env | Mode::EnvContent => Mode::Env,
                    };
                    redact_value_as(x, inner);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// [`redact`] in place.
pub fn redact_string(s: &mut String) {
    redact_in_place(s);
}

/// [`redact_env_file`] in place.
pub fn redact_env_string(s: &mut String) {
    if let Cow::Owned(r) = redact_env_file(s) {
        *s = r;
    }
}

fn redact_output(s: &mut String, env: bool) {
    if env {
        redact_env_string(s);
    } else {
        redact_string(s);
    }
}

/// A piece of a file's content in place: a `.env` file's (`env`) as [`redact_env_snippet`]
/// does, another's as [`redact`] does.
fn redact_snippet(s: &mut String, env: bool) {
    if !env {
        redact_string(s);
    } else if let Cow::Owned(r) = redact_env_snippet(s) {
        *s = r;
    }
}

// -------------------------------------------------------------------------------------------------
// Text
// -------------------------------------------------------------------------------------------------

/// `text` with its secrets masked (borrowed back when there are none).
pub fn redact(text: &str) -> Cow<'_, str> {
    match mask_pem(text) {
        Cow::Borrowed(t) => scan(t),
        Cow::Owned(s) => Cow::Owned(scan(&s).into_owned()),
    }
}

/// `text` as the content of a `.env` file: every `KEY=VALUE` line's value is masked (comments
/// and blank lines stay), then the rest as [`redact`] does. A quoted value left open on its line
/// (a multi-line private key) is masked line by line up to its closing quote, the next
/// `KEY=VALUE` line or 32 lines, whichever comes first. Line-number
/// gutters (`cat -n`, an agent's file read) and diff markers before the key are allowed.
pub fn redact_env_file(text: &str) -> Cow<'_, str> {
    mask_env_lines(text, false)
}

/// `text` as a piece of a `.env` file's content (what a write puts in it, an edit's old and new
/// text): as [`redact_env_file`], and a line that is no `KEY=VALUE` entry (a bare value, the
/// rest of a multi-line value) is masked whole too. Comments and blank lines stay.
pub fn redact_env_snippet(text: &str) -> Cow<'_, str> {
    mask_env_lines(text, true)
}

/// [`redact_env_file`] (`bare`: [`redact_env_snippet`]).
fn mask_env_lines(text: &str, bare: bool) -> Cow<'_, str> {
    let b = text.as_bytes();
    let mut p = Patch::new(text);
    let mut start = 0;
    // The quote of a quoted value left open at the end of a line (`KEY="-----BEGIN ...`): the
    // lines up to the one that closes it are the value's, masked whole. A stray quote does not
    // hide what follows: the value ends at the next `KEY=VALUE` line, or after
    // `MAX_OPEN_LINES` lines. A PEM block (`-----BEGIN ...`) has no line limit: it runs to its
    // closing quote or its `-----END` line, so a 4096-bit key is masked to its last line.
    let mut open: Option<u8> = None;
    let mut open_lines = 0;
    let mut pem = false;
    for line in text.split_inclusive('\n') {
        let end = start + line.len();
        if let Some(q) = open {
            if (!pem && open_lines >= MAX_OPEN_LINES) || env_assignment_line(b, start, end) {
                open = None;
            } else {
                open_lines += 1;
                let (s, e) = line_body(b, start, end);
                if closing_quote(&b[s..e], q).is_some() || (pem && text[s..e].contains("-----END"))
                {
                    open = None;
                }
                if s < e && !text[s..e].contains(MASK_CHAR) {
                    p.mask(s, e, 0);
                }
                start = end;
                continue;
            }
        }
        match env_line(b, start, end) {
            EnvLine::Pair(Some((vs, ve))) => {
                if let q @ (b'"' | b'\'') = b[vs]
                    && closing_quote(&b[vs + 1..ve], q).is_none()
                {
                    open = Some(q);
                    open_lines = 0;
                    pem = text[vs + 1..ve].trim_start().starts_with("-----BEGIN");
                }
                p.mask(vs, ve, 0);
            }
            EnvLine::Other(s, e) if bare && !text[s..e].contains(MASK_CHAR) => p.mask(s, e, 0),
            EnvLine::Pair(None) | EnvLine::Other(..) | EnvLine::Blank => {}
        }
        start = end;
    }
    match p.finish() {
        Cow::Borrowed(t) => redact(t),
        Cow::Owned(s) => Cow::Owned(redact(&s).into_owned()),
    }
}

/// Most lines after a quoted `.env` value left open that are taken for the rest of it.
const MAX_OPEN_LINES: usize = 32;

/// Where the quote `q` closes in `s`, a line's text (a `\"` inside double quotes is escaped,
/// except as the line's last two bytes: `"C:\data\"` closes, as dotenv reads it).
fn closing_quote(s: &[u8], q: u8) -> Option<usize> {
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'\\' if q == b'"' && i + 2 == s.len() && s[i + 1] == q => return Some(i + 1),
            b'\\' if q == b'"' => i += 2,
            c if c == q => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Whether `path` names an env file: `.env`, `.env.<anything>` (`.env.local`), or `<name>.env`.
pub fn is_env_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env")
}

/// Whether a shell command mentions a `.env` file (`cat .env`, `type app\.env.local`), not
/// `process.env` or `.envrc`.
pub fn mentions_env_file(text: &str) -> bool {
    let b = text.as_bytes();
    let mut from = 0;
    while let Some(off) = text[from..].find(".env") {
        let s = from + off;
        let e = s + 4;
        let before = s == 0
            || matches!(
                b[s - 1],
                b' ' | b'\t'
                    | b'\n'
                    | b'/'
                    | b'\\'
                    | b'"'
                    | b'\''
                    | b'`'
                    | b'='
                    | b'<'
                    | b'>'
                    | b'('
            );
        let after = b.get(e).is_none_or(|c| !is_word(*c));
        if before && after {
            return true;
        }
        from = e;
    }
    false
}

/// The output being built: the source copied up to each masked range.
struct Patch<'a> {
    src: &'a str,
    out: Option<String>,
    copied: usize,
}

impl<'a> Patch<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            out: None,
            copied: 0,
        }
    }

    /// Masks `start..end`, keeping its first `keep` bytes. Ranges come in order and are char
    /// boundaries.
    fn mask(&mut self, start: usize, end: usize, keep: usize) {
        let out = self
            .out
            .get_or_insert_with(|| String::with_capacity(self.src.len()));
        out.push_str(&self.src[self.copied..start + keep]);
        out.push_str(MASK);
        self.copied = end;
    }

    fn finish(self) -> Cow<'a, str> {
        match self.out {
            None => Cow::Borrowed(self.src),
            Some(mut out) => {
                out.push_str(&self.src[self.copied..]);
                Cow::Owned(out)
            }
        }
    }
}

fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Masks the body of each PEM private key block, line by line (blank lines and the line breaks
/// stay). A block without its `-----END` line is masked to the end of the text.
fn mask_pem(text: &str) -> Cow<'_, str> {
    if !text.contains("PRIVATE KEY") {
        return Cow::Borrowed(text);
    }
    let b = text.as_bytes();
    let mut p = Patch::new(text);
    let mut from = 0;
    while let Some(off) = text[from..].find("-----BEGIN ") {
        let after = from + off + "-----BEGIN ".len();
        let window = &b[after..b.len().min(after + 64)];
        let Some(label_len) = window.windows(5).position(|w| w == b"-----") else {
            from = after;
            continue;
        };
        if !window[..label_len].ends_with(b"PRIVATE KEY")
            && !window[..label_len].ends_with(b"PRIVATE KEY BLOCK")
        {
            from = after;
            continue;
        }
        let body = after + label_len + 5;
        let end = text[body..].find("-----END").map_or(b.len(), |e| body + e);
        let mut s = body;
        for seg in text[body..end].split('\n') {
            let lead = seg.len() - seg.trim_start().len();
            let t = seg.trim();
            if !t.is_empty() && !t.contains(MASK_CHAR) {
                p.mask(s + lead, s + lead + t.len(), 0);
            }
            s += seg.len() + 1;
        }
        if end >= b.len() {
            break;
        }
        from = end + "-----END".len();
    }
    p.finish()
}

/// The main pass: token shapes, `key = value` pairs, `Bearer`/`Basic` credentials and URL
/// passwords.
fn scan(text: &str) -> Cow<'_, str> {
    let b = text.as_bytes();
    let mut p = Patch::new(text);
    // Word starts before these were already looked at (as part of a longer token or key).
    let (mut token_quiet, mut pair_quiet) = (0, 0);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if is_word(c) {
            if i >= token_quiet {
                match token_at(b, i) {
                    Ok((keep, end)) => {
                        p.mask(i, end, keep);
                        i = end;
                        continue;
                    }
                    Err(scanned) => token_quiet = scanned,
                }
            }
            if i >= pair_quiet {
                match pair_at(b, i) {
                    Ok((vs, ve, keep)) => {
                        p.mask(vs, ve, keep);
                        i = ve;
                        continue;
                    }
                    Err(key_end) => pair_quiet = key_end,
                }
            }
            if let Some((vs, ve)) = auth_scheme_at(b, i) {
                p.mask(vs, ve, 0);
                i = ve;
                continue;
            }
            while i < b.len() && is_word(b[i]) {
                i += 1;
            }
            continue;
        }
        if c == b':'
            && b[i + 1..].starts_with(b"//")
            && let Some((ps, pe)) = url_password(b, i + 3)
        {
            p.mask(ps, pe, 0);
            i = pe;
            continue;
        }
        i += 1;
    }
    p.finish()
}

/// Which bytes a token's body may hold.
#[derive(Clone, Copy)]
enum Body {
    /// `[A-Za-z0-9]`
    Alnum,
    /// `[A-Za-z0-9_]`
    Word,
    /// `[A-Za-z0-9_-]`
    Dash,
    /// `[A-Z0-9]`
    Upper,
}

impl Body {
    fn holds(self, c: u8) -> bool {
        match self {
            Body::Alnum => c.is_ascii_alphanumeric(),
            Body::Word => is_word(c),
            Body::Dash => is_word(c) || c == b'-',
            Body::Upper => c.is_ascii_uppercase() || c.is_ascii_digit(),
        }
    }
}

/// A token shape: a fixed prefix, then `min..=max` body bytes.
struct Shape {
    prefix: &'static [u8],
    body: Body,
    min: usize,
    max: usize,
    /// The body must hold a digit and a letter (for prefixes as plain as `sk-`).
    mixed: bool,
}

const fn shape(prefix: &'static [u8], body: Body, min: usize) -> Shape {
    Shape {
        prefix,
        body,
        min,
        max: 4096,
        mixed: false,
    }
}

/// The token shapes, longest prefix first where two share a start.
const SHAPES: &[Shape] = &[
    shape(b"sk-ant-", Body::Dash, 20),
    Shape {
        mixed: true,
        ..shape(b"sk-", Body::Dash, 20)
    },
    shape(b"sk_live_", Body::Alnum, 10),
    shape(b"rk_live_", Body::Alnum, 10),
    shape(b"sk_test_", Body::Alnum, 10),
    shape(b"rk_test_", Body::Alnum, 10),
    shape(b"ghp_", Body::Alnum, 30),
    shape(b"gho_", Body::Alnum, 30),
    shape(b"ghu_", Body::Alnum, 30),
    shape(b"ghs_", Body::Alnum, 30),
    shape(b"ghr_", Body::Alnum, 30),
    shape(b"github_pat_", Body::Word, 30),
    shape(b"glpat-", Body::Dash, 20),
    shape(b"xoxb-", Body::Dash, 10),
    shape(b"xoxp-", Body::Dash, 10),
    shape(b"xoxa-", Body::Dash, 10),
    shape(b"xoxr-", Body::Dash, 10),
    shape(b"xoxs-", Body::Dash, 10),
    shape(b"xoxe-", Body::Dash, 10),
    Shape {
        max: 16,
        ..shape(b"AKIA", Body::Upper, 16)
    },
    Shape {
        max: 16,
        ..shape(b"ASIA", Body::Upper, 16)
    },
    shape(b"AIza", Body::Dash, 30),
    shape(b"npm_", Body::Alnum, 36),
    shape(b"hf_", Body::Alnum, 30),
];

/// A token starting at word start `i`: `Ok((bytes kept, end))`, or `Err(end of what was looked
/// at)` (past `i` when a prefix matched but its body did not fit).
fn token_at(b: &[u8], i: usize) -> Result<(usize, usize), usize> {
    if !matches!(b[i], b's' | b'r' | b'g' | b'x' | b'A' | b'n' | b'h' | b'e') {
        return Err(i);
    }
    let rest = &b[i..];
    if rest.starts_with(b"eyJ") {
        return jwt_at(b, i);
    }
    let mut scanned = i;
    for s in SHAPES {
        if !rest.starts_with(s.prefix) {
            continue;
        }
        let start = i + s.prefix.len();
        let mut end = start;
        while end < b.len() && end - start <= s.max && s.body.holds(b[end]) {
            end += 1;
        }
        let len = end - start;
        let body = &b[start..end];
        let fits = (len >= s.min || (clipped_at(b, end) && len >= 4))
            && len <= s.max
            && b.get(end).is_none_or(|c| !is_word(*c))
            && (!s.mixed
                || (body.iter().any(u8::is_ascii_digit)
                    && body.iter().any(u8::is_ascii_alphabetic)));
        if fits {
            return Ok((s.prefix.len(), end));
        }
        scanned = scanned.max(end);
    }
    Err(scanned)
}

/// Whether the text was cut at `end` (`…`, as previews and summaries are): a token clipped
/// there is masked even though it is shorter than its shape.
fn clipped_at(b: &[u8], end: usize) -> bool {
    b[end..].starts_with("…".as_bytes())
}

/// A JWT (`eyJ<header>.eyJ<payload>.<signature>`) at `i`.
fn jwt_at(b: &[u8], i: usize) -> Result<(usize, usize), usize> {
    let seg = |from: usize| {
        let mut e = from;
        while e < b.len() && e - from < MAX_JWT_SEGMENT && Body::Dash.holds(b[e]) {
            e += 1;
        }
        e
    };
    let h = seg(i);
    if h - i < 10 || b.get(h) != Some(&b'.') || !b[h + 1..].starts_with(b"eyJ") {
        return Err(h);
    }
    let pl = seg(h + 1);
    if pl - (h + 1) < 10 || b.get(pl) != Some(&b'.') {
        return Err(pl);
    }
    Ok((3, seg(pl + 1)))
}

/// A `key = value` pair whose key starts at word start `i` and looks secret: `Ok((value start,
/// value end, bytes kept))`, or `Err(end of the key)`.
fn pair_at(b: &[u8], i: usize) -> Result<(usize, usize, usize), usize> {
    // A key after an escaped line break or tab in flattened JSON (`...\nSECRET=x`) starts after
    // the escape's letter.
    let i = if i > 0
        && b[i - 1] == b'\\'
        && matches!(b[i], b'n' | b'r' | b't')
        && b.get(i + 1)
            .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
    {
        i + 1
    } else {
        i
    };
    let first = b[i];
    let mut k = i;
    while k < b.len() && (is_word(b[k]) || b[k] == b'-' || b[k] == b'.') {
        k += 1;
    }
    while k > i + 1 && matches!(b[k - 1], b'-' | b'.') {
        k -= 1;
    }
    if !(first.is_ascii_alphabetic() || first == b'_') || !secret_key(&b[i..k]) {
        return Err(k);
    }
    let key = &b[i..k];
    // The closing quote of a quoted key (`"api_key":`, `\"token\":`).
    let mut j = k;
    let mut quotes = 0;
    while j < b.len() && quotes < 2 && matches!(b[j], b'"' | b'\'' | b'`' | b'\\') {
        j += 1;
        quotes += 1;
    }
    let after_key = j;
    while j < b.len() && matches!(b[j], b' ' | b'\t') {
        j += 1;
    }
    // Whitespace around the separator (`KEY = value`): code style, not a shell assignment.
    let mut spaced = j > after_key;
    // How the value is set: `=`, a YAML-style `: ` mapping, or a Windows setter (`setx KEY
    // value`, `SetEnvironmentVariable("KEY", "value"`), which only ever sets a variable.
    let (mut eq, mut colon, mut setter) = (false, false, false);
    match b.get(j) {
        Some(b'=') => match b.get(j + 1) {
            Some(b'=') => return Err(k),
            Some(b'>') => j += 2,
            _ => {
                eq = true;
                j += 1;
            }
        },
        Some(b':') => match b.get(j + 1) {
            Some(b':') => return Err(k),
            Some(b'=') => j += 2,
            _ => {
                colon = true;
                j += 1;
            }
        },
        // `--password hunter2`
        Some(_) if j > after_key && quotes == 0 && b[..i].ends_with(b"--") => {}
        Some(_) if j > after_key && quotes == 0 && after_setx(b, i) => setter = true,
        Some(b',') if quotes == 1 && after_set_env_call(b, i) => {
            setter = true;
            j += 1;
        }
        _ => return Err(k),
    }
    let after_sep = j;
    while j < b.len() && matches!(b[j], b' ' | b'\t') {
        j += 1;
    }
    spaced |= j > after_sep;
    // A quoted value, its quote possibly escaped (`\"`).
    let escaped = b.get(j) == Some(&b'\\');
    let q = b.get(j + usize::from(escaped)).copied();
    // `close`: where the value ends, its closing quote included.
    let (vs, ve, close, quoted) = if let Some(q @ (b'"' | b'\'' | b'`')) = q {
        let vs = j + usize::from(escaped) + 1;
        let mut e = vs;
        loop {
            match b.get(e) {
                None | Some(b'\n') => return Err(k),
                Some(&c) if c == q && (!escaped || b[e - 1] == b'\\') => break,
                Some(_) if e - vs > MAX_VALUE_BYTES => return Err(k),
                Some(_) => e += 1,
            }
        }
        let ve = if escaped { e - 1 } else { e };
        (vs, ve, e + 1, true)
    } else {
        let vs = j;
        let mut e = vs;
        while e < b.len() && !value_stop(b[e]) {
            e += 1;
            if e - vs > MAX_VALUE_BYTES {
                return Err(k);
            }
        }
        // A call or an index (`next_token()`, `os.environ["API_KEY"]`).
        if matches!(b.get(e), Some(b'(' | b'[')) {
            return Err(k);
        }
        (vs, e, e, false)
    };
    if ve <= vs {
        return Err(k);
    }
    let Ok(value) = std::str::from_utf8(&b[vs..ve]) else {
        return Err(k);
    };
    // `API_KEY = settings.API_KEY`, `token: TokenKind::Ident`: a path in code. (A tight
    // `KEY=a.b` is a shell or env-file value, looked at below.)
    if !quoted && spaced && !setter && is_code_path(value) {
        return Err(k);
    }
    // An upper-case key set with `=` (an env file, a shell command, a diff of either, a
    // `--from-literal=KEY=value` flag): any value is taken for a secret, unless the assignment
    // reads as code. Code spaces its `=` (`const API_KEY = ...`; there only a quoted value is
    // taken, or any value of an assignment at a line's start), sets a member (`cfg.API_KEY=`,
    // `self->TOKEN=`), or assigns a path (`API_KEY=settings.API_KEY`). Where only a shell sets a
    // variable (after another one, `NODE_ENV=prod API_KEY=a.b`, or as a `--flag=`'s value), a
    // path is taken too.
    //
    // A keyword argument set to a variable (`f(SECRET_KEY=secret_key)`) is code, and a
    // YAML-style mapping that starts its line and holds nothing after its value
    // (`  POSTGRES_PASSWORD: supersecret` in a compose file or a Kubernetes secret) is taken as
    // an assignment is.
    let upper = !key.iter().any(u8::is_ascii_lowercase);
    let env_like = setter
        || (eq
            && upper
            && !(!quoted && keyword_argument(b, i, value, close))
            && (quoted
                || assignment_start(b, i)
                || (!spaced && shell_assignment_context(b, i))
                || (!spaced && !member_key(b, i, key) && !is_code_path(value))))
        || (colon && upper && assignment_start(b, i) && rest_of_line_blank(b, close));
    if !value_is_secret(value, quoted, env_like) {
        return Err(k);
    }
    // A long key-like value keeps a short prefix (`sk-•••`), a short one nothing.
    let keep = if value.len() >= 16 && value.as_bytes()[..3].iter().all(u8::is_ascii_alphanumeric) {
        3
    } else {
        0
    };
    Ok((vs, ve, keep))
}

/// Whether the key `key` at `i` names a member of something (`cfg.API_KEY`, `self->TOKEN`,
/// `Config::SECRET`) rather than a variable of its own.
fn member_key(b: &[u8], i: usize, key: &[u8]) -> bool {
    key.contains(&b'.')
        || b[..i].ends_with(b".")
        || b[..i].ends_with(b"->")
        || b[..i].ends_with(b"::")
}

/// Whether the key at `i` starts a shell or env-file assignment: it begins its line (after
/// a diff marker, indentation, a line-number gutter, a YAML list's `- `, or an escaped `\n` in
/// flattened JSON),
/// follows `export`, `set`, `env`, `-e`, Docker's `ENV` / `ARG` or `--build-arg`, or follows a
/// shell separator (`;`, `&&`, `|`).
fn assignment_start(b: &[u8], i: usize) -> bool {
    let blank = |mut s: usize| {
        while s > 0 && matches!(b[s - 1], b' ' | b'\t') {
            s -= 1;
        }
        s
    };
    let mut s = blank(i);
    if s < i {
        for kw in [
            &b"export"[..],
            b"set",
            b"env",
            b"-e",
            b"ENV",
            b"ARG",
            b"--build-arg",
        ] {
            if b[..s].ends_with(kw) && (s == kw.len() || !is_word(b[s - kw.len() - 1])) {
                return true;
            }
        }
    }
    // A YAML list item (`- API_KEY=...`).
    if s < i && s > 0 && b[s - 1] == b'-' {
        s = blank(s - 1);
    }
    // A line-number gutter (`  12\t`, `12→`, `12:`, `12|`).
    let mut g = s;
    if b[..g].ends_with("→".as_bytes()) {
        g -= "→".len();
    } else if g > 0 && matches!(b[g - 1], b':' | b'|') {
        g -= 1;
    }
    let digits_end = g;
    while g > 0 && b[g - 1].is_ascii_digit() {
        g -= 1;
    }
    if g < digits_end {
        s = blank(g);
    }
    // A diff marker (`+KEY=...`, `-  - KEY=...`).
    if s > 0 && matches!(b[s - 1], b'+' | b'-') && (s == 1 || matches!(b[s - 2], b'\n' | b'\r')) {
        s -= 1;
    }
    s == 0 || matches!(b[s - 1], b'\n' | b'\r' | b';' | b'&' | b'|') || b[..s].ends_with(b"\\n")
}

/// Whether the key at `i` follows Windows' `setx` (`setx API_KEY value`, `setx /M API_KEY
/// value`).
fn after_setx(b: &[u8], i: usize) -> bool {
    let blank = |mut s: usize| {
        while s > 0 && matches!(b[s - 1], b' ' | b'\t') {
            s -= 1;
        }
        s
    };
    let mut s = blank(i);
    if s >= 2 && b[s - 2] == b'/' && b[s - 1].eq_ignore_ascii_case(&b'm') {
        s = blank(s - 2);
    }
    s >= 4 && b[s - 4..s].eq_ignore_ascii_case(b"setx") && (s == 4 || !is_word(b[s - 5]))
}

/// Whether the quoted key at `i` is the name given to .NET's `SetEnvironmentVariable("KEY", `
/// (PowerShell's `[Environment]::SetEnvironmentVariable`).
fn after_set_env_call(b: &[u8], i: usize) -> bool {
    const CALL: &[u8] = b"setenvironmentvariable(";
    if i == 0 || !matches!(b[i - 1], b'"' | b'\'') {
        return false;
    }
    let mut s = i - 1;
    while s > 0 && matches!(b[s - 1], b' ' | b'\t') {
        s -= 1;
    }
    s >= CALL.len() && b[s - CALL.len()..s].eq_ignore_ascii_case(CALL)
}

/// Whether the unquoted `value` of the key at `i`, ending at `end`, is a keyword argument's
/// variable (`f(SECRET_KEY=secret_key)`, `@override_settings(SECRET_KEY=TEST_SECRET_KEY,`): an
/// identifier with no digit, followed by `,` or `)`, its key after `(`, `,` or only indentation.
fn keyword_argument(b: &[u8], i: usize, value: &str, end: usize) -> bool {
    let v = value.as_bytes();
    if !v.iter().all(|c| c.is_ascii_alphabetic() || *c == b'_') {
        return false;
    }
    let mut e = end;
    while e < b.len() && matches!(b[e], b' ' | b'\t') {
        e += 1;
    }
    if !matches!(b.get(e), Some(b',' | b')')) {
        return false;
    }
    let mut s = i;
    while s > 0 && matches!(b[s - 1], b' ' | b'\t') {
        s -= 1;
    }
    match s.checked_sub(1).map(|p| b[p]) {
        Some(b',') => true,
        Some(b'(') => !b[..s - 1].ends_with(b"$"),
        // Only indentation before the key: a keyword argument on a line of its own.
        Some(b'\n') => s < i,
        _ => false,
    }
}

/// Whether nothing but blanks or a `#` comment follows `end` on its line.
fn rest_of_line_blank(b: &[u8], end: usize) -> bool {
    let mut e = end;
    while e < b.len() && matches!(b[e], b' ' | b'\t') {
        e += 1;
    }
    matches!(b.get(e), None | Some(b'\n' | b'\r' | b'#'))
}

/// Whether the key at `i` is set where only a shell or a command line sets one: after another
/// environment assignment (`NODE_ENV=prod API_KEY=...`) or as a `--flag=`'s value
/// (`--from-literal=API_KEY=...`, `--env=TOKEN=...`). Looks back a bounded distance.
fn shell_assignment_context(b: &[u8], i: usize) -> bool {
    const LOOK_BACK: usize = 256;
    // `--flag=KEY=`
    if i > 0 && b[i - 1] == b'=' {
        let mut f = i - 1;
        let lo = f.saturating_sub(64);
        while f > lo && (b[f - 1].is_ascii_alphanumeric() || b[f - 1] == b'-') {
            f -= 1;
        }
        return b[f..i - 1].starts_with(b"--")
            && b[f + 2..i - 1]
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && (f == 0 || !is_word(b[f - 1]));
    }
    // `NAME=value KEY=`
    let mut end = i;
    while end > 0 && matches!(b[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    if end == i || end == 0 {
        return false;
    }
    let lo = end.saturating_sub(LOOK_BACK);
    let mut t = end;
    while t > lo && !b[t - 1].is_ascii_whitespace() {
        t -= 1;
    }
    if t > 0 && !b[t - 1].is_ascii_whitespace() {
        return false;
    }
    let mut tok = &b[t..end];
    if let [b'"' | b'\'' | b'`', rest @ ..] = tok {
        tok = rest;
    }
    let Some(eq) = tok.iter().position(|&c| c == b'=') else {
        return false;
    };
    let (name, value) = (&tok[..eq], &tok[eq + 1..]);
    name.first()
        .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
        && name.iter().all(|c| is_word(*c))
        && !value.iter().any(|c| {
            matches!(
                c,
                b',' | b';' | b'(' | b')' | b'{' | b'}' | b'[' | b']' | b'=' | b'<' | b'>'
            )
        })
}

/// Bytes that end an unquoted value.
fn value_stop(c: u8) -> bool {
    c.is_ascii_whitespace()
        || matches!(
            c,
            b',' | b';'
                | b'('
                | b')'
                | b'['
                | b']'
                | b'{'
                | b'}'
                | b'<'
                | b'>'
                | b'"'
                | b'\''
                | b'`'
                | b'|'
                | b'&'
                | b'\\'
        )
}

/// Whether a key names a secret: `TOKEN`, `GITHUB_TOKEN`, `apiKey`, `db.password`,
/// `X-Api-Key`, `client_secret`, `AWS_SECRET_ACCESS_KEY`... but not `max_tokens` or
/// `tokenizer`.
fn secret_key(key: &[u8]) -> bool {
    let mut buf = [0u8; MAX_KEY_BYTES];
    let mut n = 0;
    for &c in key {
        if c.is_ascii_alphanumeric() {
            if n == buf.len() {
                return false;
            }
            buf[n] = c.to_ascii_lowercase();
            n += 1;
        }
    }
    let k = &buf[..n];
    const WITHIN: [&[u8]; 9] = [
        b"password",
        b"passwd",
        b"passphrase",
        b"secret",
        b"apikey",
        b"privatekey",
        b"accesskey",
        b"credential",
        b"authtoken",
    ];
    const ENDS: [&[u8]; 2] = [b"token", b"pwd"];
    WITHIN.iter().any(|w| k.windows(w.len()).any(|x| x == *w))
        || ENDS.iter().any(|e| k.ends_with(e))
}

/// Values that are never secrets (case-insensitive): literals, type names, placeholders.
const NOT_SECRETS: [&str; 34] = [
    "true",
    "false",
    "null",
    "none",
    "nil",
    "undefined",
    "yes",
    "no",
    "on",
    "off",
    "required",
    "optional",
    "string",
    "str",
    "bool",
    "boolean",
    "int",
    "integer",
    "number",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "usize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "isize",
    "f32",
    "f64",
    "redacted",
];

/// Whether `v`, the value of a secret-looking key, looks like a secret rather than code: not a
/// literal, a number, a variable reference or a placeholder. `env_like` (an upper-case key set
/// with `=` as an env file or a shell command sets it, or to a quoted value): any such value is.
/// Otherwise it must look random: a digit and a letter, or three kinds of character, or (quoted)
/// at least 16 characters.
fn value_is_secret(v: &str, quoted: bool, env_like: bool) -> bool {
    let Some(first) = v.chars().next() else {
        return false;
    };
    if v.contains(MASK_CHAR)
        || matches!(first, '$' | '%' | '{' | '<' | '[' | '(' | '*' | '&')
        || NOT_SECRETS.iter().any(|n| v.eq_ignore_ascii_case(n))
        || v.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_' | b'+'))
    {
        return false;
    }
    if env_like {
        return true;
    }
    if v.bytes().any(|c| c.is_ascii_whitespace()) || (!quoted && is_code_path(v)) {
        return false;
    }
    let (mut lower, mut upper, mut digit, mut other) = (false, false, false, false);
    for c in v.bytes() {
        match c {
            b'a'..=b'z' => lower = true,
            b'A'..=b'Z' => upper = true,
            b'0'..=b'9' => digit = true,
            _ => other = true,
        }
    }
    let kinds = [lower, upper, digit, other].iter().filter(|x| **x).count();
    (digit && (lower || upper)) || kinds >= 3 || (quoted && v.len() >= 16)
}

/// Whether an unquoted value reads as a member or item path (`self.token`,
/// `process.env.API_KEY`, `TokenKind::Ident`, `std::env::var`): identifier segments, none of
/// them random-looking (a dotted token such as SendGrid's `SG.<id>.<secret>` is no path).
fn is_code_path(v: &str) -> bool {
    (v.contains('.') || v.contains("::"))
        && v.split("::").flat_map(|s| s.split('.')).all(|seg| {
            seg.bytes()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                && seg.bytes().all(is_word)
                && !random_segment(seg.as_bytes())
        })
}

/// Whether a word reads as random rather than as an identifier: at least 12 bytes holding a
/// letter and two digits or more (`wXyZ0123abcd...`, not `oauth2ClientSecret`).
fn random_segment(seg: &[u8]) -> bool {
    seg.len() >= 12
        && seg.iter().filter(|c| c.is_ascii_digit()).count() >= 2
        && seg.iter().any(u8::is_ascii_alphabetic)
}

/// A `Bearer` or `Basic` credential after the word at `i`: the credential's range.
fn auth_scheme_at(b: &[u8], i: usize) -> Option<(usize, usize)> {
    let word_end = (i..b.len()).find(|&e| !is_word(b[e])).unwrap_or(b.len());
    let word = &b[i..word_end];
    let bearer = word.eq_ignore_ascii_case(b"bearer");
    if !bearer && !word.eq_ignore_ascii_case(b"basic") {
        return None;
    }
    let mut s = word_end;
    while s < b.len() && s - word_end < 2 && b[s] == b' ' {
        s += 1;
    }
    if s == word_end {
        return None;
    }
    let mut e = s;
    while e < b.len()
        && e - s <= MAX_VALUE_BYTES
        && (b[e].is_ascii_alphanumeric()
            || matches!(b[e], b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-'))
    {
        e += 1;
    }
    let cred = &b[s..e];
    let digit = cred.iter().any(u8::is_ascii_digit);
    let fits = if clipped_at(b, e) && cred.len() >= 4 {
        true
    } else if bearer {
        cred.len() >= 8 && (digit || cred.len() >= 20)
    } else {
        cred.len() >= 12 && (digit || cred.ends_with(b"="))
    };
    fits.then_some((s, e))
}

/// The password of a URL's user info (`scheme://user:password@host`), the user info starting
/// at `s` (just after `://`).
fn url_password(b: &[u8], s: usize) -> Option<(usize, usize)> {
    let mut k = s;
    while k < b.len() && k - s <= MAX_USERINFO_BYTES {
        match b[k] {
            b'@' => break,
            b'/' | b'?' | b'#' | b'"' | b'\'' | b'<' | b'>' | b'\\' => return None,
            c if c.is_ascii_whitespace() => return None,
            _ => k += 1,
        }
    }
    if b.get(k) != Some(&b'@') {
        return None;
    }
    let colon = s + b[s..k].iter().position(|&c| c == b':')?;
    let pw = &b[colon + 1..k];
    if pw.is_empty()
        || pw.starts_with(b"$")
        || pw.starts_with(b"{")
        || pw.starts_with(MASK.as_bytes())
    {
        return None;
    }
    Some((colon + 1, k))
}

/// What one line of an env file holds.
enum EnvLine {
    /// A blank line or a comment (after an optional gutter or diff marker).
    Blank,
    /// A `KEY=VALUE` / `KEY: VALUE` entry: its value's range, `None` when empty or masked.
    Pair(Option<(usize, usize)>),
    /// Anything else (a bare value, a quoted value's continuation): its range.
    Other(usize, usize),
}

/// The line `start..end` without its trailing whitespace, and where its text starts: after
/// indentation, a line-number gutter (`  12\t`, `12→`, `12:`, `12|`) and a diff marker (`+`, or
/// a `-` not followed by another, so `-----END` keeps its dashes). `(text start, text end)`.
fn line_body(b: &[u8], start: usize, end: usize) -> (usize, usize) {
    let mut e = end;
    while e > start && b[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    let skip_ws = |j: &mut usize| {
        while *j < e && matches!(b[*j], b' ' | b'\t') {
            *j += 1;
        }
    };
    let mut j = start;
    skip_ws(&mut j);
    let digits = j;
    while j < e && b[j].is_ascii_digit() {
        j += 1;
    }
    if j > digits {
        if b[j..e].starts_with("→".as_bytes()) {
            j += "→".len();
        } else if j < e && matches!(b[j], b'\t' | b':' | b'|') {
            j += 1;
        } else {
            j = digits;
        }
        skip_ws(&mut j);
    }
    if j < e && (b[j] == b'+' || (b[j] == b'-' && b.get(j + 1) != Some(&b'-'))) {
        j += 1;
        skip_ws(&mut j);
    }
    (j, e)
}

/// Whether the line `start..end` sets a variable as an env file does: `NAME=value` or
/// `export NAME=value`, `NAME` a word, the value not empty and not starting with `=`, so a
/// base64 line's padding inside a multi-line value is not taken for one.
fn env_assignment_line(b: &[u8], start: usize, end: usize) -> bool {
    let (mut j, e) = line_body(b, start, end);
    if b[j..e].starts_with(b"export ") {
        j += "export ".len();
        while j < e && matches!(b[j], b' ' | b'\t') {
            j += 1;
        }
    }
    if j >= e || !(b[j].is_ascii_alphabetic() || b[j] == b'_') {
        return false;
    }
    while j < e && is_word(b[j]) {
        j += 1;
    }
    j + 1 < e && b[j] == b'=' && b[j + 1] != b'='
}

/// Reads the env-file line `start..end` (`KEY=VALUE`, `export KEY="VALUE"`, `KEY: VALUE`), after
/// an optional line-number gutter or diff marker (see [`EnvLine`]).
fn env_line(b: &[u8], start: usize, end: usize) -> EnvLine {
    let (mut j, e) = line_body(b, start, end);
    let skip_ws = |j: &mut usize| {
        while *j < e && matches!(b[*j], b' ' | b'\t') {
            *j += 1;
        }
    };
    if j >= e || b[j] == b'#' {
        return EnvLine::Blank;
    }
    let body = j;
    if b[j..e].starts_with(b"export ") {
        j += "export ".len();
        skip_ws(&mut j);
    }
    if j >= e || !(b[j].is_ascii_alphabetic() || b[j] == b'_') {
        return EnvLine::Other(body, e);
    }
    while j < e && (is_word(b[j]) || matches!(b[j], b'.' | b'-')) {
        j += 1;
    }
    skip_ws(&mut j);
    if j >= e || !matches!(b[j], b'=' | b':') {
        return EnvLine::Other(body, e);
    }
    j += 1;
    skip_ws(&mut j);
    let Ok(value) = std::str::from_utf8(&b[j..e]) else {
        return EnvLine::Pair(None);
    };
    if value.is_empty() || value.contains(MASK_CHAR) || value == "\"\"" || value == "''" {
        return EnvLine::Pair(None);
    }
    // `Zm9vYmFy==`: a base64 line's padding, not a key and its value.
    if value.bytes().all(|c| c == b'=') {
        return EnvLine::Other(body, e);
    }
    EnvLine::Pair(Some((j, e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(s: &str) -> String {
        redact(s).into_owned()
    }

    /// Synthetic tokens, built so no real-looking secret sits in the source as one literal.
    fn fake(prefix: &str, body: &str, n: usize) -> String {
        format!("{prefix}{}", body.repeat(n))
    }

    #[test]
    fn token_shapes_are_masked_keeping_their_prefix() {
        let cases = [
            (fake("sk-ant-api03-", "Ab3d", 10), "sk-ant-•••"),
            (fake("sk-proj-", "Xy9z", 10), "sk-•••"),
            (fake("sk-", "a1B2", 12), "sk-•••"),
            (fake("ghp_", "A1b2", 9), "ghp_•••"),
            (fake("gho_", "Z9y8", 9), "gho_•••"),
            (fake("github_pat_", "11AB_cd", 8), "github_pat_•••"),
            (fake("AKIA", "ABCD2345", 2), "AKIA•••"),
            (fake("xoxb-", "1234-abcd", 3), "xoxb-•••"),
            (fake("AIza", "SyA-b_9", 5), "AIza•••"),
            (fake("sk_live_", "51Hx", 6), "sk_live_•••"),
            (fake("glpat-", "x1Y2", 6), "glpat-•••"),
        ];
        for (secret, want) in cases {
            assert_eq!(r(&secret), want, "{secret}");
            assert_eq!(
                r(&format!("use {secret} here")),
                format!("use {want} here"),
                "{secret}"
            );
        }
    }

    #[test]
    fn tokens_cut_short_by_a_preview_are_still_masked() {
        assert_eq!(r("gh auth login ghp_A1b2C3…"), "gh auth login ghp_•••…");
        assert_eq!(
            r("curl -H 'Authorization: Bearer ab12…"),
            "curl -H 'Authorization: Bearer •••…"
        );
        assert_eq!(r("sk-ant-api0…"), "sk-ant-•••…");
        // Not cut: too short to be a token.
        assert_eq!(r("see npm_package"), "see npm_package");
    }

    #[test]
    fn jwts_bearer_and_basic_credentials_are_masked() {
        let jwt = format!(
            "{}.{}.{}",
            fake("eyJ", "hbGciOi", 3),
            fake("eyJ", "zdWIiOi", 3),
            "c2lnbmF0dXJl_x-y"
        );
        assert_eq!(r(&format!("token {jwt}!")), "token eyJ•••!");
        assert_eq!(
            r("curl -H 'Authorization: Bearer abc123def456ghi' x"),
            "curl -H 'Authorization: Bearer •••' x"
        );
        assert_eq!(
            r("Authorization: Basic dXNlcjpwYXNzd29yZA=="),
            "Authorization: Basic •••"
        );
        // Prose and variables are left alone.
        assert_eq!(r("Bearer authentication"), "Bearer authentication");
        assert_eq!(r("Bearer $TOKEN"), "Bearer $TOKEN");
        assert_eq!(r("Basic usage"), "Basic usage");
    }

    #[test]
    fn pem_private_keys_lose_their_body_but_keep_their_lines() {
        let pem = "a\n-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA1\nqwerty==\n\n-----END RSA PRIVATE KEY-----\nb";
        assert_eq!(
            r(pem),
            "a\n-----BEGIN RSA PRIVATE KEY-----\n•••\n•••\n\n-----END RSA PRIVATE KEY-----\nb"
        );
        // Escaped inside one line (JSON), and a block cut off before its end.
        assert_eq!(
            r(r#""-----BEGIN PRIVATE KEY-----\nMIIE\nabc\n-----END PRIVATE KEY-----""#),
            r#""-----BEGIN PRIVATE KEY-----•••-----END PRIVATE KEY-----""#
        );
        assert_eq!(
            r("-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1r"),
            "-----BEGIN OPENSSH PRIVATE KEY-----\n•••"
        );
        // Public material is not secret.
        let cert = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----";
        assert_eq!(r(cert), cert);
    }

    #[test]
    fn secret_looking_pairs_are_masked() {
        let cases = [
            ("API_KEY=abc", "API_KEY=•••"),
            ("export GITHUB_TOKEN=whatever", "export GITHUB_TOKEN=•••"),
            ("DB_PASSWORD = hunter2", "DB_PASSWORD = •••"),
            ("password: hunter2", "password: •••"),
            (r#"{"apiKey": "a1b2c3d4"}"#, r#"{"apiKey": "•••"}"#),
            (
                r#"{\"client_secret\":\"x9y8z7\"}"#,
                r#"{\"client_secret\":\"•••\"}"#,
            ),
            ("db.password='S3cret!'", "db.password='•••'"),
            ("X-Api-Key: k3y-v4lue", "X-Api-Key: •••"),
            (
                "https://x.test/cb?access_token=ab12cd&x=1",
                "https://x.test/cb?access_token=•••&x=1",
            ),
            (
                "tool --password hunter2 --verbose",
                "tool --password ••• --verbose",
            ),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY",
                "AWS_SECRET_ACCESS_KEY=wJa•••",
            ),
            ("passwd := \"correct horse\"", "passwd := \"correct horse\""),
            ("PRIVATE_KEY=\"correct horse\"", "PRIVATE_KEY=\"•••\""),
            // Shell and env-file assignments take any value, a dotted one too.
            (
                "cd app && API_KEY=abc npm start",
                "cd app && API_KEY=••• npm start",
            ),
            ("  set DB_PASSWORD=pa.ss", "  set DB_PASSWORD=•••"),
            (r#""A=1\nSECRET=xyz""#, r#""A=1\nSECRET=•••""#),
            ("x\nexport TOKEN=a.b", "x\nexport TOKEN=•••"),
            (
                "docker run -e API_KEY=abc img",
                "docker run -e API_KEY=••• img",
            ),
            ("ENV API_TOKEN=abc", "ENV API_TOKEN=•••"),
            (
                "environment:\n  - DB_PASSWORD=abc",
                "environment:\n  - DB_PASSWORD=•••",
            ),
            (
                "     3\tSECRET=abc\n4→TOKEN=xyz",
                "     3\tSECRET=•••\n4→TOKEN=•••",
            ),
            // In code, a quoted value is still taken.
            ("const API_KEY = \"abc\";", "const API_KEY = \"•••\";"),
            // A tight upper-case `KEY=value` anywhere: diffs, a second env prefix, a flag's
            // value, after a quote, in YAML `run:` and inline code.
            (
                "-DB_PASSWORD=oldpass\n+DB_PASSWORD=supersecret",
                "-DB_PASSWORD=•••\n+DB_PASSWORD=•••",
            ),
            (
                "+      - POSTGRES_PASSWORD=supersecret",
                "+      - POSTGRES_PASSWORD=•••",
            ),
            ("+DB_PASSWORD = SuperSecret", "+DB_PASSWORD = •••"),
            (
                "NODE_ENV=production API_KEY=CorrectHorseBattery npm start",
                "NODE_ENV=production API_KEY=Cor••• npm start",
            ),
            (
                "kubectl create secret generic db --from-literal=DB_PASSWORD=supersecret",
                "kubectl create secret generic db --from-literal=DB_PASSWORD=•••",
            ),
            ("tool --env=API_KEY=abc", "tool --env=API_KEY=•••"),
            (
                "echo \"DB_PASSWORD=supersecret\" >> .env",
                "echo \"DB_PASSWORD=•••\" >> .env",
            ),
            (
                "set \"API_KEY=correct-horse-staple\"",
                "set \"API_KEY=cor•••\"",
            ),
            (
                "docker run -e \"API_KEY=abc\" img",
                "docker run -e \"API_KEY=•••\" img",
            ),
            (
                "bash -c \"API_KEY=abc ./run\"",
                "bash -c \"API_KEY=••• ./run\"",
            ),
            (
                "sudo DB_PASSWORD=abc ./migrate",
                "sudo DB_PASSWORD=••• ./migrate",
            ),
            ("run: API_TOKEN=abc ./deploy", "run: API_TOKEN=••• ./deploy"),
            (
                "Run `DB_PASSWORD=abc npm start`.",
                "Run `DB_PASSWORD=••• npm start`.",
            ),
        ];
        for (text, want) in cases {
            assert_eq!(r(text), want, "{text}");
        }
    }

    #[test]
    fn dotted_tokens_set_tight_away_from_a_line_start_are_masked() {
        // Synthetic SendGrid- and Discord-shaped values: dotted, every segment a word.
        let sendgrid = format!(
            "{}.{}",
            fake("SG.", "aBcDeFgHiJk", 2),
            fake("wXyZ", "0123abcdEFGH", 3)
        );
        let discord = format!("MTI3NjA0.GxYzAb.{}", fake("abc", "DEFghi01", 4));
        assert_eq!(
            r(&format!(
                "NODE_ENV=production SENDGRID_API_KEY={sendgrid} npm start"
            )),
            "NODE_ENV=production SENDGRID_API_KEY=••• npm start"
        );
        assert_eq!(
            r(&format!(
                "kubectl create secret generic m --from-literal=DISCORD_TOKEN={discord}"
            )),
            "kubectl create secret generic m --from-literal=DISCORD_TOKEN=MTI•••"
        );
        // Anywhere tight, a random-looking dotted value is no code path.
        assert_eq!(
            r(&format!("run: SENDGRID_API_KEY={sendgrid} ./x")),
            "run: SENDGRID_API_KEY=••• ./x"
        );
        assert_eq!(
            r(&format!("echo \"DISCORD_TOKEN={discord}\"")),
            "echo \"DISCORD_TOKEN=MTI•••\""
        );
        // After another environment assignment or as a flag's value, any dotted value.
        for (text, want) in [
            (
                "NODE_ENV=prod DB_PASSWORD=hunter.prod ./run",
                "NODE_ENV=prod DB_PASSWORD=••• ./run",
            ),
            (
                "bash -c \"A=1 TOKEN=a.b ./run\"",
                "bash -c \"A=1 TOKEN=••• ./run\"",
            ),
            ("tool --env=API_KEY=x.y", "tool --env=API_KEY=•••"),
        ] {
            assert_eq!(r(text), want, "{text}");
        }
        // Code paths stay, an identifier with a digit in it too.
        for text in [
            "var API_KEY=e.apiKey,b=1",
            "x = f(a, API_KEY=cfg.key)",
            "f(a=1, SECRET=cfg.secret)",
            "if a==b SECRET=cfg.x",
            "f(TOKEN=config.oauth2ClientSecret)",
        ] {
            assert_eq!(r(text), text, "{text}");
        }
    }

    #[test]
    fn keyword_arguments_set_to_a_variable_stay() {
        for text in [
            "app.config.update(SECRET_KEY=secret_key, DEBUG=True)",
            "@override_settings(SECRET_KEY=TEST_SECRET_KEY)",
            "Client(API_TOKEN=api_token)",
            "f(a, DB_PASSWORD = db_password)",
            "app.config.update(\n    SECRET_KEY=secret_key,\n    DEBUG=True,\n)",
        ] {
            assert_eq!(r(text), text, "{text}");
        }
        // A literal, a value with a digit, and a shell subshell are still taken.
        for (text, want) in [
            ("f(SECRET_KEY=\"abc\")", "f(SECRET_KEY=\"•••\")"),
            ("Client(API_TOKEN=Tr0ub4dor)", "Client(API_TOKEN=•••)"),
            ("(API_KEY=hunter ./run)", "(API_KEY=••• ./run)"),
            ("echo $(API_KEY=hunter)", "echo $(API_KEY=•••)"),
            ("API_KEY=hunter,", "API_KEY=•••,"),
        ] {
            assert_eq!(r(text), want, "{text}");
        }
    }

    #[test]
    fn yaml_mappings_of_upper_case_secret_keys_are_masked() {
        for (text, want) in [
            (
                "environment:\n  POSTGRES_PASSWORD: supersecret\n",
                "environment:\n  POSTGRES_PASSWORD: •••\n",
            ),
            (
                "stringData:\n  DB_PASSWORD: changeme # rotate",
                "stringData:\n  DB_PASSWORD: ••• # rotate",
            ),
            (
                "env:\n  API_TOKEN: \"mytokenvalue\"\n",
                "env:\n  API_TOKEN: \"•••\"\n",
            ),
            ("+  API_TOKEN: mytokenvalue", "+  API_TOKEN: •••"),
        ] {
            assert_eq!(r(text), want, "{text}");
        }
        // Code and references stay: a type, a variable, a path, a call, text after the value.
        for text in [
            "env:\n  API_TOKEN: ${{ secrets.API_TOKEN }}",
            "  POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}",
            "class S:\n    API_KEY: str",
            "    API_KEY: Optional[str] = None",
            "  SECRET_KEY: settings.SECRET_KEY",
            "const c = {\n  API_KEY: apiKey,\n};",
            "  API_KEY: missing value",
            "  password: hunter",
            "error = API_KEY: hunter",
        ] {
            assert_eq!(r(text), text, "{text}");
        }
    }

    #[test]
    fn windows_environment_setters_are_masked() {
        for (text, want) in [
            ("setx DB_PASSWORD hunter", "setx DB_PASSWORD •••"),
            ("SETX /M API_KEY \"two words\"", "SETX /M API_KEY \"•••\""),
            ("cmd /c setx TOKEN a.b", "cmd /c setx TOKEN •••"),
            (
                "[Environment]::SetEnvironmentVariable(\"STRIPE_WEBHOOK_SECRET\",\"whsec_abc\",\"User\")",
                "[Environment]::SetEnvironmentVariable(\"STRIPE_WEBHOOK_SECRET\",\"•••\",\"User\")",
            ),
            (
                "[System.Environment]::SetEnvironmentVariable('API_KEY', 'hunter', 'Machine')",
                "[System.Environment]::SetEnvironmentVariable('API_KEY', '•••', 'Machine')",
            ),
        ] {
            assert_eq!(r(text), want, "{text}");
        }
        for text in [
            "setx API_KEY %API_KEY%",
            "[Environment]::SetEnvironmentVariable(\"API_KEY\", $null, \"User\")",
            "upsetx API_KEY hunter",
            "Environment.GetEnvironmentVariable(\"API_KEY\")",
        ] {
            assert_eq!(r(text), text, "{text}");
        }
    }

    #[test]
    fn url_passwords_are_masked() {
        assert_eq!(
            r("DATABASE_URL=postgres://app:s3cr3t@db.local:5432/app"),
            "DATABASE_URL=postgres://app:•••@db.local:5432/app"
        );
        assert_eq!(
            r("see https://example.com:8080/a@b"),
            "see https://example.com:8080/a@b"
        );
        assert_eq!(
            r("git@github.com:me/repo.git"),
            "git@github.com:me/repo.git"
        );
    }

    #[test]
    fn ordinary_code_and_data_are_left_alone() {
        let keep = [
            // Code that names secrets without holding one.
            "let token = next_token();",
            "fn login(password: &str, token: Option<Token>) -> bool",
            "struct Auth { token: String, refresh_token: u64 }",
            "api_key = os.environ[\"API_KEY\"]",
            "const apiKey = process.env.API_KEY;",
            "password_hash = bcrypt.hash(password)",
            "if password == confirm { ok }",
            "secrets: inherit",
            "fetch(url, { credentials: 'include' })",
            "token: ${{ secrets.GITHUB_TOKEN }}",
            "token = self.token",
            "PASSWORD=$DB_PASSWORD",
            "run: TOKEN=${{ secrets.TOKEN }} ./deploy",
            // Members, code paths and spaced code assignments with an upper-case key.
            "cfg.API_KEY=apiKey;",
            "this->AUTH_TOKEN=token;",
            "Config::SECRET=value;",
            "var API_KEY=e.apiKey,b=1",
            "let TOKEN_KIND=TokenKind::Ident;",
            "x = f(API_KEY=get_key(), y)",
            "if (DB_PASSWORD == confirm) {}",
            "  const AUTH_TOKEN = token;",
            // Upper-case constants assigned from code.
            "const API_KEY = process.env.API_KEY;",
            "API_KEY = os.environ[\"API_KEY\"]",
            "SECRET_KEY = settings.SECRET_KEY",
            "TOKEN_TYPE = TokenType.BEARER",
            "static AUTH_TOKEN: &str = env!(\"AUTH_TOKEN\");",
            "DB_PASSWORD = config[\"db\"][\"password\"]",
            // Rust and C++ item paths.
            "token: TokenKind::Ident",
            "std::string token = TokenType::Identifier;",
            "let password = std::env::var(\"PASSWORD\")?;",
            "is_secret: true",
            "label: \"Enter your password\"",
            // Counters and settings that only sound like secrets.
            "max_tokens=4096",
            "input_tokens: 1234, output_tokens: 99",
            "tokenizer = load(\"gpt2\")",
            // Hashes, ids and test data.
            "commit 3f2a9c1d8e7b6a5f4e3d2c1b0a9f8e7d6c5b4a39",
            "id: 123e4567-e89b-12d3-a456-426614174000",
            "sha256: 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "data = \"aGVsbG8gd29ybGQgdGhpcyBpcyBiYXNlNjQ=\"",
            "pip install scikit-learn sk-video",
            "the task-runner skipped sk-learn",
            "AKIAN is not a key, nor is AKIA123",
            "eyJhbGciOiJIUzI1NiJ9 alone is not a JWT",
            "process.env.NODE_ENV",
        ];
        for text in keep {
            assert_eq!(r(text), text, "{text}");
            assert!(matches!(redact(text), Cow::Borrowed(_)), "{text}");
        }
    }

    #[test]
    fn redaction_is_idempotent() {
        let text = format!(
            "API_KEY=abc\npassword: hunter2\n{} {}\npostgres://u:pw1@h\nBearer abc123def456",
            fake("ghp_", "A1b2", 9),
            fake("sk-ant-", "Ab3d", 10)
        );
        let once = r(&text);
        assert_ne!(once, text);
        assert_eq!(r(&once), once);
        assert_eq!(redact_env_file(&once), once.as_str());
    }

    #[test]
    fn env_files_lose_every_value() {
        let env = "# comment = kept\nAPP_NAME=demo\nexport PORT=8080\nEMPTY=\n\n  QUOTED=\"two words\"\nURL: https://x.test\n";
        assert_eq!(
            redact_env_file(env),
            "# comment = kept\nAPP_NAME=•••\nexport PORT=•••\nEMPTY=\n\n  QUOTED=•••\nURL: •••\n"
        );
        // An agent's numbered file read, `cat -n` and a diff.
        assert_eq!(
            redact_env_file("     1\tNAME=demo\n     2→MODE=dev\n+ADDED=1\n"),
            "     1\tNAME=•••\n     2→MODE=•••\n+ADDED=•••\n"
        );
        assert_eq!(redact_env_file("plain text line"), "plain text line");
    }

    #[test]
    fn multi_line_quoted_env_values_are_masked_to_their_closing_quote() {
        let pem = "A=1\nFIREBASE_PRIVATE_KEY=\"-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\nkqhkiG9w0BAQ\n\nZm9vYmFyYmF6MTIz==\n-----END PRIVATE KEY-----\"\nB=2\n# done\n";
        let want = "A=•••\nFIREBASE_PRIVATE_KEY=•••\n•••\n•••\n\n•••\n•••\nB=•••\n# done\n";
        // `cat .env` output, and what a write puts in a `.env` file.
        assert_eq!(redact_env_file(pem), want);
        assert_eq!(redact_env_snippet(pem), want);
        // Numbered (an agent's file read), single-quoted, and already masked.
        assert_eq!(
            redact_env_file("     1\tK='one\n     2\ttwo'\n     3\tN=x\n"),
            "     1\tK=•••\n     2\t•••\n     3\tN=•••\n"
        );
        assert_eq!(redact_env_file(want), want);
        // A quoted value closed on its line, an escaped quote inside it.
        assert_eq!(
            redact_env_file("Q=\"a \\\" b\"\nplain line\n"),
            "Q=•••\nplain line\n"
        );
        // A base64 line's `==` padding is no `KEY=VALUE` entry: a snippet masks it whole.
        assert_eq!(redact_env_snippet("Zm9vYmFyYmF6MTIz==\n"), "•••\n");
    }

    #[test]
    fn a_stray_quote_does_not_mask_what_follows() {
        // A Windows path's trailing backslash before the closing quote closes it, as in dotenv.
        let env = "DATA_DIR=\"C:\\data\\\"\nPORT=3000\n# comment\nDEBUG=true\nbuild ok\n";
        assert_eq!(
            redact_env_file(env),
            "DATA_DIR=•••\nPORT=•••\n# comment\nDEBUG=•••\nbuild ok\n"
        );
        // A quote left open ends at the next `KEY=VALUE` line...
        assert_eq!(
            redact_env_file("A=\"one\ntwo\nB=2\n# kept\nplain\n"),
            "A=•••\n•••\nB=•••\n# kept\nplain\n"
        );
        // ... or after 32 lines, so the command output after it stays.
        let mut out = String::from("key: \"unclosed\n");
        for n in 0..40 {
            out.push_str(&format!("Compiling crate{n} v1.0\n"));
        }
        let masked = redact_env_file(&out);
        let lines: Vec<&str> = masked.lines().collect();
        assert_eq!(lines[0], "key: •••");
        assert!(lines[1..=32].iter().all(|l| *l == MASK), "{masked}");
        assert_eq!(lines[33], "Compiling crate32 v1.0");
        assert_eq!(lines[40], "Compiling crate39 v1.0");
        // A multi-line value whose base64 ends in `=` padding is still masked to its quote.
        assert_eq!(
            redact_env_file("K=\"abc\nZm9vYmE=\nZm9v==\"\nN=1\n"),
            "K=•••\n•••\n•••\nN=•••\n"
        );
    }

    #[test]
    fn a_long_pem_value_in_an_env_file_is_masked_to_its_end() {
        // A 4096-bit key runs to about 50 body lines, past the open-quote line limit.
        let mut env = String::from("JWT_PRIVATE_KEY=\"-----BEGIN PRIVATE KEY-----\n");
        for n in 0..50 {
            env.push_str(&format!(
                "MIIJQgIBADANBgkqhkiG9w0BAQEFAASCCSwwggkoAgEAAoICAQ{n:02}xyz\n"
            ));
        }
        env.push_str("-----END PRIVATE KEY-----\"\nPORT=3000\nbuild ok\n");
        for masked in [redact_env_file(&env), redact_env_snippet(&env)] {
            let lines: Vec<&str> = masked.lines().collect();
            assert_eq!(lines[0], "JWT_PRIVATE_KEY=•••");
            assert!(lines[1..=51].iter().all(|l| *l == MASK), "{masked}");
            assert_eq!(lines[52], "PORT=•••");
        }
        // An unclosed PEM value still ends at its END line.
        let env = "K=\"-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----\nN=1\nok\n";
        assert_eq!(redact_env_file(env), "K=•••\n•••\n•••\nN=•••\nok\n");
    }

    #[test]
    fn env_file_names_and_mentions() {
        for p in [
            ".env",
            "/w/app/.env",
            "C:\\w\\.env.local",
            ".env.production",
            "prod.env",
        ] {
            assert!(is_env_file(p), "{p}");
        }
        for p in [".envrc", "env.rs", "/w/environment.ts", "src/.environment"] {
            assert!(!is_env_file(p), "{p}");
        }
        for c in [
            "cat .env",
            "type app\\.env.local",
            "grep KEY ./.env",
            "source \".env\"",
        ] {
            assert!(mentions_env_file(c), "{c}");
        }
        for c in [
            "echo $NODE_ENV",
            "node -e 'process.env.X'",
            "direnv allow .envrc",
            "ls",
        ] {
            assert!(!mentions_env_file(c), "{c}");
        }
    }

    #[test]
    fn events_are_redacted_by_kind_and_env_context() {
        use crate::event::TextEdit;
        let mut write = EventKind::FileWrite {
            path: "/w/.env".into(),
            content: "NAME=demo\n".into(),
            language: "dotenv".into(),
            preview_root: None,
        };
        redact_event(&mut write, false);
        assert!(matches!(&write, EventKind::FileWrite { content, .. } if content == "NAME=•••\n"));

        let mut code = EventKind::FileWrite {
            path: "/w/main.rs".into(),
            content: "NAME=demo\n".into(),
            language: "rust".into(),
            preview_root: None,
        };
        redact_event(&mut code, false);
        assert!(matches!(&code, EventKind::FileWrite { content, .. } if content == "NAME=demo\n"));

        let mut edit = EventKind::FileEdit {
            path: ".env.local".into(),
            edits: vec![TextEdit {
                old: "MODE=dev".into(),
                new: "MODE=prod".into(),
                replace_all: false,
            }],
            language: String::new(),
        };
        redact_event(&mut edit, false);
        assert!(
            matches!(&edit, EventKind::FileEdit { edits, .. } if edits[0].old == "MODE=•••" && edits[0].new == "MODE=•••")
        );

        // Value-only snippets of a `.env` file: no `KEY=` to go by, so every line but comments
        // and blank ones is masked.
        let mut bare = EventKind::FileEdit {
            path: "/w/.env".into(),
            edits: vec![TextEdit {
                old: "abc123old".into(),
                new: "# rotated\n\nZx9-newProdSecret\n  more\"\nKEY=v".into(),
                replace_all: false,
            }],
            language: String::new(),
        };
        redact_event(&mut bare, false);
        assert!(
            matches!(&bare, EventKind::FileEdit { edits, .. } if edits[0].old == "•••" && edits[0].new == "# rotated\n\n•••\n  •••\nKEY=•••"),
            "{bare:?}"
        );
        let mut bare_write = EventKind::FileWrite {
            path: "/w/prod.env".into(),
            content: "A=\"line one\nline two\"\n".into(),
            language: "dotenv".into(),
            preview_root: None,
        };
        redact_event(&mut bare_write, false);
        assert!(
            matches!(&bare_write, EventKind::FileWrite { content, .. } if content == "A=•••\n•••\n")
        );
        let mut bare_start = EventKind::ToolStart {
            id: "e".into(),
            tool: "MultiEdit".into(),
            summary: ".env".into(),
            input: serde_json::json!({
                "file_path": "/w/.env",
                "edits": [{"old_string": "abc123old", "new_string": "Zx9-newProdSecret"}],
            }),
        };
        redact_event(&mut bare_start, false);
        assert!(
            matches!(&bare_start, EventKind::ToolStart { input, .. } if input["edits"][0]["old_string"] == "•••" && input["edits"][0]["new_string"] == "•••" && input["file_path"] == "/w/.env"),
            "{bare_start:?}"
        );
        // An edit's result, as the hook reports it for a `.env` file.
        let mut response = serde_json::json!({
            "filePath": "/w/.env",
            "oldString": "abc123old",
            "structuredPatch": [{"oldStart": 1, "lines": ["-abc123old", "+Zx9-newProdSecret"]}],
        });
        redact_value(&mut response, true);
        assert_eq!(response["filePath"], "/w/.env");
        assert_eq!(response["oldString"], "•••");
        assert_eq!(
            response["structuredPatch"][0]["lines"],
            serde_json::json!(["-•••", "+•••"])
        );
        assert_eq!(response["structuredPatch"][0]["oldStart"], 1);
        // An MCP-style result: the blocks' structure stays, their text is masked.
        let mut blocks = serde_json::json!({
            "content": [
                {"type": "text", "text": "A=1\nbare-value"},
                {"type": "resource", "resource": {"uri": "file:///w/.env", "text": "B=2"}},
            ],
        });
        redact_value(&mut blocks, true);
        assert_eq!(blocks["content"][0]["type"], "text");
        assert_eq!(blocks["content"][0]["text"], "A=•••\n•••");
        assert_eq!(blocks["content"][1]["type"], "resource");
        assert_eq!(blocks["content"][1]["resource"]["text"], "B=•••");
        // An embedded resource's bare lines and base64 blob are the file's content too.
        let mut resource = serde_json::json!({
            "content": [{"type": "resource", "resource": {
                "uri": "file:///w/.env",
                "mimeType": "text/plain",
                "text": "B=2\nbare-value",
                "blob": "QVBJX0tFWT1zZWNyZXQK",
            }}],
        });
        redact_value(&mut resource, true);
        let res = &resource["content"][0]["resource"];
        assert_eq!(resource["content"][0]["type"], "resource");
        assert_eq!(res["text"], "B=•••\n•••");
        assert_eq!(res["blob"], "•••");
        assert_eq!(res["mimeType"], "text/plain");
        // Not a `.env` file: a bare word is left alone.
        let mut plain = EventKind::FileEdit {
            path: "/w/notes.md".into(),
            edits: vec![TextEdit {
                old: "abc123old".into(),
                new: "hello".into(),
                replace_all: false,
            }],
            language: String::new(),
        };
        redact_event(&mut plain, false);
        assert!(matches!(&plain, EventKind::FileEdit { edits, .. } if edits[0].old == "abc123old"));

        let mut out = EventKind::CommandOutput {
            id: "c".into(),
            stdout: "NAME=demo\n".into(),
            stderr: String::new(),
            exit_code: Some(0),
            interrupted: false,
        };
        redact_event(&mut out, true);
        assert!(matches!(&out, EventKind::CommandOutput { stdout, .. } if stdout == "NAME=•••\n"));

        let mut start = EventKind::ToolStart {
            id: "t".into(),
            tool: "Write".into(),
            summary: ".env".into(),
            input: serde_json::json!({"file_path": "/w/.env", "content": "NAME=demo"}),
        };
        redact_event(&mut start, false);
        assert!(
            matches!(&start, EventKind::ToolStart { input, .. } if input["content"] == "NAME=•••" && input["file_path"] == "/w/.env")
        );

        let mut mcp = EventKind::ToolStart {
            id: "m".into(),
            tool: "mcp__x__login".into(),
            summary: "login".into(),
            input: serde_json::json!({"user": "me", "password": "abc", "token": true}),
        };
        redact_event(&mut mcp, false);
        assert!(
            matches!(&mcp, EventKind::ToolStart { input, .. } if input["password"] == "•••" && input["user"] == "me" && input["token"] == true)
        );
    }

    #[test]
    fn research_details_are_redacted() {
        use crate::event::{
            AgentDetail, BrowseAction, BrowseDetail, BrowseStep, FetchDetail, SearchDetail,
        };
        let ghp = fake("ghp_", "A1b2", 9);
        let end = |detail: ToolDetail| EventKind::ToolEnd {
            id: "t".into(),
            tool: "WebFetch".into(),
            ok: true,
            output_preview: String::new(),
            duration_ms: None,
            detail: Some(Arc::new(detail)),
        };
        let detail_of = |k: &EventKind| match k {
            EventKind::ToolEnd {
                detail: Some(d), ..
            } => ToolDetail::clone(d),
            _ => panic!("no detail"),
        };

        let mut fetch = end(ToolDetail::Fetch(FetchDetail {
            url: "https://api.example.com/v1/items?access_token=ab12cd34ef".into(),
            prompt: format!("use {ghp}"),
            answer: "password: hunter2".into(),
            redirect_to: Some("https://u:s3cr3t@other.example.com/".into()),
            error: Some("Authorization: Bearer abc123def456ghi failed".into()),
            ..FetchDetail::default()
        }));
        redact_event(&mut fetch, false);
        let ToolDetail::Fetch(f) = detail_of(&fetch) else {
            panic!("fetch")
        };
        assert_eq!(f.url, "https://api.example.com/v1/items?access_token=•••");
        assert_eq!(f.prompt, "use ghp_•••");
        assert_eq!(f.answer, "password: •••");
        assert_eq!(
            f.redirect_to.as_deref(),
            Some("https://u:•••@other.example.com/")
        );
        assert_eq!(f.error.as_deref(), Some("Authorization: Bearer ••• failed"));

        let mut search = end(ToolDetail::Search(SearchDetail {
            query: format!("why is {ghp} rejected"),
            links: vec![WebLink {
                title: "token=ab12cd34 leak".into(),
                url: "https://x.test/?api_key=k3y9v4lue".into(),
            }],
            summary: "API_KEY=abc".into(),
            error: Some("no".into()),
            ..SearchDetail::default()
        }));
        redact_event(&mut search, false);
        let ToolDetail::Search(s) = detail_of(&search) else {
            panic!("search")
        };
        assert_eq!(s.query, "why is ghp_••• rejected");
        assert_eq!(s.links[0].title, "token=••• leak");
        assert_eq!(s.links[0].url, "https://x.test/?api_key=•••");
        assert_eq!(s.summary, "API_KEY=•••");
        assert_eq!(s.error.as_deref(), Some("no"));

        let mut browse = end(ToolDetail::Browse(BrowseDetail {
            steps: vec![BrowseStep {
                action: BrowseAction::Visit,
                target: "https://x.test/cb?code=1&client_secret=z9y8x7w6".into(),
                excerpt: format!("key {ghp}"),
                links: vec![WebLink {
                    title: "ok".into(),
                    url: "postgres://app:pw12@db/x".into(),
                }],
            }],
            error: None,
        }));
        redact_event(&mut browse, false);
        let ToolDetail::Browse(b) = detail_of(&browse) else {
            panic!("browse")
        };
        assert_eq!(
            b.steps[0].target,
            "https://x.test/cb?code=1&client_secret=•••"
        );
        assert_eq!(b.steps[0].excerpt, "key ghp_•••");
        assert_eq!(b.steps[0].links[0].url, "postgres://app:•••@db/x");

        // Nothing to mask: the shared detail is kept, not copied.
        let clean = Arc::new(ToolDetail::Agent(AgentDetail {
            agent_id: "a1".into(),
            status: None,
        }));
        let plain = Arc::new(ToolDetail::Fetch(FetchDetail {
            url: "https://docs.rs/serde".into(),
            answer: "Serde is a framework".into(),
            ..FetchDetail::default()
        }));
        for d in [clean, plain] {
            let mut ev = EventKind::ToolEnd {
                id: "t".into(),
                tool: "WebFetch".into(),
                ok: true,
                output_preview: String::new(),
                duration_ms: None,
                detail: Some(Arc::clone(&d)),
            };
            redact_event(&mut ev, false);
            assert!(
                matches!(&ev, EventKind::ToolEnd { detail: Some(x), .. } if Arc::ptr_eq(x, &d))
            );
        }
    }

    #[test]
    fn payload_env_context() {
        let read = serde_json::json!({"tool_input": {"file_path": "/w/.env"}});
        let cat = serde_json::json!({"tool_input": {"command": "cat .env | head"}});
        let codex =
            serde_json::json!({"tool_input": {"command": ["bash", "-lc", "cat .env.local"]}});
        let other = serde_json::json!({"tool_input": {"command": "cargo test"}});
        assert!(payload_touches_env_file(&read));
        assert!(payload_touches_env_file(&cat));
        assert!(payload_touches_env_file(&codex));
        assert!(!payload_touches_env_file(&other));
        assert!(!payload_touches_env_file(&serde_json::json!({})));
    }

    #[test]
    fn large_outputs_scan_in_linear_time() {
        // Inputs built to trip a naive scanner into quadratic work, at `k` times a base size.
        fn worst(k: usize) -> [String; 15] {
            [
                "sk-".repeat(100_000 * k),
                "a.".repeat(150_000 * k),
                "password='x ".repeat(25_000 * k),
                "eyJ".repeat(100_000 * k),
                "x://".repeat(75_000 * k),
                "  12\t- export TOKEN=a.b ".repeat(25_000 * k),
                "abc123old\n".repeat(50_000 * k),
                "K=\"-----BEGIN PRIVATE KEY-----\nab==\n\"\n".repeat(25_000 * k),
                "A=1 TOKEN=a.b ".repeat(25_000 * k),
                "--x=TOKEN=a.b ".repeat(25_000 * k),
                format!("X=1{}TOKEN=a", " ".repeat(250_000 * k)),
                "f(\n  TOKEN=abc,".repeat(25_000 * k),
                "setx /M TOKEN abc ".repeat(25_000 * k),
                "  TOKEN: abc\n".repeat(25_000 * k),
                "K=\"open\nline\n".repeat(25_000 * k),
            ]
        }
        fn scan(input: &str) -> std::time::Duration {
            let t = std::time::Instant::now();
            let _ = redact(input);
            let _ = redact_env_file(input);
            let _ = redact_env_snippet(input);
            t.elapsed()
        }
        // Compared by growth, not against a fixed time, so a slow machine does not fail it: 4x
        // the input takes about 4x as long when linear and 16x when quadratic. A busy machine can
        // stall one timing, so an input over the limit is timed again and the fastest run of each
        // size counts; a quadratic scan stays over the limit in every round.
        const ROUNDS: usize = 8;
        let (small, large) = (worst(1), worst(4));
        for (i, (s, l)) in small.iter().zip(&large).enumerate() {
            let (mut base, mut big) = (std::time::Duration::MAX, std::time::Duration::MAX);
            let linear = (0..ROUNDS).any(|_| {
                base = base.min(scan(s)).min(scan(s));
                big = big.min(scan(l));
                big < base.max(std::time::Duration::from_micros(200)) * 10
            });
            assert!(
                linear,
                "input {i}: 4x the input took over 10x as long in {ROUNDS} rounds \
                 (fastest: {base:?} -> {big:?})"
            );
        }
    }
}
