//! `state.json`: what the app remembers about its layout (tile sizes, panel sizes and docks, the
//! chip order, window positions). The app writes it, never the user.
//!
//! - **Loading is lenient.** A missing, oversized (over 256 KB) or corrupt file is an empty
//!   state; a section or list entry that does not fit is dropped on its own; numbers are
//!   clamped into range; lists are capped (64 tiles, 6 pop-outs, 50 remembered pop-out
//!   positions).
//! - **Saving is debounced and atomic.** A change asks for a save; it is written
//!   [`SAVE_AFTER`] later, so at most once per that interval however often it changes (never
//!   per frame), and at exit.
//!
//! Only storage for now: the layout features read and change it (restored on start only with
//! `layout.restore_last`).
#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the API the layout features use (v0.3 phases 4 and 5)"
    )
)]

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::settings::atomic_write;

/// The file's schema version.
pub const VERSION: u32 = 1;
/// Largest state file read.
pub const MAX_STATE_BYTES: u64 = 256 * 1024;
/// Most overview tiles kept.
pub const MAX_TILES: usize = 64;
/// Most chips whose order is kept.
pub const MAX_STRIP: usize = 64;
/// Most pop-out windows restored.
pub const MAX_POPOUTS: usize = 6;
/// Most remembered pop-out positions (one per chat, most recent first).
pub const MAX_REMEMBERED: usize = 50;
/// Most panels with a size or dock.
pub const MAX_PANELS: usize = 16;
/// Longest chat id or panel name kept.
pub const MAX_ID_LEN: usize = 256;
/// How long after a change the file is written.
pub const SAVE_AFTER: Duration = Duration::from_secs(2);

/// Small, Medium or Large (`"s"`, `"m"`, `"l"`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Size {
    /// 1×1 cells; a panel collapses to its header bar.
    #[serde(rename = "s")]
    Small,
    /// 2×1 cells; today's panel size.
    #[default]
    #[serde(rename = "m")]
    Medium,
    /// 2×2 cells; a panel takes the bigger share of the window.
    #[serde(rename = "l")]
    Large,
}

impl From<Size> for glassbox_core::tiles::TileSize {
    fn from(s: Size) -> Self {
        match s {
            Size::Small => Self::Small,
            Size::Medium => Self::Medium,
            Size::Large => Self::Large,
        }
    }
}

impl From<glassbox_core::tiles::TileSize> for Size {
    fn from(s: glassbox_core::tiles::TileSize) -> Self {
        use glassbox_core::tiles::TileSize;
        match s {
            TileSize::Small => Size::Small,
            TileSize::Medium => Size::Medium,
            TileSize::Large => Size::Large,
        }
    }
}

/// One overview tile.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Tile {
    /// The chat's id.
    pub chat: String,
    /// Its size.
    #[serde(default)]
    pub size: Size,
    /// Only its size was chosen (by its grip or its menu), never its place: it goes where the
    /// chip bar's order puts it, after the tiles placed by dragging.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unplaced: bool,
}

/// The overview grid.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Overview {
    /// Tiles in order, one per chat.
    pub tiles: Vec<Tile>,
    /// Dense packing.
    pub dense: bool,
}

/// Where a panel is docked.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Dock {
    /// A tab next to the named panel.
    TabWith(String),
    /// Docked on the left, taking this fraction of the width.
    Left(f32),
    /// Docked on the right, taking this fraction of the width.
    Right(f32),
    /// Docked at the bottom, taking this fraction of the height.
    Bottom(f32),
    /// In its own window.
    PoppedOut,
}

/// A panel window's geometry.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct PanelWindow {
    /// Outer position, physical pixels.
    pub pos_px: [i32; 2],
    /// Inner size, points.
    pub size_pt: [f32; 2],
}

/// A panel's size and dock.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Panel {
    /// Its size.
    #[serde(default)]
    pub size: Size,
    /// Where it is docked (`None`: the automatic layout places it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock: Option<Dock>,
    /// While it is popped out: where it docks back to when its window closes (`None`: where the
    /// automatic layout puts it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Dock>,
    /// Where its window was last (kept for the next time it pops out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<PanelWindow>,
}

/// The chip bar.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Strip {
    /// Chat ids in chip order.
    pub order: Vec<String>,
}

/// The main window's geometry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct MainWindow {
    /// Outer position, physical pixels.
    pub pos_px: [i32; 2],
    /// Inner size, points.
    pub size_pt: [f32; 2],
    /// Pixels per point when it was saved.
    pub scale: f32,
    /// Maximized.
    #[serde(default)]
    pub maximized: bool,
}

/// A pop-out window's geometry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PopoutWindow {
    /// The chat it shows.
    pub chat: String,
    /// Outer position, physical pixels.
    pub pos_px: [i32; 2],
    /// Inner size, points.
    pub size_pt: [f32; 2],
    /// Kept above other windows.
    #[serde(default)]
    pub pinned: bool,
}

/// Window geometry.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Windows {
    /// The main window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<MainWindow>,
    /// The pop-outs open at exit, to reopen.
    pub popouts: Vec<PopoutWindow>,
    /// Where each chat's pop-out was last, most recent first, for when it pops out again.
    pub remembered: Vec<PopoutWindow>,
}

/// Everything in `state.json`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct UiState {
    /// Schema version.
    pub version: u32,
    /// The overview grid.
    pub overview: Overview,
    /// Panels by name (`research`, `activity`, ...).
    pub panels: BTreeMap<String, Panel>,
    /// The chip bar.
    pub strip: Strip,
    /// Window geometry.
    pub windows: Windows,
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            version: VERSION,
            overview: Overview::default(),
            panels: BTreeMap::new(),
            strip: Strip::default(),
            windows: Windows::default(),
        }
    }
}

/// `v` as a `T`, or `None`.
fn parse<T: DeserializeOwned>(v: &Json) -> Option<T> {
    serde_json::from_value(v.clone()).ok()
}

/// The entries of the list at `v` that parse, at most `cap`.
fn list<T: DeserializeOwned>(v: Option<&Json>, cap: usize) -> Vec<T> {
    v.and_then(Json::as_array)
        .map(|a| a.iter().filter_map(parse).take(cap).collect())
        .unwrap_or_default()
}

/// A usable id: not empty, not too long.
fn id_ok(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= MAX_ID_LEN
}

/// `v` clamped into `lo ..= hi`; `None` when it is not finite.
fn finite(v: f32, lo: f32, hi: f32) -> Option<f32> {
    v.is_finite().then(|| v.clamp(lo, hi))
}

/// A window size kept in range, or `None`.
fn size_pt([w, h]: [f32; 2]) -> Option<[f32; 2]> {
    Some([finite(w, 80.0, 16384.0)?, finite(h, 60.0, 16384.0)?])
}

impl Dock {
    /// The dock with its fraction in range, or `None` when it is unusable.
    fn sanitized(self) -> Option<Dock> {
        let frac = |f: f32| finite(f, 0.05, 0.95);
        Some(match self {
            Dock::TabWith(p) => Dock::TabWith(id_ok(&p).then_some(p)?),
            Dock::Left(f) => Dock::Left(frac(f)?),
            Dock::Right(f) => Dock::Right(frac(f)?),
            Dock::Bottom(f) => Dock::Bottom(frac(f)?),
            Dock::PoppedOut => Dock::PoppedOut,
        })
    }
}

impl PanelWindow {
    fn sanitized(mut self) -> Option<PanelWindow> {
        self.size_pt = size_pt(self.size_pt)?;
        Some(self)
    }
}

impl Panel {
    /// The panel with what is unusable dropped: a dock back only while popped out (and never to
    /// a window), a window size in range.
    fn sanitize(&mut self) {
        self.dock = self.dock.take().and_then(Dock::sanitized);
        let popped = self.dock == Some(Dock::PoppedOut);
        self.from = self
            .from
            .take()
            .filter(|_| popped)
            .and_then(Dock::sanitized)
            .filter(|d| *d != Dock::PoppedOut);
        self.window = self.window.take().and_then(PanelWindow::sanitized);
    }
}

impl PopoutWindow {
    fn sanitized(mut self) -> Option<PopoutWindow> {
        self.size_pt = size_pt(self.size_pt)?;
        id_ok(&self.chat).then_some(self)
    }
}

impl MainWindow {
    fn sanitized(mut self) -> Option<MainWindow> {
        self.size_pt = size_pt(self.size_pt)?;
        self.scale = finite(self.scale, 0.25, 8.0)?;
        Some(self)
    }
}

/// Keeps the first entry for each key.
fn dedup_by<T>(v: &mut Vec<T>, key: impl Fn(&T) -> &str) {
    let mut seen = std::collections::HashSet::new();
    v.retain(|e| seen.insert(key(e).to_owned()));
}

impl UiState {
    /// The state in a parsed file: what fits is kept, piece by piece.
    pub fn from_json(v: &Json) -> UiState {
        let get = |path: &[&str]| path.iter().try_fold(v, |v, k| v.get(k));
        let mut s = UiState {
            version: VERSION,
            overview: Overview {
                tiles: list(get(&["overview", "tiles"]), usize::MAX),
                dense: get(&["overview", "dense"])
                    .and_then(Json::as_bool)
                    .unwrap_or(false),
            },
            panels: get(&["panels"])
                .and_then(Json::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, p)| Some((k.clone(), parse::<Panel>(p)?)))
                        .collect()
                })
                .unwrap_or_default(),
            strip: Strip {
                order: list(get(&["strip", "order"]), usize::MAX),
            },
            windows: Windows {
                main: get(&["windows", "main"]).and_then(parse),
                popouts: list(get(&["windows", "popouts"]), usize::MAX),
                remembered: list(get(&["windows", "remembered"]), usize::MAX),
            },
        };
        s.cap();
        s
    }

    /// Drops what is unusable or repeated and enforces the caps. Run after every change.
    pub fn cap(&mut self) {
        self.version = VERSION;
        let tiles = &mut self.overview.tiles;
        tiles.retain(|t| id_ok(&t.chat));
        dedup_by(tiles, |t| &t.chat);
        tiles.truncate(MAX_TILES);

        let order = &mut self.strip.order;
        order.retain(|c| id_ok(c));
        dedup_by(order, |c| c);
        order.truncate(MAX_STRIP);

        self.panels.retain(|k, _| id_ok(k));
        for p in self.panels.values_mut() {
            p.sanitize();
        }
        while self.panels.len() > MAX_PANELS {
            self.panels.pop_last();
        }

        let w = &mut self.windows;
        w.main = w.main.take().and_then(MainWindow::sanitized);
        for (list, max) in [
            (&mut w.popouts, MAX_POPOUTS),
            (&mut w.remembered, MAX_REMEMBERED),
        ] {
            *list = std::mem::take(list)
                .into_iter()
                .filter_map(PopoutWindow::sanitized)
                .collect();
            dedup_by(list, |p| &p.chat);
            list.truncate(max);
        }
    }

    /// Remembers where `chat`'s pop-out is (the most recent first; the oldest beyond
    /// [`MAX_REMEMBERED`] are forgotten).
    pub fn remember_popout(&mut self, win: PopoutWindow) {
        let list = &mut self.windows.remembered;
        list.retain(|p| p.chat != win.chat);
        list.insert(0, win);
        self.cap();
    }

    /// Where `chat`'s pop-out was last.
    pub fn remembered_popout(&self, chat: &str) -> Option<&PopoutWindow> {
        self.windows.remembered.iter().find(|p| p.chat == chat)
    }

    /// Forgets the arranged layout: the overview's tiles, the panels and the window geometry
    /// (the chip order stays).
    pub fn reset_layout(&mut self) {
        self.overview = Overview::default();
        self.panels.clear();
        self.windows = Windows::default();
    }

    /// `/clear` moved a chat from session `from` to `to`: its tile keeps its place and size
    /// under the new id (as its chip keeps its place).
    pub fn tile_moved(&mut self, from: &str, to: &str) {
        let tiles = &mut self.overview.tiles;
        if from == to || !tiles.iter().any(|t| t.chat == from) {
            return;
        }
        tiles.retain(|t| t.chat != to);
        if let Some(t) = tiles.iter_mut().find(|t| t.chat == from) {
            to.clone_into(&mut t.chat);
        }
    }

    /// The size of `chat`'s tile (Medium when it has none).
    pub fn tile_size(&self, chat: &str) -> Size {
        self.overview
            .tiles
            .iter()
            .find(|t| t.chat == chat)
            .map_or(Size::default(), |t| t.size)
    }
}

/// Reads `state.json`; anything unusable is an empty state.
pub fn load(path: &Path) -> UiState {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_STATE_BYTES) {
        log::warn!("ignoring oversized state file {}", path.display());
        return UiState::default();
    }
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<Json>(&bytes) {
            Ok(v) => UiState::from_json(&v),
            Err(e) => {
                log::warn!("ignoring corrupt state file {}: {e}", path.display());
                UiState::default()
            }
        },
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                log::warn!("cannot read state file {}: {e}", path.display());
            }
            UiState::default()
        }
    }
}

/// The state and its file: changes are saved debounced, and at exit.
#[derive(Debug, Default)]
pub struct StateStore {
    /// Where it is saved (`None`: never written, as in headless runs).
    path: Option<PathBuf>,
    state: UiState,
    /// When the oldest change not written yet was made.
    pending_since: Option<Instant>,
}

impl StateStore {
    /// Loads the state at `path` (`None`: an empty state that is never written).
    pub fn load(path: Option<PathBuf>) -> StateStore {
        let state = path.as_deref().map(load).unwrap_or_default();
        StateStore {
            path,
            state,
            pending_since: None,
        }
    }

    /// The state.
    pub fn state(&self) -> &UiState {
        &self.state
    }

    /// Changes the state (on a user action, not per frame: it compares a copy). A change is
    /// capped and saved within [`SAVE_AFTER`]. Returns whether anything changed.
    pub fn update(&mut self, now: Instant, change: impl FnOnce(&mut UiState)) -> bool {
        let before = self.state.clone();
        change(&mut self.state);
        self.state.cap();
        let changed = self.state != before;
        if changed {
            self.request_save(now);
        }
        changed
    }

    /// Starts from the default layout, leaving the file as it is until the next change
    /// (`layout.restore_last` off: the remembered layout is not restored).
    pub fn forget_layout(&mut self) {
        self.state.reset_layout();
    }

    /// Notes where the main window is (when it moved or was resized, not per frame: it
    /// compares first). Returns whether it changed.
    pub fn set_main_window(&mut self, now: Instant, main: MainWindow) -> bool {
        let Some(main) = main.sanitized() else {
            return false;
        };
        if self.state.windows.main.as_ref() == Some(&main) {
            return false;
        }
        self.state.windows.main = Some(main);
        self.request_save(now);
        true
    }

    /// Notes which pop-outs are open (`open`: their chats, in order), each as it was last noted
    /// (`windows.remembered`: where, and whether pinned; one not noted yet is left out), for the
    /// next start to reopen. It compares first, so asking every frame costs nothing. Returns
    /// whether it changed.
    pub fn set_open_popouts<'a>(
        &mut self,
        now: Instant,
        open: impl Iterator<Item = &'a str> + Clone,
    ) -> bool {
        let s = &self.state;
        let noted = open.filter_map(|c| s.remembered_popout(c));
        if noted.clone().eq(s.windows.popouts.iter()) {
            return false;
        }
        let list: Vec<PopoutWindow> = noted.cloned().collect();
        self.state.windows.popouts = list;
        self.state.cap();
        self.request_save(now);
        true
    }

    /// Asks for a save: written [`SAVE_AFTER`] after the first request not written yet.
    pub fn request_save(&mut self, now: Instant) {
        self.pending_since.get_or_insert(now);
    }

    /// When the pending save is due (the app wakes for it then), if one is pending.
    pub fn due(&self) -> Option<Instant> {
        self.pending_since.map(|t| t + SAVE_AFTER)
    }

    /// Writes the state if its save is due at `now`. Returns `None` when nothing was due. A write
    /// that fails stays pending and is tried again [`SAVE_AFTER`] later (and at exit).
    pub fn tick(&mut self, now: Instant) -> Option<io::Result<()>> {
        if !self.due().is_some_and(|due| now >= due) {
            return None;
        }
        let result = self.write();
        if result.is_err() {
            self.pending_since = Some(now);
        }
        Some(result)
    }

    /// Writes a pending save now (at exit). One that fails stays pending.
    pub fn flush(&mut self) -> io::Result<()> {
        if self.pending_since.is_some() {
            self.write()
        } else {
            Ok(())
        }
    }

    /// Writes the state; only a write that succeeds clears the pending save.
    fn write(&mut self) -> io::Result<()> {
        if let Some(path) = &self.path {
            let json = serde_json::to_vec_pretty(&self.state).map_err(io::Error::other)?;
            atomic_write(path, &json)?;
        }
        self.pending_since = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popout(chat: &str, x: i32) -> PopoutWindow {
        PopoutWindow {
            chat: chat.into(),
            pos_px: [x, 90],
            size_pt: [560.0, 720.0],
            pinned: false,
        }
    }

    #[test]
    fn the_schema_round_trips() {
        let v = serde_json::json!({
          "version": 1,
          "overview": { "tiles": [{ "chat": "a", "size": "m" }, { "chat": "b", "size": "l" }], "dense": false },
          "panels":   { "research": { "size": "l", "dock": { "tab_with": "scene" } },
                        "activity": { "size": "m", "dock": { "left": 0.24 } } },
          "strip":    { "order": ["a", "b"] },
          "windows":  { "main":    { "pos_px": [120, 80], "size_pt": [1280, 760], "scale": 1.25, "maximized": false },
                        "popouts": [{ "chat": "a", "pos_px": [1500, 90], "size_pt": [560, 720], "pinned": true }] }
        });
        let s = UiState::from_json(&v);
        assert_eq!(s.overview.tiles[1].size, Size::Large);
        assert_eq!(s.tile_size("a"), Size::Medium);
        assert_eq!(s.tile_size("zz"), Size::Medium);
        assert_eq!(
            s.panels["research"].dock,
            Some(Dock::TabWith("scene".into()))
        );
        assert_eq!(s.panels["activity"].dock, Some(Dock::Left(0.24)));
        assert_eq!(s.strip.order, ["a", "b"]);
        let main = s.windows.main.as_ref().unwrap();
        assert_eq!((main.pos_px, main.scale), ([120, 80], 1.25));
        assert!(s.windows.popouts[0].pinned);
        // What it writes reads back the same.
        let back = UiState::from_json(&serde_json::to_value(&s).unwrap());
        assert_eq!(back, s);
        // As written to the file (f32 in its shortest form).
        let out = serde_json::to_string(&s).unwrap();
        assert!(
            out.contains(r#""activity":{"size":"m","dock":{"left":0.24}}"#),
            "{out}"
        );
        assert!(
            out.contains(r#""tiles":[{"chat":"a","size":"m"},"#),
            "{out}"
        );
    }

    #[test]
    fn lenient_load() {
        let v = serde_json::json!({
          "overview": { "tiles": [{ "chat": "a", "size": "xl" }, { "chat": "b" }, 7, { "chat": "" },
                                  { "chat": "b", "size": "s" }, { "chat": "c", "size": "s" }],
                        "dense": "yes" },
          "panels":   { "research": { "size": "l", "dock": { "left": 3.0 } },
                        "code": { "size": "q" },
                        "": { "size": "s" },
                        "activity": { "dock": { "sideways": 1 } },
                        "scene": { "dock": "popped_out" } },
          "strip":    { "order": ["a", 5, "a", "b", ""] },
          "windows":  { "main": { "pos_px": [1, 2], "size_pt": [0, 10], "scale": 99 },
                        "popouts": [{ "chat": "a" }, { "chat": "b", "pos_px": [1, 2], "size_pt": [560, 720] }],
                        "remembered": "nope" }
        });
        let s = UiState::from_json(&v);
        let tiles: Vec<_> = s
            .overview
            .tiles
            .iter()
            .map(|t| (t.chat.as_str(), t.size))
            .collect();
        assert_eq!(
            tiles,
            [("b", Size::Medium), ("c", Size::Small)],
            "bad entries dropped, the first of each chat kept"
        );
        assert!(!s.overview.dense);
        assert_eq!(s.panels["research"].dock, Some(Dock::Left(0.95)), "clamped");
        assert!(!s.panels.contains_key("code") && !s.panels.contains_key(""));
        assert!(!s.panels.contains_key("activity"), "unknown dock: dropped");
        assert_eq!(s.panels["scene"].dock, Some(Dock::PoppedOut));
        assert_eq!(s.strip.order, ["a", "b"]);
        let main = s.windows.main.as_ref().unwrap();
        assert_eq!((main.size_pt, main.scale), ([80.0, 60.0], 8.0), "clamped");
        assert_eq!(s.windows.popouts.len(), 1);
        assert!(s.windows.remembered.is_empty());

        for bad in [
            serde_json::json!([1, 2]),
            serde_json::json!("x"),
            Json::Null,
        ] {
            assert_eq!(UiState::from_json(&bad), UiState::default());
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        assert_eq!(load(&path), UiState::default(), "missing");
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(load(&path), UiState::default(), "corrupt");
        let mut big = br#"{"strip":{"order":["a"]},"pad":""#.to_vec();
        big.resize(MAX_STATE_BYTES as usize + 1, b' ');
        big.extend_from_slice(br#""}"#);
        std::fs::write(&path, &big).unwrap();
        assert_eq!(load(&path), UiState::default(), "oversized");
    }

    /// A tile whose size alone was chosen says so in the file (others as before); `/clear`
    /// moves a tile to the chat's new session in its place, with its size.
    #[test]
    fn unplaced_tiles_and_tiles_moved_by_clear() {
        let tile = |chat: &str, size, unplaced| Tile {
            chat: chat.into(),
            size,
            unplaced,
        };
        let mut s = UiState::default();
        s.overview.tiles = vec![
            tile("a", Size::Large, false),
            tile("b", Size::Medium, false),
            tile("c", Size::Small, true),
        ];
        let out = serde_json::to_string(&s.overview).unwrap();
        assert!(out.contains(r#"{"chat":"a","size":"l"}"#), "{out}");
        assert!(
            out.contains(r#"{"chat":"c","size":"s","unplaced":true}"#),
            "{out}"
        );
        assert_eq!(UiState::from_json(&serde_json::to_value(&s).unwrap()), s);

        s.tile_moved("a", "a2");
        assert_eq!(s.overview.tiles[0], tile("a2", Size::Large, false));
        assert_eq!(s.tile_size("a"), Size::Medium, "the old id is gone");
        s.tile_moved("c", "c2");
        assert_eq!(s.overview.tiles[2], tile("c2", Size::Small, true));
        // A new id that had a tile: the moved one wins, in its own place.
        s.tile_moved("a2", "b");
        assert_eq!(
            s.overview.tiles,
            [tile("b", Size::Large, false), tile("c2", Size::Small, true)]
        );
        // No tile to move: nothing changes.
        let before = s.clone();
        s.tile_moved("zz", "yy");
        assert_eq!(s, before);
    }

    /// A panel popped out keeps where it docks back to and where its window was; read leniently
    /// (a dock back to a window, or while not popped out, is dropped; an unusable window
    /// dropped on its own), and a restart with the layout restored has it popped out again.
    #[test]
    fn popped_out_panels_round_trip() {
        let v = serde_json::json!({
          "panels": {
            "code":     { "dock": "popped_out", "from": { "left": 0.3 },
                          "window": { "pos_px": [300, 200], "size_pt": [500, 420] } },
            "research": { "dock": "popped_out", "from": "popped_out",
                          "window": { "pos_px": [1, 2], "size_pt": [1, 99999] } },
            "files":    { "dock": { "right": 0.2 }, "from": { "left": 0.3 } },
            "scene":    { "dock": "popped_out", "window": { "pos_px": "x" } }
          }
        });
        let s = UiState::from_json(&v);
        let code = &s.panels["code"];
        assert_eq!(code.dock, Some(Dock::PoppedOut));
        assert_eq!(code.from, Some(Dock::Left(0.3)));
        assert_eq!(
            code.window,
            Some(PanelWindow {
                pos_px: [300, 200],
                size_pt: [500.0, 420.0]
            })
        );
        let research = &s.panels["research"];
        assert_eq!(
            (research.dock.clone(), research.from.clone()),
            (Some(Dock::PoppedOut), None)
        );
        assert_eq!(
            research.window.map(|w| w.size_pt),
            Some([80.0, 16384.0]),
            "clamped"
        );
        assert_eq!(s.panels["files"].from, None, "not popped out: no dock back");
        assert!(
            !s.panels.contains_key("scene"),
            "an unusable entry is dropped on its own"
        );
        // As written to the file, and back.
        let out = serde_json::to_string(&s.panels["code"]).unwrap();
        assert_eq!(
            out,
            r#"{"size":"m","dock":"popped_out","from":{"left":0.3},"window":{"pos_px":[300,200],"size_pt":[500.0,420.0]}}"#
        );
        assert_eq!(UiState::from_json(&serde_json::to_value(&s).unwrap()), s);

        // A restart: restored with the layout, forgotten without it.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut store = StateStore::load(Some(path.clone()));
        store.update(Instant::now(), |st| *st = s.clone());
        store.flush().unwrap();
        let again = StateStore::load(Some(path.clone()));
        let prefs = crate::dock_ui::prefs_of(again.state());
        use glassbox_core::layout::PanelId;
        assert!(prefs.is_popped(PanelId::Code) && prefs.is_popped(PanelId::Research));
        assert!(!prefs.is_popped(PanelId::Files));
        let mut off = StateStore::load(Some(path));
        off.forget_layout();
        assert!(!crate::dock_ui::prefs_of(off.state()).is_popped(PanelId::Code));
    }

    #[test]
    fn caps() {
        let mut s = UiState::default();
        s.overview.tiles = (0..100)
            .map(|i| Tile {
                chat: format!("c{i}"),
                size: Size::Small,
                unplaced: false,
            })
            .collect();
        s.strip.order = (0..100).map(|i| format!("c{i}")).collect();
        s.windows.popouts = (0..10).map(|i| popout(&format!("c{i}"), i)).collect();
        s.panels = (0..30)
            .map(|i| (format!("p{i:02}"), Panel::default()))
            .collect();
        s.cap();
        assert_eq!(s.overview.tiles.len(), MAX_TILES);
        assert_eq!(s.overview.tiles[63].chat, "c63", "the first ones are kept");
        assert_eq!(s.strip.order.len(), MAX_STRIP);
        assert_eq!(s.windows.popouts.len(), MAX_POPOUTS);
        assert_eq!(s.panels.len(), MAX_PANELS);
        assert!(s.overview.tiles.iter().all(|t| t.size == Size::Small));
        let long = "x".repeat(MAX_ID_LEN + 1);
        s.strip.order.insert(0, long.clone());
        s.cap();
        assert!(!s.strip.order.contains(&long));

        // Remembered positions: one per chat, the most recent first, at most 50.
        for i in 0..60 {
            s.remember_popout(popout(&format!("c{i}"), i));
        }
        s.remember_popout(popout("c30", 999));
        let r = &s.windows.remembered;
        assert_eq!(r.len(), MAX_REMEMBERED);
        assert_eq!((r[0].chat.as_str(), r[0].pos_px[0]), ("c30", 999));
        assert_eq!(r.iter().filter(|p| p.chat == "c30").count(), 1);
        assert_eq!(s.remembered_popout("c59").map(|p| p.pos_px[0]), Some(59));
        assert_eq!(s.remembered_popout("c0"), None, "the oldest are forgotten");
        // A file with more than the caps loads capped.
        let back = UiState::from_json(&serde_json::to_value(&s).unwrap());
        assert_eq!(back, s);
        let mut over = serde_json::to_value(&s).unwrap();
        over["windows"]["remembered"] = serde_json::Value::Array(
            (0..80)
                .map(|i| serde_json::to_value(popout(&format!("r{i}"), i)).unwrap())
                .collect(),
        );
        assert_eq!(
            UiState::from_json(&over).windows.remembered.len(),
            MAX_REMEMBERED
        );
    }

    /// The arranged layout (tiles, panels, windows) survives a restart; resetting it keeps the
    /// chip order; turned off (`forget_layout`) it starts from the default without writing.
    #[test]
    fn the_layout_round_trips_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut store = StateStore::load(Some(path.clone()));
        let t0 = Instant::now();
        store.update(t0, |s| {
            s.overview.tiles = vec![
                Tile {
                    chat: "a".into(),
                    size: Size::Large,
                    unplaced: false,
                },
                Tile {
                    chat: "b".into(),
                    size: Size::Small,
                    unplaced: false,
                },
            ];
            s.panels.insert(
                "terminal".into(),
                Panel {
                    size: Size::Medium,
                    dock: Some(Dock::Left(0.3)),
                    ..Panel::default()
                },
            );
            s.panels.insert(
                "research".into(),
                Panel {
                    size: Size::Small,
                    dock: Some(Dock::TabWith("activity".into())),
                    ..Panel::default()
                },
            );
            s.strip.order = vec!["b".into(), "a".into()];
            s.remember_popout(popout("a", 1500));
        });
        let main = MainWindow {
            pos_px: [-1800, 40],
            size_pt: [1280.0, 760.0],
            scale: 1.5,
            maximized: true,
        };
        assert!(store.set_main_window(t0, main.clone()));
        assert!(
            !store.set_main_window(t0, main.clone()),
            "unchanged: no save"
        );
        store.flush().unwrap();
        let again = StateStore::load(Some(path.clone()));
        assert_eq!(again.state(), store.state());
        assert_eq!(again.state().windows.main.as_ref(), Some(&main));
        let prefs = crate::dock_ui::prefs_of(again.state());
        assert_eq!(
            prefs.spot(glassbox_core::layout::PanelId::Terminal),
            Some(glassbox_core::layout::dock::Spot::Left(0.3))
        );

        // Reset: the chip order stays.
        let mut s = again.state().clone();
        s.reset_layout();
        assert!(s.overview.tiles.is_empty() && s.panels.is_empty());
        assert_eq!(s.windows, Windows::default());
        assert_eq!(s.strip.order, ["b", "a"]);

        // Not restored: the default, the file untouched until something changes.
        let mut off = StateStore::load(Some(path.clone()));
        off.forget_layout();
        assert!(off.state().panels.is_empty() && off.state().windows.main.is_none());
        assert_eq!(off.due(), None);
        assert_eq!(load(&path).windows.main, Some(main));
    }

    #[test]
    fn saves_are_debounced_on_a_fake_clock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let mut store = StateStore::load(Some(path.clone()));
        let t0 = Instant::now();
        let s = Duration::from_secs;
        let ms = Duration::from_millis;
        assert_eq!(store.due(), None);
        assert!(store.tick(t0 + s(60)).is_none(), "nothing to write");

        // No change, no save.
        assert!(!store.update(t0, |_| {}));
        assert_eq!(store.due(), None);

        // A burst of changes: one write, SAVE_AFTER after the first.
        for i in 0..20u64 {
            let at = t0 + ms(i * 50);
            assert!(store.update(at, |st| st.strip.order.push(format!("c{i}"))));
        }
        assert_eq!(store.due(), Some(t0 + SAVE_AFTER));
        assert!(store.tick(t0 + ms(1999)).is_none());
        assert!(!path.exists(), "not written before it is due");
        assert!(store.tick(t0 + s(2)).unwrap().is_ok());
        assert_eq!(load(&path).strip.order.len(), 20);
        assert_eq!(store.due(), None);
        assert!(store.tick(t0 + s(3)).is_none(), "written once");

        // The next change starts a new interval: at most one write per SAVE_AFTER.
        store.update(t0 + ms(2100), |st| st.overview.dense = true);
        assert_eq!(store.due(), Some(t0 + ms(4100)));
        assert!(store.tick(t0 + ms(4000)).is_none());
        assert!(!load(&path).overview.dense);

        // Exit writes what is pending, at once.
        store.flush().unwrap();
        assert!(load(&path).overview.dense);
        assert_eq!(store.due(), None);
        store.flush().unwrap();

        // A write that fails stays pending: tried again SAVE_AFTER later, and at exit.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap(); // a directory in the way: the rename fails
        store.update(t0 + s(10), |st| st.strip.order.clear());
        assert!(store.tick(t0 + s(12)).unwrap().is_err());
        assert_eq!(
            store.due(),
            Some(t0 + s(14)),
            "retried later, not every frame"
        );
        assert!(store.tick(t0 + s(13)).is_none());
        assert!(store.flush().is_err());
        assert_eq!(
            store.due(),
            Some(t0 + s(14)),
            "still pending after a failed flush"
        );
        std::fs::remove_dir(&path).unwrap();
        store.flush().unwrap();
        assert!(
            load(&path).strip.order.is_empty(),
            "written once the way is clear"
        );
        assert_eq!(store.due(), None);

        // A store without a file never writes.
        let mut headless = StateStore::load(None);
        headless.update(t0, |st| st.overview.dense = true);
        assert!(headless.tick(t0 + s(5)).unwrap().is_ok());
        assert!(headless.state().overview.dense);
    }
}
