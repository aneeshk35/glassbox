//! Notifications: when a shown chat starts to need the user, or finishes, GlassBox raises a
//! native notification and plays the chime (see [`crate::desktop`] for how each OS does it).
//!
//! [`Rules`] decides, purely:
//!
//! - **What.** A chat that changes to *Needs you* (`notifications.needs_you`) or *Done*
//!   (`notifications.done`), the latter only for a turn that ran at least
//!   `notifications.done_after_s` (as the in-app alert). A chat's first state seen is only noted (a chat just turned on, a
//!   history read back, does not notify), and so is a state that began more than [`FRESH_MS`]
//!   ago.
//! - **Not for what is in front of the user.** Never for the chat GlassBox shows in its focused
//!   window (every chat, when that window shows them all).
//! - **Once.** One notice per chat per state change; the same chat and state again within
//!   [`REPEAT_MS`] (a prompt answered and asked again) is not notified twice.
//! - **Bursts coalesce.** The first notice goes out at once; those that follow within
//!   [`COALESCE_MS`] wait and go out together, as one notification per state, when it is over
//!   (minus any chat that moved on meanwhile).
//!
//! [`Notifier`] delivers: nothing under GlassBox's own Do Not Disturb, nothing while the OS is
//! in Do Not Disturb when `respect_do_not_disturb` is set, a notification when `native` is set,
//! and the chime unless the notification already made a sound. The notification says the
//! chat's name (its nickname when it has one) and a state word, nothing from the chat itself.

use std::collections::HashMap;

use glassbox_core::event::SessionKey;
use glassbox_core::model::RunKind;

use crate::desktop::{Desktop, ToastText, Toasted};
use crate::settings::{ChimeSetting, Settings};

/// A state that began longer ago than this when first seen changing is history: no notice.
pub const FRESH_MS: u64 = 10_000;
/// Notices after one that went out wait this long, and go out together.
pub const COALESCE_MS: u64 = 4_000;
/// The same chat in the same state again within this is not notified again.
pub const REPEAT_MS: u64 = 30_000;
/// Most chats named in one notification (the rest are counted).
const MAX_NAMED: usize = 3;
/// Most recent sounded episodes remembered (see [`Notifier::remind`]).
const MAX_SOUNDED: usize = 32;

/// What a notice is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    /// The chat waits on the user.
    NeedsYou,
    /// The chat finished its turn.
    Done,
}

impl NoticeKind {
    /// The notification's state word.
    pub fn word(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Done => "Done",
        }
    }

    fn of(kind: RunKind) -> Option<NoticeKind> {
        match kind {
            RunKind::NeedsYou => Some(Self::NeedsYou),
            RunKind::Done => Some(Self::Done),
            _ => None,
        }
    }
}

/// Which chats are in front of the user right now.
#[derive(Clone, Copy, Debug)]
pub enum Focus<'a> {
    /// No GlassBox window has focus.
    Away,
    /// A focused GlassBox window shows these chats.
    Chats(&'a [SessionKey]),
    /// The focused window shows every chat (the overview, or all chats at once).
    All,
}

impl Focus<'_> {
    fn covers(&self, key: &SessionKey) -> bool {
        match self {
            Focus::Away => false,
            Focus::Chats(keys) => keys.contains(key),
            Focus::All => true,
        }
    }
}

/// One shown chat's state now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatNow {
    /// The chat.
    pub key: SessionKey,
    /// What it is doing.
    pub kind: RunKind,
    /// Since when (ms since the Unix epoch; 0: unknown).
    pub since_ms: u64,
    /// Done: how long the turn ran, when known.
    pub took_ms: Option<u64>,
}

/// What the rules are told of the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Prefs {
    /// Notify when a chat needs the user.
    pub needs_you: bool,
    /// Notify when a chat finishes.
    pub done: bool,
    /// Only for turns that ran at least this long (ms); a turn of unknown length only at 0.
    pub done_after_ms: u64,
    /// GlassBox's own Do Not Disturb: nothing at all.
    pub dnd: bool,
}

impl Prefs {
    /// The notification preferences of `s`.
    pub fn of(s: &Settings) -> Prefs {
        Prefs {
            needs_you: s.alert_permission,
            done: s.alert_done,
            done_after_ms: u64::from(s.flash_done_after_s) * 1000,
            dnd: s.dnd,
        }
    }

    /// A finished turn of `took_ms` is long enough to notify.
    fn long_enough(self, took_ms: Option<u64>) -> bool {
        took_ms.map_or(self.done_after_ms == 0, |t| t >= self.done_after_ms)
    }

    fn wants(self, kind: NoticeKind) -> bool {
        match kind {
            NoticeKind::NeedsYou => self.needs_you,
            NoticeKind::Done => self.done,
        }
    }
}

/// Notices to deliver now: the chats of one state, in the order they changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    /// What they are about.
    pub kind: NoticeKind,
    /// The chats, with the start of the state notified.
    pub chats: Vec<(SessionKey, u64)>,
}

/// A notice waiting for the coalescing window to end.
#[derive(Clone, Debug)]
struct Pending {
    key: SessionKey,
    kind: NoticeKind,
    since_ms: u64,
}

/// The decisions (see the module docs).
#[derive(Debug, Default)]
pub struct Rules {
    /// Each shown chat's last state seen.
    seen: HashMap<SessionKey, (RunKind, u64)>,
    /// Each chat's last notice: its kind, the state's start, when it went out.
    last: HashMap<SessionKey, (NoticeKind, u64, u64)>,
    pending: Vec<Pending>,
    /// When the last notification went out.
    sent_ms: Option<u64>,
}

impl Rules {
    /// Takes the shown chats' states at `now_ms`; returns what to deliver now and when to look
    /// again for notices that wait (`None`: none wait).
    pub fn observe(
        &mut self,
        chats: &[ChatNow],
        focus: Focus<'_>,
        now_ms: u64,
        prefs: Prefs,
    ) -> (Vec<Batch>, Option<u64>) {
        // Chats no longer shown are forgotten (turned on again, they start over).
        let shown = |k: &SessionKey| chats.iter().any(|c| &c.key == k);
        self.seen.retain(|k, _| shown(k));
        self.last.retain(|k, _| shown(k));
        for c in chats {
            let state = (c.kind, c.since_ms);
            // In place: a chat already seen costs no allocation (this runs every frame).
            let before = match self.seen.get_mut(&c.key) {
                Some(slot) => Some(std::mem::replace(slot, state)),
                None => {
                    self.seen.insert(c.key.clone(), state);
                    None
                }
            };
            if before.is_none() || before == Some(state) {
                continue;
            }
            let Some(kind) = NoticeKind::of(c.kind) else {
                continue;
            };
            let fresh = c.since_ms != 0 && now_ms.saturating_sub(c.since_ms) < FRESH_MS;
            if !fresh || !prefs.wants(kind) || prefs.dnd {
                continue;
            }
            if kind == NoticeKind::Done && !prefs.long_enough(c.took_ms) {
                continue;
            }
            if focus.covers(&c.key) {
                // Seen where it happened: noted as told, so it does not come later either.
                self.last.insert(c.key.clone(), (kind, c.since_ms, now_ms));
                continue;
            }
            let repeat = self.last.get(&c.key).is_some_and(|&(k, since, at)| {
                k == kind && (since == c.since_ms || now_ms.saturating_sub(at) < REPEAT_MS)
            });
            if repeat {
                continue;
            }
            self.pending.retain(|p| p.key != c.key);
            self.pending.push(Pending {
                key: c.key.clone(),
                kind,
                since_ms: c.since_ms,
            });
        }
        // A waiting notice whose chat moved on, came into view, or was switched off goes.
        let seen = &self.seen;
        self.pending.retain(|p| {
            seen.get(&p.key) == Some(&(run_kind(p.kind), p.since_ms))
                && !focus.covers(&p.key)
                && prefs.wants(p.kind)
                && !prefs.dnd
        });
        if self.pending.is_empty() {
            return (Vec::new(), None);
        }
        if let Some(sent) = self.sent_ms
            && now_ms < sent + COALESCE_MS
        {
            return (Vec::new(), Some(sent + COALESCE_MS));
        }
        self.sent_ms = Some(now_ms);
        let mut batches: Vec<Batch> = Vec::new();
        for p in std::mem::take(&mut self.pending) {
            self.last
                .insert(p.key.clone(), (p.kind, p.since_ms, now_ms));
            match batches.iter_mut().find(|b| b.kind == p.kind) {
                Some(b) => b.chats.push((p.key, p.since_ms)),
                None => batches.push(Batch {
                    kind: p.kind,
                    chats: vec![(p.key, p.since_ms)],
                }),
            }
        }
        // "Needs you" first.
        batches.sort_by_key(|b| b.kind != NoticeKind::NeedsYou);
        (batches, None)
    }
}

/// The run state a notice is about.
fn run_kind(kind: NoticeKind) -> RunKind {
    match kind {
        NoticeKind::NeedsYou => RunKind::NeedsYou,
        NoticeKind::Done => RunKind::Done,
    }
}

/// A notification's text for `names` (in order) in state `kind`.
pub fn toast_text(kind: NoticeKind, names: &[String]) -> ToastText {
    let shown: Vec<&str> = names
        .iter()
        .take(MAX_NAMED)
        .map(|n| clean_name(n))
        .collect();
    let mut title = shown.join(", ");
    if names.len() > MAX_NAMED {
        title.push_str(&format!(" +{}", names.len() - MAX_NAMED));
    }
    if title.is_empty() {
        title = crate::desktop::APP_NAME.to_string();
    }
    ToastText {
        title,
        body: kind.word().to_string(),
    }
}

/// A chat's name for a notification: one line, at most 60 characters.
fn clean_name(name: &str) -> &str {
    let line = name.lines().next().unwrap_or("").trim();
    match line.char_indices().nth(60) {
        Some((i, _)) => &line[..i],
        None => line,
    }
}

/// Delivers what [`Rules`] decides through a [`Desktop`].
pub struct Notifier {
    rules: Rules,
    desk: Box<dyn Desktop>,
    /// Chat states the chime (or a notification's sound) already marked: (chat, start).
    sounded: Vec<(SessionKey, u64)>,
}

impl Notifier {
    /// A notifier on `desk` ([`crate::desktop::system`], or [`crate::desktop::disabled`] in
    /// tests and headless renders).
    pub fn new(desk: Box<dyn Desktop>) -> Notifier {
        Notifier {
            rules: Rules::default(),
            desk,
            sounded: Vec::new(),
        }
    }

    /// The desktop (for "Jump to chat").
    pub fn desk(&mut self) -> &mut dyn Desktop {
        self.desk.as_mut()
    }

    /// Takes the shown chats' states (see [`Rules::observe`]) and delivers what is due; `name`
    /// gives a chat's name (asked only when a notification goes out). Returns when to look
    /// again (ms since the Unix epoch).
    pub fn step(
        &mut self,
        chats: &[ChatNow],
        focus: Focus<'_>,
        now_ms: u64,
        s: &Settings,
        name: impl Fn(&SessionKey) -> String,
    ) -> Option<u64> {
        let (batches, wake) = self.rules.observe(chats, focus, now_ms, Prefs::of(s));
        if batches.is_empty() || (s.respect_os_dnd && self.desk.os_quiet()) {
            return wake;
        }
        let mut sounded = false;
        for b in &batches {
            let names: Vec<String> = b.chats.iter().map(|(k, _)| name(k)).collect();
            let text = toast_text(b.kind, &names);
            sounded |= self.deliver(&text, s, sounded);
            for (k, since) in &b.chats {
                self.note_sounded(k, *since);
            }
        }
        wake
    }

    /// Shows `text` and sounds the chime once (`sounded`: it already did this round). Returns
    /// whether a sound played.
    fn deliver(&mut self, text: &ToastText, s: &Settings, sounded: bool) -> bool {
        let toasted = if s.notify_native {
            self.desk
                .toast(text, if sounded { ChimeSetting::Off } else { s.chime })
        } else {
            Toasted::No
        };
        if sounded || toasted == Toasted::WithSound {
            return true;
        }
        if s.chime == ChimeSetting::Off {
            return false;
        }
        self.desk.chime(s.chime);
        true
    }

    fn note_sounded(&mut self, key: &SessionKey, since: u64) {
        self.sounded.retain(|(k, _)| k != key);
        self.sounded.push((key.clone(), since));
        if self.sounded.len() > MAX_SOUNDED {
            self.sounded.remove(0);
        }
    }

    /// The attention ladder's escalation for `key`'s wait that began at `since_ms`: the chime,
    /// unless this wait was already notified, or quiet is asked for.
    pub fn remind(&mut self, key: &SessionKey, since_ms: u64, s: &Settings) {
        if s.dnd
            || s.chime == ChimeSetting::Off
            || self.sounded.iter().any(|(k, t)| k == key && *t == since_ms)
            || (s.respect_os_dnd && self.desk.os_quiet())
        {
            return;
        }
        self.note_sounded(key, since_ms);
        self.desk.chime(s.chime);
    }

    /// The settings window's "Test notification": a notification and the chime as alerts would
    /// make them (Do Not Disturb is not consulted: the user asked).
    pub fn test(&mut self, s: &Settings) {
        let text = ToastText {
            title: crate::desktop::APP_NAME.to_string(),
            body: "Notifications are on".to_string(),
        };
        self.deliver(&text, s, false);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::desktop::fake::{self, Call, Log};

    const T0: u64 = 1_000_000;

    fn key(s: &str) -> SessionKey {
        SessionKey::new(s)
    }

    fn now(k: &str, kind: RunKind, since: u64) -> ChatNow {
        ChatNow {
            key: key(k),
            kind,
            since_ms: since,
            took_ms: (kind == RunKind::Done).then_some(60_000),
        }
    }

    const ALL_ON: Prefs = Prefs {
        needs_you: true,
        done: true,
        done_after_ms: 0,
        dnd: false,
    };

    fn keys(b: &Batch) -> Vec<&str> {
        b.chats.iter().map(|(k, _)| k.as_str()).collect()
    }

    #[test]
    fn state_changes_notify_once_and_first_sight_does_not() {
        let mut r = Rules::default();
        // First sight: noted only, whatever the state.
        let (b, _) = r.observe(&[now("a", RunKind::NeedsYou, T0)], Focus::Away, T0, ALL_ON);
        assert!(b.is_empty());
        // Working, then needs you: one notice.
        r.observe(
            &[now("a", RunKind::Working, T0 + 10)],
            Focus::Away,
            T0 + 10,
            ALL_ON,
        );
        let (b, wake) = r.observe(
            &[now("a", RunKind::NeedsYou, T0 + 20)],
            Focus::Away,
            T0 + 20,
            ALL_ON,
        );
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].kind, NoticeKind::NeedsYou);
        assert_eq!(keys(&b[0]), ["a"]);
        assert_eq!(wake, None);
        // The same state seen again: nothing.
        let (b, _) = r.observe(
            &[now("a", RunKind::NeedsYou, T0 + 20)],
            Focus::Away,
            T0 + 900,
            ALL_ON,
        );
        assert!(b.is_empty());
        // Done: its own notice (after the coalescing window).
        let t = T0 + 20 + COALESCE_MS;
        let (b, _) = r.observe(&[now("a", RunKind::Done, t)], Focus::Away, t, ALL_ON);
        assert_eq!(b[0].kind, NoticeKind::Done);
        // Working and idle never notify.
        let t = t + COALESCE_MS;
        for kind in [RunKind::Working, RunKind::Idle, RunKind::Error] {
            let (b, _) = r.observe(&[now("a", kind, t)], Focus::Away, t, ALL_ON);
            assert!(b.is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn old_states_and_switched_off_kinds_do_not_notify() {
        let mut r = Rules::default();
        r.observe(&[now("a", RunKind::Working, T0)], Focus::Away, T0, ALL_ON);
        // A state that began long ago (a history read back) is not news.
        let t = T0 + 60_000;
        let (b, _) = r.observe(&[now("a", RunKind::Done, T0 + 1)], Focus::Away, t, ALL_ON);
        assert!(b.is_empty());
        // `done = false` (the default).
        let prefs = Prefs {
            done: false,
            ..ALL_ON
        };
        r.observe(&[now("a", RunKind::Working, t)], Focus::Away, t, prefs);
        let (b, _) = r.observe(&[now("a", RunKind::Done, t + 1)], Focus::Away, t + 1, prefs);
        assert!(b.is_empty());
        // GlassBox's own Do Not Disturb.
        let dnd = Prefs {
            dnd: true,
            ..ALL_ON
        };
        let (b, _) = r.observe(
            &[now("a", RunKind::NeedsYou, t + 2)],
            Focus::Away,
            t + 2,
            dnd,
        );
        assert!(b.is_empty());
    }

    #[test]
    fn done_is_only_for_turns_as_long_as_the_setting_asks() {
        let long = Prefs {
            done_after_ms: 60_000,
            ..ALL_ON
        };
        let done = |took: Option<u64>, since: u64| ChatNow {
            took_ms: took,
            ..now("a", RunKind::Done, since)
        };
        let mut r = Rules::default();
        r.observe(&[now("a", RunKind::Working, T0)], Focus::Away, T0, long);
        // A 3-second turn: no notice.
        let t = T0 + 3_000;
        let (b, _) = r.observe(&[done(Some(3_000), t)], Focus::Away, t, long);
        assert!(b.is_empty());
        // A turn of unknown length: none either, unless any length will do.
        let t = t + 1_000;
        r.observe(&[now("a", RunKind::Working, t)], Focus::Away, t, long);
        let (b, _) = r.observe(&[done(None, t + 1)], Focus::Away, t + 1, long);
        assert!(b.is_empty());
        // A minute-long turn: one.
        let t = t + 10;
        r.observe(&[now("a", RunKind::Working, t)], Focus::Away, t, long);
        let (b, _) = r.observe(&[done(Some(60_000), t + 1)], Focus::Away, t + 1, long);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].kind, NoticeKind::Done);
        // At 0 every finished turn counts, its length known or not.
        let mut r = Rules::default();
        r.observe(&[now("b", RunKind::Working, T0)], Focus::Away, T0, ALL_ON);
        let (b, _) = r.observe(
            &[ChatNow {
                took_ms: None,
                ..now("b", RunKind::Done, T0 + 1)
            }],
            Focus::Away,
            T0 + 1,
            ALL_ON,
        );
        assert_eq!(b.len(), 1);
        // The settings carry the threshold in seconds.
        let s = Settings {
            flash_done_after_s: 45,
            ..Settings::default()
        };
        assert_eq!(Prefs::of(&s).done_after_ms, 45_000);
    }

    #[test]
    fn the_focused_chat_is_never_notified() {
        let mut r = Rules::default();
        let a = [key("a")];
        r.observe(
            &[
                now("a", RunKind::Working, T0),
                now("b", RunKind::Working, T0),
            ],
            Focus::Away,
            T0,
            ALL_ON,
        );
        let both = [
            now("a", RunKind::NeedsYou, T0 + 1),
            now("b", RunKind::NeedsYou, T0 + 1),
        ];
        let (b, _) = r.observe(&both, Focus::Chats(&a), T0 + 1, ALL_ON);
        assert_eq!(b.len(), 1);
        assert_eq!(keys(&b[0]), ["b"], "only the chat not in front");
        // Leaving GlassBox later does not bring the seen one back.
        let (b, _) = r.observe(&both, Focus::Away, T0 + COALESCE_MS + 5, ALL_ON);
        assert!(b.is_empty());
        // A window showing every chat covers them all.
        let t = T0 + 2 * COALESCE_MS;
        r.observe(&[now("c", RunKind::Working, t)], Focus::Away, t, ALL_ON);
        let (b, _) = r.observe(
            &[now("c", RunKind::NeedsYou, t + 1)],
            Focus::All,
            t + 1,
            ALL_ON,
        );
        assert!(b.is_empty());
    }

    #[test]
    fn bursts_coalesce_and_flapping_is_rate_limited() {
        let mut r = Rules::default();
        let base: Vec<ChatNow> = ["a", "b", "c"]
            .iter()
            .map(|k| now(k, RunKind::Working, T0))
            .collect();
        r.observe(&base, Focus::Away, T0, ALL_ON);
        let mut chats = base.clone();
        // The first goes out at once.
        chats[0] = now("a", RunKind::NeedsYou, T0 + 100);
        let (b, wake) = r.observe(&chats, Focus::Away, T0 + 100, ALL_ON);
        assert_eq!(keys(&b[0]), ["a"]);
        assert_eq!(wake, None);
        // Two more within the window wait, and say when.
        chats[1] = now("b", RunKind::NeedsYou, T0 + 200);
        chats[2] = now("c", RunKind::Done, T0 + 300);
        let (b, wake) = r.observe(&chats, Focus::Away, T0 + 300, ALL_ON);
        assert!(b.is_empty());
        assert_eq!(wake, Some(T0 + 100 + COALESCE_MS));
        // At the end of the window: one batch per state, "Needs you" first.
        let (b, wake) = r.observe(&chats, Focus::Away, T0 + 100 + COALESCE_MS, ALL_ON);
        assert_eq!(wake, None);
        assert_eq!(b.len(), 2);
        assert_eq!((b[0].kind, keys(&b[0])), (NoticeKind::NeedsYou, vec!["b"]));
        assert_eq!((b[1].kind, keys(&b[1])), (NoticeKind::Done, vec!["c"]));

        // "a" answered and asked again a moment later: not notified twice.
        let t = T0 + 3 * COALESCE_MS;
        chats[0] = now("a", RunKind::Working, t);
        r.observe(&chats, Focus::Away, t, ALL_ON);
        chats[0] = now("a", RunKind::NeedsYou, t + 10);
        let (b, _) = r.observe(&chats, Focus::Away, t + 10, ALL_ON);
        assert!(b.is_empty());
        // Much later it is news again.
        let t = t + REPEAT_MS;
        chats[0] = now("a", RunKind::Working, t);
        r.observe(&chats, Focus::Away, t, ALL_ON);
        chats[0] = now("a", RunKind::NeedsYou, t + 1);
        let (b, _) = r.observe(&chats, Focus::Away, t + 1, ALL_ON);
        assert_eq!(keys(&b[0]), ["a"]);
    }

    #[test]
    fn a_waiting_notice_is_dropped_when_its_chat_moves_on() {
        let mut r = Rules::default();
        let base = [
            now("a", RunKind::Working, T0),
            now("b", RunKind::Working, T0),
        ];
        r.observe(&base, Focus::Away, T0, ALL_ON);
        let (b, _) = r.observe(
            &[
                now("a", RunKind::NeedsYou, T0 + 1),
                now("b", RunKind::Working, T0),
            ],
            Focus::Away,
            T0 + 1,
            ALL_ON,
        );
        assert_eq!(b.len(), 1);
        // "b" needs you, then is answered before the window ends: nothing to say.
        r.observe(
            &[
                now("a", RunKind::NeedsYou, T0 + 1),
                now("b", RunKind::NeedsYou, T0 + 2),
            ],
            Focus::Away,
            T0 + 2,
            ALL_ON,
        );
        let (b, wake) = r.observe(
            &[
                now("a", RunKind::NeedsYou, T0 + 1),
                now("b", RunKind::Working, T0 + 3),
            ],
            Focus::Away,
            T0 + COALESCE_MS + 1,
            ALL_ON,
        );
        assert!(b.is_empty() && wake.is_none());
        // A chat turned off is forgotten.
        r.observe(
            &[now("a", RunKind::NeedsYou, T0 + 1)],
            Focus::Away,
            T0 + 9_000,
            ALL_ON,
        );
        assert!(!r.seen.contains_key(&key("b")));
    }

    fn notifier() -> (Notifier, Rc<RefCell<Log>>) {
        let (desk, log) = fake::desktop();
        (Notifier::new(desk), log)
    }

    /// Sees "a" working, then needing the user, at `t`.
    fn needs(n: &mut Notifier, s: &Settings, t: u64) {
        n.step(
            &[now("a", RunKind::Working, t - 1)],
            Focus::Away,
            t - 1,
            s,
            |_| String::new(),
        );
        n.step(&[now("a", RunKind::NeedsYou, t)], Focus::Away, t, s, |k| {
            format!("chat {}", k.as_str())
        });
    }

    #[test]
    fn delivery_toasts_the_name_and_state_and_chimes_once() {
        let (mut n, log) = notifier();
        let s = Settings::default();
        assert_eq!(s.chime, ChimeSetting::Subtle);
        needs(&mut n, &s, T0);
        let text = ToastText {
            title: "chat a".into(),
            body: "Needs you".into(),
        };
        assert_eq!(
            log.borrow().calls,
            vec![
                Call::Toast(text.clone(), ChimeSetting::Subtle),
                Call::Chime(ChimeSetting::Subtle)
            ],
            "a silent toast, then GlassBox's own chime"
        );
        // A toast with the system sound needs no chime.
        let (mut n, log) = notifier();
        log.borrow_mut().toast_sounds = true;
        let s = Settings {
            chime: ChimeSetting::System,
            ..Settings::default()
        };
        needs(&mut n, &s, T0);
        assert_eq!(
            log.borrow().calls,
            vec![Call::Toast(text, ChimeSetting::System)]
        );
        // No native notifications: the chime alone; no chime either: nothing.
        let (mut n, log) = notifier();
        let s = Settings {
            notify_native: false,
            ..Settings::default()
        };
        needs(&mut n, &s, T0);
        assert_eq!(log.borrow().calls, vec![Call::Chime(ChimeSetting::Subtle)]);
        let (mut n, log) = notifier();
        let s = Settings {
            notify_native: false,
            chime: ChimeSetting::Off,
            ..Settings::default()
        };
        needs(&mut n, &s, T0);
        assert!(log.borrow().calls.is_empty());
    }

    #[test]
    fn the_os_do_not_disturb_is_respected_when_asked() {
        let (mut n, log) = notifier();
        log.borrow_mut().quiet = true;
        needs(&mut n, &Settings::default(), T0);
        assert!(log.borrow().calls.is_empty());
        let (mut n, log) = notifier();
        log.borrow_mut().quiet = true;
        let s = Settings {
            respect_os_dnd: false,
            ..Settings::default()
        };
        needs(&mut n, &s, T0);
        assert_eq!(log.borrow().calls.len(), 2);
    }

    #[test]
    fn the_ladders_reminder_skips_a_wait_already_sounded() {
        let (mut n, log) = notifier();
        let s = Settings::default();
        needs(&mut n, &s, T0);
        let before = log.borrow().calls.len();
        n.remind(&key("a"), T0, &s);
        assert_eq!(
            log.borrow().calls.len(),
            before,
            "already chimed for this wait"
        );
        // A wait the notifier did not sound for (first sight) gets the reminder, once.
        n.remind(&key("b"), T0, &s);
        n.remind(&key("b"), T0, &s);
        assert_eq!(log.borrow().calls.len(), before + 1);
        // Off, or quiet: nothing.
        let off = Settings {
            chime: ChimeSetting::Off,
            ..Settings::default()
        };
        n.remind(&key("c"), T0, &off);
        log.borrow_mut().quiet = true;
        n.remind(&key("d"), T0, &s);
        assert_eq!(log.borrow().calls.len(), before + 1);
    }

    #[test]
    fn toast_text_names_chats_on_one_line_and_counts_the_rest() {
        let names: Vec<String> = ["one", "two\nsecond line", "three", "four", "five"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let t = toast_text(NoticeKind::Done, &names);
        assert_eq!(t.title, "one, two, three +2");
        assert_eq!(t.body, "Done");
        let long = "x".repeat(200);
        assert_eq!(toast_text(NoticeKind::NeedsYou, &[long]).title.len(), 60);
        assert_eq!(toast_text(NoticeKind::NeedsYou, &[]).title, "GlassBox");
    }

    #[test]
    fn the_test_button_goes_through_the_same_path() {
        let (mut n, log) = notifier();
        n.test(&Settings::default());
        assert!(matches!(log.borrow().calls[0], Call::Toast(..)));
        // The disabled desktop shows and plays nothing.
        let mut n = Notifier::new(crate::desktop::disabled());
        n.test(&Settings::default());
        needs(&mut n, &Settings::default(), T0);
    }
}
