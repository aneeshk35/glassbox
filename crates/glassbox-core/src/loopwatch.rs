//! Problems and doom-loop watch.
//!
//! [`ProblemIndex`] derives, purely from the [`Model`], the list of things that went wrong (failed
//! tool calls and error statuses) and whether Claude looks stuck in a loop:
//!
//! * A failure is a tool call with `ok == Some(false)`, except shell calls that were interrupted
//!   or whose non-zero exit is expected (see [`expected_nonzero`]). `Level::Error` statuses are
//!   problems too (with an empty `tool_id`).
//! * A problem is resolved once a later call in the same session with the same tool and the same
//!   normalised command (or summary, for other tools) succeeds.
//! * [`LoopKind::Repeat`]: the same failing call, again and again, with no success of it between.
//! * [`LoopKind::Alternate`]: two different calls failing in turn (A, B, A, B).
//! * [`LoopKind::Revert`]: an edit that puts back text an earlier edit of the same file removed,
//!   with at least one failure in between.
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

/// The line of a command's output that best explains its failure: the first line (stdout first,
/// then stderr) containing an error marker such as `error[`, `error:`, `FAIL`, `Traceback` or
/// `panicked`, otherwise the last non-empty stderr line. Trimmed, and cut to 200 chars.
pub fn first_error_line<'a>(stdout: &'a str, stderr: &'a str) -> Option<&'a str> {
    stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|l| ERROR_MARKERS.iter().any(|m| l.contains(m)))
        .or_else(|| stderr.lines().map(str::trim).rev().find(|l| !l.is_empty()))
        .map(|l| clip_str(l, MAX_CAUSE_CHARS))
}

/// Whether a non-zero exit is the command's normal "no" answer rather than a failure: exit 1 of
/// `grep`, `rg`, `egrep`, `fgrep`, `diff`, `cmp`, `test`, `[` or `git diff --exit-code` (or
/// `--quiet`) as the first command of the pipeline.
pub fn expected_nonzero(command: &str, exit: Option<i32>) -> bool {
    if exit != Some(1) {
        return false;
    }
    let first = command
        .split(['|', ';', '&', '\n'])
        .next()
        .unwrap_or_default();
    let mut words = first.split_whitespace();
    let Some(program) = words.next() else {
        return false;
    };
    let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let program = program.strip_suffix(".exe").unwrap_or(program);
    match program {
        "grep" | "rg" | "egrep" | "fgrep" | "diff" | "cmp" | "test" | "[" => true,
        "git" => {
            words.next() == Some("diff") && words.any(|w| w == "--exit-code" || w == "--quiet")
        }
        _ => false,
    }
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
    /// A later identical call in the same session succeeded.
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
    /// Everything in a loop happens within this span; an alert older than this (relative to the
    /// model's latest event) is no longer active.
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

/// Problems and the active loop, derived from a [`Model`] and cached by its `last_seq`.
#[derive(Clone, Debug, Default)]
pub struct ProblemIndex {
    /// Inputs of the last computation: model `last_seq`, session filter, thresholds.
    computed_for: Option<(u64, Option<SessionKey>, Thresholds)>,
    revision: u64,
    problems: Vec<Problem>,
    active_loop: Option<LoopAlert>,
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

    /// Recomputes from `model` (only the sessions matching `filter`, all when `None`) if the
    /// model's `last_seq`, the filter or the thresholds changed since the last call. Returns
    /// whether it recomputed.
    pub fn update(
        &mut self,
        model: &Model,
        filter: Option<&SessionKey>,
        thresholds: &Thresholds,
    ) -> bool {
        let inputs = (model.last_seq(), filter.cloned(), *thresholds);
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

    /// The most recent loop still going on (not broken by a success, and its last failure within
    /// the window of the model's latest event).
    pub fn active_loop(&self) -> Option<&LoopAlert> {
        self.active_loop.as_ref()
    }

    fn recompute(&mut self, model: &Model, filter: Option<&SessionKey>, th: &Thresholds) {
        let keep = |s: &SessionKey| filter.is_none_or(|f| f == s);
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

        let mut problems: Vec<Problem> = calls
            .iter()
            .zip(&resolved)
            .filter(|(c, _)| c.outcome == Outcome::Failure)
            .map(|(c, &resolved)| call_problem(c, resolved))
            .collect();

        let now = model.events().iter().map(|e| e.ts_ms).max().unwrap_or(0);
        let mut alerts = loop_alerts(&calls, th);
        let failing: HashSet<(&SessionKey, &str)> = calls
            .iter()
            .filter(|c| c.outcome == Outcome::Failure)
            .map(|c| (&c.call.session, c.call.id.as_str()))
            .collect();
        let (statuses, reverts) = scan_events(model, &keep, &failing, th);
        problems.extend(statuses);
        alerts.extend(reverts);

        // Newest first; among equal times, the later-recorded first.
        problems.reverse();
        problems.sort_by_key(|p| std::cmp::Reverse(p.at_ms));
        problems.truncate(MAX_PROBLEMS);
        self.problems = problems;
        self.active_loop = alerts
            .into_iter()
            .filter(|a| now.saturating_sub(a.last_ms) <= th.window_ms)
            .max_by_key(|a| (a.last_ms, a.count));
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
    let command = term
        .map(|t| t.command.as_str())
        .filter(|c| !c.trim().is_empty())
        .or_else(|| call.input.get("command").and_then(Value::as_str));
    if outcome == Outcome::Failure {
        // The terminal ring is shorter than the call list: for older shell calls, fall back to
        // the exit code Claude Code puts at the top of the error text.
        let exit = term.map_or_else(|| preview_exit_code(&call.output_preview), |t| t.exit_code);
        let interrupted = term.is_some_and(|t| t.interrupted);
        if interrupted || command.is_some_and(|c| expected_nonzero(c, exit)) {
            return None;
        }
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

fn call_problem(c: &Classified<'_>, resolved: bool) -> Problem {
    let preview = c.call.output_preview.as_str();
    let cause = c
        .term
        .and_then(|t| first_error_line(&t.stdout, &t.stderr))
        .or_else(|| first_error_line(preview, ""))
        .or_else(|| {
            preview
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| clip_str(l, MAX_CAUSE_CHARS))
        })
        .map(str::to_string);
    Problem {
        tool_id: c.call.id.clone(),
        session: c.call.session.clone(),
        at_ms: c.call.ended_ms.unwrap_or(c.call.started_ms),
        title: title(c.call),
        cause,
        resolved,
    }
}

/// Repeat and Alternate loops still going on at the end of the calls.
fn loop_alerts(calls: &[Classified<'_>], th: &Thresholds) -> Vec<LoopAlert> {
    let mut repeats: HashMap<u64, RepeatRun> = HashMap::new();
    // Per session: the trailing A, B, A, B run of failures, as (index into calls, time).
    let mut alternations: HashMap<&SessionKey, Vec<(usize, u64)>> = HashMap::new();
    for (i, c) in calls.iter().enumerate() {
        let t = c.call.ended_ms.unwrap_or(c.call.started_ms);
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
            alerts.push(LoopAlert {
                key: c.loop_key,
                label: c.label.clone(),
                count,
                first_ms: r.times.first().copied().unwrap_or_default(),
                last_ms: r.times.last().copied().unwrap_or_default(),
                kind: LoopKind::Repeat,
            });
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
        let mut h = DefaultHasher::new();
        calls[a].loop_key.hash(&mut h);
        calls[b].loop_key.hash(&mut h);
        let label = format!("{} / {}", calls[a].label, calls[b].label);
        alerts.push(LoopAlert {
            key: h.finish(),
            label: clip_str(&label, MAX_LABEL_CHARS).to_string(),
            count: cycles,
            first_ms,
            last_ms,
            kind: LoopKind::Alternate,
        });
    }
    alerts
}

/// One pass over the event log: `Level::Error` statuses (as problems) and edit reverts (as
/// alerts). `failing` holds the (session, id) of the calls that count as failures.
fn scan_events(
    model: &Model,
    keep: &dyn Fn(&SessionKey) -> bool,
    failing: &HashSet<(&SessionKey, &str)>,
    th: &Thresholds,
) -> (Vec<Problem>, Vec<LoopAlert>) {
    let mut statuses = Vec::new();
    let mut failures: HashMap<&SessionKey, u32> = HashMap::new();
    let mut edits: HashMap<(&SessionKey, String), Vec<PastEdit>> = HashMap::new();
    let mut reverts: HashMap<u64, LoopAlert> = HashMap::new();
    for ev in model.events() {
        if matches!(ev.kind, EventKind::Reset) {
            // The model dropped its derived state here; so do we.
            statuses.clear();
            failures.clear();
            edits.clear();
            reverts.clear();
            continue;
        }
        if !keep(&ev.session) {
            continue;
        }
        match &ev.kind {
            EventKind::Status {
                text,
                level: Level::Error,
            } => {
                let line = text.lines().map(str::trim).find(|l| !l.is_empty());
                statuses.push(Problem {
                    tool_id: String::new(),
                    session: ev.session.clone(),
                    at_ms: ev.ts_ms,
                    title: clip_str(line.unwrap_or("error"), MAX_LABEL_CHARS).to_string(),
                    cause: None,
                    resolved: false,
                });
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
                            let a = o.get_mut();
                            a.count = a.count.saturating_add(1);
                            a.last_ms = ev.ts_ms;
                        }
                        Entry::Vacant(v) => {
                            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                            v.insert(LoopAlert {
                                key: alert_key,
                                label: clip_str(name, MAX_LABEL_CHARS).to_string(),
                                count: 1,
                                first_ms,
                                last_ms: ev.ts_ms,
                                kind: LoopKind::Revert,
                            });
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
    (statuses, reverts.into_values().collect())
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
        let stderr = if exit == 0 {
            String::new()
        } else {
            format!("Exit code {exit}\nnpm ERR! Test failed.  See above for more details.")
        };
        push(
            m,
            ts + 10,
            EventKind::CommandOutput {
                id: id.into(),
                stdout: String::new(),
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
        bash(
            &mut m,
            "t1",
            1_000,
            "grep -rn needle src | head -5",
            1,
            false,
        );
        bash(&mut m, "t2", 2_000, "git diff --exit-code", 1, false);
        let idx = index(&m);
        assert!(idx.problems().is_empty());
        // Exit 2 of grep is a real error.
        bash(&mut m, "t3", 3_000, "grep -rn needle missing/", 2, false);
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
        assert_eq!(alert.label, "npm test / npm run build");
        assert_eq!((alert.first_ms, alert.last_ms), (1_010, 4_010));
        // A success of one side ends it.
        bash(&mut m, "b3", 5_000, "npm run build", 0, false);
        assert!(index(&m).active_loop().is_none());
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
        assert!(!expected_nonzero("cat f | grep x", Some(1)));
        assert!(!expected_nonzero("grep x f", None));
    }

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
            } else {
                let cmd = format!("cargo test -p crate{}", i % 5);
                bash(&mut m, &id, ts, &cmd, i32::from(i % 4 == 0), false);
            }
        }
        assert_eq!(m.tool_calls().len(), 2_000);
        let th = Thresholds::default();
        let mut idx = ProblemIndex::new();
        let start = std::time::Instant::now();
        assert!(idx.update(&m, None, &th));
        let took = start.elapsed();
        assert!(took.as_millis() < 50, "update took {took:?}");
        assert_eq!(idx.revision(), 1);
        assert!(idx.problems().len() <= MAX_PROBLEMS);
        // Same last_seq and filter: no work.
        assert!(!idx.update(&m, None, &th));
        assert_eq!(idx.revision(), 1);
        bash(&mut m, "more", 10_000_000, "ls", 0, false);
        assert!(idx.update(&m, None, &th));
        assert_eq!(idx.revision(), 2);
    }
}
