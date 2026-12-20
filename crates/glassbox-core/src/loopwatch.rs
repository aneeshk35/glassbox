//! Problems and doom-loop watch.
//!
//! [`ProblemIndex`] derives, purely from the [`Model`], the list of things that went wrong (failed
//! tool calls and error statuses) and whether Claude looks stuck in a loop:
//!
//! * A failure is a tool call with `ok == Some(false)`, except shell calls that were interrupted
//!   or whose non-zero exit is expected (see [`expected_nonzero`]). `Level::Error` statuses are
//!   problems too (with an empty `tool_id`).
//! * A problem is resolved once a later call in the same session with the same tool and the same
//!   normalised command (or summary, for other tools) succeeds; an error status, once a later
//!   `Level::Success` status of the same session arrives.
//! * [`LoopKind::Repeat`]: the same failing call, again and again, with no success of it between.
//! * [`LoopKind::Alternate`]: two different calls failing in turn (A, B, A, B).
//! * [`LoopKind::Revert`]: an edit that puts back text an earlier edit of the same file removed,
//!   with at least one failure in between. It ends once every failure of the session since the
//!   first of those edits is resolved.
//!
//! Repetition alone never alerts: only failures do. Work is bounded by the model's own caps
//! ([`crate::model::MAX_TOOL_CALLS`] calls, [`crate::model::DEFAULT_CAPACITY`] events), and
//! [`ProblemIndex::update`] recomputes only when the model or the filter changed.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use serde_json::Value;

use crate::event::{EventKind, Level, SessionKey};
use crate::model::{Model, TerminalEntry, ToolCall, file_key};

/// At most this many problems are kept (the newest).
pub const MAX_PROBLEMS: usize = 200;
/// Longest problem cause, in chars.
const MAX_CAUSE_CHARS: usize = 200;
/// Longest problem title or loop label, in chars.
const MAX_LABEL_CHARS: usize = 120;
/// Earlier edits remembered per file when looking for reverts.
const MAX_EDITS_PER_FILE: usize = 256;

/// Case-sensitive markers of the line that explains a failure.
const ERROR_MARKERS: [&str; 8] = [
    "error[",
    "error:",
    "Error:",
    "FAIL",
    "Traceback",
    "panicked",
    "npm ERR!",
    "\u{2717}",
];

/// Weaker markers, looked for when no [`ERROR_MARKERS`] line is found (a warning that something
/// was "not found" must not hide a compiler error further down).
const WEAK_ERROR_MARKERS: [&str; 4] = [
    "not found",
    "not recognized",
    "Exception",
    "No such file or directory",
];

/// Bytes at the start of each output stream searched for an error marker. Compilers and test
/// runners print the first error early; this bounds the work for huge outputs.
const MAX_SCAN_BYTES: usize = 16 * 1024;

/// The line of a command's output that best explains its failure: the first line (stdout first,
/// then stderr) containing an error marker such as `error[`, `error:`, `FAIL`, `panicked` or
/// `command not found` (for a Python `Traceback`, the exception line that ends it), otherwise the
/// last stderr line with a word in it (not a bare number or punctuation). Trimmed, and cut to
/// 200 chars. Only the first 16 KiB of each stream are searched for markers.
pub fn first_error_line<'a>(stdout: &'a str, stderr: &'a str) -> Option<&'a str> {
    marker_line(stdout, &ERROR_MARKERS)
        .or_else(|| marker_line(stderr, &ERROR_MARKERS))
        .or_else(|| marker_line(stdout, &WEAK_ERROR_MARKERS))
        .or_else(|| marker_line(stderr, &WEAK_ERROR_MARKERS))
        .or_else(|| {
            stderr
                .lines()
                .map(str::trim)
                .rev()
                .find(|l| l.chars().any(char::is_alphabetic))
        })
        .map(|l| clip_str(l, MAX_CAUSE_CHARS))
}

/// The trimmed first line of `text` holding an error marker, searching its head only. A Python
/// traceback gives its exception line: the last unindented line after `Traceback ...`.
fn marker_line<'a>(text: &'a str, markers: &[&str]) -> Option<&'a str> {
    let head = &text[..text.floor_char_boundary(MAX_SCAN_BYTES)];
    // The earliest marker occurrence lies on the first line that holds any marker.
    let at = markers.iter().filter_map(|m| head.find(m)).min()?;
    let start = head[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let line = text[start..end].trim();
    if line.starts_with("Traceback") {
        let after = &text[end..];
        let exception = after[..after.floor_char_boundary(MAX_SCAN_BYTES)]
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with(char::is_whitespace))
            .take_while(|l| !l.starts_with("Traceback"))
            .last();
        if let Some(e) = exception {
            return Some(e.trim());
        }
    }
    Some(line)
}

/// Whether a failed call is no error: the user interrupted it, or its command's non-zero exit is
/// expected ([`expected_nonzero`]). `term` is the call's terminal entry, if any; without one the
/// exit code comes from the top of the call's output preview (Claude Code puts it there). The
/// Problems view skips such failures, and the run state does not end a turn on them in an error.
pub fn quiet_failure(call: &ToolCall, term: Option<&TerminalEntry>) -> bool {
    if term.is_some_and(|t| t.interrupted) {
        return true;
    }
    // The terminal ring is shorter than the call list: for older shell calls, fall back to the
    // exit code Claude Code puts at the top of the error text.
    let exit = term.map_or_else(|| preview_exit_code(&call.output_preview), |t| t.exit_code);
    call_command(call, term).is_some_and(|c| expected_nonzero(c, exit))
}

/// A call's command line: its terminal entry's, else its input's `command`.
fn call_command<'a>(call: &'a ToolCall, term: Option<&'a TerminalEntry>) -> Option<&'a str> {
    term.map(|t| t.command.as_str())
        .filter(|c| !c.trim().is_empty())
        .or_else(|| call.input.get("command").and_then(Value::as_str))
}

/// Whether a non-zero exit is the command's normal "no" answer rather than a failure: exit 1 of
/// `grep`, `rg`, `egrep`, `fgrep`, `diff`, `cmp`, `test`, `[` or `git diff --exit-code` (or
/// `--quiet`) as the command whose status the shell returns: the last command of the last
/// pipeline (`cat f | grep x`, `cd d && grep x`), skipping trailing `&& echo ...`-style commands
/// that cannot fail, leading `VAR=value` assignments and git's global options.
pub fn expected_nonzero(command: &str, exit: Option<i32>) -> bool {
    if exit != Some(1) {
        return false;
    }
    let Some(status_cmd) = status_command(command) else {
        return false;
    };
    let mut words = status_cmd
        .split_whitespace()
        .skip_while(|w| is_assignment(w));
    let Some(program) = words.next() else {
        return false;
    };
    match program_name(program) {
        "grep" | "rg" | "egrep" | "fgrep" | "diff" | "cmp" | "test" | "[" => true,
        "git" => loop {
            match words.next() {
                // Global options that take a separate value.
                Some("-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace") => {
                    words.next();
                }
                Some(w) if w.starts_with('-') => {}
                Some("diff") => break words.any(|w| w == "--exit-code" || w == "--quiet"),
                _ => break false,
            }
        },
        _ => false,
    }
}

/// `grep` from `/usr/bin/grep` or `grep.exe`.
fn program_name(word: &str) -> &str {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    name.strip_suffix(".exe").unwrap_or(name)
}

/// `NAME=value`, a variable assignment before a command.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// How a simple command is joined to the one before it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Joint {
    /// `;`, a newline, `||` or `&`: the status comes from what follows.
    List,
    /// `&&`.
    And,
    /// `|` or `|&`.
    Pipe,
}

/// Splits a shell command line at its unquoted control operators.
fn split_commands(command: &str) -> Vec<(Joint, &str)> {
    let b = command.as_bytes();
    let mut out = Vec::new();
    let (mut joint, mut start, mut i) = (Joint::List, 0, 0);
    let (mut single, mut double, mut escaped) = (false, false, false);
    while let Some(&c) = b.get(i) {
        i += 1;
        if escaped {
            escaped = false;
            continue;
        }
        let next = b.get(i).copied();
        let (op, len) = match c {
            b'\\' if !single => {
                escaped = true;
                continue;
            }
            b'\'' if !double => {
                single = !single;
                continue;
            }
            b'"' if !single => {
                double = !double;
                continue;
            }
            _ if single || double => continue,
            b'&' if next == Some(b'&') => (Joint::And, 2),
            // Redirections: `2>&1`, `<&3`, `&>file`.
            b'&' if next == Some(b'>') || matches!(b.get(i.wrapping_sub(2)), Some(b'>' | b'<')) => {
                continue;
            }
            b'|' if next == Some(b'|') => (Joint::List, 2),
            b'|' if next == Some(b'&') => (Joint::Pipe, 2),
            b'|' => (Joint::Pipe, 1),
            b';' | b'\n' | b'&' => (Joint::List, 1),
            _ => continue,
        };
        out.push((joint, &command[start..i - 1]));
        joint = op;
        i += len - 1;
        start = i;
    }
    out.push((joint, &command[start..]));
    out.retain(|(_, cmd)| !cmd.trim().is_empty());
    out
}

/// The simple command whose exit status the whole command line returns (see
/// [`expected_nonzero`]).
fn status_command(command: &str) -> Option<&str> {
    let parts = split_commands(command);
    let chain = &parts[parts
        .iter()
        .rposition(|(j, _)| *j == Joint::List)
        .unwrap_or(0)..];
    // The last command of each pipeline in the `&&` chain, newest first.
    let mut ends = chain
        .iter()
        .enumerate()
        .filter(|&(k, _)| chain.get(k + 1).is_none_or(|(j, _)| *j != Joint::Pipe))
        .map(|(_, (_, cmd))| *cmd)
        .rev();
    let last = ends.next()?;
    let cannot_fail = |cmd: &str| {
        let program = cmd.split_whitespace().find(|w| !is_assignment(w));
        matches!(
            program.map(program_name),
            Some("echo" | "printf" | "true" | ":")
        )
    };
    if !cannot_fail(last) {
        return Some(last);
    }
    // `grep -q x f && echo found`: when the echo ran, the status is 0.
    ends.find(|cmd| !cannot_fail(cmd)).or(Some(last))
}

/// A command reduced to what identifies it: whitespace collapsed, and trailing `2>&1`,
/// `| tail ...`, `| head ...` and `; echo $?` removed (repeatedly, so
/// `npm test 2>&1 | tail -20` becomes `npm test`).
pub fn normalize_command(cmd: &str) -> String {
    let mut s = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let keep = strip_command_suffix(&s).map(|rest| rest.trim_end().len());
        match keep {
            Some(len) if len < s.len() => s.truncate(len),
            _ => return s,
        }
    }
}

/// `s` without one trailing noise suffix (see [`normalize_command`]), if it has one.
fn strip_command_suffix(s: &str) -> Option<&str> {
    if let Some(rest) = s.strip_suffix("2>&1") {
        return Some(rest);
    }
    if let Some(rest) = s
        .strip_suffix("; echo $?")
        .or_else(|| s.strip_suffix(";echo $?"))
    {
        return Some(rest);
    }
    let pipe = s.rfind('|')?;
    let (head, tail) = (&s[..pipe], &s[pipe + 1..]);
    if head.ends_with('|') {
        return None;
    }
    let program = tail.split_whitespace().next()?;
    matches!(program, "tail" | "head").then_some(head)
}

/// Char-boundary-safe prefix of at most `max_chars` chars.
fn clip_str(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Something that went wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The failed tool call's id; empty for an error status.
    pub tool_id: String,
    pub session: SessionKey,
    /// When it failed, ms since the Unix epoch.
    pub at_ms: u64,
    /// Tool and summary, e.g. `Bash npm test`, or the status text.
    pub title: String,
    /// The line that explains it ([`first_error_line`] or the tool's output preview).
    pub cause: Option<String>,
    /// A later identical call in the same session succeeded (for an error status: a later success
    /// status of the same session arrived).
    pub resolved: bool,
}

/// The shape of a doom loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LoopKind {
    /// The same call failing again and again.
    Repeat,
    /// Two calls failing in turn: A, B, A, B.
    Alternate,
    /// An edit putting back text an earlier edit removed, with a failure between.
    Revert,
}

/// A detected doom loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopAlert {
    /// Stable identity of the loop (session plus the repeated call or file), for de-duplicating
    /// notifications.
    pub key: u64,
    /// What is looping, e.g. `npm test`, `npm test / cargo build`, or a file name.
    pub label: String,
    /// Failures (Repeat), A/B cycles (Alternate) or reverts (Revert).
    pub count: u32,
    pub first_ms: u64,
    pub last_ms: u64,
    pub kind: LoopKind,
}

/// When repetition becomes a loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thresholds {
    /// Failures of the same call that make a [`LoopKind::Repeat`].
    pub repeat: u32,
    /// A/B cycles that make a [`LoopKind::Alternate`].
    pub alternate_cycles: u32,
    /// Everything in a loop happens within this span; an alert whose last failure is older than
    /// this is no longer active.
    pub window_ms: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            repeat: 3,
            alternate_cycles: 2,
            window_ms: 15 * 60 * 1000,
        }
    }
}

/// Problems and loops, derived from a [`Model`] and cached by its first and last `seq`.
#[derive(Clone, Debug, Default)]
pub struct ProblemIndex {
    /// Inputs of the last computation: model `first_seq` and `last_seq` (a model swapped in
    /// place, such as an undone clear, can end on the same seq), its retired sessions'
    /// revision, session filter, thresholds.
    computed_for: Option<(u64, u64, u64, Option<SessionKey>, Thresholds)>,
    revision: u64,
    problems: Vec<Problem>,
    /// Every loop still unbroken, active or stale, with its session.
    alerts: Vec<(SessionKey, LoopAlert)>,
    /// Newest event time of the filtered sessions.
    latest_ms: u64,
    window_ms: u64,
    /// Causes of the listed failed calls whose shell output had arrived, by (session, tool id):
    /// that output never changes, so its cause is worked out once.
    causes: HashMap<(SessionKey, String), Option<String>>,
}

/// How a finished tool call counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Success,
    Failure,
}

/// A finished, non-excluded tool call with its identities.
struct Classified<'a> {
    call: &'a ToolCall,
    term: Option<&'a TerminalEntry>,
    outcome: Outcome,
    /// Tool plus normalised command or summary: what resolves a problem.
    resolve_key: String,
    /// Hash of session, tool and normalised input: what repeats in a loop.
    loop_key: u64,
    /// Normalised command (shell calls) or `tool summary`.
    label: String,
}

impl Classified<'_> {
    /// When the call finished (or started, if its end time is unknown).
    fn at_ms(&self) -> u64 {
        self.call.ended_ms.unwrap_or(self.call.started_ms)
    }
}

/// A problem before it is materialised: causes are only worked out for the problems kept.
enum Pending<'c, 'a> {
    /// A failed call and whether it was resolved.
    Call(&'c Classified<'a>, bool),
    Status(Problem),
}

impl Pending<'_, '_> {
    fn at_ms(&self) -> u64 {
        match self {
            Pending::Call(c, _) => c.at_ms(),
            Pending::Status(p) => p.at_ms,
        }
    }
}

/// The current run of one repeated failing call.
struct RepeatRun {
    /// Failure times within the window, oldest first.
    times: Vec<u64>,
    /// Index into the classified calls of the latest failure (for the label).
    last: usize,
}

/// A remembered edit's removed text.
struct PastEdit {
    old_hash: u64,
    ts_ms: u64,
    /// The session's failure count when the edit happened.
    failures: u32,
}

impl ProblemIndex {
    /// Creates an empty index (computed on the first [`ProblemIndex::update`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Recomputes from `model` (only the sessions matching `filter`, all not retired when `None`:
    /// see [`Model::counts_session`]) if the model's first or last `seq`, its retired sessions,
    /// the filter or the thresholds changed since the last call. Returns whether it recomputed.
    pub fn update(
        &mut self,
        model: &Model,
        filter: Option<&SessionKey>,
        thresholds: &Thresholds,
    ) -> bool {
        let inputs = (
            model.first_seq(),
            model.last_seq(),
            model.retired_rev(),
            filter.cloned(),
            *thresholds,
        );
        if self.computed_for.as_ref() == Some(&inputs) {
            return false;
        }
        self.computed_for = Some(inputs);
        self.revision = self.revision.wrapping_add(1);
        self.recompute(model, filter, thresholds);
        true
    }

    /// Bumped each time [`ProblemIndex::update`] recomputes, so callers can cache views of it.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Problems, newest first, at most [`MAX_PROBLEMS`].
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// Problems not resolved yet, newest first.
    pub fn unresolved(&self) -> impl Iterator<Item = &Problem> + '_ {
        self.problems.iter().filter(|p| !p.resolved)
    }

    /// The most recent loop still going on: not broken by a success, and its last failure within
    /// the window of the filtered sessions' newest event. Use [`ProblemIndex::active_loop_at`]
    /// with the wall clock to also let a loop expire while nothing happens.
    pub fn active_loop(&self) -> Option<&LoopAlert> {
        self.active_loop_at(self.latest_ms)
    }

    /// The most recent loop still going on at `now_ms` (ms since the Unix epoch): not broken by
    /// a success, and its last failure within the window before `now_ms`. Cheap: no recompute.
    pub fn active_loop_at(&self, now_ms: u64) -> Option<&LoopAlert> {
        self.alerts
            .iter()
            .map(|(_, a)| a)
            .filter(|a| now_ms.saturating_sub(a.last_ms) <= self.window_ms)
            .max_by_key(|a| (a.last_ms, a.count))
    }

    /// The session of the loop whose [`LoopAlert::key`] is `key`, while it is unbroken.
    pub fn loop_session(&self, key: u64) -> Option<&SessionKey> {
        self.alerts
            .iter()
            .find(|(_, a)| a.key == key)
            .map(|(s, _)| s)
    }

    fn recompute(&mut self, model: &Model, filter: Option<&SessionKey>, th: &Thresholds) {
        let keep = |s: &SessionKey| model.counts_session(filter, s);
        let terminal: HashMap<(&SessionKey, &str), &TerminalEntry> = model
            .terminal()
            .iter()
            .filter(|t| keep(&t.session))
            .map(|t| ((&t.session, t.id.as_str()), t))
            .collect();
        let calls: Vec<Classified<'_>> = model
            .tool_calls()
            .iter()
            .filter(|c| keep(&c.session))
            .filter_map(|c| classify(c, terminal.get(&(&c.session, c.id.as_str())).copied()))
            .collect();

        // Resolution: walking backwards, a failure is resolved if the same call succeeded later.
        let mut succeeded_later: HashSet<(&SessionKey, &str)> = HashSet::new();
        let mut resolved = vec![false; calls.len()];
        for (i, c) in calls.iter().enumerate().rev() {
            let key = (&c.call.session, c.resolve_key.as_str());
            match c.outcome {
                Outcome::Success => {
                    succeeded_later.insert(key);
                }
                Outcome::Failure => resolved[i] = succeeded_later.contains(&key),
            }
        }

        let mut alerts = loop_alerts(&calls, th);
        let failing: HashSet<(&SessionKey, &str)> = calls
            .iter()
            .filter(|c| c.outcome == Outcome::Failure)
            .map(|c| (&c.call.session, c.call.id.as_str()))
            .collect();
        let scan = scan_events(model, &keep, &failing, th);

        // A revert loop is over once every failure since its first edit has been fixed.
        let mut last_unresolved: HashMap<&SessionKey, u64> = HashMap::new();
        for (c, _) in calls
            .iter()
            .zip(&resolved)
            .filter(|&(c, &r)| c.outcome == Outcome::Failure && !r)
        {
            let at = last_unresolved.entry(&c.call.session).or_default();
            *at = (*at).max(c.at_ms());
        }
        alerts.extend(
            scan.reverts
                .into_iter()
                .filter(|(s, a)| last_unresolved.get(s).is_some_and(|&at| at >= a.first_ms)),
        );

        let mut pending: Vec<Pending<'_, '_>> = calls
            .iter()
            .zip(&resolved)
            .filter(|(c, _)| c.outcome == Outcome::Failure)
            .map(|(c, &resolved)| Pending::Call(c, resolved))
            .chain(scan.statuses.into_iter().map(Pending::Status))
            .collect();
        // Newest first; among equal times, the later-recorded first.
        pending.reverse();
        pending.sort_by_key(|p| std::cmp::Reverse(p.at_ms()));
        pending.truncate(MAX_PROBLEMS);

        let mut causes = HashMap::with_capacity(pending.len());
        self.problems = pending
            .into_iter()
            .map(|p| match p {
                Pending::Status(p) => p,
                Pending::Call(c, resolved) => {
                    let key = (c.call.session.clone(), c.call.id.clone());
                    let cached = self.causes.remove(&key);
                    let cacheable =
                        cached.is_some() || c.term.is_some_and(|t| t.ended_ms.is_some());
                    let cause = cached.unwrap_or_else(|| call_cause(c));
                    if cacheable {
                        causes.insert(key, cause.clone());
                    }
                    call_problem(c, resolved, cause)
                }
            })
            .collect();
        self.causes = causes;
        self.alerts = alerts.into_iter().map(|(s, a)| (s.clone(), a)).collect();
        self.latest_ms = scan.latest_ms;
        self.window_ms = th.window_ms;
    }
}

/// Classifies a finished call; `None` for running calls and excluded failures (interrupted, or
/// an expected non-zero exit).
fn classify<'a>(call: &'a ToolCall, term: Option<&'a TerminalEntry>) -> Option<Classified<'a>> {
    let outcome = if call.ok? {
        Outcome::Success
    } else {
        Outcome::Failure
    };
    let command = call_command(call, term);
    if outcome == Outcome::Failure && quiet_failure(call, term) {
        return None;
    }
    let mut h = DefaultHasher::new();
    call.session.hash(&mut h);
    call.tool.hash(&mut h);
    let (identity, label) = match command {
        Some(cmd) => {
            let cmd = normalize_command(cmd);
            cmd.hash(&mut h);
            let label = clip_str(&cmd, MAX_LABEL_CHARS).to_string();
            (cmd, label)
        }
        None => {
            hash_value(&call.input, &mut h);
            (call.summary.clone(), title(call))
        }
    };
    Some(Classified {
        call,
        term,
        outcome,
        resolve_key: format!("{}\u{1f}{identity}", call.tool),
        loop_key: h.finish(),
        label,
    })
}

/// `N` from an error text starting with `Exit code N`.
fn preview_exit_code(preview: &str) -> Option<i32> {
    let first = preview.lines().next()?.trim();
    first.strip_prefix("Exit code ")?.trim().parse().ok()
}

/// `Bash npm test`: the tool and its summary.
fn title(call: &ToolCall) -> String {
    let t = if call.summary.is_empty() {
        call.tool.clone()
    } else {
        format!("{} {}", call.tool, call.summary)
    };
    clip_str(&t, MAX_LABEL_CHARS).to_string()
}

/// The line that explains a failed call: [`first_error_line`] of its shell output, else of its
/// output preview, else the preview's first non-empty line.
fn call_cause(c: &Classified<'_>) -> Option<String> {
    let preview = c.call.output_preview.as_str();
    c.term
        .and_then(|t| first_error_line(&t.stdout, &t.stderr))
        .or_else(|| first_error_line(preview, ""))
        .or_else(|| {
            preview
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| clip_str(l, MAX_CAUSE_CHARS))
        })
        .map(str::to_string)
}

fn call_problem(c: &Classified<'_>, resolved: bool, cause: Option<String>) -> Problem {
    Problem {
        tool_id: c.call.id.clone(),
        session: c.call.session.clone(),
        at_ms: c.at_ms(),
        title: title(c.call),
        cause,
        resolved,
    }
}

/// Repeat and Alternate loops still going on at the end of the calls.
fn loop_alerts<'a>(calls: &[Classified<'a>], th: &Thresholds) -> Vec<(&'a SessionKey, LoopAlert)> {
    let mut repeats: HashMap<u64, RepeatRun> = HashMap::new();
    // Per session: the trailing A, B, A, B run of failures, as (index into calls, time).
    let mut alternations: HashMap<&SessionKey, Vec<(usize, u64)>> = HashMap::new();
    for (i, c) in calls.iter().enumerate() {
        let t = c.at_ms();
        let run = alternations.entry(&c.call.session).or_default();
        match c.outcome {
            Outcome::Success => {
                repeats.remove(&c.loop_key);
                if run.iter().any(|&(j, _)| calls[j].loop_key == c.loop_key) {
                    run.clear();
                }
            }
            Outcome::Failure => {
                let r = repeats.entry(c.loop_key).or_insert_with(|| RepeatRun {
                    times: Vec::new(),
                    last: i,
                });
                r.times.retain(|&at| t.saturating_sub(at) <= th.window_ms);
                r.times.push(t);
                r.last = i;

                let key = c.loop_key;
                let n = run.len();
                let continues = match n {
                    0 => true,
                    1 => calls[run[0].0].loop_key != key,
                    _ => calls[run[n - 2].0].loop_key == key,
                };
                if !continues {
                    // Keep the previous failure if it can start a new A, B pair with this one.
                    let prev = run[n - 1];
                    run.clear();
                    if calls[prev.0].loop_key != key {
                        run.push(prev);
                    }
                }
                run.push((i, t));
                let stale = run
                    .iter()
                    .take_while(|&&(_, at)| t.saturating_sub(at) > th.window_ms)
                    .count();
                run.drain(..stale);
            }
        }
    }

    let mut alerts = Vec::new();
    for r in repeats.values() {
        let count = u32::try_from(r.times.len()).unwrap_or(u32::MAX);
        if count >= th.repeat.max(1) {
            let c = &calls[r.last];
            alerts.push((
                &c.call.session,
                LoopAlert {
                    key: c.loop_key,
                    label: c.label.clone(),
                    count,
                    first_ms: r.times.first().copied().unwrap_or_default(),
                    last_ms: r.times.last().copied().unwrap_or_default(),
                    kind: LoopKind::Repeat,
                },
            ));
        }
    }
    for run in alternations.values() {
        let cycles = u32::try_from(run.len() / 2).unwrap_or(u32::MAX);
        if cycles < th.alternate_cycles.max(1) {
            continue;
        }
        let (Some(&(a, first_ms)), Some(&(b, _)), Some(&(_, last_ms))) =
            (run.first(), run.get(1), run.last())
        else {
            continue;
        };
        // Whichever side the run starts with, the same pair keeps its key and label.
        let (mut a, mut b) = (&calls[a], &calls[b]);
        if a.loop_key > b.loop_key {
            std::mem::swap(&mut a, &mut b);
        }
        let mut h = DefaultHasher::new();
        a.loop_key.hash(&mut h);
        b.loop_key.hash(&mut h);
        let mut labels = [a.label.as_str(), b.label.as_str()];
        labels.sort_unstable();
        let label = labels.join(" / ");
        alerts.push((
            &a.call.session,
            LoopAlert {
                key: h.finish(),
                label: clip_str(&label, MAX_LABEL_CHARS).to_string(),
                count: cycles,
                first_ms,
                last_ms,
                kind: LoopKind::Alternate,
            },
        ));
    }
    alerts
}

/// What [`scan_events`] found.
struct EventScan<'m> {
    /// `Level::Error` statuses as problems.
    statuses: Vec<Problem>,
    /// Revert loops, with their session.
    reverts: Vec<(&'m SessionKey, LoopAlert)>,
    /// Newest event time of the kept sessions.
    latest_ms: u64,
}

/// One pass over the event log: `Level::Error` statuses (as problems, resolved by a later
/// `Level::Success` status of the same session), edit reverts (as alerts) and the newest event
/// time. `failing` holds the (session, id) of the calls that count as failures.
fn scan_events<'m>(
    model: &'m Model,
    keep: &dyn Fn(&SessionKey) -> bool,
    failing: &HashSet<(&SessionKey, &str)>,
    th: &Thresholds,
) -> EventScan<'m> {
    let mut statuses: Vec<(usize, Problem)> = Vec::new();
    let mut last_success: HashMap<&SessionKey, usize> = HashMap::new();
    let mut latest_ms = 0;
    let mut failures: HashMap<&SessionKey, u32> = HashMap::new();
    let mut edits: HashMap<(&SessionKey, String), Vec<PastEdit>> = HashMap::new();
    let mut reverts: HashMap<u64, (&SessionKey, LoopAlert)> = HashMap::new();
    for (i, ev) in model.events().iter().enumerate() {
        if matches!(ev.kind, EventKind::Reset) {
            // The model dropped its derived state here; so do we.
            statuses.clear();
            last_success.clear();
            failures.clear();
            edits.clear();
            reverts.clear();
            continue;
        }
        if !keep(&ev.session) {
            continue;
        }
        latest_ms = latest_ms.max(ev.ts_ms);
        match &ev.kind {
            EventKind::Status {
                text,
                level: Level::Error,
            } => {
                let line = text.lines().map(str::trim).find(|l| !l.is_empty());
                statuses.push((
                    i,
                    Problem {
                        tool_id: String::new(),
                        session: ev.session.clone(),
                        at_ms: ev.ts_ms,
                        title: clip_str(line.unwrap_or("error"), MAX_LABEL_CHARS).to_string(),
                        cause: None,
                        resolved: false,
                    },
                ));
            }
            EventKind::Status {
                level: Level::Success,
                ..
            } => {
                last_success.insert(&ev.session, i);
            }
            EventKind::ToolEnd { id, ok: false, .. }
                if failing.contains(&(&ev.session, id.as_str())) =>
            {
                let n = failures.entry(&ev.session).or_default();
                *n = n.saturating_add(1);
            }
            EventKind::FileEdit { path, edits: e, .. } => {
                let fails = failures.get(&ev.session).copied().unwrap_or(0);
                let key = file_key(path);
                let past = edits.entry((&ev.session, key.clone())).or_default();
                past.retain(|p| ev.ts_ms.saturating_sub(p.ts_ms) <= th.window_ms);
                let reverted = e.iter().filter(|x| !x.new.is_empty()).find_map(|x| {
                    let h = hash_str(&x.new);
                    past.iter()
                        .find(|p| p.old_hash == h && p.failures < fails)
                        .map(|p| p.ts_ms)
                });
                if let Some(first_ms) = reverted {
                    let mut h = DefaultHasher::new();
                    ev.session.hash(&mut h);
                    "revert".hash(&mut h);
                    key.hash(&mut h);
                    let alert_key = h.finish();
                    match reverts.entry(alert_key) {
                        Entry::Occupied(mut o) => {
                            let a = &mut o.get_mut().1;
                            a.count = a.count.saturating_add(1);
                            a.last_ms = ev.ts_ms;
                        }
                        Entry::Vacant(v) => {
                            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                            v.insert((
                                &ev.session,
                                LoopAlert {
                                    key: alert_key,
                                    label: clip_str(name, MAX_LABEL_CHARS).to_string(),
                                    count: 1,
                                    first_ms,
                                    last_ms: ev.ts_ms,
                                    kind: LoopKind::Revert,
                                },
                            ));
                        }
                    }
                }
                for x in e.iter().filter(|x| !x.old.is_empty()) {
                    past.push(PastEdit {
                        old_hash: hash_str(&x.old),
                        ts_ms: ev.ts_ms,
                        failures: fails,
                    });
                }
                let excess = past.len().saturating_sub(MAX_EDITS_PER_FILE);
                past.drain(..excess);
            }
            _ => {}
        }
    }
    let statuses = statuses
        .into_iter()
        .map(|(i, mut p)| {
            p.resolved = last_success.get(&p.session).is_some_and(|&s| s > i);
            p
        })
        .collect();
    EventScan {
        statuses,
        reverts: reverts.into_values().collect(),
        latest_ms,
    }
}

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Feeds a JSON value into `h` (`Value` does not implement `Hash`).
fn hash_value(v: &Value, h: &mut DefaultHasher) {
    match v {
        Value::Null => 0u8.hash(h),
        Value::Bool(b) => (1u8, b).hash(h),
        Value::Number(n) => (2u8, n.as_u64(), n.as_i64(), n.as_f64().map(f64::to_bits)).hash(h),
        Value::String(s) => (3u8, s).hash(h),
        Value::Array(a) => {
            (4u8, a.len()).hash(h);
            for x in a {
                hash_value(x, h);
            }
        }
        Value::Object(m) => {
            (5u8, m.len()).hash(h);
            for (k, x) in m {
                k.hash(h);
                hash_value(x, h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::event::{Event, Origin, TextEdit};

    const S: &str = "s1";

    fn push(m: &mut Model, ts: u64, kind: EventKind) {
        m.push(Event::new(ts, Origin::ClaudeCode, SessionKey::new(S), kind));
    }

    /// A finished Bash call with its terminal entry.
    fn bash(m: &mut Model, id: &str, ts: u64, cmd: &str, exit: i32, interrupted: bool) {
        let stderr = if exit == 0 {
            String::new()
        } else {
            format!("Exit code {exit}\nnpm ERR! Test failed.  See above for more details.")
        };
        bash_output(m, id, ts, cmd, exit, interrupted, String::new(), stderr);
    }

    /// A finished Bash call with the given output.
    #[allow(clippy::too_many_arguments)]
    fn bash_output(
        m: &mut Model,
        id: &str,
        ts: u64,
        cmd: &str,
        exit: i32,
        interrupted: bool,
        stdout: String,
        stderr: String,
    ) {
        push(
            m,
            ts,
            EventKind::ToolStart {
                id: id.into(),
                tool: "Bash".into(),
                summary: cmd.into(),
                input: json!({ "command": cmd }),
            },
        );
        push(
            m,
            ts,
            EventKind::Command {
                id: id.into(),
                command: cmd.into(),
                description: None,
            },
        );
        push(
            m,
            ts + 10,
            EventKind::CommandOutput {
                id: id.into(),
                stdout,
                stderr,
                exit_code: Some(exit),
                interrupted,
            },
        );
        push(
            m,
            ts + 10,
            EventKind::ToolEnd {
                id: id.into(),
                tool: "Bash".into(),
                ok: exit == 0 && !interrupted,
                output_preview: String::new(),
                duration_ms: Some(10),
                detail: None,
            },
        );
    }

    /// A successful Edit of `path` replacing `old` with `new`.
    fn edit(m: &mut Model, id: &str, ts: u64, path: &str, old: &str, new: &str) {
        push(
            m,
            ts,
            EventKind::ToolStart {
                id: id.into(),
                tool: "Edit".into(),
                summary: path.into(),
                input: json!({ "file_path": path, "old_string": old, "new_string": new }),
            },
        );
        push(
            m,
            ts,
            EventKind::FileEdit {
                path: path.into(),
                edits: vec![TextEdit {
                    old: old.into(),
                    new: new.into(),
                    replace_all: false,
                }],
                language: "typescript".into(),
            },
        );
        push(
            m,
            ts + 5,
            EventKind::ToolEnd {
                id: id.into(),
                tool: "Edit".into(),
                ok: true,
                output_preview: String::new(),
                duration_ms: None,
                detail: None,
            },
        );
    }

    fn index(m: &Model) -> ProblemIndex {
        let mut idx = ProblemIndex::new();
        assert!(idx.update(m, None, &Thresholds::default()));
        idx
    }

    #[test]
    fn grep_exit_1_is_not_a_problem() {
        let mut m = Model::default();
        bash(&mut m, "t1", 1_000, "cd src && grep -rn needle .", 1, false);
        bash(&mut m, "t2", 2_000, "git diff --exit-code", 1, false);
        bash(
            &mut m,
            "t3",
            2_500,
            "cargo tree 2>&1 | grep serde",
            1,
            false,
        );
        let idx = index(&m);
        assert!(idx.problems().is_empty());
        // Exit 2 of grep is a real error.
        bash(&mut m, "t4", 3_000, "grep -rn needle missing/", 2, false);
        assert_eq!(index(&m).problems().len(), 1);
    }

    #[test]
    fn expected_exit_without_terminal_entry() {
        let mut m = Model::default();
        push(
            &mut m,
            1_000,
            EventKind::ToolStart {
                id: "t1".into(),
                tool: "Bash".into(),
                summary: "rg needle".into(),
                input: json!({ "command": "rg needle" }),
            },
        );
        push(
            &mut m,
            1_010,
            EventKind::ToolEnd {
                id: "t1".into(),
                tool: "Bash".into(),
                ok: false,
                output_preview: "Exit code 1".into(),
                duration_ms: None,
                detail: None,
            },
        );
        assert!(index(&m).problems().is_empty());
    }

    #[test]
    fn interrupted_call_is_not_a_problem() {
        let mut m = Model::default();
        bash(&mut m, "t1", 1_000, "npm run dev", 130, true);
        assert!(index(&m).problems().is_empty());
    }

    #[test]
    fn repeated_failure_is_a_repeat_loop() {
        let mut m = Model::default();
        for i in 0..4u64 {
            let cmd = if i % 2 == 0 {
                "npm test"
            } else {
                "npm  test 2>&1 | tail -20"
            };
            bash(&mut m, &format!("t{i}"), 1_000 + i * 10_000, cmd, 1, false);
            // A successful fix attempt between runs does not break the loop.
            edit(
                &mut m,
                &format!("e{i}"),
                5_000 + i * 10_000,
                "src/a.ts",
                &format!("v{i}"),
                &format!("v{}", i + 1),
            );
        }
        let idx = index(&m);
        let alert = idx.active_loop().expect("loop");
        assert_eq!(alert.kind, LoopKind::Repeat);
        assert_eq!(alert.count, 4);
        assert_eq!(alert.label, "npm test");
        assert_eq!(alert.first_ms, 1_010);
        assert_eq!(alert.last_ms, 31_010);
        assert_eq!(idx.problems().len(), 4);
        let newest = &idx.problems()[0];
        assert_eq!(newest.tool_id, "t3");
        assert_eq!(newest.title, "Bash npm  test 2>&1 | tail -20");
        assert_eq!(
            newest.cause.as_deref(),
            Some("npm ERR! Test failed.  See above for more details.")
        );
        assert_eq!(idx.unresolved().count(), 4);
    }

    #[test]
    fn fail_then_pass_resolves() {
        let mut m = Model::default();
        bash(&mut m, "t1", 1_000, "npm test", 1, false);
        bash(&mut m, "t2", 2_000, "npm test", 1, false);
        bash(&mut m, "t3", 3_000, "npm test", 1, false);
        assert!(index(&m).active_loop().is_some());
        bash(&mut m, "t4", 4_000, "npm test 2>&1", 0, false);
        let idx = index(&m);
        assert_eq!(idx.problems().len(), 3);
        assert!(idx.problems().iter().all(|p| p.resolved));
        assert_eq!(idx.unresolved().count(), 0);
        assert!(idx.active_loop().is_none());
    }

    #[test]
    fn alternation_alerts() {
        let mut m = Model::default();
        bash(&mut m, "a1", 1_000, "npm test", 1, false);
        bash(&mut m, "b1", 2_000, "npm run build", 1, false);
        bash(&mut m, "a2", 3_000, "npm test", 1, false);
        assert!(index(&m).active_loop().is_none());
        bash(&mut m, "b2", 4_000, "npm run build", 1, false);
        let idx = index(&m);
        let alert = idx.active_loop().expect("loop");
        assert_eq!(alert.kind, LoopKind::Alternate);
        assert_eq!(alert.count, 2);
        assert_eq!(alert.label, "npm run build / npm test");
        assert_eq!((alert.first_ms, alert.last_ms), (1_010, 4_010));
        // A success of one side ends it.
        bash(&mut m, "b3", 5_000, "npm run build", 0, false);
        assert!(index(&m).active_loop().is_none());
    }

    #[test]
    fn alternation_identity_does_not_depend_on_the_side_it_starts_with() {
        let run = |first: &str, second: &str| {
            let mut m = Model::default();
            for i in 0..2u64 {
                bash(&mut m, &format!("a{i}"), 1_000 + i * 2_000, first, 1, false);
                bash(
                    &mut m,
                    &format!("b{i}"),
                    2_000 + i * 2_000,
                    second,
                    1,
                    false,
                );
            }
            let alert = index(&m).active_loop().cloned().expect("loop");
            assert_eq!(alert.kind, LoopKind::Alternate);
            (alert.key, alert.label)
        };
        assert_eq!(
            run("npm test", "npm run build"),
            run("npm run build", "npm test")
        );
    }

    #[test]
    fn edit_revert_needs_a_failure_between() {
        let mut m = Model::default();
        edit(
            &mut m,
            "e1",
            1_000,
            "src/app.ts",
            "let x = 1;",
            "let x = 2;",
        );
        bash(&mut m, "t1", 2_000, "npm test", 1, false);
        edit(
            &mut m,
            "e2",
            3_000,
            "src/app.ts",
            "let x = 2;",
            "let x = 1;",
        );
        let idx = index(&m);
        let alert = idx.active_loop().expect("loop");
        assert_eq!(alert.kind, LoopKind::Revert);
        assert_eq!(alert.label, "app.ts");
        assert_eq!(
            (alert.count, alert.first_ms, alert.last_ms),
            (1, 1_000, 3_000)
        );

        let mut m = Model::default();
        edit(
            &mut m,
            "e1",
            1_000,
            "src/app.ts",
            "let x = 1;",
            "let x = 2;",
        );
        bash(&mut m, "t1", 2_000, "npm test", 0, false);
        edit(
            &mut m,
            "e2",
            3_000,
            "src/app.ts",
            "let x = 2;",
            "let x = 1;",
        );
        assert!(index(&m).active_loop().is_none());
    }

    #[test]
    fn revert_loop_ends_when_the_failure_is_fixed() {
        let mut m = Model::default();
        edit(&mut m, "e1", 1_000, "src/a.ts", "x=1", "x=2");
        bash(&mut m, "t1", 2_000, "npm test", 1, false);
        edit(&mut m, "e2", 3_000, "src/a.ts", "x=2", "x=1");
        assert_eq!(
            index(&m).active_loop().map(|a| a.kind),
            Some(LoopKind::Revert)
        );
        bash(&mut m, "t2", 4_000, "npm test", 0, false);
        let idx = index(&m);
        assert_eq!(idx.unresolved().count(), 0);
        assert!(idx.active_loop().is_none());
    }

    #[test]
    fn repetition_alone_never_alerts() {
        let mut m = Model::default();
        for i in 0..3u64 {
            bash(
                &mut m,
                &format!("t{i}"),
                1_000 * (i + 1),
                "npm test",
                0,
                false,
            );
        }
        let idx = index(&m);
        assert!(idx.active_loop().is_none());
        assert!(idx.problems().is_empty());
    }

    #[test]
    fn stale_loops_are_not_active() {
        let mut m = Model::default();
        for i in 0..3u64 {
            bash(
                &mut m,
                &format!("t{i}"),
                1_000 * (i + 1),
                "npm test",
                1,
                false,
            );
        }
        // Measured against the wall clock, the loop expires while nothing happens.
        let idx = index(&m);
        assert!(idx.active_loop().is_some());
        assert!(idx.active_loop_at(4_000).is_some());
        assert!(idx.active_loop_at(3_010 + 15 * 60 * 1000 + 1).is_none());

        // Another session's later events do not make this session's loop stale...
        m.push(Event::new(
            60 * 60 * 1000,
            Origin::ClaudeCode,
            SessionKey::new("other"),
            EventKind::Status {
                text: "busy".into(),
                level: Level::Info,
            },
        ));
        let mut filtered = ProblemIndex::new();
        let key = SessionKey::new(S);
        filtered.update(&m, Some(&key), &Thresholds::default());
        assert!(filtered.active_loop().is_some());
        // ...but without a filter, the newest event is an hour after the loop.
        assert!(index(&m).active_loop().is_none());
        bash(&mut m, "later", 60 * 60 * 1000, "ls", 0, false);
        assert!(index(&m).active_loop().is_none());
    }

    #[test]
    fn error_status_and_filter() {
        let mut m = Model::default();
        m.push(Event::new(
            1_000,
            Origin::McpClient,
            SessionKey::new("other"),
            EventKind::Status {
                text: "Render failed\nsecond line".into(),
                level: Level::Error,
            },
        ));
        bash(&mut m, "t1", 2_000, "cargo build", 101, false);
        let idx = index(&m);
        assert_eq!(idx.problems().len(), 2);
        let status = &idx.problems()[1];
        assert_eq!(status.tool_id, "");
        assert_eq!(status.title, "Render failed");
        assert!(!status.resolved);

        let mut filtered = ProblemIndex::new();
        let key = SessionKey::new(S);
        assert!(filtered.update(&m, Some(&key), &Thresholds::default()));
        assert_eq!(filtered.problems().len(), 1);
        assert_eq!(filtered.problems()[0].tool_id, "t1");
        // A filter change recomputes.
        assert!(filtered.update(&m, None, &Thresholds::default()));
        assert_eq!(filtered.problems().len(), 2);

        // A later success status of the same session resolves the error status.
        m.push(Event::new(
            3_000,
            Origin::McpClient,
            SessionKey::new("other"),
            EventKind::Status {
                text: "Rendered".into(),
                level: Level::Success,
            },
        ));
        let idx = index(&m);
        assert!(idx.problems()[1].resolved);
        assert!(!idx.problems()[0].resolved);
    }

    #[test]
    fn first_error_line_picks_the_first_marker() {
        let stderr = "   Compiling app v0.1.0\n\
                      error[E0425]: cannot find value `x` in this scope\n  \
                      --> src/main.rs:2:5\n\
                      error: could not compile `app` (bin \"app\") due to 1 previous error\n";
        assert_eq!(
            first_error_line("", stderr),
            Some("error[E0425]: cannot find value `x` in this scope")
        );
        assert_eq!(
            first_error_line("", "warn: a\n\nlast line  \n\n"),
            Some("last line")
        );
        assert_eq!(first_error_line("all good", ""), None);
        // A traceback is explained by its exception, not its first line.
        let traceback = "Traceback (most recent call last):\n  File \"x.py\", line 3, in <module>\n    \
                         fetch()\nurllib.error.HTTPError: HTTP Error 404: Not Found\n";
        assert_eq!(
            first_error_line("", traceback),
            Some("urllib.error.HTTPError: HTTP Error 404: Not Found")
        );
        // A missing command, and output ending in a bare number.
        assert_eq!(
            first_error_line(
                "",
                "Exit code 127\nline 1\nbash: frobnicate: command not found\n20\n"
            ),
            Some("bash: frobnicate: command not found")
        );
        assert_eq!(
            first_error_line("", "Exit code 3\nstep one\n20\n--\n"),
            Some("step one")
        );
        assert_eq!(
            first_error_line("", "warning: cache not found\nerror: build failed\n"),
            Some("error: build failed")
        );
        let long = "x".repeat(500);
        assert_eq!(first_error_line("", &long).map(str::len), Some(200));
    }

    #[test]
    fn commands() {
        assert_eq!(
            normalize_command("  npm   test 2>&1 | tail -n 30 "),
            "npm test"
        );
        assert_eq!(normalize_command("cargo test; echo $?"), "cargo test");
        assert_eq!(normalize_command("ls | head"), "ls");
        assert_eq!(normalize_command("a || tail"), "a || tail");
        assert_eq!(normalize_command("cat f | sort"), "cat f | sort");
        assert!(expected_nonzero("rg foo", Some(1)));
        assert!(expected_nonzero(
            "/usr/bin/grep -q x f && echo yes",
            Some(1)
        ));
        assert!(expected_nonzero("[ -f x ]", Some(1)));
        assert!(expected_nonzero("test -d build", Some(1)));
        assert!(expected_nonzero("diff a b", Some(1)));
        assert!(!expected_nonzero("diff a b", Some(2)));
        assert!(!expected_nonzero("npm test", Some(1)));
        assert!(!expected_nonzero("git diff", Some(1)));
        assert!(!expected_nonzero("grep x f", None));
        // The status is the last command's: of the pipeline, and of the `&&` / `;` list.
        assert!(expected_nonzero("cat f | grep x", Some(1)));
        assert!(expected_nonzero("cargo tree 2>&1 | grep serde", Some(1)));
        assert!(expected_nonzero("cd /repo && grep -rn foo src", Some(1)));
        assert!(expected_nonzero("npm run build; rg 'a|b' src", Some(1)));
        assert!(expected_nonzero("LC_ALL=C grep x f", Some(1)));
        assert!(!expected_nonzero("grep x f | wc -l", Some(1)));
        assert!(!expected_nonzero("grep x f; npm test", Some(1)));
        assert!(!expected_nonzero("grep x f || npm test", Some(1)));
        assert!(!expected_nonzero("echo 'a && grep'", Some(1)));
        // git's global options come before the subcommand.
        assert!(expected_nonzero("git --no-pager diff --exit-code", Some(1)));
        assert!(expected_nonzero("git -C dir diff --quiet", Some(1)));
        assert!(expected_nonzero(
            "git -c core.pager=cat diff --quiet",
            Some(1)
        ));
        assert!(!expected_nonzero("git -C dir status", Some(1)));
    }

    /// Time limit for one `update` over 2,000 calls in a debug build (see the test). Each update
    /// is timed as the fastest of three identical runs, so one stall of a loaded machine does not
    /// fail it.
    const UPDATE_BUDGET_MS: u128 = 500;

    #[test]
    fn update_is_cached_and_fast() {
        let mut m = Model::default();
        for i in 0..2_000u64 {
            let id = format!("t{i}");
            let ts = 1_000 + i * 1_000;
            if i % 3 == 0 {
                edit(
                    &mut m,
                    &id,
                    ts,
                    &format!("src/f{}.rs", i % 7),
                    &format!("a{i}"),
                    &format!("a{}", i + 1),
                );
            } else if i % 4 == 1 {
                // Failing runs with full-size output and no error marker in it.
                let out = format!("{}\n", "running test ... ok ".repeat(40)).repeat(80);
                let cmd = format!("npm run check{}", i % 5);
                bash_output(&mut m, &id, ts, &cmd, 1, false, out.clone(), out);
            } else {
                let cmd = format!("cargo test -p crate{}", i % 5);
                bash(&mut m, &id, ts, &cmd, i32::from(i % 4 == 0), false);
            }
        }
        assert_eq!(m.tool_calls().len(), 2_000);
        // As many full-size outputs as the terminal's text budget keeps.
        let full =
            crate::model::MAX_TERMINAL_TOTAL_BYTES / (3 * crate::model::MAX_TERMINAL_OUTPUT_BYTES);
        assert!(
            m.terminal()
                .iter()
                .filter(|t| t.stdout.len() >= 60 * 1024)
                .count()
                >= full
        );
        let th = Thresholds::default();
        // The fastest of three updates of copies of `base`, and the updated index.
        let timed = |m: &Model, base: &ProblemIndex| {
            (0..3)
                .map(|_| {
                    let mut idx = base.clone();
                    let start = std::time::Instant::now();
                    assert!(idx.update(m, None, &th));
                    (start.elapsed(), idx)
                })
                .min_by_key(|(took, _)| *took)
                .expect("three runs")
        };
        let (took, mut idx) = timed(&m, &ProblemIndex::new());
        // Well under 50 ms in a debug build on a desktop; the bound is loose because shared CI
        // runners are several times slower. A quadratic regression would take seconds.
        assert!(took.as_millis() < UPDATE_BUDGET_MS, "update took {took:?}");
        assert_eq!(idx.revision(), 1);
        assert!(idx.problems().len() <= MAX_PROBLEMS);
        // Same last_seq and filter: no work.
        assert!(!idx.update(&m, None, &th));
        assert_eq!(idx.revision(), 1);
        // A new event recomputes, reusing the causes already worked out.
        bash(&mut m, "more", 10_000_000, "ls", 0, false);
        let (took, idx) = timed(&m, &idx);
        assert!(
            took.as_millis() < UPDATE_BUDGET_MS,
            "second update took {took:?}"
        );
        assert_eq!(idx.revision(), 2);
    }

    #[test]
    fn a_model_swapped_in_place_recomputes() {
        let th = Thresholds::default();
        let mut m = Model::default();
        bash(&mut m, "a", 1_000, "cargo build", 1, false);
        let kept = m.clone();
        let mut idx = ProblemIndex::new();
        assert!(idx.update(&m, None, &th));
        assert_eq!(idx.unresolved().count(), 1);
        // Cleared, then an event arrives, then the clear is undone: the restored model ends on
        // the same seq the cleared one did.
        m.clear();
        bash(&mut m, "b", 2_000, "ls", 0, false);
        assert!(idx.update(&m, None, &th));
        assert_eq!(idx.unresolved().count(), 0);
        let last = m.last_seq();
        m = kept;
        bash(&mut m, "b", 2_000, "ls", 0, false);
        assert_eq!(m.last_seq(), last);
        assert!(idx.update(&m, None, &th), "the restored model recomputes");
        assert_eq!(idx.unresolved().count(), 1);
    }

    /// A session retired from the model (a chat turned off) drops out of the problems and loop
    /// alerts at once, and comes back when it is restored; asked for by name, it still answers.
    #[test]
    fn a_retired_session_has_no_problems_or_loops() {
        let th = Thresholds::default();
        let mut m = Model::default();
        for i in 0..3u64 {
            bash(
                &mut m,
                &format!("t{i}"),
                1_000 + i * 1_000,
                "npm test",
                1,
                false,
            );
        }
        m.push(Event::new(
            9_000,
            Origin::ClaudeCode,
            SessionKey::new("other"),
            EventKind::UserPrompt { text: "hi".into() },
        ));
        let mut idx = ProblemIndex::new();
        assert!(idx.update(&m, None, &th));
        let key = idx.active_loop().expect("loop").key;
        assert_eq!(idx.loop_session(key).map(SessionKey::as_str), Some(S));
        assert_eq!(idx.loop_session(key ^ 1), None);

        m.retire_session(&SessionKey::new(S));
        assert!(idx.update(&m, None, &th), "retiring recomputes");
        assert!(idx.active_loop().is_none());
        assert_eq!(idx.unresolved().count(), 0);
        assert_eq!(idx.loop_session(key), None);
        let mut named = ProblemIndex::new();
        named.update(&m, Some(&SessionKey::new(S)), &th);
        assert!(named.active_loop().is_some());

        m.restore_session(&SessionKey::new(S));
        assert!(idx.update(&m, None, &th), "restoring recomputes");
        assert_eq!(idx.active_loop().map(|a| a.key), Some(key));
        assert_eq!(idx.unresolved().count(), 3);
    }
}
