//! Test-runner summary parser.
//!
//! [`parse`] reads the captured stdout / stderr of a shell command and returns the pass / fail /
//! skip counts when the output ends in an exact, well-known summary line. It is deliberately
//! conservative: hand-written line scanners (no regexes), exact patterns only, the last occurrence
//! of each pattern wins, and anything ambiguous returns `None`. It never infers a result from an
//! exit code or from prose such as "all tests passed".
//!
//! Recognised summaries:
//!
//! * cargo: `test result: ok. 3 passed; 0 failed; 0 ignored; ...`. Every such line is summed (one
//!   per test binary, plus doc tests).
//! * jest: `Tests:       1 failed, 1 skipped, 3 passed, 5 total`.
//! * vitest: `Tests  1 failed | 4 passed (5)`.
//! * pytest: `===== 1 failed, 2 passed, 1 skipped in 0.12s =====`, or the same counts on a bare
//!   line (`1 failed, 2 passed in 0.12s`) as `pytest -q` prints them.
//! * TAP (e.g. `node --test`): both `# pass N` and `# fail M` are required.
//!
//! Go's `ok` / `FAIL` package lines carry no counts, so Go output is never parsed.

use std::borrow::Cow;

/// Counts read from a test runner's summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestSummary {
    /// `"cargo"`, `"jest"`, `"vitest"`, `"pytest"` or `"tap"`.
    pub framework: &'static str,
    pub passed: u32,
    pub failed: u32,
    /// Skipped, ignored and todo tests.
    pub skipped: u32,
}

impl TestSummary {
    /// Passed + failed + skipped.
    pub fn total(&self) -> u32 {
        self.passed
            .saturating_add(self.failed)
            .saturating_add(self.skipped)
    }
}

/// Counts without a framework name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    passed: u32,
    failed: u32,
    skipped: u32,
}

/// What a framework's scanner found in the whole output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    Nothing,
    Summary(Counts),
    /// A line looked like this framework's summary but did not match it exactly.
    Ambiguous,
}

/// Parses the test summary in a command's output; `None` when there is none or it is ambiguous
/// (several frameworks, or a summary-like line that does not match exactly).
pub fn parse(stdout: &str, stderr: &str) -> Option<TestSummary> {
    let mut cargo = Found::Nothing;
    let mut jest: Option<&str> = None;
    let mut vitest: Option<&str> = None;
    let mut pytest: Option<&str> = None;
    let mut tap = TapScan::default();
    // Cleaned lines are kept alive here so the `Option<&str>` slots above can borrow them.
    let lines: Vec<Cow<'_, str>> = stdout
        .lines()
        .chain(stderr.lines())
        .map(strip_ansi)
        .collect();
    for line in &lines {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("test result: ") {
            cargo = match (cargo, parse_cargo(rest)) {
                (Found::Ambiguous, _) | (_, None) => Found::Ambiguous,
                (Found::Nothing, Some(c)) => Found::Summary(c),
                (Found::Summary(a), Some(c)) => Found::Summary(Counts {
                    passed: a.passed.saturating_add(c.passed),
                    failed: a.failed.saturating_add(c.failed),
                    skipped: a.skipped.saturating_add(c.skipped),
                }),
            };
        } else if let Some(rest) = line.strip_prefix("Tests:")
            && starts_with_digit(rest)
        {
            jest = Some(rest);
        } else if let Some(rest) = line.strip_prefix("Tests ")
            && starts_with_digit(rest)
        {
            vitest = Some(rest);
        } else if is_pytest_candidate(line) || is_pytest_quiet_summary(line) {
            pytest = Some(line);
        } else if let Some(rest) = line.strip_prefix("# ") {
            tap.line(rest);
        }
    }
    let results = [
        ("cargo", cargo),
        (
            "jest",
            jest.map_or(Found::Nothing, |l| found(parse_jest(l))),
        ),
        (
            "vitest",
            vitest.map_or(Found::Nothing, |l| found(parse_vitest(l))),
        ),
        (
            "pytest",
            pytest.map_or(Found::Nothing, |l| found(parse_pytest(l))),
        ),
        ("tap", tap.finish()),
    ];
    let mut out = None;
    for (framework, f) in results {
        match f {
            Found::Nothing => {}
            Found::Ambiguous => return None,
            Found::Summary(c) => {
                if out.is_some() {
                    return None;
                }
                out = Some(TestSummary {
                    framework,
                    passed: c.passed,
                    failed: c.failed,
                    skipped: c.skipped,
                });
            }
        }
    }
    out
}

/// Whether `s` (after leading spaces) starts with an ASCII digit: summary lines start with a count.
fn starts_with_digit(s: &str) -> bool {
    s.trim_start().starts_with(|c: char| c.is_ascii_digit())
}

fn found(c: Option<Counts>) -> Found {
    c.map_or(Found::Ambiguous, Found::Summary)
}

/// Removes ANSI escape sequences (colours) and carriage returns.
fn strip_ansi(line: &str) -> Cow<'_, str> {
    if !line.contains(['\x1b', '\r']) {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => {
                // CSI: ESC [ params final-byte; other escapes are ESC plus one char.
                if chars.next() == Some('[') {
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            break;
                        }
                    }
                }
            }
            '\r' => {}
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// A non-negative decimal integer made of ASCII digits only.
fn number(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `"3 passed"` -> `(3, "passed")`.
fn count_word(part: &str) -> Option<(u32, &str)> {
    let (n, word) = part.trim().split_once(' ')?;
    Some((number(n)?, word.trim()))
}

/// `ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s`.
fn parse_cargo(rest: &str) -> Option<Counts> {
    let (status, rest) = rest.split_once(". ")?;
    let ok = match status {
        "ok" => true,
        "FAILED" => false,
        _ => return None,
    };
    let mut parts = rest.split(';');
    let mut expect = |word: &str| {
        let (n, w) = count_word(parts.next()?)?;
        (w == word).then_some(n)
    };
    let c = Counts {
        passed: expect("passed")?,
        failed: expect("failed")?,
        skipped: expect("ignored")?,
    };
    (ok == (c.failed == 0)).then_some(c)
}

/// The text after `Tests:`: `1 failed, 1 skipped, 1 todo, 3 passed, 6 total`.
fn parse_jest(rest: &str) -> Option<Counts> {
    const ORDER: [&str; 5] = ["failed", "skipped", "todo", "passed", "total"];
    let mut c = Counts::default();
    let mut next = 0;
    let mut total = None;
    let mut has_result = false;
    for part in rest.split(',') {
        if total.is_some() {
            return None;
        }
        let (n, word) = count_word(part)?;
        // Words must appear in jest's order, each at most once.
        next += ORDER.get(next..)?.iter().position(|w| *w == word)? + 1;
        has_result |= matches!(word, "failed" | "passed");
        match word {
            "failed" => c.failed = n,
            "skipped" | "todo" => c.skipped = c.skipped.saturating_add(n),
            "passed" => c.passed = n,
            _ => total = Some(n),
        }
    }
    checked_total(c, total?, has_result)
}

/// The text after `Tests `: `1 failed | 4 passed | 1 skipped (6)`.
fn parse_vitest(rest: &str) -> Option<Counts> {
    let (counts, total) = rest.trim().strip_suffix(')')?.rsplit_once(" (")?;
    let total = number(total)?;
    let mut c = Counts::default();
    let mut seen = [false; 4];
    for part in counts.split('|') {
        let (n, word) = count_word(part)?;
        let idx = ["failed", "passed", "skipped", "todo"]
            .iter()
            .position(|w| *w == word)?;
        if std::mem::replace(&mut seen[idx], true) {
            return None;
        }
        match idx {
            0 => c.failed = n,
            1 => c.passed = n,
            _ => c.skipped = c.skipped.saturating_add(n),
        }
    }
    checked_total(c, total, seen[0] || seen[1])
}

/// `c` when a pass or fail count was present and the counts add up to `total`.
fn checked_total(c: Counts, total: u32, has_result: bool) -> Option<Counts> {
    let sum = u64::from(c.passed) + u64::from(c.failed) + u64::from(c.skipped);
    (has_result && sum == u64::from(total)).then_some(c)
}

/// A `===== ... in 0.12s =====` line (the final pytest summary or a look-alike).
fn is_pytest_candidate(line: &str) -> bool {
    line.starts_with("==")
        && line.ends_with("==")
        && pytest_inner(line)
            .and_then(|inner| inner.rsplit_once(" in "))
            .is_some_and(|(_, duration)| is_pytest_duration(duration))
}

/// A `pytest -q` summary: `1 failed, 2 passed in 0.12s` with no `=` rules. Unlike the ruled form,
/// a bare look-alike that does not parse is ignored rather than ambiguous, as it is likely prose.
fn is_pytest_quiet_summary(line: &str) -> bool {
    starts_with_digit(line)
        && line
            .rsplit_once(" in ")
            .is_some_and(|(_, duration)| is_pytest_duration(duration))
        && parse_pytest(line).is_some()
}

/// The text between the `=` rules, if non-empty.
fn pytest_inner(line: &str) -> Option<&str> {
    let inner = line.trim_matches('=').trim();
    (!inner.is_empty()).then_some(inner)
}

/// `===== 1 failed, 2 passed, 1 skipped, 3 warnings in 0.12s =====`.
fn parse_pytest(line: &str) -> Option<Counts> {
    let (counts, _duration) = pytest_inner(line)?.rsplit_once(" in ")?;
    let mut c = Counts::default();
    let mut has_result = false;
    let mut seen: Vec<&str> = Vec::new();
    for part in counts.split(',') {
        let (n, word) = count_word(part)?;
        if seen.contains(&word) {
            return None;
        }
        seen.push(word);
        match word {
            "passed" => {
                c.passed = n;
                has_result = true;
            }
            "failed" | "error" | "errors" => {
                c.failed = c.failed.saturating_add(n);
                has_result = true;
            }
            "skipped" | "xfailed" => c.skipped = c.skipped.saturating_add(n),
            "xpassed" => c.passed = c.passed.saturating_add(n),
            "deselected" | "warning" | "warnings" | "rerun" => {}
            _ => return None,
        }
    }
    has_result.then_some(c)
}

/// `0.12s`, or `65.32s (0:01:05)` for long runs.
fn is_pytest_duration(s: &str) -> bool {
    let secs = match s.split_once(' ') {
        Some((secs, clock)) => {
            let ok_clock = clock
                .strip_prefix('(')
                .and_then(|c| c.strip_suffix(')'))
                .is_some_and(|c| {
                    !c.is_empty() && c.bytes().all(|b| b.is_ascii_digit() || b == b':')
                });
            if !ok_clock {
                return false;
            }
            secs
        }
        None => s,
    };
    let Some(num) = secs.strip_suffix('s') else {
        return false;
    };
    let mut parts = num.splitn(2, '.');
    let whole = parts.next().unwrap_or("");
    number(whole).is_some() && parts.next().is_none_or(|frac| number(frac).is_some())
}

/// The last `# pass`, `# fail`, `# skipped` / `# skip`, `# todo` and `# cancelled` counts.
/// Cancelled tests count as failed, todo tests as skipped.
#[derive(Default)]
struct TapScan {
    pass: Option<u32>,
    fail: Option<u32>,
    skipped: Option<u32>,
    todo: Option<u32>,
    cancelled: Option<u32>,
}

impl TapScan {
    /// Records a line that started with `# ` (`rest` is the text after it).
    fn line(&mut self, rest: &str) {
        let Some((key, n)) = rest.split_once(' ') else {
            return;
        };
        let Some(n) = number(n.trim()) else {
            return;
        };
        let slot = match key {
            "pass" => &mut self.pass,
            "fail" => &mut self.fail,
            "skip" | "skipped" => &mut self.skipped,
            "todo" => &mut self.todo,
            "cancelled" => &mut self.cancelled,
            _ => return,
        };
        *slot = Some(n);
    }

    /// Both `# pass` and `# fail` are required; only one of them is ambiguous.
    fn finish(&self) -> Found {
        match (self.pass, self.fail) {
            (None, None) => Found::Nothing,
            (Some(passed), Some(fail)) => Found::Summary(Counts {
                passed,
                failed: fail.saturating_add(self.cancelled.unwrap_or(0)),
                skipped: self
                    .skipped
                    .unwrap_or(0)
                    .saturating_add(self.todo.unwrap_or(0)),
            }),
            _ => Found::Ambiguous,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(framework: &'static str, passed: u32, failed: u32, skipped: u32) -> TestSummary {
        TestSummary {
            framework,
            passed,
            failed,
            skipped,
        }
    }

    #[test]
    fn cargo_ok_multiple_crates() {
        let out = "\
running 3 tests
test a ... ok
test b ... ok
test c ... ignored

test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s

     Running unittests src/main.rs (target/debug/deps/app-1234)

running 4 tests
test d ... ok

test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.20s

   Doc-tests core

running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
";
        assert_eq!(parse(out, ""), Some(summary("cargo", 6, 0, 1)));
    }

    #[test]
    fn cargo_failed() {
        let out = "\
running 3 tests
test a ... ok
test b ... FAILED
test c ... ok

failures:

---- b stdout ----
thread 'b' panicked at src/lib.rs:10:5:
assertion failed

failures:
    b

test result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
";
        let err = "error: test failed, to rerun pass `-p core --lib`\n";
        assert_eq!(parse(out, err), Some(summary("cargo", 2, 1, 0)));
    }

    #[test]
    fn cargo_inconsistent_status_is_ambiguous() {
        let out = "test result: ok. 2 passed; 1 failed; 0 ignored; 0 measured";
        assert_eq!(parse(out, ""), None);
    }

    #[test]
    fn jest() {
        let err = "\
PASS src/a.test.js
FAIL src/b.test.js
  \u{25cf} b > works

Test Suites: 1 failed, 1 passed, 2 total
Tests:       1 failed, 1 skipped, 5 passed, 7 total
Snapshots:   0 total
Time:        1.234 s
Ran all test suites.
";
        assert_eq!(parse("", err), Some(summary("jest", 5, 1, 1)));
        let ok = "Tests:       3 passed, 3 total\n";
        assert_eq!(parse("", ok), Some(summary("jest", 3, 0, 0)));
        let colored =
            "\x1b[1mTests:       \x1b[22m\x1b[1m\x1b[32m3 passed\x1b[39m\x1b[22m, 3 total\n";
        assert_eq!(parse("", colored), Some(summary("jest", 3, 0, 0)));
        // Parts that do not add up to the total.
        assert_eq!(parse("", "Tests:       3 passed, 4 total\n"), None);
    }

    #[test]
    fn vitest() {
        let ok = "\
 \u{2713} src/a.test.ts (3)

 Test Files  1 passed (1)
      Tests  3 passed (3)
   Start at  10:00:00
   Duration  412ms
";
        assert_eq!(parse(ok, ""), Some(summary("vitest", 3, 0, 0)));
        let failed = "\
 Test Files  1 failed | 1 passed (2)
      Tests  1 failed | 4 passed (5)
";
        assert_eq!(parse(failed, ""), Some(summary("vitest", 4, 1, 0)));
        let skipped = "      Tests  2 passed | 1 skipped (3)\n";
        assert_eq!(parse(skipped, ""), Some(summary("vitest", 2, 0, 1)));
    }

    #[test]
    fn pytest() {
        let pass = "\
============================= test session starts ==============================
collected 3 items

tests/test_a.py ...                                                      [100%]

============================== 3 passed in 0.01s ===============================
";
        assert_eq!(parse(pass, ""), Some(summary("pytest", 3, 0, 0)));
        let fail = "\
=================================== FAILURES ===================================
___________________________________ test_b ____________________________________
=========================== short test summary info ============================
FAILED tests/test_a.py::test_b - assert 1 == 2
==================== 1 failed, 2 passed, 1 warning in 0.12s ====================
";
        assert_eq!(parse(fail, ""), Some(summary("pytest", 2, 1, 0)));
        let skip = "========= 4 passed, 2 skipped in 65.32s (0:01:05) =========\n";
        assert_eq!(parse(skip, ""), Some(summary("pytest", 4, 0, 2)));
        assert_eq!(parse("=== no tests ran in 0.01s ===\n", ""), None);
        // `pytest -q` prints the counts without rules.
        let quiet = "..F.s                                                                    [100%]\n\
                     FAILED tests/test_a.py::test_b - assert 1 == 2\n\
                     1 failed, 3 passed, 1 skipped in 0.12s\n";
        assert_eq!(parse(quiet, ""), Some(summary("pytest", 3, 1, 1)));
        // A bare look-alike that is not a pytest summary is ignored.
        let prose = "test result: ok. 2 passed; 0 failed; 0 ignored\n3 files copied in 0.20s\n";
        assert_eq!(parse(prose, ""), Some(summary("cargo", 2, 0, 0)));
    }

    #[test]
    fn tap_from_node_test() {
        let out = "\n> skyline@0.1.0 test\n> node --test\n\nTAP version 13\n# Subtest: step() always makes progress\nok 1 - step() always makes progress\n  ---\n  duration_ms: 0.84\n  ...\n# Subtest: hero copy renders\nok 3 - hero copy renders\n  ---\n  duration_ms: 2.12\n  ...\n1..3\n# tests 3\n# suites 0\n# pass 3\n# fail 0\n# cancelled 0\n# skipped 0\n# todo 0\n# duration_ms 64.5\n";
        assert_eq!(parse(out, ""), Some(summary("tap", 3, 0, 0)));
        let failed = "# tests 3\n# pass 2\n# fail 1\n";
        assert_eq!(parse(failed, ""), Some(summary("tap", 2, 1, 0)));
    }

    #[test]
    fn negatives() {
        // Truncated head: per-test lines but the summary was cut off.
        let truncated = "test a ... ok\ntest b ... ok\ntest c ... FAILED\n";
        assert_eq!(parse(truncated, ""), None);
        // Prose.
        assert_eq!(parse("All 12 tests passed!\n", "5 passed, 0 failed"), None);
        // Mismatched TAP.
        assert_eq!(parse("# tests 3\n# pass 3\n", ""), None);
        assert_eq!(parse("# fail 1\n", ""), None);
        assert_eq!(parse("# pass 3\n# fail x\n", ""), None);
        // Empty.
        assert_eq!(parse("", ""), None);
        // Go output carries no counts and is never inferred.
        let go = "--- FAIL: TestX (0.00s)\nFAIL\nFAIL\texample.com/pkg\t0.002s\nok  \texample.com/other\t0.001s\n";
        assert_eq!(parse(go, ""), None);
        // Two frameworks in one output.
        let both =
            "test result: ok. 1 passed; 0 failed; 0 ignored\nTests:       2 passed, 2 total\n";
        assert_eq!(parse(both, ""), None);
    }

    #[test]
    fn last_occurrence_wins() {
        let out = "Tests:       1 failed, 1 total\nTests:       1 passed, 1 total\n";
        assert_eq!(parse("", out), Some(summary("jest", 1, 0, 0)));
    }

    #[test]
    fn total_counts_everything() {
        assert_eq!(summary("tap", 2, 1, 3).total(), 6);
    }
}
