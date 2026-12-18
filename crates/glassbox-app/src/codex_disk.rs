//! The Codex chats found on disk, for the strip's "+" menu: besides the chats a hook has shown
//! GlassBox, the recent ones in Codex's own logs ([`glassbox_core::codex::recent_chats`]: file
//! metadata, each log's first line and Codex's chat names, never a prompt or a message).
//!
//! They are looked for only while the menu is open, on a thread of their own (never on the UI
//! thread, never at idle), and the list is kept for [`CACHE_TTL`]: a menu opened again soon
//! after shows it at once. A look under way asks for a frame every
//! [`crate::motion::Class::Indicator`] period through the frame's clock, only while the menu is
//! open, until its answer comes.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use glassbox_core::codex::{self, DiskChat};

/// How long a list found stays good.
pub const CACHE_TTL: Duration = Duration::from_secs(30);

/// Most chats looked for (more than the menu lists, for those already shown).
pub const MAX_CHATS: usize = 20;

/// How far back a chat's log must have changed.
pub const MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// The Codex chats on disk, as last found (see the module docs).
#[derive(Default)]
pub struct CodexDisk {
    /// The Codex home looked in (`None`: nothing is looked for).
    home: Option<PathBuf>,
    list: Vec<DiskChat>,
    /// When the list was found.
    found_at: Option<Instant>,
    /// The look under way.
    pending: Option<Receiver<Vec<DiskChat>>>,
}

impl CodexDisk {
    /// Looks in `home` (`None`: never looks).
    pub fn new(home: Option<PathBuf>) -> Self {
        Self {
            home,
            ..Self::default()
        }
    }

    /// The menu is open: starts a look unless one is under way or the list is fresh. `enabled`:
    /// Codex is on under `[providers]` (off, the list is dropped and nothing is looked for).
    pub fn want(&mut self, now: Instant, enabled: bool) {
        if !enabled || self.home.is_none() {
            self.list.clear();
            self.found_at = None;
            self.pending = None;
            return;
        }
        if self.pending.is_some()
            || self
                .found_at
                .is_some_and(|t| now.saturating_duration_since(t) < CACHE_TTL)
        {
            return;
        }
        let Some(home) = self.home.clone() else {
            return;
        };
        let (tx, rx) = channel();
        let spawned = std::thread::Builder::new()
            .name("glassbox-codex-chats".into())
            .spawn(move || {
                let found =
                    codex::recent_chats(&home, glassbox_core::now_ms(), MAX_CHATS, MAX_AGE_MS);
                let _ = tx.send(found);
            });
        match spawned {
            Ok(_) => self.pending = Some(rx),
            Err(e) => {
                log::warn!("cannot look for Codex chats: {e}");
                // Not again before the list would have gone stale.
                self.found_at = Some(now);
            }
        }
    }

    /// Takes the answer of a look under way, if it came (cheap: never blocks). True when the
    /// list changed.
    pub fn poll(&mut self, now: Instant) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        match rx.try_recv() {
            Ok(list) => {
                self.pending = None;
                self.found_at = Some(now);
                let changed = list != self.list;
                self.list = list;
                changed
            }
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.found_at = Some(now);
                false
            }
        }
    }

    /// A look is under way.
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    /// A look would start now: none is under way and the list is stale (or was never found).
    pub fn due(&self, now: Instant) -> bool {
        self.home.is_some()
            && self.pending.is_none()
            && self
                .found_at
                .is_none_or(|t| now.saturating_duration_since(t) >= CACHE_TTL)
    }

    /// The chats as last found, most recent first.
    pub fn list(&self) -> &[DiskChat] {
        &self.list
    }

    /// Looks in `home` from now on (tests: a temporary Codex home).
    #[cfg(test)]
    pub fn set_home(&mut self, home: Option<PathBuf>) {
        *self = Self::new(home);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Waits for the look under way (a test only).
    fn settle(d: &mut CodexDisk, now: Instant) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while d.pending() && Instant::now() < deadline {
            d.poll(now);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn home_with_a_chat() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("sessions/2026/12/17");
        std::fs::create_dir_all(&day).unwrap();
        let id = "0199a213-81c0-7800-8aa1-bbab2a035a53";
        let meta = serde_json::json!({"timestamp":"2026-12-17T10:00:00.000Z",
            "type":"session_meta","payload":{"id":id,"session_id":id,"cwd":"/w/shop",
            "originator":"o","cli_version":"1","source":"cli","model_provider":"openai"}});
        std::fs::write(
            day.join(format!("rollout-2026-12-17T10-00-00-{id}.jsonl")),
            format!("{meta}\n"),
        )
        .unwrap();
        dir
    }

    #[test]
    fn chats_are_looked_for_off_the_ui_thread_and_kept_briefly() {
        let dir = home_with_a_chat();
        let mut d = CodexDisk::new(Some(dir.path().to_path_buf()));
        assert!(
            !d.pending() && d.list().is_empty(),
            "nothing before the menu opens"
        );
        let t0 = Instant::now();
        assert!(d.due(t0));
        d.want(t0, true);
        assert!(d.pending());
        assert!(!d.due(t0), "under way");
        settle(&mut d, t0);
        assert!(!d.due(t0 + Duration::from_secs(1)), "fresh");
        assert_eq!(d.list().len(), 1);
        assert_eq!(d.list()[0].cwd.as_deref(), Some("/w/shop"));
        // Fresh: not looked for again.
        d.want(t0 + Duration::from_secs(1), true);
        assert!(!d.pending());
        // Stale: looked for again.
        d.want(t0 + CACHE_TTL + Duration::from_secs(1), true);
        assert!(d.pending());
        settle(&mut d, t0);
        // Codex turned off under [providers]: dropped, never looked for.
        d.want(t0, false);
        assert!(!d.pending() && d.list().is_empty());
    }

    #[test]
    fn no_home_means_no_look() {
        let mut d = CodexDisk::new(None);
        assert!(!d.due(Instant::now()));
        d.want(Instant::now(), true);
        assert!(!d.pending());
        assert!(!d.poll(Instant::now()));
        assert!(d.list().is_empty());
    }
}
