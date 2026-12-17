//! Codex's `apply_patch` format, read leniently into one change per file.
//!
//! Codex edits files with a freeform `apply_patch` tool whose input is a patch in its own format
//! (not a unified diff):
//!
//! ```text
//! *** Begin Patch
//! *** Add File: src/new.rs
//! +fn main() {}
//! *** Update File: src/lib.rs
//! *** Move to: src/core.rs
//! @@ fn helper
//!  context line
//! -removed line
//! +added line
//! *** Delete File: src/old.rs
//! *** End Patch
//! ```
//!
//! [`parse`] turns it into [`FileChange`]s, one per file in the order given, which the normaliser
//! shows as the `FileWrite` (an added file's content) and `FileEdit` (each hunk as one
//! replacement: its context and removed lines by its context and added lines) events Claude
//! Code's `Write` and `Edit` produce, so the code panel, the files list and diffstats work for
//! Codex too.
//!
//! The parser never fails: a missing `*** Begin Patch` or `*** End Patch`, lines without a
//! prefix (read as context, or as content in an added file), `*** End of File` markers and
//! unknown `***` lines are taken in stride, and text before the first file header is ignored.
//! At most [`MAX_PATCH_FILES`] files are read.
//!
//! DeepSeek Harness has an `apply_patch` tool too, which takes this format or a unified diff.
//! A unified diff is not parsed into changes, but [`changed_paths`] and [`summary`] name its
//! files from its `+++` lines, so its files are read back after the call like Codex's.

use serde_json::Value;

/// Most files [`parse`] reads from one patch.
pub const MAX_PATCH_FILES: usize = 256;

/// The tool name Codex gives its patch tool (in its rollouts and in its hooks' `tool_name`).
pub const TOOL: &str = "apply_patch";

const BEGIN: &str = "*** Begin Patch";
const ADD: &str = "*** Add File:";
const DELETE: &str = "*** Delete File:";
const UPDATE: &str = "*** Update File:";
const MOVE: &str = "*** Move to:";

/// One file's change in a patch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    /// A new file and its whole content.
    Add { path: String, content: String },
    /// A file removed.
    Delete { path: String },
    /// A file changed by `hunks`, and renamed to `move_to` when set.
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

impl FileChange {
    /// The file as it is after the patch: the new name of a moved file, else its path.
    pub fn path(&self) -> &str {
        match self {
            FileChange::Add { path, .. } | FileChange::Delete { path } => path,
            FileChange::Update { path, move_to, .. } => move_to.as_deref().unwrap_or(path),
        }
    }
}

/// One `@@` hunk of an updated file: `old` (its context and removed lines) is replaced by `new`
/// (its context and added lines), lines joined by `\n`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The text the hunk replaces.
    pub old: String,
    /// The text it puts in its place.
    pub new: String,
}

/// The patch text of an `apply_patch` call's input: the input itself when it is a string (Codex
/// logs the freeform tool's input as text), else the first string field of an object that holds
/// a patch or a unified diff (`command`, `patch`, `input`, DeepSeek Harness's `patchText`,
/// `patch_text` and `diff`, then any other).
pub fn patch_text(input: &Value) -> Option<&str> {
    match input {
        Value::String(s) => Some(s.as_str()),
        Value::Object(o) => [
            "command",
            "patch",
            "input",
            "patchText",
            "patch_text",
            "diff",
        ]
        .iter()
        .filter_map(|k| o.get(*k).and_then(Value::as_str))
        .chain(o.values().filter_map(Value::as_str))
        .find(|s| s.contains(BEGIN) || is_header(s.trim_start()) || is_unified_diff(s)),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .find(|s| s.contains(BEGIN)),
        _ => None,
    }
}

/// Whether `line` starts a file section.
fn is_header(line: &str) -> bool {
    line.starts_with(ADD) || line.starts_with(DELETE) || line.starts_with(UPDATE)
}

/// Whether `text` is a unified diff (it has a `--- ` line followed by a `+++ ` line).
fn is_unified_diff(text: &str) -> bool {
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if l.starts_with("--- ") {
            return lines.next().is_some_and(|n| n.starts_with("+++ "));
        }
    }
    false
}

/// The files a unified diff adds or changes, from its `+++` lines (without the `b/` prefix;
/// `/dev/null`, a deleted file, is skipped).
fn diff_paths(text: &str) -> impl Iterator<Item = &str> {
    text.lines().filter_map(|l| {
        let p = l
            .trim_end()
            .strip_prefix("+++ ")?
            .split('\t')
            .next()?
            .trim();
        let p = p.strip_prefix("b/").unwrap_or(p);
        (!p.is_empty() && p != "/dev/null").then_some(p)
    })
}

/// The files a patch adds or changes, as named after it (a moved file by its new name; deleted
/// files are left out), each once, in order, at most [`MAX_PATCH_FILES`]: from its file headers
/// (see [`parse`]), else, for a unified diff, from its `+++` lines. These are the files to read
/// back from disk after the call.
pub fn changed_paths(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |p: &str| {
        if out.len() < MAX_PATCH_FILES && !out.iter().any(|o| o == p) {
            out.push(p.to_string());
        }
    };
    let changes = parse(text);
    if changes.is_empty() {
        diff_paths(text).for_each(&mut push);
    } else {
        changes
            .iter()
            .filter(|c| !matches!(c, FileChange::Delete { .. }))
            .for_each(|c| push(c.path()));
    }
    out
}

/// The files `text` changes, in order (see the module docs).
pub fn parse(text: &str) -> Vec<FileChange> {
    let mut out: Vec<FileChange> = Vec::new();
    let mut cur: Option<Section> = None;
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let header = line.trim_end();
        if let Some(kind) = header_kind(header) {
            if let Some(s) = cur.take() {
                out.push(s.finish());
            }
            if out.len() >= MAX_PATCH_FILES {
                return out;
            }
            cur = kind;
            continue;
        }
        if let Some(to) = header.strip_prefix(MOVE) {
            if let Some(Section::Update { move_to, .. }) = &mut cur {
                let to = to.trim();
                if !to.is_empty() {
                    *move_to = Some(to.to_string());
                }
            }
            continue;
        }
        if header.starts_with("***") {
            // `*** Begin Patch`, `*** End Patch`, `*** End of File` and anything unknown.
            continue;
        }
        match &mut cur {
            None | Some(Section::Delete { .. }) => {}
            Some(Section::Add { lines, .. }) => {
                lines.push(line.strip_prefix('+').unwrap_or(line).to_string());
            }
            Some(Section::Update { hunks, .. }) => {
                if line.starts_with("@@") {
                    hunks.push((Vec::new(), Vec::new()));
                    continue;
                }
                if hunks.is_empty() {
                    hunks.push((Vec::new(), Vec::new()));
                }
                let Some((old, new)) = hunks.last_mut() else {
                    continue;
                };
                match line.chars().next() {
                    Some('-') => old.push(line[1..].to_string()),
                    Some('+') => new.push(line[1..].to_string()),
                    Some(' ') => {
                        old.push(line[1..].to_string());
                        new.push(line[1..].to_string());
                    }
                    _ => {
                        old.push(line.to_string());
                        new.push(line.to_string());
                    }
                }
            }
        }
    }
    if let Some(s) = cur.take() {
        out.push(s.finish());
    }
    out
}

/// A file section being read.
enum Section {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        /// Each hunk's old and new lines.
        hunks: Vec<(Vec<String>, Vec<String>)>,
    },
}

/// The section a file header starts: `Some(None)` for a header without a path (skipped).
fn header_kind(line: &str) -> Option<Option<Section>> {
    let path = |rest: &str| Some(rest.trim().to_string()).filter(|p| !p.is_empty());
    if let Some(rest) = line.strip_prefix(ADD) {
        return Some(path(rest).map(|path| Section::Add {
            path,
            lines: Vec::new(),
        }));
    }
    if let Some(rest) = line.strip_prefix(DELETE) {
        return Some(path(rest).map(|path| Section::Delete { path }));
    }
    if let Some(rest) = line.strip_prefix(UPDATE) {
        return Some(path(rest).map(|path| Section::Update {
            path,
            move_to: None,
            hunks: Vec::new(),
        }));
    }
    None
}

impl Section {
    fn finish(self) -> FileChange {
        match self {
            Section::Add { path, lines } => {
                let mut content = String::new();
                for l in lines {
                    content.push_str(&l);
                    content.push('\n');
                }
                FileChange::Add { path, content }
            }
            Section::Delete { path } => FileChange::Delete { path },
            Section::Update {
                path,
                move_to,
                hunks,
            } => FileChange::Update {
                path,
                move_to,
                hunks: hunks
                    .into_iter()
                    .map(|(old, new)| Hunk {
                        old: old.join("\n"),
                        new: new.join("\n"),
                    })
                    .filter(|h| h.old != h.new)
                    .collect(),
            },
        }
    }
}

/// Whether `path` is absolute (a Unix root, a Windows drive or a UNC / rooted path), so it
/// names the same file whatever the reader's working directory.
pub fn is_absolute(path: &str) -> bool {
    let p = path.trim();
    p.starts_with(['/', '\\']) || p.as_bytes().get(1) == Some(&b':')
}

/// `path` made absolute against `cwd` when it is relative (patch paths are relative to the
/// call's working directory), with `cwd`'s separator. An absolute path, or one without a `cwd`,
/// is kept as it is.
pub fn resolve(cwd: Option<&str>, path: &str) -> String {
    let p = path.trim();
    let absolute = is_absolute(p);
    let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty() && !absolute) else {
        return p.to_string();
    };
    let windows = cwd.contains('\\') || cwd.as_bytes().get(1) == Some(&b':');
    let sep = if windows { '\\' } else { '/' };
    let rel = p.strip_prefix("./").unwrap_or(p);
    let rel = if windows {
        rel.replace('/', "\\")
    } else {
        rel.to_string()
    };
    format!("{}{sep}{rel}", cwd.trim_end_matches(['/', '\\']))
}

/// The first file an `apply_patch` call with `input` shows a change of (an added file, or an
/// updated one with a hunk to show; as named after the patch), if any: its call's target.
pub fn first_path(input: &Value) -> Option<String> {
    parse(patch_text(input)?)
        .into_iter()
        .find(|c| match c {
            FileChange::Add { .. } => true,
            FileChange::Delete { .. } => false,
            FileChange::Update { hunks, .. } => hunks.iter().any(|h| !h.old.is_empty()),
        })
        .map(|c| c.path().to_string())
}

/// One-line summary of a patch: its first file's name, and how many more it changes.
pub fn summary(input: &Value) -> String {
    let Some(text) = patch_text(input) else {
        return String::new();
    };
    let mut first = None;
    let mut n = 0usize;
    for l in text.lines() {
        if let Some(p) = [ADD, DELETE, UPDATE]
            .iter()
            .find_map(|h| l.trim_end().strip_prefix(h))
        {
            n += 1;
            if first.is_none() {
                first = Some(p.trim());
            }
        }
    }
    if first.is_none() {
        // A unified diff (DeepSeek Harness): its `+++` files.
        for p in diff_paths(text) {
            n += 1;
            first.get_or_insert(p);
        }
    }
    let Some(first) = first else {
        return String::new();
    };
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    match n {
        0 | 1 => name.to_string(),
        n => format!("{name} +{} more", n - 1),
    }
}

/// A patch equivalent to a Codex `FileChange` map (`{path: {type: add, content} | {type:
/// delete} | {type: update, unified_diff, move_path}}`), as its `item_completed` /
/// `patch_apply_end` events record a change: the unified diff's hunks become `@@` hunks.
pub fn from_changes(changes: &serde_json::Map<String, Value>) -> String {
    let mut out = String::from(BEGIN);
    out.push('\n');
    for (path, change) in changes.iter().take(MAX_PATCH_FILES) {
        let field = |k: &str| change.get(k).and_then(Value::as_str);
        match field("type") {
            Some("add") => {
                out.push_str(&format!("{ADD} {path}\n"));
                for l in field("content").unwrap_or("").lines() {
                    out.push('+');
                    out.push_str(l);
                    out.push('\n');
                }
            }
            Some("delete") => out.push_str(&format!("{DELETE} {path}\n")),
            Some("update") => {
                out.push_str(&format!("{UPDATE} {path}\n"));
                if let Some(to) = field("move_path").filter(|t| !t.is_empty()) {
                    out.push_str(&format!("{MOVE} {to}\n"));
                }
                // File headers (`diff`, `---`, `+++`) only come before the first `@@`; inside
                // the hunks a `--- x` line is the removal of `-- x` (an SQL or Lua comment).
                let mut in_hunks = false;
                for l in field("unified_diff").unwrap_or("").lines() {
                    if !in_hunks
                        && (l.starts_with("--- ")
                            || l.starts_with("+++ ")
                            || l.starts_with("diff "))
                    {
                        continue;
                    }
                    if l.starts_with("@@") {
                        in_hunks = true;
                        out.push_str("@@\n");
                    } else if l.starts_with('\\') {
                        // "\ No newline at end of file"
                    } else {
                        out.push_str(l);
                        out.push('\n');
                    }
                }
            }
            _ => {}
        }
    }
    out.push_str("*** End Patch\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PATCH: &str = "*** Begin Patch\n\
*** Add File: src/new.rs\n\
+fn main() {\n\
+    println!(\"hi\");\n\
+}\n\
*** Update File: src/lib.rs\n\
@@ fn helper\n\
 fn helper() {\n\
-    1\n\
+    2\n\
 }\n\
@@\n\
-old tail\n\
+new tail\n\
*** Delete File: src/gone.rs\n\
*** Update File: a.txt\n\
*** Move to: b.txt\n\
@@\n\
 keep\n\
-x\n\
+y\n\
*** End of File\n\
*** End Patch\n";

    #[test]
    fn a_patch_gives_one_change_per_file() {
        let changes = parse(PATCH);
        assert_eq!(
            changes,
            vec![
                FileChange::Add {
                    path: "src/new.rs".into(),
                    content: "fn main() {\n    println!(\"hi\");\n}\n".into(),
                },
                FileChange::Update {
                    path: "src/lib.rs".into(),
                    move_to: None,
                    hunks: vec![
                        Hunk {
                            old: "fn helper() {\n    1\n}".into(),
                            new: "fn helper() {\n    2\n}".into(),
                        },
                        Hunk {
                            old: "old tail".into(),
                            new: "new tail".into(),
                        },
                    ],
                },
                FileChange::Delete {
                    path: "src/gone.rs".into()
                },
                FileChange::Update {
                    path: "a.txt".into(),
                    move_to: Some("b.txt".into()),
                    hunks: vec![Hunk {
                        old: "keep\nx".into(),
                        new: "keep\ny".into(),
                    }],
                },
            ]
        );
        assert_eq!(changes[3].path(), "b.txt");
        assert_eq!(changes[2].path(), "src/gone.rs");
    }

    #[test]
    fn malformed_patches_are_read_leniently() {
        // No markers, CRLF, an update without `@@`, unprefixed lines, unknown `***` lines.
        let text = "junk before\r\n*** Update File: x.rs\r\n a\r\n-b\r\n+c\r\nplain\r\n*** Frobnicate\r\n*** Add File: y.rs\r\nno plus\r\n+with plus\r\n";
        assert_eq!(
            parse(text),
            vec![
                FileChange::Update {
                    path: "x.rs".into(),
                    move_to: None,
                    hunks: vec![Hunk {
                        old: "a\nb\nplain".into(),
                        new: "a\nc\nplain".into(),
                    }],
                },
                FileChange::Add {
                    path: "y.rs".into(),
                    content: "no plus\nwith plus\n".into(),
                },
            ]
        );
        // Headers without a path, empty input, text only, and hunks that change nothing.
        assert!(parse("*** Add File:\n+x\n*** Delete File:   \n").is_empty());
        assert!(parse("").is_empty());
        assert!(parse("just some text\nwith lines").is_empty());
        assert_eq!(
            parse("*** Update File: z\n@@\n same\n"),
            vec![FileChange::Update {
                path: "z".into(),
                move_to: None,
                hunks: vec![],
            }]
        );
        // A move without an update section is ignored.
        assert!(parse("*** Move to: q\n").is_empty());
        // Non-ASCII content is kept.
        assert_eq!(
            parse("*** Add File: é.txt\n+ü\n"),
            vec![FileChange::Add {
                path: "é.txt".into(),
                content: "ü\n".into()
            }]
        );
    }

    #[test]
    fn patches_are_bounded() {
        let mut text = String::new();
        for i in 0..MAX_PATCH_FILES + 10 {
            text.push_str(&format!("*** Delete File: f{i}\n"));
        }
        assert_eq!(parse(&text).len(), MAX_PATCH_FILES);
    }

    #[test]
    fn patch_text_is_found_in_any_input_shape() {
        assert_eq!(patch_text(&json!(PATCH)), Some(PATCH));
        assert_eq!(patch_text(&json!({"command": PATCH})), Some(PATCH));
        assert_eq!(
            patch_text(&json!({"workdir": "/w", "input": PATCH})),
            Some(PATCH)
        );
        assert_eq!(patch_text(&json!({"other": PATCH})), Some(PATCH));
        assert_eq!(patch_text(&json!(["apply_patch", PATCH])), Some(PATCH));
        assert_eq!(patch_text(&json!({"command": "ls"})), None);
        // DeepSeek Harness: a unified diff, in any of its field names.
        let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(patch_text(&json!({"diff": diff})), Some(diff));
        assert_eq!(patch_text(&json!({"patchText": diff})), Some(diff));
        assert_eq!(patch_text(&json!({"note": "--- not a diff"})), None);
        assert_eq!(patch_text(&json!(3)), None);
    }

    #[test]
    fn paths_resolve_against_the_working_directory() {
        assert_eq!(resolve(Some("/w/app"), "src/a.rs"), "/w/app/src/a.rs");
        assert_eq!(resolve(Some("/w/app/"), "./a.rs"), "/w/app/a.rs");
        assert_eq!(
            resolve(Some("C:\\w\\app"), "src/a.rs"),
            "C:\\w\\app\\src\\a.rs"
        );
        assert_eq!(resolve(Some("/w"), "/abs/a.rs"), "/abs/a.rs");
        assert_eq!(resolve(Some("C:\\w"), "D:\\x.rs"), "D:\\x.rs");
        assert_eq!(resolve(None, "a.rs"), "a.rs");
        assert_eq!(resolve(Some(""), "a.rs"), "a.rs");
    }

    #[test]
    fn summaries_and_targets() {
        assert_eq!(summary(&json!(PATCH)), "new.rs +3 more");
        assert_eq!(
            summary(&json!("*** Update File: C:\\w\\x.rs\n@@\n-a\n+b\n")),
            "x.rs"
        );
        assert_eq!(summary(&json!("nothing")), "");
        assert_eq!(first_path(&json!(PATCH)).as_deref(), Some("src/new.rs"));
        assert_eq!(first_path(&json!({"command": "ls"})), None);
        // Deleted files and inserts without context show nothing: the next file is the target.
        let p = "*** Delete File: a\n*** Update File: b\n@@\n+only added\n*** Update File: c\n*** Move to: d\n@@\n x\n-y\n";
        assert_eq!(first_path(&json!(p)).as_deref(), Some("d"));
    }

    #[test]
    fn changed_paths_of_patches_and_diffs() {
        // Added and updated files, a moved one by its new name, each once; deletions left out.
        let p = "*** Begin Patch\n*** Update File: src/b.rs\n@@\n-a\n+b\n\
                 *** Add File: new.md\n+hi\n*** Delete File: old.rs\n\
                 *** Update File: C:/x/c.rs\n*** Move to: src/b.rs\n*** End Patch\n";
        assert_eq!(changed_paths(p), ["src/b.rs", "new.md"]);
        // A unified diff names its files on `+++` lines.
        let diff = "--- a/a.rs\n+++ b/a.rs\t2026-01-01\n@@ -1 +1 @@\n-x\n+y\n\
                    --- a/gone\n+++ /dev/null\n--- /dev/null\n+++ b/n/c.rs\n";
        assert_eq!(changed_paths(diff), ["a.rs", "n/c.rs"]);
        assert_eq!(summary(&json!(diff)), "a.rs +1 more");
        assert!(changed_paths("nothing").is_empty());
    }

    #[test]
    fn recorded_changes_become_a_patch() {
        let changes = json!({
            "src/new.rs": {"type": "add", "content": "a\nb\n"},
            "src/old.rs": {"type": "delete", "content": "x\n"},
            "src/lib.rs": {"type": "update", "move_path": "src/core.rs",
                "unified_diff": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n keep\n-one\n+two\n\\ No newline at end of file\n"},
            "weird": {"type": "rename"},
        });
        let text = from_changes(changes.as_object().unwrap());
        assert_eq!(
            parse(&text),
            vec![
                FileChange::Add {
                    path: "src/new.rs".into(),
                    content: "a\nb\n".into()
                },
                FileChange::Delete {
                    path: "src/old.rs".into()
                },
                FileChange::Update {
                    path: "src/lib.rs".into(),
                    move_to: Some("src/core.rs".into()),
                    hunks: vec![Hunk {
                        old: "keep\none".into(),
                        new: "keep\ntwo".into()
                    }],
                },
            ]
        );
    }

    #[test]
    fn diff_body_lines_that_look_like_file_headers_are_kept() {
        // Removing `-- old note` and adding `++ x` encode as `--- old note` / `+++ x`.
        let changes = json!({
            "b.lua": {"type": "update",
                "unified_diff": "diff --git a/b.lua b/b.lua\n--- a/b.lua\n+++ b/b.lua\n@@ -1 +1 @@\n--- a\n+-- b\n"},
            "schema.sql": {"type": "update",
                "unified_diff": "@@ -1,2 +1,3 @@\n--- old note\n+-- new note\n+++ x\n select 1;\n"},
        });
        let text = from_changes(changes.as_object().unwrap());
        assert_eq!(
            parse(&text),
            vec![
                FileChange::Update {
                    path: "b.lua".into(),
                    move_to: None,
                    hunks: vec![Hunk {
                        old: "-- a".into(),
                        new: "-- b".into()
                    }],
                },
                FileChange::Update {
                    path: "schema.sql".into(),
                    move_to: None,
                    hunks: vec![Hunk {
                        old: "-- old note\nselect 1;".into(),
                        new: "-- new note\n++ x\nselect 1;".into()
                    }],
                },
            ]
        );
    }
}
