//! Reading coding agents' own session logs: the [`LogAdapter`] contract, and [`ClaudeLogs`], its
//! implementation for Claude Code transcripts (a thin wrapper over [`crate::transcript`]).
//!
//! An agent's live events come through its hooks; its session log is the second channel, for a
//! chat's history (the backfill when a chat is turned on) and, for agents whose hooks do not
//! carry everything, for live events too (a tail of the log). Every adapter turns log lines into
//! the hook-shaped payloads [`crate::normalize::Normalizer`] already reads, so the opt-in gate,
//! de-duplication, the research trail and the views work the same for every agent.
//!
//! # Contract
//!
//! * [`LogAdapter::discover`] reads metadata only (file names, sizes, times), never content.
//! * [`LogAdapter::convert_line`] is pure (no clock, no file reads) and never fails on content:
//!   a line it does not understand produces nothing.
//! * [`LogAdapter::backfill`] streams the log and keeps memory bounded whatever its size.
//! * Payloads name their agent ([`crate::provider::PROVIDER_KEY`]) unless it is Claude Code.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::protocol::Envelope;
use crate::provider::Provider;
use crate::transcript::{self, Backfill, LineConverter};

/// Most logs an adapter converts line by line at once; the least recently used is forgotten
/// beyond it (its next line starts afresh).
pub const MAX_TAILED_LOGS: usize = 16;

/// Most directory entries [`ClaudeLogs::discover`] looks at.
pub const MAX_DISCOVER_ENTRIES: usize = 20_000;

/// A session log found on disk (metadata only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionLog {
    /// The agent that wrote it.
    pub provider: Provider,
    /// The session id its name gives.
    pub session_id: String,
    /// The log file.
    pub path: PathBuf,
    /// Its size, in bytes.
    pub len: u64,
    /// When it last changed, ms since the Unix epoch (0 when unknown).
    pub modified_ms: u64,
}

/// Reads one agent's session logs (see the module docs for the contract).
pub trait LogAdapter: Send {
    /// The agent whose logs this reads.
    fn provider(&self) -> Provider;

    /// The session logs found, most recently changed first, at most `max`. Metadata only.
    fn discover(&self, max: usize) -> Vec<SessionLog>;

    /// Converts one line appended to `log` (with or without its line break) into the hook-shaped
    /// envelopes it stands for, appended to `out`. The adapter keeps what it needs between the
    /// lines of a log (open calls, the running turn).
    fn convert_line(&mut self, log: &Path, line: &[u8], out: &mut Vec<Envelope>);

    /// The end of `log` as far as it was read (its chat went idle or ended): appends what
    /// [`Self::convert_line`] held back waiting for a next line, and forgets the log.
    fn finish(&mut self, log: &Path, out: &mut Vec<Envelope>) {
        let _ = (log, out);
    }

    /// The history of the chat whose log is `log`: its newest `max_events` events, read
    /// streaming with bounded memory. Fails only if the log cannot be opened.
    fn backfill(&self, log: &Path, max_events: usize) -> io::Result<Backfill>;
}

/// The log adapter of `provider`, reading its logs where the agent keeps them; `None` for an
/// agent GlassBox reads no logs of (yet).
pub fn adapter(provider: Provider) -> Option<Box<dyn LogAdapter>> {
    match provider {
        Provider::ClaudeCode => Some(Box::new(ClaudeLogs::new(
            crate::paths::claude_code_dir().map(|d| d.join("projects")),
        ))),
        Provider::Codex => Some(Box::new(crate::codex::CodexLogs::from_env())),
        Provider::DeepSeekHarness | Provider::Codewhale => None,
    }
}

/// Claude Code's transcripts (`<root>/<project>/<session>.jsonl`, `root` normally
/// `~/.claude/projects`), read with [`crate::transcript`].
pub struct ClaudeLogs {
    root: Option<PathBuf>,
    /// Logs being converted line by line, most recently used last.
    tails: VecDeque<(PathBuf, LineConverter)>,
}

impl ClaudeLogs {
    /// Reads the transcripts under `root` (`None`: [`LogAdapter::discover`] finds none).
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            tails: VecDeque::new(),
        }
    }

    /// The converter of `log`, created (and the least recently used forgotten) if needed.
    fn tail(&mut self, log: &Path) -> &mut LineConverter {
        if let Some(i) = self.tails.iter().position(|(p, _)| p == log) {
            if let Some(t) = self.tails.remove(i) {
                self.tails.push_back(t);
            }
        } else {
            while self.tails.len() >= MAX_TAILED_LOGS {
                self.tails.pop_front();
            }
            self.tails.push_back((
                log.to_path_buf(),
                LineConverter::new(transcript::live_options(log)),
            ));
        }
        let last = self.tails.len() - 1;
        &mut self.tails[last].1
    }
}

impl LogAdapter for ClaudeLogs {
    fn provider(&self) -> Provider {
        Provider::ClaudeCode
    }

    fn discover(&self, max: usize) -> Vec<SessionLog> {
        let Some(root) = &self.root else {
            return Vec::new();
        };
        let Ok(projects) = std::fs::read_dir(root) else {
            return Vec::new();
        };
        let mut found = Vec::new();
        let mut seen = 0usize;
        for project in projects.flatten() {
            if !project.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(files) = std::fs::read_dir(project.path()) else {
                continue;
            };
            for file in files.flatten() {
                seen += 1;
                if seen > MAX_DISCOVER_ENTRIES {
                    break;
                }
                let path = file.path();
                if path.extension().is_none_or(|e| e != "jsonl") {
                    continue;
                }
                let Some(session_id) = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Ok(meta) = file.metadata() else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let modified_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                found.push(SessionLog {
                    provider: Provider::ClaudeCode,
                    session_id,
                    path,
                    len: meta.len(),
                    modified_ms,
                });
            }
            if seen > MAX_DISCOVER_ENTRIES {
                break;
            }
        }
        found.sort_by(|a, b| {
            b.modified_ms
                .cmp(&a.modified_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
        found.truncate(max);
        found
    }

    fn convert_line(&mut self, log: &Path, line: &[u8], out: &mut Vec<Envelope>) {
        let mut steps = Vec::new();
        self.tail(log).push_line(line, &mut steps);
        out.extend(steps.into_iter().map(|s| s.envelope));
    }

    fn finish(&mut self, log: &Path, out: &mut Vec<Envelope>) {
        let Some(i) = self.tails.iter().position(|(p, _)| p == log) else {
            return;
        };
        if let Some((_, mut t)) = self.tails.remove(i) {
            let mut steps = Vec::new();
            t.finish(&mut steps);
            out.extend(steps.into_iter().map(|s| s.envelope));
        }
    }

    fn backfill(&self, log: &Path, max_events: usize) -> io::Result<Backfill> {
        transcript::backfill(log, max_events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Event;
    use crate::normalize::Normalizer;
    use serde_json::{Value, json};

    const SESSION: &str = "aaaaaaaa-1111-2222-3333-444444444444";

    fn line(kind: &str, sec: u32, extra: Value) -> Value {
        let mut v = json!({
            "type": kind,
            "timestamp": format!("2025-03-04T05:06:{sec:02}.000Z"),
            "sessionId": SESSION,
            "cwd": "/home/dev/widgets",
            "isSidechain": false,
            "uuid": format!("u-{kind}-{sec}"),
        });
        if let (Some(o), Value::Object(e)) = (v.as_object_mut(), extra) {
            o.extend(e);
        }
        v
    }

    fn tool_use(sec: u32, id: &str, name: &str, input: Value) -> Value {
        line(
            "assistant",
            sec,
            json!({"message": {"id": format!("m{sec}"), "role": "assistant", "model": "claude-test",
                "stop_reason": "tool_use",
                "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]}}),
        )
    }

    fn tool_result(sec: u32, id: &str, text: &str) -> Value {
        line(
            "user",
            sec,
            json!({"message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id, "content": text}]}}),
        )
    }

    /// A small synthetic chat: a title, a prompt, a shell call, an edit, a web search, a
    /// failed read, the closing text, then a second turn still running at the end.
    fn chat() -> Vec<Value> {
        vec![
            json!({"type": "custom-title", "customTitle": "Fix the widgets", "sessionId": SESSION}),
            line(
                "user",
                1,
                json!({"message": {"role": "user", "content": "make the tests pass"}}),
            ),
            tool_use(2, "t1", "Bash", json!({"command": "cargo test"})),
            tool_result(3, "t1", "test result: FAILED. 1 passed; 1 failed"),
            tool_use(
                4,
                "t2",
                "Edit",
                json!({"file_path": "/home/dev/widgets/src/lib.rs",
                       "old_string": "a", "new_string": "b"}),
            ),
            tool_result(5, "t2", "ok"),
            tool_use(6, "t3", "WebSearch", json!({"query": "rust widgets"})),
            tool_result(
                7,
                "t3",
                "Web search results for query: \"rust widgets\"\n\nnone",
            ),
            tool_use(8, "t4", "Read", json!({"file_path": "/nope"})),
            line(
                "user",
                9,
                json!({"message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t4", "content": "missing",
                     "is_error": true}]}}),
            ),
            line(
                "assistant",
                10,
                json!({"message": {"id": "m10", "role": "assistant", "model": "claude-test",
                    "stop_reason": "end_turn",
                    "content": [{"type": "text", "text": "Done: the tests pass."}]}}),
            ),
            line(
                "user",
                11,
                json!({"message": {"role": "user", "content": "now the docs"}}),
            ),
            tool_use(12, "t5", "Bash", json!({"command": "cargo doc"})),
        ]
    }

    /// The chat written as `<root>/<project>/<SESSION>.jsonl`; returns the temp dir and the file.
    fn write_chat(lines: &[Value]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("-home-dev-widgets");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join(format!("{SESSION}.jsonl"));
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(&file, text).unwrap();
        (dir, file)
    }

    fn normalise(envs: &[Envelope]) -> Vec<Event> {
        let mut n = Normalizer::new();
        envs.iter().flat_map(|e| n.normalize(e)).collect()
    }

    #[test]
    fn backfill_through_the_trait_matches_the_transcript_reader() {
        let (_dir, file) = write_chat(&chat());
        for max in [transcript::DEFAULT_BACKFILL_EVENTS, 5] {
            let old = transcript::backfill(&file, max).unwrap();
            let adapter: Box<dyn LogAdapter> = Box::new(ClaudeLogs::new(None));
            let new = adapter.backfill(&file, max).unwrap();
            assert!(!old.envelopes.is_empty());
            assert_eq!(new.envelopes, old.envelopes, "max {max}");
            assert_eq!(new.dropped, old.dropped);
            assert_eq!(new.title, old.title);
            assert_eq!(new.first_prompt, old.first_prompt);
            assert_eq!(new.cwd, old.cwd);
            assert_eq!(new.session_id, old.session_id);
            assert_eq!(new.stats, old.stats);
            assert_eq!(normalise(&new.envelopes), normalise(&old.envelopes));
        }
        assert!(
            ClaudeLogs::new(None)
                .backfill(Path::new("/no/such/file.jsonl"), 10)
                .is_err()
        );
    }

    #[test]
    fn lines_converted_one_by_one_match_the_whole_file() {
        let lines = chat();
        let (_dir, file) = write_chat(&lines);
        let whole = {
            let opts = transcript::live_options(&file);
            let mut opts = opts;
            opts.include_subagents = false;
            transcript::convert_file(&file, &opts).unwrap()
        };
        let mut adapter = ClaudeLogs::new(None);
        let mut by_line = Vec::new();
        for (i, l) in lines.iter().enumerate() {
            // Line breaks are optional, in either style.
            let text = match i % 3 {
                0 => format!("{l}"),
                1 => format!("{l}\n"),
                _ => format!("{l}\r\n"),
            };
            adapter.convert_line(&file, text.as_bytes(), &mut by_line);
        }
        adapter.finish(&file, &mut by_line);
        let whole: Vec<Envelope> = whole.steps.into_iter().map(|s| s.envelope).collect();
        assert_eq!(by_line, whole);
        assert!(by_line.iter().all(|e| {
            e.payload["session_id"] == SESSION && e.payload.get("glassbox_provider").is_none()
        }));
        // The running call keeps its turn open: no `Stop` after the last prompt.
        let last_events: Vec<&str> = by_line
            .iter()
            .rev()
            .take(2)
            .filter_map(|e| e.payload["hook_event_name"].as_str())
            .collect();
        assert_eq!(last_events, ["PreToolUse", "UserPromptSubmit"]);
        // Finishing forgets the log: a finish without lines adds nothing.
        let mut more = Vec::new();
        adapter.finish(&file, &mut more);
        assert!(more.is_empty());
    }

    #[test]
    fn junk_lines_produce_nothing() {
        let mut adapter = ClaudeLogs::new(None);
        let log = Path::new("/w/s.jsonl");
        let mut out = Vec::new();
        for junk in [
            &b""[..],
            b"\n",
            b"not json",
            b"[1,2]",
            b"{\"type\":\"summary\"}",
            b"\xff\xfe",
        ] {
            adapter.convert_line(log, junk, &mut out);
        }
        assert!(out.is_empty());
    }

    #[test]
    fn tails_are_bounded() {
        let mut adapter = ClaudeLogs::new(None);
        let mut out = Vec::new();
        for i in 0..MAX_TAILED_LOGS + 5 {
            let log = PathBuf::from(format!("/w/{i}.jsonl"));
            adapter.convert_line(&log, b"{}", &mut out);
        }
        assert_eq!(adapter.tails.len(), MAX_TAILED_LOGS);
        assert_eq!(adapter.tails[0].0, PathBuf::from("/w/5.jsonl"));
    }

    #[test]
    fn discover_lists_transcripts_by_metadata_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("proj-a");
        let b = dir.path().join("proj-b");
        std::fs::create_dir_all(a.join("s1")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("s1.jsonl"), "x").unwrap();
        std::fs::write(a.join("notes.txt"), "x").unwrap();
        std::fs::write(b.join("s2.jsonl"), "xyz").unwrap();
        std::fs::write(dir.path().join("loose.jsonl"), "x").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(a.join("s1.jsonl"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let adapter = ClaudeLogs::new(Some(dir.path().to_path_buf()));
        assert_eq!(adapter.provider(), Provider::ClaudeCode);
        let found = adapter.discover(10);
        let ids: Vec<&str> = found.iter().map(|l| l.session_id.as_str()).collect();
        assert_eq!(ids, ["s2", "s1"]);
        assert_eq!(found[0].len, 3);
        assert!(found[0].modified_ms > found[1].modified_ms);
        assert_eq!(adapter.discover(1).len(), 1);
        assert!(ClaudeLogs::new(None).discover(10).is_empty());
        assert!(
            ClaudeLogs::new(Some(dir.path().join("missing")))
                .discover(10)
                .is_empty()
        );
    }

    #[test]
    fn claude_code_and_codex_have_adapters() {
        assert_eq!(
            adapter(Provider::ClaudeCode).map(|a| a.provider()),
            Some(Provider::ClaudeCode)
        );
        assert_eq!(
            adapter(Provider::Codex).map(|a| a.provider()),
            Some(Provider::Codex)
        );
    }
}
