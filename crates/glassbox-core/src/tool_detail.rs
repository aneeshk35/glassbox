//! Structured detail of research tool calls ([`ToolDetail`]), read from Claude Code results.
//!
//! The normaliser keeps only a short text preview of a tool's result. For the tools that show
//! how Claude gets its information this module keeps more, bounded:
//!
//! * `WebSearch`: the query, up to [`MAX_SEARCH_LINKS`] result links and the summary
//!   ([`MAX_SEARCH_SUMMARY_BYTES`]). Read from the live hook's `tool_response` object
//!   (`{query, results: [{tool_use_id, content: [{title, url}]}, "<summary>"], durationSeconds}`)
//!   or from the transcript's text (`Web search results for query: "<q>"\n\nLinks: [...]\n\n
//!   <summary>`).
//! * `WebFetch`: URL, question, status code, size, duration and the answer
//!   ([`MAX_FETCH_ANSWER_BYTES`]), from `{url, code, codeText, bytes, durationMs, result}` or a
//!   plain string (the answer, or an error). A cross-host redirect ("REDIRECT DETECTED") keeps
//!   where it pointed. Claude Code's `<persisted-output>` wrapper (a large result saved to a file)
//!   is unwrapped to its preview.
//! * Browser MCP tools (`mcp__Claude_Browser__*`, `mcp__claude-in-chrome__*` and any MCP tool
//!   whose name mentions browser, playwright or puppeteer): `navigate` is a visit, page reads
//!   (`get_page_text`, `read_page`, `find`, snapshots) are reads with a text excerpt
//!   ([`MAX_EXCERPT_BYTES`]); `browser_batch` is expanded into its navigate and read actions.
//!   Clicks, typing and screenshots are not research and get no detail. Images are never kept.
//! * Docs and search MCP tools (names mentioning search, docs, fetch, context7, firecrawl, exa,
//!   tavily or perplexity): one search or read step whose target is the first string argument,
//!   with a text excerpt and the links found in it.
//! * `Agent` / `Task`: the `agentId` of the subagent that ran the call, which links the subagent
//!   to the call exactly.
//!
//! Everything here is pure: no I/O, no clock.

use serde_json::{Map, Value};

use crate::event::{
    AgentDetail, BrowseAction, BrowseDetail, BrowseStep, FetchDetail, SearchDetail, ToolDetail,
    WebLink,
};
use crate::normalize::is_glassbox_tool;
use crate::provider::ToolKind;

/// Most result links kept per search.
pub const MAX_SEARCH_LINKS: usize = 25;
/// Longest search summary kept, in bytes.
pub const MAX_SEARCH_SUMMARY_BYTES: usize = 4 * 1024;
/// Longest fetch answer kept, in bytes.
pub const MAX_FETCH_ANSWER_BYTES: usize = 8 * 1024;
/// Longest text excerpt of a browser or docs step, in bytes.
pub const MAX_EXCERPT_BYTES: usize = 2 * 1024;
/// Most steps kept from one browser call (`browser_batch`).
pub const MAX_BROWSE_STEPS: usize = 16;
/// Most links kept from one browser or docs step.
pub const MAX_STEP_LINKS: usize = 10;
/// Longest URL kept, in bytes (a longer one is cut).
pub const MAX_URL_BYTES: usize = 2 * 1024;
/// Longest query or question kept, in bytes.
pub const MAX_QUERY_BYTES: usize = 1024;
/// Longest link title kept, in characters.
pub const MAX_TITLE_CHARS: usize = 200;
/// Longest error kept, in characters.
pub const MAX_ERROR_CHARS: usize = 400;
/// Longest subagent id or status kept, in bytes.
const MAX_ID_BYTES: usize = 128;

/// What kind of research tool a tool is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolClass {
    /// Claude Code's `WebSearch`.
    WebSearch,
    /// Claude Code's `WebFetch`.
    WebFetch,
    /// A browser MCP tool (see [`browser_action`] for what it does with a page). `batch` for
    /// `browser_batch`, whose actions are classified one by one.
    Browser { batch: bool },
    /// A docs, fetch or search MCP tool.
    Docs,
    /// `Agent` / `Task`.
    Agent,
}

/// Classifies a tool by name (by its [`ToolKind`], or for an MCP tool by the words in its name).
/// `None` for tools that are not research.
pub fn classify(tool: &str) -> Option<ToolClass> {
    let Some(rest) = tool.strip_prefix("mcp__") else {
        return match ToolKind::of(tool) {
            ToolKind::Search => Some(ToolClass::WebSearch),
            ToolKind::Fetch => Some(ToolClass::WebFetch),
            ToolKind::Agent => Some(ToolClass::Agent),
            _ => None,
        };
    };
    if is_glassbox_tool(tool) {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    let (server, name) = match lower.rfind("__") {
        Some(i) => (&lower[..i], &lower[i + 2..]),
        None => (lower.as_str(), ""),
    };
    let browser = ["browser", "playwright", "puppeteer", "claude-in-chrome"]
        .iter()
        .any(|k| lower.contains(k));
    if browser {
        return Some(ToolClass::Browser {
            batch: name.ends_with("batch"),
        });
    }
    let docs = [
        "search",
        "docs",
        "fetch",
        "context7",
        "firecrawl",
        "tavily",
        "perplexity",
    ]
    .iter()
    .any(|k| lower.contains(k))
        || server.split(['-', '_']).any(|p| p == "exa")
        || name.split(['-', '_']).any(|p| p == "exa");
    docs.then_some(ToolClass::Docs)
}

/// What a browser tool named `name` (the part after the server, or a `browser_batch` action
/// name) does with a page, or `None` when it is not research.
pub fn browser_action(name: &str) -> Option<BrowseAction> {
    let name = name
        .rsplit("__")
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    // Screenshots, and debugging reads (console messages, network requests, logs) that do not
    // read the page's content.
    const NOT_RESEARCH: [&str; 6] = [
        "screenshot",
        "image",
        "console",
        "network",
        "request",
        "log",
    ];
    if NOT_RESEARCH.iter().any(|k| name.contains(k)) {
        return None;
    }
    if name.contains("navigate") || matches!(name.as_str(), "goto" | "go_to" | "open_url" | "visit")
    {
        return Some(BrowseAction::Visit);
    }
    if name.contains("search") {
        return Some(BrowseAction::Search);
    }
    const READS: [&str; 11] = [
        "page_text",
        "read_page",
        "snapshot",
        "get_text",
        "get_content",
        "extract",
        "scrape",
        "fetch",
        "crawl",
        "markdown",
        "read",
    ];
    (name == "find" || READS.iter().any(|k| name.contains(k))).then_some(BrowseAction::Read)
}

/// The detail a call's input alone gives (the query, the URL, the browser steps planned), for a
/// call still running. `None` for tools [`classify`] does not know.
pub fn from_input(tool: &str, input: &Value) -> Option<ToolDetail> {
    let class = classify(tool)?;
    let input = input.as_object();
    let s = |k: &str| input.and_then(|i| i.get(k)).and_then(Value::as_str);
    Some(match class {
        ToolClass::WebSearch => ToolDetail::Search(SearchDetail {
            query: clip_bytes(s("query").unwrap_or("").trim(), MAX_QUERY_BYTES),
            ..SearchDetail::default()
        }),
        ToolClass::WebFetch => ToolDetail::Fetch(FetchDetail {
            url: clip_bytes(s("url").unwrap_or("").trim(), MAX_URL_BYTES),
            prompt: clip_bytes(s("prompt").unwrap_or("").trim(), MAX_QUERY_BYTES),
            ..FetchDetail::default()
        }),
        ToolClass::Browser { batch } => {
            let steps = browser_steps(tool, batch, input)?;
            ToolDetail::Browse(BrowseDetail { steps, error: None })
        }
        ToolClass::Docs => ToolDetail::Browse(BrowseDetail {
            steps: vec![docs_step(tool, input)],
            error: None,
        }),
        ToolClass::Agent => return None,
    })
}

/// The detail of a successful call from its input and `tool_response` (an object, a string, or
/// MCP content blocks). `None` when the tool is not research, or for an `Agent` / `Task` result
/// that names no subagent.
pub fn extract(tool: &str, input: &Value, response: &Value) -> Option<ToolDetail> {
    let class = classify(tool)?;
    if class == ToolClass::Agent {
        return agent_detail(response).map(ToolDetail::Agent);
    }
    from_input(tool, input).map(|planned| complete(planned, tool, response))
}

/// Completes a detail planned with [`from_input`] with the call's successful `tool_response`.
pub fn complete(mut detail: ToolDetail, tool: &str, response: &Value) -> ToolDetail {
    match &mut detail {
        ToolDetail::Search(d) => fill_search(d, response),
        ToolDetail::Fetch(d) => fill_fetch(d, response),
        ToolDetail::Browse(d) => {
            let docs = classify(tool) == Some(ToolClass::Docs);
            fill_browse(d, docs, response);
        }
        ToolDetail::Agent(_) => {}
    }
    detail
}

/// The detail of a failed call: what its input asked for, and the error.
pub fn extract_failure(tool: &str, input: &Value, error: &str) -> Option<ToolDetail> {
    let mut detail = from_input(tool, input)?;
    let error = Some(clip_chars(
        strip_error_markup(error).trim(),
        MAX_ERROR_CHARS,
    ));
    match &mut detail {
        ToolDetail::Search(d) => d.error = error,
        ToolDetail::Fetch(d) => {
            d.code = d.code.or_else(|| status_in_error(error.as_deref()?));
            d.error = error;
        }
        ToolDetail::Browse(d) => d.error = error,
        ToolDetail::Agent(_) => {}
    }
    Some(detail)
}

// ---------------------------------------------------------------------------------------------
// WebSearch
// ---------------------------------------------------------------------------------------------

fn fill_search(d: &mut SearchDetail, response: &Value) {
    let mut summary: Vec<String> = Vec::new();
    match response {
        Value::Object(o) if o.contains_key("results") || o.contains_key("query") => {
            if let Some(q) = o.get("query").and_then(Value::as_str).map(str::trim)
                && !q.is_empty()
            {
                d.query = clip_bytes(q, MAX_QUERY_BYTES);
            }
            for item in o
                .get("results")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                match item {
                    Value::String(s) => match search_error_text(s) {
                        Some(e) => {
                            d.error.get_or_insert(e);
                        }
                        None => search_text(d, s, &mut summary),
                    },
                    Value::Object(r) => {
                        if let Some(e) = search_error_block(r) {
                            d.error.get_or_insert(e);
                            continue;
                        }
                        let content = r.get("content").and_then(Value::as_array);
                        if let Some(content) = content {
                            for c in content {
                                push_link(&mut d.links, c, MAX_SEARCH_LINKS);
                            }
                        } else {
                            push_link(&mut d.links, item, MAX_SEARCH_LINKS);
                        }
                    }
                    _ => {}
                }
            }
            for l in o
                .get("links")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                push_link(&mut d.links, l, MAX_SEARCH_LINKS);
            }
            d.duration_ms = o
                .get("durationSeconds")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| (f * 1000.0).round() as u64)
                .or_else(|| o.get("durationMs").and_then(Value::as_u64));
        }
        other => {
            if let Some(text) = response_text(other) {
                match search_error_text(&text) {
                    Some(e) => d.error = Some(e),
                    None => search_text(d, &text, &mut summary),
                }
            }
        }
    }
    let joined = summary.join("\n\n");
    d.summary = clip_bytes(joined.trim(), MAX_SEARCH_SUMMARY_BYTES);
}

/// The error a failed server-side search put in its results as text ("Web search error:
/// max_uses_exceeded").
fn search_error_text(text: &str) -> Option<String> {
    let t = text.trim();
    t.starts_with("Web search error:")
        .then(|| clip_chars(t, MAX_ERROR_CHARS))
}

/// The error a failed server-side search put in its results as a block: `{type:
/// "web_search_tool_result_error", error_code}`, alone or as an item's `content`.
fn search_error_block(item: &Map<String, Value>) -> Option<String> {
    let block = match item.get("content") {
        Some(Value::Object(c)) => c,
        _ => item,
    };
    let code = block.get("error_code").and_then(Value::as_str);
    let is_error = code.is_some()
        || block.get("type").and_then(Value::as_str) == Some("web_search_tool_result_error");
    is_error.then(|| {
        clip_chars(
            &format!("Web search error: {}", code.unwrap_or("unknown")),
            MAX_ERROR_CHARS,
        )
    })
}

/// Reads the transcript's text form of a search: `Web search results for query: "<q>"`, then
/// `Links: [...]` blocks, the rest being summary text.
fn search_text(d: &mut SearchDetail, text: &str, summary: &mut Vec<String>) {
    let (text, _) = unwrap_persisted(text);
    let mut rest = text.trim();
    if let Some(after) = rest.strip_prefix("Web search results for query:") {
        let line_end = after.find('\n').unwrap_or(after.len());
        let q = after[..line_end].trim();
        let q = q
            .strip_prefix('"')
            .and_then(|q| q.strip_suffix('"'))
            .unwrap_or(q);
        if d.query.is_empty() && !q.is_empty() {
            d.query = clip_bytes(q, MAX_QUERY_BYTES);
        }
        rest = &after[line_end..];
    }
    while let Some(at) = rest.find("Links:") {
        let before = rest[..at].trim();
        if !before.is_empty() {
            summary.push(before.to_string());
        }
        let after = rest[at + "Links:".len()..].trim_start();
        let mut stream = serde_json::Deserializer::from_str(after).into_iter::<Value>();
        match stream.next() {
            Some(Ok(Value::Array(items))) => {
                for item in &items {
                    push_link(&mut d.links, item, MAX_SEARCH_LINKS);
                }
                rest = &after[stream.byte_offset()..];
            }
            // Not a JSON list: keep the text as it is.
            _ => {
                summary.push(rest[at..].trim().to_string());
                rest = "";
            }
        }
    }
    let tail = rest.trim();
    if !tail.is_empty() {
        summary.push(tail.to_string());
    }
}

// ---------------------------------------------------------------------------------------------
// WebFetch
// ---------------------------------------------------------------------------------------------

fn fill_fetch(d: &mut FetchDetail, response: &Value) {
    let answer = match response {
        Value::Object(o) if o.contains_key("result") || o.contains_key("code") => {
            if let Some(u) = o.get("url").and_then(Value::as_str).map(str::trim)
                && !u.is_empty()
                && d.url.is_empty()
            {
                d.url = clip_bytes(u, MAX_URL_BYTES);
            }
            d.code = o
                .get("code")
                .and_then(Value::as_u64)
                .and_then(|c| u16::try_from(c).ok());
            d.bytes = o.get("bytes").and_then(Value::as_u64);
            d.duration_ms = o.get("durationMs").and_then(Value::as_u64);
            if let Some(code) = d.code.filter(|c| *c >= 400) {
                let text = o.get("codeText").and_then(Value::as_str).unwrap_or("");
                d.error = Some(clip_chars(
                    format!("HTTP {code} {text}").trim(),
                    MAX_ERROR_CHARS,
                ));
            }
            o.get("result")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default()
        }
        Value::String(s) if looks_like_fetch_error(s) => {
            let error = clip_chars(strip_error_markup(s).trim(), MAX_ERROR_CHARS);
            d.code = d.code.or_else(|| status_in_error(&error));
            d.error = Some(error);
            String::new()
        }
        other => response_text(other).unwrap_or_default(),
    };
    let (answer, persisted) = unwrap_persisted(&answer);
    let answer = answer.trim();
    if let Some(to) = redirect_target(answer) {
        d.redirect_to = Some(clip_bytes(&to, MAX_URL_BYTES));
        if d.code.is_none() {
            d.code = redirect_status(answer);
        }
    }
    d.truncated = persisted || answer.len() > MAX_FETCH_ANSWER_BYTES;
    d.answer = clip_bytes(answer, MAX_FETCH_ANSWER_BYTES);
}

/// A plain-string `WebFetch` result that reports a failure rather than an answer: one of the
/// wordings Claude Code uses for a failed fetch, maybe after "Error:". An ordinary answer that
/// merely starts with "Error" or "Domain" ("Error handling in Rust …") is not one.
fn looks_like_fetch_error(s: &str) -> bool {
    let t = strip_error_markup(s);
    let t = t.trim();
    if t.len() > 1000 {
        return false;
    }
    let t = t.strip_prefix("Error:").map_or(t, str::trim_start);
    const PHRASES: [&str; 5] = [
        "Request failed with status code",
        "Invalid URL",
        "Unable to fetch",
        "Unable to verify if domain",
        "Claude Code is unable to fetch",
    ];
    let phrase = |p: &str| {
        t.strip_prefix(p)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric()))
    };
    if PHRASES.iter().any(|p| phrase(p)) {
        return true;
    }
    // "Domain example.com is not allowed to be fetched", "Domain … is blocked".
    t.strip_prefix("Domain ").is_some_and(|rest| {
        let first_line = rest.lines().next().unwrap_or("");
        first_line.contains("not allowed") || first_line.contains("blocked")
    })
}

/// The redirect target named by a "REDIRECT DETECTED" answer.
fn redirect_target(answer: &str) -> Option<String> {
    if !answer.contains("REDIRECT DETECTED") {
        return None;
    }
    for line in answer.lines() {
        let line = line.trim().trim_start_matches(['-', '*', ' ']);
        for key in ["Redirect URL:", "Redirected to:", "url:"] {
            if let Some(v) = line.strip_prefix(key) {
                let v = v.trim().trim_matches(['"', '`', '\'']);
                if v.starts_with("http") {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

/// The HTTP status a redirect answer names ("Status: 301 Moved Permanently").
fn redirect_status(answer: &str) -> Option<u16> {
    answer.lines().find_map(|l| {
        let v = l.trim().strip_prefix("Status:")?.trim();
        v.split_whitespace().next()?.parse().ok()
    })
}

/// "Request failed with status code 404" → 404.
fn status_in_error(error: &str) -> Option<u16> {
    let at = error.find("status code")?;
    error[at + "status code".len()..]
        .split(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())?
        .parse()
        .ok()
        .filter(|c| (100..600).contains(c))
}

// ---------------------------------------------------------------------------------------------
// Browser and docs MCP tools
// ---------------------------------------------------------------------------------------------

/// The steps a browser call plans, from its input. `None` when nothing in it is research.
fn browser_steps(
    tool: &str,
    batch: bool,
    input: Option<&Map<String, Value>>,
) -> Option<Vec<BrowseStep>> {
    let mut steps = Vec::new();
    if batch {
        steps = batch_steps(input).into_iter().map(|(_, s)| s).collect();
    } else if let Some(step) = browser_step(tool, input) {
        steps.push(step);
    }
    (!steps.is_empty()).then_some(steps)
}

/// The steps a `browser_batch` plans, each with the index of its action in `actions`.
fn batch_steps(input: Option<&Map<String, Value>>) -> Vec<(usize, BrowseStep)> {
    let mut steps = Vec::new();
    let actions = input
        .and_then(|i| i.get("actions"))
        .and_then(Value::as_array);
    for (i, a) in actions.into_iter().flatten().enumerate() {
        let Some(name) = a
            .get("name")
            .or_else(|| a.get("tool"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let sub = a.get("input").or_else(|| a.get("arguments"));
        if let Some(step) = browser_step(name, sub.and_then(Value::as_object)) {
            steps.push((i, step));
            if steps.len() >= MAX_BROWSE_STEPS {
                break;
            }
        }
    }
    steps
}

/// For a failed `browser_batch` call (`input`, its `error`), which of its planned steps
/// ([`from_input`]) ran and which failed: `Some(n)` when the error names its action ("Action 3
/// (navigate) failed: ..."): the steps of earlier actions ran, step `n` (if it is the failed
/// action's) failed, later ones never ran. `None` when the error names no action.
pub fn batch_failed_at(input: &Value, error: &str) -> Option<BatchFailure> {
    let at = error.find("Action ")?;
    let digits: String = error[at + "Action ".len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let action = digits.parse::<usize>().ok()?.checked_sub(1)?;
    let steps = batch_steps(input.as_object());
    let ran = steps.iter().filter(|(i, _)| *i < action).count();
    let failed = steps.iter().any(|(i, _)| *i == action);
    Some(BatchFailure { ran, failed })
}

/// What [`batch_failed_at`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchFailure {
    /// The first this many steps ran (and worked).
    pub ran: usize,
    /// Step `ran` is the failed action's own (else the action that failed was not research,
    /// such as a click, and no step failed).
    pub failed: bool,
}

fn browser_step(name: &str, input: Option<&Map<String, Value>>) -> Option<BrowseStep> {
    let action = browser_action(name)?;
    let target = match action {
        BrowseAction::Visit => {
            let url = url_arg(input)?;
            // `navigate` also takes "back" / "forward": not a page.
            if !looks_like_url(&url) {
                return None;
            }
            url
        }
        BrowseAction::Read => url_arg(input).unwrap_or_default(),
        BrowseAction::Search => query_arg(input).unwrap_or_default(),
    };
    Some(BrowseStep {
        action,
        target,
        excerpt: String::new(),
        links: Vec::new(),
    })
}

fn docs_step(tool: &str, input: Option<&Map<String, Value>>) -> BrowseStep {
    let name = tool
        .rsplit("__")
        .next()
        .unwrap_or(tool)
        .to_ascii_lowercase();
    let url = url_arg(input).filter(|u| looks_like_url(u));
    let searchy = ["search", "query", "ask", "research", "resolve"]
        .iter()
        .any(|k| name.contains(k));
    let (action, target) = if searchy {
        (BrowseAction::Search, query_arg(input).unwrap_or_default())
    } else if let Some(u) = url {
        (BrowseAction::Read, u)
    } else {
        (BrowseAction::Read, first_string(input).unwrap_or_default())
    };
    BrowseStep {
        action,
        target,
        excerpt: String::new(),
        links: Vec::new(),
    }
}

fn fill_browse(d: &mut BrowseDetail, docs: bool, response: &Value) {
    let text = response_text(response).unwrap_or_default();
    let (text, _) = unwrap_persisted(&text);
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    // The excerpt goes to the last step that reads or searches: a batch's result is one text.
    let Some(step) = d
        .steps
        .iter_mut()
        .rev()
        .find(|s| s.action != BrowseAction::Visit)
    else {
        return;
    };
    step.excerpt = clip_bytes(text, MAX_EXCERPT_BYTES);
    if docs || step.action == BrowseAction::Search {
        step.links = links_in_text(text, MAX_STEP_LINKS);
    }
}

/// A URL-like argument: `url`, `uri`, `href`, `link`, `page`, else the first of a `urls` or
/// `links` list (`tavily-extract {urls: [...]}`).
fn url_arg(input: Option<&Map<String, Value>>) -> Option<String> {
    let input = input?;
    ["url", "uri", "href", "link", "page", "pageUrl", "page_url"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .or_else(|| {
            ["urls", "links"].iter().find_map(|k| {
                input
                    .get(*k)
                    .and_then(Value::as_array)?
                    .iter()
                    .find_map(Value::as_str)
            })
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| clip_bytes(s, MAX_URL_BYTES))
}

/// A query-like argument, else the first string argument.
fn query_arg(input: Option<&Map<String, Value>>) -> Option<String> {
    let map = input?;
    [
        "query",
        "q",
        "search",
        "search_query",
        "searchQuery",
        "question",
        "topic",
        "libraryName",
        "library_name",
        "prompt",
    ]
    .iter()
    .find_map(|k| map.get(*k).and_then(Value::as_str))
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(|s| clip_bytes(s, MAX_QUERY_BYTES))
    .or_else(|| first_string(input))
}

/// The first non-empty string argument (depth one), first line only.
fn first_string(input: Option<&Map<String, Value>>) -> Option<String> {
    input?.values().find_map(|v| {
        let s = v.as_str()?.trim();
        let s = s.lines().next().unwrap_or("").trim();
        (!s.is_empty()).then(|| clip_bytes(s, MAX_QUERY_BYTES))
    })
}

/// Whether `s` reads as a web address (`https://…`, `www.…`, `example.com/…`).
pub fn looks_like_url(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return false;
    }
    if s.contains("://") || s.starts_with("www.") {
        return true;
    }
    let host = s.split(['/', '?', '#']).next().unwrap_or("");
    host.contains('.')
        && host
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

/// Links in free text: markdown `[title](url)` and bare `http(s)://` URLs, unique, in order.
pub fn links_in_text(text: &str, max: usize) -> Vec<WebLink> {
    let mut out: Vec<WebLink> = Vec::new();
    let mut from = 0;
    while out.len() < max {
        let Some(rel) = text[from..].find("http") else {
            break;
        };
        let start = from + rel;
        let tail = &text[start..];
        if !(tail.starts_with("http://") || tail.starts_with("https://")) {
            from = start + 4;
            continue;
        }
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`' | '<')
            })
            .unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches(['.', ',', ';', ':']);
        from = start + end.max(1);
        if url.len() <= "https://".len() || out.iter().any(|l| l.url == url) {
            continue;
        }
        // `[title](url)`: the title ends right before the URL.
        let title = text[..start]
            .strip_suffix("](")
            .and_then(|b| b.rfind('[').map(|i| &b[i + 1..]))
            .filter(|t| !t.contains('\n'))
            .map(|t| clip_chars(t.trim(), MAX_TITLE_CHARS))
            .unwrap_or_default();
        out.push(WebLink {
            title,
            url: clip_bytes(url, MAX_URL_BYTES),
        });
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Agent / Task
// ---------------------------------------------------------------------------------------------

fn agent_detail(response: &Value) -> Option<AgentDetail> {
    let from_obj = |o: &Map<String, Value>| {
        let id = ["agentId", "agent_id"]
            .iter()
            .find_map(|k| o.get(*k).and_then(Value::as_str))?
            .trim();
        Some(AgentDetail {
            agent_id: clip_bytes(id, MAX_ID_BYTES),
            status: o
                .get("status")
                .and_then(Value::as_str)
                .map(|s| clip_bytes(s.trim(), MAX_ID_BYTES)),
        })
    };
    let found = match response {
        Value::Object(o) => from_obj(o).or_else(|| {
            let text = response_text(response)?;
            id_in_text(&text).map(|agent_id| AgentDetail {
                agent_id,
                status: None,
            })
        }),
        other => {
            let text = response_text(other)?;
            id_in_text(&text).map(|agent_id| AgentDetail {
                agent_id,
                status: None,
            })
        }
    };
    found.filter(|a| !a.agent_id.is_empty())
}

/// `agentId: <id>` in an `Agent` result's text (an async launch says so).
fn id_in_text(text: &str) -> Option<String> {
    let at = text.find("agentId")?;
    let rest = text[at + "agentId".len()..].trim_start_matches([':', '=', ' ', '"']);
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(MAX_ID_BYTES)
        .collect();
    (!id.is_empty()).then_some(id)
}

// ---------------------------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------------------------

/// The text of a tool response: a string, MCP content blocks (`[{type: "text", text}]`, images
/// skipped), or an object's `content` / `result` / `text` / `output`. `None` when there is none.
pub fn response_text(response: &Value) -> Option<String> {
    match response {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => blocks_text(items),
        Value::Object(o) => {
            if let Some(items) = o.get("content").and_then(Value::as_array) {
                return blocks_text(items);
            }
            ["result", "text", "output", "content", "markdown", "message"]
                .iter()
                .find_map(|k| o.get(*k).and_then(Value::as_str))
                .map(str::to_string)
        }
        _ => None,
    }
}

fn blocks_text(items: &[Value]) -> Option<String> {
    let mut out = String::new();
    for item in items {
        let text = match item {
            Value::String(s) => s.as_str(),
            Value::Object(o) if o.get("type").and_then(Value::as_str) == Some("text") => {
                o.get("text").and_then(Value::as_str).unwrap_or("")
            }
            _ => continue,
        };
        if text.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(text);
        // More than any excerpt keeps: stop reading.
        if out.len() > 4 * MAX_FETCH_ANSWER_BYTES {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Unwraps Claude Code's `<persisted-output>` wrapper (a result too large to keep inline, saved
/// to a file, with a preview): returns the preview and `true`, or the text unchanged and `false`.
/// The saved file's path is dropped.
pub fn unwrap_persisted(text: &str) -> (String, bool) {
    let t = text.trim_start();
    let Some(inner) = t.strip_prefix("<persisted-output>") else {
        return (text.to_string(), false);
    };
    let inner = match inner.find("</persisted-output>") {
        Some(end) => &inner[..end],
        None => inner,
    };
    let kept: Vec<&str> = inner
        .lines()
        .filter(|l| {
            let l = l.trim_start();
            !(l.starts_with("Output too large")
                || l.starts_with("Full output saved to")
                || l.starts_with("Preview (first"))
        })
        .collect();
    (kept.join("\n").trim().to_string(), true)
}

/// Drops Claude Code's `<tool_use_error>` markup around an error.
fn strip_error_markup(s: &str) -> String {
    s.replace("<tool_use_error>", "")
        .replace("</tool_use_error>", "")
}

fn push_link(links: &mut Vec<WebLink>, item: &Value, max: usize) {
    if links.len() >= max {
        return;
    }
    let Some(o) = item.as_object() else {
        return;
    };
    let Some(url) = o
        .get("url")
        .or_else(|| o.get("link"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty())
    else {
        return;
    };
    let url = clip_bytes(url, MAX_URL_BYTES);
    if links.iter().any(|l| l.url == url) {
        return;
    }
    let title = o
        .get("title")
        .or_else(|| o.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    links.push(WebLink {
        title: clip_chars(title, MAX_TITLE_CHARS),
        url,
    });
}

/// Keeps the head of `s` within `max` bytes, ellipsis included when cut.
fn clip_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max.saturating_sub('…'.len_utf8());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Keeps at most `max` characters, ellipsis included when cut.
fn clip_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some(_) => {
            let end = s
                .char_indices()
                .nth(max.saturating_sub(1))
                .map_or(s.len(), |(i, _)| i);
            format!("{}…", &s[..end])
        }
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn search(d: Option<ToolDetail>) -> SearchDetail {
        match d {
            Some(ToolDetail::Search(s)) => s,
            other => panic!("not a search: {other:?}"),
        }
    }

    fn fetch(d: Option<ToolDetail>) -> FetchDetail {
        match d {
            Some(ToolDetail::Fetch(f)) => f,
            other => panic!("not a fetch: {other:?}"),
        }
    }

    fn browse(d: Option<ToolDetail>) -> BrowseDetail {
        match d {
            Some(ToolDetail::Browse(b)) => b,
            other => panic!("not a browse: {other:?}"),
        }
    }

    #[test]
    fn classifies_tools() {
        assert_eq!(classify("WebSearch"), Some(ToolClass::WebSearch));
        assert_eq!(classify("WebFetch"), Some(ToolClass::WebFetch));
        assert_eq!(classify("Task"), Some(ToolClass::Agent));
        assert_eq!(classify("Agent"), Some(ToolClass::Agent));
        assert_eq!(
            classify("mcp__Claude_Browser__navigate"),
            Some(ToolClass::Browser { batch: false })
        );
        assert_eq!(
            classify("mcp__Claude_Browser__browser_batch"),
            Some(ToolClass::Browser { batch: true })
        );
        assert_eq!(
            classify("mcp__claude-in-chrome__get_page_text"),
            Some(ToolClass::Browser { batch: false })
        );
        assert_eq!(
            classify("mcp__playwright__browser_snapshot"),
            Some(ToolClass::Browser { batch: false })
        );
        assert_eq!(classify("mcp__fetch__fetch"), Some(ToolClass::Docs));
        assert_eq!(
            classify("mcp__context7__get-library-docs"),
            Some(ToolClass::Docs)
        );
        assert_eq!(classify("mcp__exa__web_search_exa"), Some(ToolClass::Docs));
        assert_eq!(
            classify("mcp__tavily__tavily-extract"),
            Some(ToolClass::Docs)
        );
        assert_eq!(classify("mcp__blender__execute_code"), None);
        assert_eq!(classify("mcp__examples__run"), None, "exa only as a word");
        assert_eq!(classify("mcp__glassbox__scene_apply"), None);
        assert_eq!(classify("Read"), None);
        assert_eq!(classify("Grep"), None);
        assert_eq!(classify("ToolSearch"), None);
    }

    #[test]
    fn browser_actions() {
        assert_eq!(browser_action("navigate"), Some(BrowseAction::Visit));
        assert_eq!(
            browser_action("browser_navigate"),
            Some(BrowseAction::Visit)
        );
        assert_eq!(browser_action("get_page_text"), Some(BrowseAction::Read));
        assert_eq!(browser_action("read_page"), Some(BrowseAction::Read));
        assert_eq!(browser_action("find"), Some(BrowseAction::Read));
        assert_eq!(browser_action("browser_snapshot"), Some(BrowseAction::Read));
        assert_eq!(browser_action("computer"), None);
        assert_eq!(browser_action("browser_click"), None);
        assert_eq!(browser_action("browser_take_screenshot"), None);
        assert_eq!(browser_action("form_input"), None);
        assert_eq!(browser_action("read_console_messages"), None);
        assert_eq!(browser_action("read_network_requests"), None);
        assert_eq!(
            browser_action("mcp__claude-in-chrome__read_console_messages"),
            None
        );
        assert_eq!(browser_action("browser_console_messages"), None);
        assert_eq!(browser_action("browser_network_requests"), None);
        assert_eq!(
            browser_action("mcp__Claude_Browser__navigate"),
            Some(BrowseAction::Visit)
        );
    }

    #[test]
    fn web_search_hook_object() {
        let response = json!({
            "query": "egui viewports tutorial",
            "durationSeconds": 4.25,
            "searchCount": 1,
            "results": [
                {"tool_use_id": "srvtoolu_x", "content": [
                    {"title": "Viewports - egui docs", "url": "https://docs.example.org/egui/viewports"},
                    {"title": "Multiple windows", "url": "https://blog.example.com/egui-windows"}
                ]},
                "Egui supports **immediate** and deferred viewports."
            ]
        });
        let d = search(extract(
            "WebSearch",
            &json!({"query": "egui viewports"}),
            &response,
        ));
        assert_eq!(d.query, "egui viewports tutorial");
        assert_eq!(d.links.len(), 2);
        assert_eq!(d.links[0].title, "Viewports - egui docs");
        assert_eq!(d.links[1].url, "https://blog.example.com/egui-windows");
        assert_eq!(
            d.summary,
            "Egui supports **immediate** and deferred viewports."
        );
        assert_eq!(d.duration_ms, Some(4250));
        assert!(d.error.is_none());
    }

    #[test]
    fn web_search_transcript_string() {
        let text = "Web search results for query: \"rust \\\"quoted\\\" crates\"\n\nLinks: [{\"title\":\"A [b] c\",\"url\":\"https://a.example/1\"},{\"title\":\"Two\",\"url\":\"https://b.example/2\"}]\n\nHere is what I found.\n\nMore detail.";
        let d = search(extract(
            "WebSearch",
            &json!({"query": "rust crates"}),
            &json!(text),
        ));
        // The input's query wins over the text's.
        assert_eq!(d.query, "rust crates");
        assert_eq!(d.links.len(), 2);
        assert_eq!(d.links[0].title, "A [b] c");
        assert_eq!(d.summary, "Here is what I found.\n\nMore detail.");

        // As content blocks, with no input query.
        let blocks = json!([{"type": "text", "text": text}]);
        let d = search(extract("WebSearch", &Value::Null, &blocks));
        assert_eq!(d.query, "rust \\\"quoted\\\" crates");
        assert_eq!(d.links.len(), 2);
    }

    #[test]
    fn web_search_caps() {
        let links: Vec<Value> = (0..60)
            .map(|i| json!({"title": "t".repeat(500), "url": format!("https://e{i}.example/")}))
            .collect();
        let response = json!({
            "query": "q",
            "results": [{"tool_use_id": "x", "content": links}, "s".repeat(10_000)]
        });
        let d = search(extract("WebSearch", &Value::Null, &response));
        assert_eq!(d.links.len(), MAX_SEARCH_LINKS);
        assert!(
            d.links
                .iter()
                .all(|l| l.title.chars().count() <= MAX_TITLE_CHARS)
        );
        assert!(d.summary.len() <= MAX_SEARCH_SUMMARY_BYTES);
        let w = ToolDetail::Search(d).weight();
        assert!(w < 16 * 1024, "{w}");
    }

    #[test]
    fn web_search_failure() {
        let d = search(extract_failure(
            "WebSearch",
            &json!({"query": "latest wgpu release"}),
            "<tool_use_error>Search service unavailable</tool_use_error>",
        ));
        assert_eq!(d.query, "latest wgpu release");
        assert_eq!(d.error.as_deref(), Some("Search service unavailable"));
    }

    #[test]
    fn web_search_server_errors_are_failures() {
        let input = json!({"query": "egui"});
        // The error as a string among the results.
        let response = json!({"query": "egui", "durationSeconds": 0.4,
            "results": ["Web search error: max_uses_exceeded"]});
        let d = search(extract("WebSearch", &input, &response));
        assert_eq!(
            d.error.as_deref(),
            Some("Web search error: max_uses_exceeded")
        );
        assert!(d.summary.is_empty() && d.links.is_empty());
        // As a block.
        let response = json!({"query": "egui", "results": [{"tool_use_id": "srvtoolu_1",
            "content": {"type": "web_search_tool_result_error", "error_code": "too_many_requests"}}]});
        let d = search(extract("WebSearch", &input, &response));
        assert_eq!(
            d.error.as_deref(),
            Some("Web search error: too_many_requests")
        );
        // The transcript's text form.
        let d = search(extract(
            "WebSearch",
            &input,
            &json!("Web search error: unavailable"),
        ));
        assert_eq!(d.error.as_deref(), Some("Web search error: unavailable"));
        // Results that merely mention errors are results.
        let response = json!({"query": "egui", "results": [
            {"tool_use_id": "srvtoolu_2", "content": [{"title": "Errors in egui", "url": "https://ex.org/e"}]},
            "Search results about error handling."]});
        let d = search(extract("WebSearch", &input, &response));
        assert_eq!(d.error, None);
        assert_eq!(d.links.len(), 1);
    }

    #[test]
    fn web_fetch_hook_object() {
        let response = json!({
            "url": "https://docs.example.org/guide",
            "code": 200,
            "codeText": "OK",
            "bytes": 34_812,
            "durationMs": 1830,
            "result": "The guide says **use a ViewportId**."
        });
        let input = json!({"url": "https://docs.example.org/guide", "prompt": "How are viewports identified?"});
        let d = fetch(extract("WebFetch", &input, &response));
        assert_eq!(d.url, "https://docs.example.org/guide");
        assert_eq!(d.prompt, "How are viewports identified?");
        assert_eq!(d.code, Some(200));
        assert_eq!(d.bytes, Some(34_812));
        assert_eq!(d.duration_ms, Some(1830));
        assert_eq!(d.answer, "The guide says **use a ViewportId**.");
        assert!(!d.truncated && d.redirect_to.is_none() && d.error.is_none());
    }

    #[test]
    fn web_fetch_http_error_object() {
        let response = json!({"url": "https://x.example/gone", "code": 404, "codeText": "Not Found", "bytes": 0, "durationMs": 120, "result": ""});
        let d = fetch(extract(
            "WebFetch",
            &json!({"url": "https://x.example/gone", "prompt": "p"}),
            &response,
        ));
        assert_eq!(d.code, Some(404));
        assert_eq!(d.error.as_deref(), Some("HTTP 404 Not Found"));
    }

    #[test]
    fn web_fetch_transcript_string_and_errors() {
        let input = json!({"url": "https://a.example/page", "prompt": "Summarize"});
        let d = fetch(extract("WebFetch", &input, &json!("A short summary.")));
        assert_eq!(d.answer, "A short summary.");
        assert_eq!(d.url, "https://a.example/page");
        assert!(d.error.is_none());

        let d = fetch(extract(
            "WebFetch",
            &input,
            &json!("Request failed with status code 403"),
        ));
        assert_eq!(
            d.error.as_deref(),
            Some("Request failed with status code 403")
        );
        assert_eq!(d.code, Some(403));
        assert!(d.answer.is_empty());

        let d = fetch(extract_failure(
            "WebFetch",
            &input,
            "Request failed with status code 500",
        ));
        assert_eq!(d.code, Some(500));
        assert_eq!(d.prompt, "Summarize");

        for err in [
            "Error: Request failed with status code 502",
            "Invalid URL",
            "Domain blocked.example is not allowed to be fetched",
            "Claude Code is unable to fetch from www.blocked.example",
        ] {
            let d = fetch(extract("WebFetch", &input, &json!(err)));
            assert_eq!(d.error.as_deref(), Some(err), "{err}");
            assert!(d.answer.is_empty());
        }
    }

    #[test]
    fn web_fetch_answers_that_start_like_errors_are_answers() {
        let input = json!({"url": "https://a.example/page", "prompt": "Summarize"});
        for answer in [
            "Error handling in Rust is done with the Result type.",
            "Error: none. The page lists three install steps.",
            "Domain names are case-insensitive.",
            "Invalid URLs are rejected by the parser, the page says.\n\nIt then lists examples.",
        ] {
            let d = fetch(extract("WebFetch", &input, &json!(answer)));
            assert!(d.error.is_none(), "{answer}");
            assert_eq!(d.answer, answer);
        }
    }

    #[test]
    fn web_fetch_redirect() {
        let text = "REDIRECT DETECTED: The URL redirects to a different host.\n\nOriginal URL: https://old.example/docs\nRedirect URL: https://new.example/docs\nStatus: 301 Moved Permanently\n\nTo complete your request, I need to fetch content from the redirected URL. Please use WebFetch again with these parameters:\n- url: \"https://new.example/docs\"\n- prompt: \"Summarize\"";
        let input = json!({"url": "https://old.example/docs", "prompt": "Summarize"});
        let d = fetch(extract("WebFetch", &input, &json!(text)));
        assert_eq!(d.redirect_to.as_deref(), Some("https://new.example/docs"));
        assert_eq!(d.code, Some(301));
        assert!(d.error.is_none());
        // The object form: the status code comes from the response.
        let d = fetch(extract(
            "WebFetch",
            &input,
            &json!({"url": "https://old.example/docs", "code": 302, "codeText": "Found", "bytes": 0, "durationMs": 40, "result": text}),
        ));
        assert_eq!(d.code, Some(302));
        assert_eq!(d.redirect_to.as_deref(), Some("https://new.example/docs"));
    }

    #[test]
    fn web_fetch_persisted_output_and_cap() {
        let text = "<persisted-output>\nOutput too large (61.2KB). Full output saved to: /tmp/x/tool-results/abc.txt\n\nPreview (first 2KB):\n# Title\nBody text.\n</persisted-output>";
        let d = fetch(extract(
            "WebFetch",
            &json!({"url": "https://a.example/", "prompt": "p"}),
            &json!(text),
        ));
        assert_eq!(d.answer, "# Title\nBody text.");
        assert!(d.truncated);
        assert!(!d.answer.contains("tool-results"));

        let long = "é".repeat(MAX_FETCH_ANSWER_BYTES);
        let d = fetch(extract(
            "WebFetch",
            &json!({"url": "https://a.example/"}),
            &json!({"url": "https://a.example/", "code": 200, "result": long}),
        ));
        assert!(d.answer.len() <= MAX_FETCH_ANSWER_BYTES);
        assert!(d.truncated);
    }

    #[test]
    fn browser_single_tools() {
        let d = browse(extract(
            "mcp__Claude_Browser__navigate",
            &json!({"url": "https://shop.example/item/7"}),
            &json!([{"type": "text", "text": "Navigated."}]),
        ));
        assert_eq!(d.steps.len(), 1);
        assert_eq!(d.steps[0].action, BrowseAction::Visit);
        assert_eq!(d.steps[0].target, "https://shop.example/item/7");
        assert!(d.steps[0].excerpt.is_empty());

        // "back" is not a page.
        assert!(from_input("mcp__Claude_Browser__navigate", &json!({"url": "back"})).is_none());

        let d = browse(extract(
            "mcp__claude-in-chrome__get_page_text",
            &json!({"tabId": 3}),
            &json!({"content": [
                {"type": "text", "text": "Page body text"},
                {"type": "image", "data": "AAAA", "mimeType": "image/png"}
            ]}),
        ));
        assert_eq!(d.steps[0].action, BrowseAction::Read);
        assert_eq!(d.steps[0].target, "");
        assert_eq!(d.steps[0].excerpt, "Page body text");
        // Images are never kept.
        assert!(!format!("{d:?}").contains("AAAA"));

        assert!(
            extract(
                "mcp__Claude_Browser__computer",
                &json!({"action": "left_click"}),
                &json!("ok")
            )
            .is_none()
        );
    }

    #[test]
    fn browser_batch_expands() {
        let input = json!({"actions": [
            {"name": "navigate", "input": {"url": "https://news.example/a"}},
            {"name": "computer", "input": {"action": "screenshot"}},
            {"name": "get_page_text", "input": {}},
            {"name": "navigate", "input": {"url": "https://news.example/b"}},
            {"name": "find", "input": {"query": "price"}}
        ]});
        let d = browse(extract(
            "mcp__Claude_Browser__browser_batch",
            &input,
            &json!([{"type": "text", "text": "Found: $12"}]),
        ));
        let actions: Vec<BrowseAction> = d.steps.iter().map(|s| s.action).collect();
        assert_eq!(
            actions,
            [
                BrowseAction::Visit,
                BrowseAction::Read,
                BrowseAction::Visit,
                BrowseAction::Read
            ]
        );
        assert_eq!(d.steps[3].excerpt, "Found: $12");
        assert!(d.steps[1].excerpt.is_empty());

        let many: Vec<Value> = (0..40)
            .map(
                |i| json!({"name": "navigate", "input": {"url": format!("https://e.example/{i}")}}),
            )
            .collect();
        let d = browse(from_input(
            "mcp__Claude_Browser__browser_batch",
            &json!({"actions": many}),
        ));
        assert_eq!(d.steps.len(), MAX_BROWSE_STEPS);

        // Nothing research-like in the batch.
        assert!(
            from_input(
                "mcp__Claude_Browser__browser_batch",
                &json!({"actions": [{"name": "computer", "input": {"action": "left_click"}}]})
            )
            .is_none()
        );
    }

    #[test]
    fn browser_failure() {
        let d = browse(extract_failure(
            "mcp__Claude_Browser__navigate",
            &json!({"url": "https://down.example/"}),
            "net::ERR_NAME_NOT_RESOLVED",
        ));
        assert_eq!(d.error.as_deref(), Some("net::ERR_NAME_NOT_RESOLVED"));
        assert_eq!(d.steps[0].target, "https://down.example/");
    }

    #[test]
    fn docs_tools() {
        let d = browse(extract(
            "mcp__context7__get-library-docs",
            &json!({"context7CompatibleLibraryID": "/example/egui", "topic": "viewports"}),
            &json!({"content": [{"type": "text", "text": "See [Viewports](https://docs.example.org/vp) and https://docs.example.org/api."}]}),
        ));
        assert_eq!(d.steps[0].action, BrowseAction::Read);
        assert_eq!(d.steps[0].target, "/example/egui");
        assert_eq!(d.steps[0].links.len(), 2);
        assert_eq!(d.steps[0].links[0].title, "Viewports");
        assert_eq!(d.steps[0].links[1].url, "https://docs.example.org/api");

        let d = browse(extract(
            "mcp__exa__web_search_exa",
            &json!({"numResults": 5, "query": "wgpu surface lost"}),
            &json!("1. https://a.example/x\n2. https://a.example/x\n3. https://b.example/y"),
        ));
        assert_eq!(d.steps[0].action, BrowseAction::Search);
        assert_eq!(d.steps[0].target, "wgpu surface lost");
        assert_eq!(d.steps[0].links.len(), 2, "unique links");

        let d = browse(from_input(
            "mcp__fetch__fetch",
            &json!({"url": "https://r.example/readme"}),
        ));
        assert_eq!(d.steps[0].action, BrowseAction::Read);
        assert_eq!(d.steps[0].target, "https://r.example/readme");

        // A list of pages: the first one.
        let d = browse(from_input(
            "mcp__tavily__tavily-extract",
            &json!({"urls": ["https://a.example.org/x", "https://b.example.org/y"]}),
        ));
        assert_eq!(d.steps[0].action, BrowseAction::Read);
        assert_eq!(d.steps[0].target, "https://a.example.org/x");
    }

    #[test]
    fn excerpt_is_capped() {
        let d = browse(extract(
            "mcp__claude-in-chrome__read_page",
            &json!({}),
            &json!("x".repeat(50_000)),
        ));
        assert!(d.steps[0].excerpt.len() <= MAX_EXCERPT_BYTES);
    }

    #[test]
    fn agent_ids() {
        let d = extract(
            "Agent",
            &json!({"description": "Research", "subagent_type": "general-purpose"}),
            &json!({"status": "completed", "agentId": "a1b2c3", "content": [{"type": "text", "text": "done"}], "totalToolUseCount": 7}),
        );
        assert_eq!(
            d,
            Some(ToolDetail::Agent(AgentDetail {
                agent_id: "a1b2c3".into(),
                status: Some("completed".into())
            }))
        );
        // An async launch says it in text.
        let d = extract(
            "Task",
            &Value::Null,
            &json!(
                "Async agent launched successfully.\nagentId: f00d-42 (use it to check on the agent)"
            ),
        );
        assert_eq!(
            d.and_then(|d| d.agent_id().map(str::to_string)).as_deref(),
            Some("f00d-42")
        );
        // No id: no detail.
        assert!(
            extract(
                "Task",
                &Value::Null,
                &json!({"content": [{"type": "text", "text": "ok"}]})
            )
            .is_none()
        );
        assert!(extract_failure("Task", &Value::Null, "boom").is_none());
    }

    #[test]
    fn links_in_text_edges() {
        let l = links_in_text("no links here, just http and https words", 5);
        assert!(l.is_empty());
        let l = links_in_text(
            "<https://a.example/p>. (https://b.example/q), https://c.example/r;",
            2,
        );
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].url, "https://a.example/p");
        assert_eq!(l[1].url, "https://b.example/q");
    }

    #[test]
    fn urls() {
        assert!(looks_like_url("https://a.b/c"));
        assert!(looks_like_url("www.example.com"));
        assert!(looks_like_url("example.com/path"));
        assert!(!looks_like_url("back"));
        assert!(!looks_like_url("/example/egui"));
        assert!(!looks_like_url("notes"));
        assert!(!looks_like_url("a b.com"));
    }

    #[test]
    fn serde_round_trip() {
        let d = extract(
            "WebFetch",
            &json!({"url": "https://a.example/", "prompt": "p"}),
            &json!({"url": "https://a.example/", "code": 200, "bytes": 10, "durationMs": 5, "result": "r"}),
        )
        .unwrap();
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["kind"], "fetch");
        let back: ToolDetail = serde_json::from_value(v).unwrap();
        assert_eq!(back, d);
    }
}
