//! What the flaps say: words cut to the number of flaps there is, and the board's pages.

use crate::story::{Agent, Kind, Mood, Step, Story};

/// Capitals, as painted on flaps. A minus before a number is a real minus.
pub fn caps(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '-' if it.peek().is_some_and(char::is_ascii_digit) => out.push('\u{2212}'),
            '\u{2713}' | '\u{2714}' | '\u{2717}' | '\u{2718}' => {}
            c if hidden(c) => {}
            c if c.is_control() => out.push(' '),
            c => out.extend(c.to_uppercase()),
        }
    }
    out.trim().to_owned()
}

/// Marks that take no room of their own (accents that join, joiners, emoji variants).
fn hidden(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36F | 0x200B..=0x200F | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF)
}

/// Letters that need two flaps to be readable (Chinese, Japanese, Korean, emoji).
pub fn wide(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD)
}

/// How many flaps `s` takes.
pub fn flaps(s: &str) -> usize {
    s.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

/// The first part of `s` that fits `n` flaps.
fn head(s: &str, n: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += if wide(c) { 2 } else { 1 };
        if used > n {
            return &s[..i];
        }
    }
    s
}

/// The last part of `s` that fits `n` flaps.
fn tail(s: &str, n: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices().rev() {
        used += if wide(c) { 2 } else { 1 };
        if used > n {
            return &s[i + c.len_utf8()..];
        }
    }
    s
}

/// `s` in at most `n` flaps, cut at its end; at a word's end when that loses little.
pub fn cut_end(s: &str, n: usize) -> String {
    if flaps(s) <= n {
        return s.to_owned();
    }
    if n == 0 {
        return String::new();
    }
    let kept = head(s, n - 1);
    let at_word = kept.rfind(' ').filter(|i| flaps(&kept[..*i]) * 4 >= n * 3);
    let whole = s[kept.len()..].starts_with(' ');
    let kept = match at_word {
        Some(i) if !whole => &kept[..i],
        _ => kept,
    };
    format!(
        "{}\u{2026}",
        kept.trim_end_matches([' ', ',', ':', ';', '.', '-'])
    )
}

/// A file name in at most `n` flaps: its middle goes, its start and its ending stay.
pub fn cut_name(s: &str, n: usize) -> String {
    if flaps(s) <= n {
        return s.to_owned();
    }
    if n < 6 {
        return cut_end(s, n);
    }
    // ".test.tsx" is worth keeping whole when there is room, else ".tsx".
    let last = s.rfind('.').filter(|i| *i > 0).unwrap_or(s.len());
    let two = s[..last].rfind('.').filter(|i| *i > 0).unwrap_or(last);
    let ends = [&s[two..], &s[last..]];
    let end = ends.into_iter().find(|e| flaps(e) * 2 <= n).unwrap_or("");
    let stem = &s[..s.len() - end.len()];
    let room = n - flaps(end) - 1;
    // Mostly the start; a few letters before the ending tell names apart.
    let back = if room >= 9 { room / 3 } else { 0 };
    let front = room - back;
    format!(
        "{}\u{2026}{}{end}",
        head(stem, front).trim_end(),
        tail(stem, back).trim_start()
    )
}

/// `s` in at most `n` flaps: its middle goes, as much of its end stays as of its start.
pub fn cut_middle(s: &str, n: usize) -> String {
    if flaps(s) <= n {
        return s.to_owned();
    }
    if n < 6 {
        return cut_end(s, n);
    }
    let back = (n - 1) / 2;
    format!("{}\u{2026}{}", head(s, n - 1 - back), tail(s, back))
}

/// A path in at most `n` flaps: folders go first, from the left, then the name's middle.
pub fn cut_path(s: &str, n: usize) -> String {
    if flaps(s) <= n {
        return s.to_owned();
    }
    let mut best = None;
    for (i, _) in s.match_indices('/') {
        let rest = &s[i..];
        if rest.len() > 1 && flaps(rest) < n {
            best = Some(format!("\u{2026}{rest}"));
            break;
        }
    }
    best.unwrap_or_else(|| cut_name(s.rsplit('/').next().unwrap_or(s), n))
}

/// A host in at most `n` flaps: `developer.mozilla.org` as `mozilla.org`.
fn cut_host(s: &str, n: usize) -> String {
    let mut rest = s;
    while flaps(rest) > n {
        match rest.split_once('.') {
            Some((_, r)) if r.contains('.') => rest = r,
            _ => return cut_end(s, n),
        }
    }
    rest.to_owned()
}

/// The picture on the first flap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Book,
    Lens,
    Globe,
    Pencil,
    Prompt,
    Dots,
    Arrow,
    Bang,
    Cross,
    Tick,
    Bubble,
    Plug,
    Pause,
    Star,
}

impl Icon {
    pub const ALL: [Icon; 14] = [
        Icon::Book,
        Icon::Lens,
        Icon::Globe,
        Icon::Pencil,
        Icon::Prompt,
        Icon::Dots,
        Icon::Arrow,
        Icon::Bang,
        Icon::Cross,
        Icon::Tick,
        Icon::Bubble,
        Icon::Plug,
        Icon::Pause,
        Icon::Star,
    ];
    pub fn of(k: Kind) -> Icon {
        match k {
            Kind::Prompt => Icon::Bubble,
            Kind::Think => Icon::Dots,
            Kind::Read => Icon::Book,
            Kind::Search => Icon::Lens,
            Kind::Web => Icon::Globe,
            Kind::Spawn => Icon::Arrow,
            Kind::Edit => Icon::Pencil,
            Kind::Run => Icon::Prompt,
            Kind::Tool => Icon::Plug,
            Kind::Reply => Icon::Tick,
        }
    }
}

/// How the big row is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    /// A dark row whose first flap has the colour of the step.
    Step,
    Needs,
    Bad,
    Good,
    /// Nothing runs: ready, or stopped.
    Plain,
}

/// The big row.
#[derive(Clone, Debug, PartialEq)]
pub struct Headline {
    pub tone: Tone,
    pub icon: Icon,
    pub kind: Kind,
    /// "EDITING"
    pub verb: String,
    /// "THEME.TS", not cut yet.
    pub what: String,
    /// `what` is a file name (its ending matters), or an address.
    pub shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shape {
    Name,
    Host,
    Words,
}

impl Headline {
    /// `what` in `n` flaps.
    pub fn what_in(&self, n: usize) -> String {
        match self.shape {
            Shape::Name => cut_name(&self.what, n),
            Shape::Host => cut_host(&self.what, n),
            Shape::Words => cut_end(&self.what, n),
        }
    }

    /// The words on `rows` rows of `n` flaps.
    pub fn rows(&self, n: usize, rows: usize) -> Vec<String> {
        if rows >= 2 {
            if self.verb.is_empty() && flaps(&self.what) > n {
                // Two lines of words.
                let first = head(&self.what, n);
                let cut = if self.what[first.len()..].starts_with(' ') {
                    first.len()
                } else {
                    first.rfind(' ').unwrap_or(first.len())
                };
                return vec![
                    self.what[..cut].trim().to_owned(),
                    cut_end(self.what[cut..].trim(), n),
                ];
            }
            if self.verb.is_empty() {
                return vec![self.what.clone(), String::new()];
            }
            return vec![cut_end(&self.verb, n), self.what_in(n)];
        }
        if self.what.is_empty() {
            return vec![cut_end(&self.verb, n)];
        }
        if self.verb.is_empty() {
            return vec![self.what_in(n)];
        }
        let left = n.saturating_sub(flaps(&self.verb) + 1);
        if left < 4 {
            return vec![cut_end(&self.verb, n)];
        }
        vec![format!("{} {}", self.verb, self.what_in(left))]
    }
}

/// The verdict of a finished command, as words for the big row.
fn outcome(s: &Step) -> Option<String> {
    let t = s.tests?;
    Some(match (t.failed, t.passed) {
        (0, p) => format!("{p} PASSED"),
        (f, 0) => format!("{f} FAILED"),
        (f, p) => format!("{f} FAILED, {p} PASSED"),
    })
}

/// The first sentence of the closing words, when it is short enough to be a headline.
fn first_words(reply: &str, n: usize) -> Option<String> {
    let end = reply
        .find(['.', '!', ':', ';', '\n'])
        .unwrap_or(reply.len());
    let s = caps(&reply[..end]);
    (flaps(&s) >= 4 && flaps(&s) <= n).then_some(s)
}

/// What the big row says. `n` is the number of flaps it has.
pub fn headline(st: &Story, n: usize) -> Headline {
    let say = |tone, icon, verb: &str, what: String| Headline {
        tone,
        icon,
        kind: st.now.kind,
        verb: verb.to_owned(),
        what,
        shape: Shape::Words,
    };
    match st.mood {
        Mood::Empty => return say(Tone::Plain, Icon::Star, "READY", String::new()),
        Mood::Needs => return say(Tone::Needs, Icon::Bang, "NEEDS YOU", String::new()),
        Mood::Failed => return say(Tone::Bad, Icon::Cross, "FAILED", String::new()),
        Mood::Stopped => return say(Tone::Plain, Icon::Pause, "STOPPED", String::new()),
        Mood::Done => {
            let words = first_words(&st.reply, n).unwrap_or_else(|| "FINISHED".to_owned());
            return say(Tone::Good, Icon::Tick, &words, String::new());
        }
        Mood::Working => {}
    }
    let step = st.now_step();
    if let Some(s) = step.filter(|s| !s.open()) {
        if s.failed() {
            return match outcome(s) {
                Some(o) => say(Tone::Bad, Icon::Cross, "", o),
                None => {
                    let mut h = say(Tone::Bad, Icon::Cross, "FAILED:", caps(&s.target));
                    h.shape = if s.file.is_some() {
                        Shape::Name
                    } else {
                        Shape::Words
                    };
                    h
                }
            };
        }
        if let Some(o) = outcome(s) {
            return say(Tone::Step, Icon::Tick, "", o);
        }
        if s.kind == Kind::Search
            && let Some(r) = s.results
        {
            return say(
                Tone::Step,
                Icon::Lens,
                "FOUND",
                format!("{r} RESULT{}", if r == 1 { "" } else { "S" }),
            );
        }
    }
    let mut verb = caps(&st.now.verb);
    let mut what = caps(&st.now.target);
    let shape = match st.now.kind {
        Kind::Read | Kind::Edit => Shape::Name,
        Kind::Web => Shape::Host,
        _ => Shape::Words,
    };
    match st.now.kind {
        Kind::Prompt => {
            "NEW JOB".clone_into(&mut verb);
            what.clear();
        }
        // The sentence itself is on the board; the big row says what is going on.
        Kind::Think | Kind::Reply => what.clear(),
        _ => {}
    }
    Headline {
        tone: Tone::Step,
        icon: Icon::of(st.now.kind),
        kind: st.now.kind,
        verb,
        what,
        shape,
    }
}

/// Lines added and removed: "+18 \u{2212}4", without what is zero.
pub fn delta(add: u32, del: u32) -> String {
    match (add, del) {
        (0, 0) => String::new(),
        (a, 0) => format!("+{a}"),
        (0, d) => format!("\u{2212}{d}"),
        (a, d) => format!("+{a} \u{2212}{d}"),
    }
}

/// What came of a step, in a few words: "+18 \u{2212}4", "6 results", or nothing.
pub fn result(s: &Step) -> String {
    match s.result.as_str() {
        "ok" | "failed" | "stopped" => String::new(),
        r if !r.is_empty() && s.kind == Kind::Edit => delta(s.add, s.del),
        r => r.to_owned(),
    }
}

/// How many rows the board has for `steps` steps: big letters while they are few, at most `most`.
pub fn board_rows(steps: usize, most: usize) -> usize {
    [10, 14]
        .into_iter()
        .find(|n| steps <= *n)
        .unwrap_or(most)
        .min(most)
}

/// "0:03", never wider than `n` flaps: hours lose their seconds.
pub fn clock(ms: u64, n: usize) -> String {
    let s = ms / 1000;
    let t = crate::story::clock(ms);
    if t.len() <= n {
        return t;
    }
    let short = format!("{}H{:02}", s / 3600, (s / 60) % 60);
    if short.len() <= n {
        short
    } else {
        format!("{}H", (s / 3600).min(999))
    }
}

/// How many flaps the times of a task of this length need.
pub fn clock_flaps(ms: u64) -> usize {
    if ms < 600_000 { 4 } else { 5 }
}

/// Which steps are on which page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pages {
    /// Rows of a page.
    pub rows: usize,
    pub steps: usize,
    /// One more page at the end with the summary.
    pub summary: bool,
}

impl Pages {
    pub fn count(&self) -> usize {
        let more = self.steps.saturating_sub(self.rows.max(1));
        1 + more.div_ceil(self.turn()) + usize::from(self.summary && self.steps > 0)
    }
    /// Rows a page moves on by: its last half stays, so a fresh page is never bare.
    fn turn(&self) -> usize {
        (self.rows - self.rows / 2).max(1)
    }
    /// The page shown when `back` pages before the newest.
    pub fn page(&self, back: usize) -> usize {
        self.count() - 1 - back.min(self.count() - 1)
    }
    pub fn is_summary(&self, page: usize) -> bool {
        self.summary && page + 1 == self.count()
    }
    /// The steps on a page.
    pub fn range(&self, page: usize) -> std::ops::Range<usize> {
        let from = (page * self.turn()).min(self.steps);
        from..(from + self.rows).min(self.steps)
    }
}

/// Whether a helper ended only because the task was stopped or failed: it never said it was done.
pub fn cut_off(st: &Story, a: &Agent) -> bool {
    matches!(st.mood, Mood::Stopped | Mood::Failed)
        && a.end_ms.is_some()
        && st.end_ms.is_some_and(|e| a.end_ms >= Some(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_their_ending() {
        assert_eq!(cut_name("THEME.TS", 12), "THEME.TS");
        let long = "THEMEPREFERENCESYNCHRONISATIONPROVIDER.INTEGRATION.TEST.TSX";
        for n in 6..40 {
            let c = cut_name(long, n);
            assert!(flaps(&c) <= n, "{n}: {c}");
            assert!(c.starts_with("TH") && c.contains('\u{2026}'), "{c}");
        }
        assert!(cut_name(long, 13).ends_with(".TSX"));
        assert!(cut_name(long, 30).ends_with(".TEST.TSX"));
        // No ending, one very long ending, other scripts.
        assert!(flaps(&cut_name("A_FILE_WITHOUT_ANY_ENDING_AT_ALL", 10)) <= 10);
        assert!(flaps(&cut_name("A.EXTREMELYLONGENDINGFORAFILE", 10)) <= 10);
        let zh = "\u{8bbe}\u{7f6e}\u{9875}\u{9762}\u{4e3b}\u{9898}\u{5207}\u{6362}.TSX";
        for n in 0..14 {
            assert!(flaps(&cut_name(zh, n)) <= n.max(1), "{n}");
        }
    }

    #[test]
    fn paths_lose_folders_first() {
        let p = "PACKAGES/WEB/SRC/SETTINGS/THEME.TS";
        assert_eq!(cut_path(p, 40), p);
        assert_eq!(cut_path(p, 24), "\u{2026}/SRC/SETTINGS/THEME.TS");
        assert_eq!(cut_path(p, 10), "\u{2026}/THEME.TS");
        assert_eq!(cut_path(p, 8), "THEME.TS");
        assert!(flaps(&cut_path(p, 7)) <= 7);
    }

    #[test]
    fn words_are_cut_where_words_end() {
        assert_eq!(
            cut_end("WRITE TESTS FOR THE TOGGLE", 20),
            "WRITE TESTS FOR THE\u{2026}"
        );
        assert_eq!(
            cut_end("WRITE TESTS FOR THE TOGGLE", 18),
            "WRITE TESTS FOR\u{2026}"
        );
        assert_eq!(cut_end("ABCDEFGHIJ", 5), "ABCD\u{2026}");
        assert_eq!(cut_end("AB", 0), "");
        assert_eq!(cut_host("DEVELOPER.MOZILLA.ORG", 13), "MOZILLA.ORG");
        assert_eq!(
            caps("\u{2713} built -4 stra\u{df}e"),
            "BUILT \u{2212}4 STRASSE"
        );
    }

    #[test]
    fn the_big_row_fits_its_flaps() {
        let h = Headline {
            tone: Tone::Step,
            icon: Icon::Pencil,
            kind: Kind::Edit,
            verb: "EDITING".into(),
            what: "SETTINGSAPPEARANCEPANEL.TEST.TSX".into(),
            shape: Shape::Name,
        };
        for n in 12..34 {
            for r in h.rows(n, 1).iter().chain(&h.rows(n, 2)) {
                assert!(flaps(r) <= n, "{n}: {r}");
            }
        }
        assert!(
            h.rows(21, 1)[0].starts_with("EDITING SET"),
            "{:?}",
            h.rows(21, 1)
        );
        assert!(h.rows(21, 1)[0].ends_with(".TSX"));
        assert_eq!(h.rows(14, 2)[0], "EDITING");
        let two = Headline {
            verb: String::new(),
            what: "1 FAILED, 41 PASSED".into(),
            shape: Shape::Words,
            ..h
        };
        assert_eq!(two.rows(14, 2), ["1 FAILED, 41", "PASSED"]);
    }

    #[test]
    fn pages_turn_when_they_are_full() {
        let p = |steps, summary| Pages {
            rows: 10,
            steps,
            summary,
        };
        assert_eq!(p(0, false).count(), 1);
        assert_eq!(p(10, false).count(), 1);
        assert_eq!(p(11, false).count(), 2);
        assert_eq!(p(11, false).range(1), 5..11);
        assert_eq!(p(11, true).count(), 3);
        assert!(p(11, true).is_summary(2) && !p(11, true).is_summary(1));
        assert_eq!(p(43, false).page(0), 7);
        assert_eq!(p(43, false).page(2), 5);
        assert_eq!(p(43, false).page(99), 0);
        assert_eq!(p(43, false).range(7), 35..43);
        assert_eq!(p(43, false).range(9), 43..43);
        for steps in 0..60 {
            // Every step is on some page, and a page that was turned to shows some before it.
            let q = p(steps, false);
            let mut next = 0;
            for i in 0..q.count() {
                let r = q.range(i);
                assert!(
                    r.start <= next && r.len() <= 10 && (i == 0 || r.len() > 2),
                    "{steps}: {r:?}"
                );
                next = r.end;
            }
            assert_eq!(next, steps);
        }
        assert_eq!(
            Pages {
                rows: 0,
                steps: 3,
                summary: false
            }
            .count(),
            3
        );
    }

    #[test]
    fn zero_counts_are_not_shown() {
        assert_eq!(delta(0, 0), "");
        assert_eq!(delta(4, 0), "+4");
        assert_eq!(delta(0, 5), "\u{2212}5");
        assert_eq!(delta(4, 5), "+4 \u{2212}5");
    }

    #[test]
    fn few_steps_get_big_rows() {
        assert_eq!(board_rows(0, 20), 10);
        assert_eq!(board_rows(11, 20), 14);
        assert_eq!(board_rows(15, 20), 20);
        assert_eq!(board_rows(3, 8), 8);
        assert_eq!(board_rows(500, 14), 14);
    }

    #[test]
    fn times_fit_their_flaps() {
        assert_eq!(clock(3_000, 4), "0:03");
        assert_eq!(clock(754_000, 5), "12:34");
        assert_eq!(clock(3_754_000, 5), "1H02");
        assert_eq!(clock(37_540_000, 4), "10H");
    }

    #[test]
    fn a_helper_cut_off_is_not_called_done() {
        let mut st = Story {
            end_ms: Some(9_000),
            ..Default::default()
        };
        let helper = |end_ms| Agent {
            id: "a".to_owned(),
            name: "Tests".to_owned(),
            task: String::new(),
            start_ms: 0,
            end_ms,
            step: None,
            steps: 0,
            code: None,
            on: 0.0,
            off: None,
        };
        st.mood = Mood::Stopped;
        assert!(cut_off(&st, &helper(Some(9_000))));
        assert!(!cut_off(&st, &helper(Some(4_000))), "it was done before");
        assert!(!cut_off(&st, &helper(None)));
        st.mood = Mood::Done;
        assert!(!cut_off(&st, &helper(Some(9_000))));
    }
}
