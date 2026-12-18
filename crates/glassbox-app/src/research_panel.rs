//! The Research panel: how Claude gets its information, live.
//!
//! It draws a chat's research trail ([`glassbox_core::research`]): a live line on top (a spinner
//! and "Searching "egui viewports"…" while a step runs) with counts, then every search, page read
//! and page visit as a card, newest at the bottom. The list follows the newest card like the
//! feed; scrolled up, a pill counts the cards that arrived since and brings the list back down.
//! A toggle in the title bar swaps the trail for its sources: the domains it touched, most used
//! first, each opening to its URLs.
//!
//! * Search cards: the query, the result links (the title, the site's pill, a check when a
//!   later step opened it) and the summary.
//! * Read cards: the page (its site's pill and path), the question asked of it, the answer, its
//!   status code and size, or why it failed. Visit cards: the page a browser opened.
//! * A site is shown as a pill everywhere (cards, sources, the HUD's research line): a letter
//!   badge, or the site's icon when site icons are on ([`crate::favicons`]), and the site's
//!   name ([`glassbox_core::sites::site`]).
//! * With plain-English errors on (the default, [`ResearchPrefs::friendly_errors`]), a failed
//!   card names its failure in a word or two ([`glassbox_core::friendly`]: "Not found",
//!   "Blocked"); the raw details (status code, size, the exact error, the URL) show on hover and
//!   in the card's details, opened by clicking the card. Off, the card shows them as 0.2 did.
//! * Steps of a subagent sit under a badge naming it, with a rail in the agent colour.
//! * Clicking a URL opens it in the browser; hovering shows it in full.
//!
//! Everything it remembers (folds, scroll, arrivals, caches) lives in the view's
//! [`ResearchView`], and its egui ids are keyed under the view's scope, so two views never
//! clash. The trail is rebuilt only when the model's tool calls change ([`TrailCache`]); frames
//! are asked for only while a step runs or a card is landing.
//!
//! [`research_line`] and [`rollup_text`] are pure helpers for small surfaces (the HUD card,
//! overview tiles).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontId, Rect, Sense, Stroke, pos2, vec2};
use glassbox_core::event::{SessionKey, ToolDetail};
use glassbox_core::friendly::Failure;
use glassbox_core::model::{Model, ToolCall};
use glassbox_core::research::{
    ResearchTrail, Rollup, Step, StepKind, StepStatus, TrailCache, TrailKey, trail_key,
};
use glassbox_core::sites;
use glassbox_core::tool_detail::{self, ToolClass};

use crate::activity::{self, one_line};
use crate::favicons::Favicons;
use crate::md;
use crate::motion::{self, Class, FrameCtx};
use crate::settings::Settings;
use crate::theme;

/// What the settings ask of the research views (`[research]` in `config.toml`).
#[derive(Clone, Default)]
pub struct ResearchPrefs {
    /// Plain-English failures, with the raw details on hover and in a card's details
    /// (`research.friendly_errors`).
    pub friendly_errors: bool,
    /// The site icons, when they are turned on (`research.site_icons`).
    pub icons: Option<Favicons>,
}

impl ResearchPrefs {
    /// The prefs `settings` ask for, with the app's site icons.
    pub fn from_settings(settings: &Settings, icons: &Favicons) -> ResearchPrefs {
        ResearchPrefs {
            friendly_errors: settings.research_friendly_errors,
            icons: settings.research_site_icons.then(|| icons.clone()),
        }
    }

    /// The icon of `site` (a [`sites::site`]), once loaded; asks for it otherwise. Only for a
    /// site the agent opened (read or visited): see [`Self::opened_icon`].
    pub fn icon(&self, site: &str) -> Option<egui::TextureId> {
        self.icons.as_ref()?.texture(sites::site_host(site))
    }

    /// The icon of `site`: asked for only when the agent `opened` one of its pages; a site it
    /// only saw in search results shows the icon only if it is already loaded (because another
    /// of its pages was opened), so turning icons on never contacts a site the agent did not.
    pub fn opened_icon(&self, site: &str, opened: bool) -> Option<egui::TextureId> {
        if opened {
            return self.icon(site);
        }
        self.icons.as_ref()?.loaded(sites::site_host(site))
    }
}

/// A step that ended this recently still counts as the chat's current research for
/// [`research_line`].
pub const RECENT_MS: u64 = 5 * 60 * 1000;
/// Result links a search card shows before "Show all".
const LINKS_SHOWN: usize = 4;
/// Lines of a search summary / a page's answer shown folded.
const SUMMARY_LINES: usize = 2;
const ANSWER_LINES: usize = 3;
/// Most toggles (folds) remembered; more forgets them all.
const MAX_TOGGLES: usize = 256;
/// Most cards landing at once (more arrive without the animation).
const MAX_ARRIVALS: usize = 32;
/// Most laid-out texts kept.
const MD_CACHE_LEN: usize = 48;
/// Most card heights kept.
const MAX_HEIGHTS: usize = 1024;
/// Card geometry.
const CARD_PAD_X: f32 = 10.0;
const CARD_PAD_Y: f32 = 8.0;
const CARD_GAP: f32 = 6.0;
const HEAD_H: f32 = 22.0;
const LINK_H: f32 = 22.0;
const TOGGLE_H: f32 = 20.0;
const META_H: f32 = 18.0;
const AGENT_H: f32 = 26.0;
/// The live line's row.
const LIVE_ROW_H: f32 = 36.0;
const CHIP_ROW_H: f32 = 24.0;
/// A source row and one of its URLs.
const SOURCE_H: f32 = 30.0;
const SOURCE_URL_H: f32 = 22.0;
/// How far a landing card slides down as it fades in.
const ARRIVAL_SLIDE: f32 = 6.0;
/// The resume pill.
const PILL_H: f32 = 24.0;

/// The HUD card's research line ([`ResearchView::hud_line`]).
#[derive(Clone, Debug, PartialEq)]
pub struct HudResearch {
    /// The line ("Searching \"egui viewports\"…", "So far: 2 searches"), or, with a site, its
    /// verb ("Reading").
    pub text: String,
    /// The site of a running page read or visit, shown as a pill after the verb.
    pub site: Option<String>,
    /// The site's icon, when site icons are on and it is loaded.
    pub icon: Option<egui::TextureId>,
}

/// One line about a chat's research for small surfaces (the HUD card, overview tiles): the step
/// running at `now_ms` ("Searching "egui viewports"…"), else the latest step if it ended within
/// [`RECENT_MS`] ("Read docs.rs"), else `None`. Pure: it reads the trail only.
pub fn research_line(trail: &ResearchTrail, now_ms: u64) -> Option<String> {
    if let Some(s) = trail.current_at(now_ms) {
        return Some(s.line());
    }
    let last = trail.latest()?;
    // A step whose end never came is not "current", and saying "Searching…" would be wrong.
    if last.status == StepStatus::Running {
        return None;
    }
    let at = last
        .ended_ms
        .unwrap_or(last.started_ms)
        .max(last.started_ms);
    (now_ms.saturating_sub(at) < RECENT_MS).then(|| last.line())
}

/// The trail's counts in words: "3 searches · 4 pages · 9 sources" (parts that are zero left
/// out; `""` for an empty trail).
pub fn rollup_text(r: &Rollup) -> String {
    let pages = r.reads + r.visits;
    let mut parts = Vec::new();
    if r.searches > 0 {
        parts.push(count(r.searches, "search", "searches"));
    }
    if pages > 0 {
        parts.push(count(pages, "page", "pages"));
    }
    if r.sources > 0 {
        parts.push(count(r.sources, "source", "sources"));
    }
    parts.join(" \u{b7} ")
}

fn count(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// A size in bytes, short: "512 B", "34 KB", "1.2 MB".
fn size_text(bytes: u64) -> String {
    const K: u64 = 1024;
    if bytes < K {
        format!("{bytes} B")
    } else if bytes < K * K {
        format!("{} KB", (bytes + K / 2) / K)
    } else {
        #[allow(clippy::cast_precision_loss)]
        let mb = bytes as f64 / (K * K) as f64;
        format!("{mb:.1} MB")
    }
}

/// The chip a web search or page fetch shows in the feed: "8 results", "200 · 34 KB", or for a
/// failure "404" / "failed" (`failed` set), named in plain English ("Not found", "Blocked") with
/// plain-English errors on. `None` for other calls and for calls still running.
pub struct FeedChip {
    pub text: String,
    /// A shorter form for tight rows ("200" for "200 · 34 KB"), when there is one.
    pub short: Option<String>,
    pub failed: bool,
    /// For a failure named in plain English: what it means and the raw details (status code,
    /// exact error), one per line, for the chip's hover.
    pub raw: Option<String>,
}

/// [`FeedChip`] of call `t`. With `friendly` (`research.friendly_errors`) a failure is named by
/// [`glassbox_core::friendly::classify`] as the Research panel names it, its raw text moving to
/// the hover.
pub fn feed_chip(t: &ToolCall, friendly: bool) -> Option<FeedChip> {
    let ok = t.ok?;
    let detail = t.detail.as_deref()?;
    let (failed, code, text, short) = match detail {
        ToolDetail::Search(s) => {
            let failed = !ok || s.error.is_some();
            let n = u32::try_from(s.links.len()).unwrap_or(u32::MAX);
            (failed, None, count(n, "result", "results"), None)
        }
        ToolDetail::Fetch(f) => {
            let failed = !ok || f.error.is_some() || f.code.is_some_and(|c| c >= 400);
            let parts: Vec<String> = f
                .code
                .map(|c| c.to_string())
                .into_iter()
                .chain(f.bytes.map(size_text))
                .collect();
            let text = if parts.is_empty() {
                "read".to_owned()
            } else {
                parts.join(" \u{b7} ")
            };
            let short = (f.code.is_some() && f.bytes.is_some())
                .then(|| f.code.map(|c| c.to_string()))
                .flatten();
            (failed, f.code, text, short)
        }
        ToolDetail::Browse(_) | ToolDetail::Agent(_) => return None,
    };
    if !failed {
        return Some(FeedChip {
            text,
            short,
            failed,
            raw: None,
        });
    }
    if !friendly {
        let text = code
            .filter(|c| *c >= 400)
            .map_or_else(|| "failed".to_owned(), |c| c.to_string());
        return Some(FeedChip {
            text,
            short: None,
            failed,
            raw: None,
        });
    }
    // As the Research panel reads a failed step: the result's error, else a failed call's
    // output (a result that only carries an error status has no other text).
    let error = detail
        .error()
        .or_else(|| (!ok).then_some(t.output_preview.as_str()))
        .unwrap_or("")
        .trim();
    let failure = glassbox_core::friendly::classify(code, error);
    // The status code, unless the error already names it ("HTTP 404 Not Found").
    let raw: Vec<String> =
        code.filter(|c| !error.contains(&c.to_string()))
            .map(|c| format!("HTTP {c}"))
            .into_iter()
            .chain((!error.is_empty()).then(|| {
                glassbox_core::normalize::truncate_chars(error, tool_detail::MAX_ERROR_CHARS)
            }))
            .collect();
    let mut hover = failure.hint().to_owned();
    if !raw.is_empty() {
        hover.push('\n');
        hover.push_str(&raw.join("\n"));
    }
    Some(FeedChip {
        text: failure.label().to_owned(),
        short: None,
        failed,
        raw: Some(hover),
    })
}

/// Longest chat name on the live line, in characters.
const CHAT_NAME_CHARS: usize = 28;

/// The name of chat `key` for the live line where several chats are shown: its title, else its
/// folder's name, else its label. `None` while the model has a single chat.
fn chat_name(model: &Model, key: &SessionKey) -> Option<String> {
    if model.sessions().len() < 2 {
        return None;
    }
    let s = model.sessions().get(key)?;
    let name = s
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .or_else(|| {
            s.cwd
                .as_deref()
                .and_then(|c| c.rsplit(['/', '\\']).find(|p| !p.is_empty()))
        })
        .unwrap_or(s.label.as_str());
    let name = name.lines().next().unwrap_or_default().trim();
    if name.is_empty() {
        return None;
    }
    let mut out: String = name.chars().take(CHAT_NAME_CHARS).collect();
    if name.chars().count() > CHAT_NAME_CHARS {
        out.pop();
        out.push('\u{2026}');
    }
    Some(out)
}

/// Whether `call` makes a step of a research trail: a search, a fetch, or a browser or docs
/// call that reads, searches or visits a page (not a click or a screenshot, not `Agent`).
fn makes_step(call: &ToolCall) -> bool {
    match &call.detail {
        Some(d) => d.agent_id().is_none(),
        None => {
            tool_detail::classify(&call.tool).is_some_and(|c| c != ToolClass::Agent)
                && tool_detail::from_input(&call.tool, &call.input).is_some()
        }
    }
}

/// Identifies a set of chats shown (whatever its order); 0 for none given.
fn shown_sig(shown: Option<&HashSet<SessionKey>>) -> u64 {
    shown.map_or(0, |set| {
        set.iter().fold(set.len() as u64 + 1, |acc, k| {
            let mut h = DefaultHasher::new();
            k.hash(&mut h);
            acc.wrapping_add(h.finish())
        })
    })
}

/// Changes whenever the trail does (steps, their states, counts).
fn trail_sig(t: &ResearchTrail) -> u64 {
    let running = t
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Running)
        .count();
    let mut h = DefaultHasher::new();
    let r = &t.rollup;
    (
        t.steps.len(),
        t.dropped,
        (
            r.searches, r.reads, r.visits, r.failed, r.sources, r.last_ms,
        ),
        running,
    )
        .hash(&mut h);
    h.finish()
}

/// A step's identity across rebuilds: its call and its part.
fn step_key(s: &Step) -> u64 {
    let mut h = DefaultHasher::new();
    (&s.call_id, s.part).hash(&mut h);
    h.finish()
}

/// The letter and colour of a site's badge (the same site always gets the same colour).
fn badge_of(site: &str) -> (char, Color32) {
    const PALETTE: [theme::Token; 6] = [
        theme::INFO,
        theme::SCENE,
        theme::AGENT,
        theme::FILE,
        theme::OK,
        theme::ACCENT,
    ];
    let site = sites::site_label(site);
    let letter = site
        .chars()
        .find(char::is_ascii_alphanumeric)
        .map_or('?', |c| c.to_ascii_uppercase());
    let mut h = DefaultHasher::new();
    site.hash(&mut h);
    #[allow(clippy::cast_possible_truncation)]
    let c = *PALETTE[(h.finish() % PALETTE.len() as u64) as usize];
    (letter, c)
}

/// Paints a site's badge, `size` square, centred at `c`: its icon on a light tile, or its
/// letter.
fn paint_badge(
    p: &egui::Painter,
    c: egui::Pos2,
    size: f32,
    site: &str,
    icon: Option<egui::TextureId>,
) {
    let r = Rect::from_center_size(c, vec2(size, size));
    if let Some(tex) = icon {
        p.rect_filled(r, CornerRadius::same(4), Color32::from_gray(246));
        p.image(
            tex,
            r.shrink(size * 0.12),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    let (letter, color) = badge_of(site);
    p.rect_filled(r, CornerRadius::same(4), theme::tint(color, 0.18));
    p.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        FontId::new(size * 0.62, egui::FontFamily::Name("medium".into())),
        color,
    );
}

/// Height of a site pill.
const SITE_PILL_H: f32 = 18.0;
/// Size of the badge inside a site pill.
const SITE_BADGE: f32 = 14.0;

/// A laid-out site pill: its name and its width.
pub(crate) struct SitePill {
    galley: Arc<egui::Galley>,
    width: f32,
}

/// Lays out the pill of `site` in `font`, at most `max_w` wide (the name is shortened with an
/// ellipsis). `None` when not even the badge and a few letters fit.
pub(crate) fn site_pill(
    p: &egui::Painter,
    site: &str,
    font: FontId,
    max_w: f32,
) -> Option<SitePill> {
    let chrome = 3.0 + SITE_BADGE + 5.0 + 7.0;
    if site.is_empty() || max_w < chrome + 24.0 {
        return None;
    }
    let galley = one_line(p, site.to_owned(), font, *theme::DIM, max_w - chrome);
    let width = chrome + galley.size().x;
    Some(SitePill { galley, width })
}

/// Paints a [`site_pill`] with its left edge at `left_center`: a tinted capsule, the site's
/// badge, its name in `text_c`. Returns the pill's rect.
pub(crate) fn paint_site_pill(
    p: &egui::Painter,
    left_center: egui::Pos2,
    site: &str,
    pill: SitePill,
    icon: Option<egui::TextureId>,
    text_c: Color32,
) -> Rect {
    let r = Rect::from_min_size(
        pos2(left_center.x, left_center.y - SITE_PILL_H / 2.0),
        vec2(pill.width, SITE_PILL_H),
    );
    let (_, color) = badge_of(site);
    p.rect_filled(r, CornerRadius::same(9), theme::tint(color, 0.10));
    paint_badge(
        p,
        pos2(r.min.x + 3.0 + SITE_BADGE / 2.0, r.center().y),
        SITE_BADGE,
        site,
        icon,
    );
    let g = pill.galley;
    p.galley_with_override_text_color(
        pos2(
            r.min.x + 3.0 + SITE_BADGE + 5.0,
            r.center().y - g.size().y / 2.0,
        ),
        g,
        text_c,
    );
    r
}

/// What a kind of step looks like: icon, colour and word.
fn kind_look(kind: StepKind) -> (&'static str, Color32, &'static str) {
    match kind {
        StepKind::Search => (theme::icon::MAGNIFYING_GLASS, *theme::INFO, "Search"),
        StepKind::Read => (theme::icon::BOOK_OPEN, *theme::SCENE, "Read"),
        StepKind::Visit => (theme::icon::BROWSER, *theme::FILE, "Visit"),
    }
}

/// A URL's path and query, for showing beside its domain (`""` for the bare site).
fn url_path(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    match rest.find(['/', '?', '#']) {
        Some(i) => {
            let p = &rest[i..];
            if p == "/" { "" } else { p }
        }
        None => "",
    }
}

/// A URL's path once its site is named: the path less the owner a code host's site already
/// shows (`/emilk/egui/issues` under `github.com/emilk` → `/egui/issues`).
fn path_after_site<'a>(url: &'a str, site: &str) -> &'a str {
    let path = url_path(url);
    let Some((_, owner)) = site.split_once('/') else {
        return path;
    };
    let rest = path.strip_prefix('/').unwrap_or(path);
    let lower = rest.to_ascii_lowercase();
    let owner = owner.to_ascii_lowercase();
    // The owner, maybe written `~owner` (sourcehut).
    let skip = if lower.starts_with(&owner) {
        owner.len()
    } else if lower
        .strip_prefix('~')
        .is_some_and(|r| r.starts_with(&owner))
    {
        owner.len() + 1
    } else {
        return path;
    };
    match rest.get(skip..) {
        Some(after) if after.is_empty() || after.starts_with(['/', '?', '#']) => {
            if after == "/" {
                ""
            } else {
                after
            }
        }
        _ => path,
    }
}

/// An `http(s)` URL (only those open in the browser).
fn openable(url: &str) -> bool {
    let u = url.trim();
    u.starts_with("https://") || u.starts_with("http://")
}

/// Which fold of a card a toggle flips.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Fold {
    /// The summary or answer, in full.
    Text,
    /// Every result link.
    Links,
    /// The raw details (status, size, the exact error, the URL), with plain-English errors on.
    Details,
}

/// A tool call: its session and id.
type CallAt = (SessionKey, String);

/// Key of a laid-out text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MdKey {
    step: u64,
    len: usize,
    width8: u32,
    ppp: u32,
    /// The colours and font atlas it was laid out with ([`theme::epoch`]).
    epoch: u64,
}

/// What one view's Research panel remembers.
#[derive(Default)]
pub struct ResearchView {
    cache: TrailCache,
    /// The HUD card's own cache (it may show another session than the panel).
    hud: TrailCache,
    /// The newest research call (its session and id) as of a model state and the chats shown
    /// ([`shown_sig`]): where the view shows every session, the trail shown is its session's.
    picked: Option<(TrailKey, u64, Option<CallAt>)>,
    /// A call whose chat the trail should show (a feed chip was clicked), resolved on the next
    /// [`ResearchView::refresh`].
    pin_call: Option<String>,
    /// The chat shown instead of the newest research's, where the view shows every session: its
    /// session and the newest research call when it was pinned (a newer one unpins it).
    pin: Option<(SessionKey, Option<String>)>,
    /// The chat's name, shown on the live line where the view shows every session.
    chat: Option<String>,
    /// The session and replay cursor the trail was built for.
    built_for: Option<(SessionKey, Option<u64>)>,
    /// The model was replaced under the same session ([`ResearchView::model_replaced`]): the
    /// next trail is taken as it is, nothing in it lands as new.
    replaced: bool,
    trail: Arc<ResearchTrail>,
    /// Changes when the trail does (for the slot's tab choice).
    sig: u64,
    /// Showing the sources rather than the trail.
    sources: bool,
    folds: HashSet<(u64, Fold)>,
    open_sources: HashSet<String>,
    /// Steps of the trail as last built (new ones land with an animation).
    known: HashSet<u64>,
    arrivals: HashMap<u64, Instant>,
    /// Steps that arrived while the list was scrolled away from the newest.
    unseen: usize,
    at_bottom: bool,
    to_bottom: bool,
    /// A call to scroll to (from the feed's chip), and the card flashing after the jump.
    jump: Option<String>,
    flash: Option<(u64, Instant)>,
    md: VecDeque<(MdKey, Arc<Vec<md::MdBlock>>)>,
    /// Card heights by card state (not width): the width they were laid out at and the height.
    /// Off screen, a card takes its last height even at another width (it is laid out again
    /// once it shows), so resizing lays out only the cards in view.
    heights: HashMap<u64, (u32, f32)>,
}

impl ResearchView {
    /// Forgets everything (the view was cleared).
    pub fn reset(&mut self) {
        *self = ResearchView::default();
    }

    /// The view's model was replaced by another of the same chat (its history arrived): the
    /// steps of the next trail are taken as they are, none lands as new or counts as unseen.
    /// Folds, the scroll position and a pinned chat stay.
    pub fn model_replaced(&mut self) {
        self.replaced = true;
    }

    /// Shows the step of tool call `call_id`: the trail of its chat (where the view shows every
    /// session, until another chat researches or the view picks a chat), scrolled to its card,
    /// which flashes.
    pub fn show_step(&mut self, call_id: String) {
        self.sources = false;
        self.pin_call = Some(call_id.clone());
        self.jump = Some(call_id);
    }

    /// Changes whenever the trail does (steps, their states, counts).
    pub fn signature(&self) -> u64 {
        self.sig
    }

    /// Test hook: the line of the card flashing after a jump.
    #[cfg(test)]
    pub fn test_flashing(&self) -> Option<String> {
        let (k, _) = self.flash?;
        self.trail
            .steps
            .iter()
            .find(|s| step_key(s) == k)
            .map(Step::line)
    }

    /// The trail shown, as of the last [`ResearchView::refresh`].
    pub fn trail(&self) -> &ResearchTrail {
        &self.trail
    }

    /// Brings the trail up to date with `model` (the view's live model, or the replay's at
    /// cursor `replay`), for session `filter`, or, where the view shows every session, the one
    /// a feed chip pinned or else the one that researched last, among the chats `shown` (all
    /// when `None`). Cheap when nothing changed.
    pub fn refresh(
        &mut self,
        model: &Model,
        filter: Option<&SessionKey>,
        shown: Option<&HashSet<SessionKey>>,
        replay: Option<u64>,
        now: Instant,
    ) {
        let session = match filter {
            Some(s) => {
                self.pin = None;
                self.pin_call = None;
                self.chat = None;
                Some(s.clone())
            }
            None => {
                let s = self.pick(model, shown);
                self.chat = s.as_ref().and_then(|s| chat_name(model, s));
                s
            }
        };
        let Some(session) = session else {
            if self.built_for.is_some() || !self.trail.is_empty() {
                self.trail = Arc::default();
                self.built_for = None;
                self.known.clear();
                self.arrivals.clear();
                self.unseen = 0;
                self.sig = 0;
            }
            return;
        };
        let target = (session, replay);
        let same = self.built_for.as_ref() == Some(&target);
        if !same {
            self.cache.invalidate();
        }
        let t = self.cache.get(model, &target.0);
        if !Arc::ptr_eq(&t, &self.trail) {
            if std::mem::take(&mut self.replaced) {
                self.retake(&t);
            } else {
                self.take(&t, same, now);
            }
            self.trail = t;
        }
        self.built_for = Some(target);
    }

    /// The session shown where the view shows every session: the one a feed chip pinned while
    /// no newer research came (and while it is still shown), else the newest research call's
    /// among the chats `shown`.
    fn pick(&mut self, model: &Model, shown: Option<&HashSet<SessionKey>>) -> Option<SessionKey> {
        let newest = self.newest(model, shown);
        let newest_id = newest.as_ref().map(|(_, id)| id.clone());
        if let Some(id) = self.pin_call.take()
            && let Some(t) = model.tool(&id)
        {
            self.pin = Some((t.session.clone(), newest_id.clone()));
        }
        if let Some((s, at)) = &self.pin {
            if *at == newest_id && shown.is_none_or(|set| set.contains(s)) {
                return Some(s.clone());
            }
            self.pin = None;
        }
        newest.map(|(s, _)| s)
    }

    /// The newest research call's session and id among the chats `shown`, found again when the
    /// model's tool calls or the chats shown change. Only calls that make a step count: a chat
    /// merely clicking around in a browser does not take the panel over.
    fn newest(
        &mut self,
        model: &Model,
        shown: Option<&HashSet<SessionKey>>,
    ) -> Option<(SessionKey, String)> {
        let key = trail_key(model);
        let sig = shown_sig(shown);
        if let Some((k, g, n)) = &self.picked
            && *k == key
            && *g == sig
        {
            return n.clone();
        }
        let n = model
            .tool_calls()
            .iter()
            .rev()
            .filter(|t| shown.is_none_or(|set| set.contains(&t.session)))
            .find(|t| makes_step(t))
            .map(|t| (t.session.clone(), t.id.clone()));
        self.picked = Some((key, sig, n.clone()));
        n
    }

    /// Takes a trail of a model that replaced the last one: its steps are known as they are.
    fn retake(&mut self, t: &ResearchTrail) {
        self.arrivals.clear();
        self.unseen = 0;
        self.known = t.steps.iter().map(step_key).collect();
        self.sig = trail_sig(t);
    }

    /// Takes a rebuilt trail: steps it did not have before land (when it is the same session's),
    /// and the signature follows.
    fn take(&mut self, t: &ResearchTrail, same: bool, now: Instant) {
        let keys: HashSet<u64> = t.steps.iter().map(step_key).collect();
        if same {
            let fresh: Vec<u64> = t
                .steps
                .iter()
                .map(step_key)
                .filter(|k| !self.known.contains(k))
                .collect();
            if !self.at_bottom {
                self.unseen += fresh.len();
            }
            for k in fresh {
                if self.arrivals.len() < MAX_ARRIVALS {
                    self.arrivals.insert(k, now);
                }
            }
        } else {
            self.arrivals.clear();
            self.unseen = 0;
            self.flash = None;
            self.at_bottom = true;
        }
        self.known = keys;
        self.sig = trail_sig(t);
    }

    /// The HUD card's research line for `session` at `now_ms`, only while research runs: the
    /// running step's line ([`research_line`]), or, when that step is the call the capsule's
    /// headline already names (`headline_call`), what the research adds: "So far: 2 searches ·
    /// 1 page · 3 sources".
    ///
    /// A page read or visit names its site as a pill ([`HudResearch::site`]).
    pub fn hud_line(
        &mut self,
        model: &Model,
        session: &SessionKey,
        now_ms: u64,
        headline_call: Option<&str>,
        prefs: &ResearchPrefs,
    ) -> Option<HudResearch> {
        let t = self.hud.get(model, session);
        let current = t.current_at(now_ms)?;
        let plain = |text: String| HudResearch {
            text,
            site: None,
            icon: None,
        };
        if headline_call == Some(current.call_id.as_str()) {
            let counts = rollup_text(&t.rollup);
            if !counts.is_empty() {
                return Some(plain(format!("So far: {counts}")));
            }
        }
        let site = match current.kind {
            StepKind::Search => String::new(),
            StepKind::Read | StepKind::Visit => sites::site(&current.target),
        };
        if site.is_empty() {
            return research_line(&t, now_ms).map(plain);
        }
        Some(HudResearch {
            text: current.verb().to_owned(),
            icon: prefs.icon(&site),
            site: Some(site),
        })
    }

    /// Draws the panel into `content`, its title row's free part `bar` holding the Trail /
    /// Sources toggle. `clock_ms` is "now" for the steps (the replay's moment in a replay).
    /// `live`: not a replay; in a replay nothing moves (a step running at the replay's moment
    /// shows a still spinner and asks for no frames). `prefs`: plain-English errors and site
    /// icons.
    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        content: Rect,
        bar: Rect,
        clock_ms: u64,
        live: bool,
        prefs: &ResearchPrefs,
        fx: &mut FrameCtx,
    ) {
        let trail = Arc::clone(&self.trail);
        if trail.is_empty() {
            theme::empty_state(
                &ui.painter_at(content),
                content,
                theme::icon::BINOCULARS,
                "No research yet",
                "Searches and pages Claude reads show up here as it works.",
            );
            self.jump = None;
            return;
        }
        let scope = crate::view::scope(ui);
        if self.mode_toggle(ui, bar, scope) {
            self.sources = !self.sources;
        }
        let strip = live_strip(
            ui,
            content,
            &trail,
            self.chat.as_deref(),
            clock_ms,
            live,
            prefs.friendly_errors,
            fx,
        );
        let list = Rect::from_min_max(pos2(content.min.x, content.min.y + strip), content.max);
        if list.height() < 24.0 {
            return;
        }
        if self.sources {
            self.sources_ui(ui, list, &trail, prefs);
        } else {
            self.trail_ui(ui, list, &trail, clock_ms, live, prefs, fx, scope);
        }
    }

    /// The Trail / Sources toggle at the right of the title row. True when clicked.
    fn mode_toggle(&self, ui: &egui::Ui, bar: Rect, scope: egui::Id) -> bool {
        let p = ui.painter_at(bar);
        let words = ["Trail", "Sources"];
        let text_w: Vec<f32> = words
            .iter()
            .map(|w| {
                p.layout_no_wrap((*w).to_owned(), theme::small(), *theme::TEXT)
                    .size()
                    .x
                    + 16.0
            })
            .collect();
        let labels = text_w.iter().sum::<f32>() + 4.0 <= bar.width();
        let seg_w: Vec<f32> = if labels { text_w } else { vec![26.0, 26.0] };
        let all_w = seg_w.iter().sum::<f32>() + 4.0;
        if all_w > bar.width() || bar.height() < 20.0 {
            return false;
        }
        let all = Rect::from_min_size(
            pos2(bar.max.x - all_w, bar.center().y - 11.0),
            vec2(all_w, 22.0),
        );
        p.rect_filled(
            all,
            CornerRadius::same(theme::CONTROL_ROUNDING),
            theme::SURFACE_2,
        );
        let icons = [theme::icon::ROWS, theme::icon::GLOBE];
        let mut x = all.min.x + 2.0;
        let mut clicked = false;
        for (k, w) in seg_w.iter().enumerate() {
            let r = Rect::from_min_size(pos2(x, all.min.y + 2.0), vec2(*w, all.height() - 4.0));
            x += w;
            let on = (k == 1) == self.sources;
            let resp = ui.interact(r, scope.with(("research_mode", k)), Sense::click());
            let tip = if k == 0 {
                "Every search and page, in order"
            } else {
                "The sites the research used"
            };
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, words[k])
            });
            if on {
                p.rect_filled(
                    r,
                    CornerRadius::same(theme::CONTROL_ROUNDING - 2),
                    theme::SURFACE_3,
                );
            }
            let color = if on {
                *theme::TEXT
            } else if resp.hovered() {
                *theme::DIM
            } else {
                *theme::FAINT
            };
            if labels {
                p.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    words[k],
                    theme::small(),
                    color,
                );
            } else {
                p.text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    icons[k],
                    FontId::proportional(14.0),
                    color,
                );
            }
            let resp = if labels {
                resp.on_hover_text(tip)
            } else {
                resp.on_hover_text(format!("{}: {tip}", words[k]))
            };
            clicked |= resp.clicked() && !on;
        }
        clicked
    }

    /// The trail: a card per step, newest at the bottom, following the newest.
    #[allow(clippy::too_many_arguments)]
    fn trail_ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        trail: &ResearchTrail,
        clock_ms: u64,
        live: bool,
        prefs: &ResearchPrefs,
        fx: &mut FrameCtx,
        scope: egui::Id,
    ) {
        let now = fx.clock.now();
        let reduce = fx.reduce_motion;
        // Landing cards: forget the ones that landed.
        let wash_for = if reduce {
            Duration::from_secs(1)
        } else {
            motion::AFTERGLOW
        };
        self.arrivals
            .retain(|_, at| now.saturating_duration_since(*at) < wash_for);
        if self
            .flash
            .is_some_and(|(_, at)| now.saturating_duration_since(at) >= motion::AFTERGLOW)
        {
            self.flash = None;
        }
        // A jump to a call the trail does not have is dropped.
        if let Some(id) = &self.jump
            && trail.step_of(id).is_none()
        {
            self.jump = None;
        }
        let jump_key = self
            .jump
            .as_deref()
            .and_then(|id| trail.step_of(id))
            .map(|i| step_key(&trail.steps[i]));

        let inner = rect.shrink2(vec2(theme::PAD - 2.0, 0.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("research_trail")
                .max_rect(inner),
        );
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        let mut env = CardEnv {
            now,
            clock_ms,
            time_s: if reduce || !live { 0.0 } else { fx.time_s },
            live,
            reduce,
            scope,
            jump: jump_key,
            spinning: false,
            ticking: false,
            open_url: None,
            fold: None,
            jumped: false,
            prefs: prefs.clone(),
        };
        let to_bottom = std::mem::take(&mut self.to_bottom);
        let out = egui::ScrollArea::vertical()
            .id_salt("research_scroll")
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(8.0);
                if trail.dropped > 0 {
                    caption_row(
                        ui,
                        &format!("{} earlier steps not shown", trail.dropped),
                        *theme::FAINT,
                    );
                }
                let mut prev: Option<Option<&str>> = None;
                for step in &trail.steps {
                    let who = step.agent.as_ref().map(|a| a.id.as_str());
                    if prev != Some(who) && (prev.is_some() || who.is_some()) {
                        agent_row(ui, step);
                    }
                    prev = Some(who);
                    self.card(ui, step, &mut env);
                    ui.add_space(CARD_GAP);
                }
                ui.add_space(8.0);
                if to_bottom {
                    ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                }
            });
        let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
        self.at_bottom = to_bottom || out.state.clamped_offset().y >= max - 4.0;
        if self.at_bottom {
            self.unseen = 0;
        }
        if env.jumped {
            self.jump = None;
            if let Some(k) = jump_key {
                self.flash = Some((k, now));
            }
        }
        if let Some((k, f)) = env.fold {
            self.flip(k, f);
        }
        if let Some(url) = env.open_url {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
        // Scrolled away from the newest card while research goes on: a pill to come back.
        let running = trail.active_at(clock_ms);
        if !self.at_bottom && (self.unseen > 0 || running) {
            let text = if self.unseen > 0 {
                format!("\u{2193} {} new \u{b7} Resume", self.unseen)
            } else {
                "\u{2193} Resume".to_owned()
            };
            if resume_pill(ui, rect, scope.with("research_resume"), &text) {
                self.to_bottom = true;
                self.unseen = 0;
                fx.clock.want_in(Duration::ZERO, Class::Arrival);
            }
        }
        // Frames: spinners, a ticking clock, landing cards, the flash.
        if env.spinning && !reduce {
            fx.clock.want_in(Duration::ZERO, Class::Indicator);
        }
        if env.ticking && reduce {
            fx.clock.want_in(Duration::ZERO, Class::Ticker);
        }
        if !reduce
            && self
                .arrivals
                .values()
                .any(|at| now.saturating_duration_since(*at) < motion::BASE)
        {
            fx.clock.want_in(Duration::ZERO, Class::Arrival);
        }
        if let Some(end) = self.arrivals.values().map(|at| *at + wash_for).min() {
            if reduce {
                fx.clock.want(end, Class::Afterglow);
            } else {
                fx.clock.want_in(Duration::ZERO, Class::Afterglow);
            }
        }
        if let Some((_, at)) = self.flash {
            if reduce {
                fx.clock.want(at + motion::AFTERGLOW, Class::Afterglow);
            } else {
                fx.clock.want_in(Duration::ZERO, Class::Afterglow);
            }
        }
        if self.heights.len() > MAX_HEIGHTS {
            self.heights.clear();
        }
    }

    /// Flips fold `f` of step `k`.
    fn flip(&mut self, k: u64, f: Fold) {
        if !self.folds.remove(&(k, f)) {
            if self.folds.len() >= MAX_TOGGLES {
                self.folds.clear();
            }
            self.folds.insert((k, f));
        }
    }

    /// The laid-out text of step `k` at `width`, cached.
    fn md_blocks(
        &mut self,
        painter: &egui::Painter,
        k: u64,
        text: &str,
        width: f32,
    ) -> Arc<Vec<md::MdBlock>> {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let width8 = (width / 8.0).floor().max(1.0) as u32;
        let key = MdKey {
            step: k,
            len: text.len(),
            width8,
            ppp: painter.pixels_per_point().to_bits(),
            epoch: theme::epoch(),
        };
        if let Some(pos) = self.md.iter().position(|(mk, _)| *mk == key)
            && let Some(hit) = self.md.remove(pos)
        {
            let blocks = Arc::clone(&hit.1);
            self.md.push_back(hit);
            return blocks;
        }
        #[allow(clippy::cast_precision_loss)]
        let w = width8 as f32 * 8.0;
        let blocks = Arc::new(md::layout(
            painter,
            &md::parse(text),
            w,
            *theme::DIM,
            *theme::SURFACE_3,
        ));
        self.md.push_back((key, Arc::clone(&blocks)));
        while self.md.len() > MD_CACHE_LEN {
            self.md.pop_front();
        }
        blocks
    }

    /// One step's card.
    #[allow(clippy::too_many_lines)]
    fn card(&mut self, ui: &mut egui::Ui, step: &Step, env: &mut CardEnv) {
        let k = step_key(step);
        let w = ui.available_width().max(40.0);
        let text_open = self.folds.contains(&(k, Fold::Text));
        let links_open = self.folds.contains(&(k, Fold::Links));
        // Plain-English errors: the failure named in the header, the raw details on hover and in
        // the card's details (a click opens them).
        let friendly = env.prefs.friendly_errors;
        let failure = friendly.then(|| step.failure()).flatten();
        let details = if friendly {
            raw_details(step)
        } else {
            String::new()
        };
        let details_open = !details.is_empty() && self.folds.contains(&(k, Fold::Details));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let wq = w.round() as u32;
        let hkey = {
            let mut h = DefaultHasher::new();
            (
                k,
                text_open,
                links_open,
                friendly,
                details_open,
                step.status as u8,
                step.text().len(),
                step.links().len(),
                step.target.len(),
                ui.ctx().pixels_per_point().to_bits(),
            )
                .hash(&mut h);
            h.finish()
        };
        let top = ui.cursor().min;
        // Off screen with a known height: only its space. The height may be from another width
        // (the window is being resized); the card is laid out again once it shows.
        if env.jump != Some(k)
            && let Some((_, h)) = self.heights.get(&hkey).copied()
            && !ui.is_rect_visible(Rect::from_min_size(top, vec2(w, h)))
        {
            ui.allocate_space(vec2(w, h));
            return;
        }
        let painter = ui.painter().clone();
        let rail = step.agent.is_some() || step.status == StepStatus::Failed;
        let x0 = CARD_PAD_X + if rail { 3.0 } else { 0.0 };
        let iw = (w - x0 - CARD_PAD_X).max(20.0);
        let running = step.is_running(env.clock_ms);

        // Lay out: (y of each part, from the card's top).
        let mut y = CARD_PAD_Y;
        let head_y = y;
        y += HEAD_H + 2.0;
        let links = step.links();
        let shown_links = if links_open {
            links.len()
        } else {
            links.len().min(LINKS_SHOWN)
        };
        let links_y = y;
        if step.kind == StepKind::Search {
            #[allow(clippy::cast_precision_loss)]
            {
                y += shown_links as f32 * LINK_H;
            }
        }
        let links_toggle =
            (step.kind == StepKind::Search && links.len() > LINKS_SHOWN).then(|| {
                let r = y;
                y += TOGGLE_H;
                r
            });
        if step.kind == StepKind::Search && shown_links > 0 {
            y += 4.0;
        }
        let prompt = step.prompt().trim();
        let prompt_g = (!prompt.is_empty()).then(|| {
            let mut job = LayoutJob::default();
            job.append(
                "Asked  ",
                0.0,
                TextFormat::simple(theme::caption(), *theme::FAINT),
            );
            job.append(
                prompt,
                0.0,
                TextFormat {
                    font_id: theme::small(),
                    color: *theme::DIM,
                    italics: true,
                    ..TextFormat::default()
                },
            );
            job.wrap.max_width = iw;
            job.wrap.max_rows = 2;
            job.wrap.overflow_character = Some('\u{2026}');
            let g = painter.layout_job(job);
            let at = y;
            y += g.size().y + 6.0;
            (at, g)
        });
        let error_g = step
            .error
            .as_deref()
            .filter(|_| step.status == StepStatus::Failed && !friendly)
            .map(|e| {
                let mut job =
                    LayoutJob::simple(e.trim().to_owned(), theme::small(), *theme::ERR, iw);
                job.wrap.max_rows = 3;
                job.wrap.overflow_character = Some('\u{2026}');
                let g = painter.layout_job(job);
                let at = y;
                y += g.size().y + 6.0;
                (at, g)
            });
        let text = step.text().trim();
        let lines = if step.kind == StepKind::Search {
            SUMMARY_LINES
        } else {
            ANSWER_LINES
        };
        // A read that stopped at a redirect has WebFetch's "REDIRECT DETECTED" note for an
        // answer: with plain-English errors the Redirected tag says it, and the target is in
        // the details.
        let redirect_note = friendly && step.redirect_to().is_some();
        let text_part = (!text.is_empty() && step.status != StepStatus::Failed && !redirect_note)
            .then(|| {
                let blocks = self.md_blocks(&painter, k, text, iw);
                let rows: usize = blocks.iter().map(|b| b.galley.rows.len()).sum();
                let long = rows > lines;
                // Folded, whole lines only: the "Show more" under them says there is more (a
                // faded last line over the link reads as clipped).
                let h = if text_open || !long {
                    md::height(&blocks)
                } else {
                    activity::collapsed_height(&blocks, lines).0
                };
                let at = y;
                y += h + 4.0;
                let toggle = long.then(|| {
                    let r = y;
                    y += TOGGLE_H;
                    r
                });
                (at, blocks, h, toggle)
            });
        let meta = if friendly {
            String::new()
        } else {
            read_meta(step)
        };
        let meta_y = (!meta.is_empty()).then(|| {
            let r = y;
            y += META_H;
            r
        });
        let details_g = details_open.then(|| {
            let mut job = LayoutJob::simple(details.clone(), theme::small(), *theme::DIM, iw);
            job.wrap.max_rows = 8;
            job.wrap.overflow_character = Some('\u{2026}');
            let g = painter.layout_job(job);
            let at = y + 4.0;
            y += g.size().y + 10.0;
            (at, g)
        });
        let h = (y + CARD_PAD_Y - 4.0).max(HEAD_H + 2.0 * CARD_PAD_Y);
        self.heights.insert(hkey, (wq, h));

        let sense = if details.is_empty() {
            Sense::hover()
        } else {
            Sense::click()
        };
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
        if env.jump == Some(k) {
            ui.scroll_to_rect(rect, Some(egui::Align::Center));
            env.jumped = true;
        }
        if !ui.is_rect_visible(rect) {
            env.spinning |= running && env.live;
            return;
        }
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Group, true, step_label(step, friendly))
        });
        // Landing: slides down into place as it fades in; then a short wash.
        let (arrive, wash) = match self.arrivals.get(&k) {
            Some(at) => {
                let age = env.now.saturating_duration_since(*at);
                if env.reduce {
                    (1.0, 1.0)
                } else {
                    let t = age.as_secs_f32() / motion::BASE.as_secs_f32();
                    let wash = 1.0 - age.as_secs_f32() / motion::AFTERGLOW.as_secs_f32();
                    (motion::ease_out_cubic(t), wash.clamp(0.0, 1.0))
                }
            }
            None => (1.0, 0.0),
        };
        let rect = rect.translate(vec2(0.0, -ARRIVAL_SLIDE * (1.0 - arrive)));
        let mut p = ui.painter_at(rect.expand(1.0));
        if arrive < 1.0 {
            p.multiply_opacity(arrive);
        }
        let radius = CornerRadius::same(8);
        let hovered = ui.rect_contains_pointer(rect);
        p.rect_filled(rect, radius, theme::SURFACE_2);
        let (_, kind_c, _) = kind_look(step.kind);
        if wash > 0.0 {
            p.rect_filled(rect, radius, theme::tint(kind_c, theme::TINT_WASH * wash));
        }
        if step.status == StepStatus::Failed {
            p.rect_filled(rect, radius, theme::tint(theme::ERR, theme::TINT_ROW_ERR));
        }
        // The jump's flash: the accent, or on a failed card (already red) a neutral light, so
        // the two tints do not mix.
        if let Some((fk, at)) = self.flash
            && fk == k
        {
            let f = 1.0
                - env.now.saturating_duration_since(at).as_secs_f32()
                    / motion::AFTERGLOW.as_secs_f32();
            if f > 0.0 {
                let (c, fill) = if step.status == StepStatus::Failed {
                    (theme::TEXT, 0.08)
                } else {
                    (theme::ACCENT, 0.18)
                };
                p.rect_filled(rect, radius, theme::tint(c, fill * f));
                p.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(1.0, theme::tint(c, f)),
                    egui::StrokeKind::Inside,
                );
            }
        }
        if rail {
            let c = if step.status == StepStatus::Failed {
                *theme::ERR
            } else {
                theme::AGENT.gamma_multiply(0.55)
            };
            let bar = Rect::from_min_max(
                pos2(rect.min.x + 4.0, rect.min.y + 6.0),
                pos2(rect.min.x + 6.0, rect.max.y - 6.0),
            );
            p.rect_filled(bar, CornerRadius::same(1), c);
        }
        if running {
            p.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme::tint(theme::ACCENT, 0.45)),
                egui::StrokeKind::Inside,
            );
        } else if hovered {
            p.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, theme::BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
        }
        let x = rect.min.x + x0;
        let right = rect.min.x + x0 + iw;

        // Header: kind tile, what, status.
        let cy = rect.min.y + head_y + HEAD_H / 2.0;
        let (glyph, color, word) = kind_look(step.kind);
        let tile = Rect::from_center_size(pos2(x + 10.0, cy), vec2(20.0, 20.0));
        p.rect_filled(tile, CornerRadius::same(5), color.gamma_multiply(0.14));
        p.text(
            tile.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            FontId::proportional(13.0),
            color,
        );
        let mut sr = right;
        match step.status {
            StepStatus::Running if running => {
                activity::paint_spinner(&p, pos2(sr - 6.0, cy), 5.0, env.time_s, *theme::ACCENT);
                env.spinning |= env.live;
                env.ticking |= env.live;
                sr -= 18.0;
                let g = p.text(
                    pos2(sr, cy),
                    egui::Align2::RIGHT_CENTER,
                    activity::clock_mmss(env.clock_ms.saturating_sub(step.started_ms)),
                    theme::num(11.0),
                    *theme::DIM,
                );
                sr = g.min.x - 8.0;
            }
            StepStatus::Running => {
                p.text(
                    pos2(sr - 6.0, cy),
                    egui::Align2::CENTER_CENTER,
                    "\u{2026}",
                    theme::small(),
                    *theme::FAINT,
                );
                sr -= 18.0;
            }
            StepStatus::Done | StepStatus::Failed => {
                let failed = step.status == StepStatus::Failed;
                if failed {
                    activity::paint_cross(&p, pos2(sr - 6.0, cy), *theme::ERR);
                } else {
                    activity::paint_check(&p, pos2(sr - 6.0, cy), *theme::FAINT_DECOR);
                }
                sr -= 18.0;
                if let Some(d) = step.duration_ms.filter(|d| *d >= 5) {
                    let g = p.text(
                        pos2(sr, cy),
                        egui::Align2::RIGHT_CENTER,
                        activity::format_duration(d),
                        theme::num(11.0),
                        *theme::FAINT,
                    );
                    sr = g.min.x - 8.0;
                }
                if let Some(f) = failure {
                    let c = if failed { *theme::ERR } else { *theme::WARN };
                    if let Some(r) = failure_tag(&p, sr, cy, f, c, tile.max.x + 80.0) {
                        sr = r.min.x - 8.0;
                    }
                }
            }
        }
        let tx = tile.max.x + 8.0;
        let room = (sr - tx).max(0.0);
        if room > 12.0 {
            match step.kind {
                StepKind::Search => {
                    let q = if step.target.is_empty() {
                        word.to_owned()
                    } else {
                        step.target.replace('\n', " ")
                    };
                    let g = one_line(&p, q, theme::label(), *theme::TEXT, room);
                    p.galley(pos2(tx, cy - g.size().y / 2.0), g, *theme::TEXT);
                }
                StepKind::Read | StepKind::Visit => {
                    let r = url_title(&p, ui, pos2(tx, cy), room, &step.target, env, (k, 0));
                    if r.is_none() {
                        let g = one_line(
                            &p,
                            format!("{word} the page"),
                            theme::label(),
                            *theme::DIM,
                            room,
                        );
                        p.galley(pos2(tx, cy - g.size().y / 2.0), g, *theme::DIM);
                    }
                }
            }
        }

        // Search results.
        if step.kind == StepKind::Search {
            for (i, l) in links.iter().take(shown_links).enumerate() {
                #[allow(clippy::cast_precision_loss)]
                let row = Rect::from_min_size(
                    pos2(x - 4.0, rect.min.y + links_y + i as f32 * LINK_H),
                    vec2(iw + 8.0, LINK_H),
                );
                let opened = step.opened.get(i).copied().flatten().is_some();
                link_row(ui, &p, row, l, opened, env, (k, i + 1));
            }
            if let Some(ty) = links_toggle {
                let label = if links_open {
                    "Show fewer".to_owned()
                } else {
                    format!("Show all {} results", links.len())
                };
                if toggle_link(
                    ui,
                    &p,
                    pos2(x, rect.min.y + ty),
                    &label,
                    env.scope,
                    (k, "links"),
                ) {
                    env.fold = Some((k, Fold::Links));
                }
            }
        }
        if let Some((py, g)) = prompt_g {
            p.galley(pos2(x, rect.min.y + py), g, *theme::DIM);
        }
        if let Some((ey, g)) = error_g {
            p.galley(pos2(x, rect.min.y + ey), g, *theme::ERR);
        }
        if let Some((ty, blocks, th, toggle)) = text_part {
            let area = Rect::from_min_size(pos2(x, rect.min.y + ty), vec2(iw, th));
            let tp = p.with_clip_rect(area.intersect(p.clip_rect()));
            activity::paint_md(&tp, area.min, iw, &blocks, None);
            for (bi, b) in blocks.iter().enumerate() {
                for (li, (r, url)) in b.links.iter().enumerate() {
                    let r = r.translate(area.min.to_vec2() + vec2(b.text_x, b.y));
                    let r = r.intersect(area);
                    if !r.is_positive() {
                        continue;
                    }
                    let resp = ui.interact(
                        r,
                        env.scope.with(("research_md", k, bi, li)),
                        Sense::click(),
                    );
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, url));
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.on_hover_text(url).clicked() && openable(url) {
                        env.open_url = Some(url.clone());
                    }
                }
            }
            if let Some(ty) = toggle {
                let label = if text_open { "Show less" } else { "Show more" };
                if toggle_link(
                    ui,
                    &p,
                    pos2(x, rect.min.y + ty),
                    label,
                    env.scope,
                    (k, "text"),
                ) {
                    env.fold = Some((k, Fold::Text));
                }
            }
        }
        if let Some(my) = meta_y {
            let g = one_line(&p, meta, theme::num(11.0), *theme::FAINT, iw);
            p.galley(
                pos2(x, rect.min.y + my + (META_H - g.size().y) / 2.0),
                g,
                *theme::FAINT,
            );
        }
        if let Some((dy, g)) = details_g {
            let top = rect.min.y + dy;
            p.line_segment(
                [pos2(x, top - 4.0), pos2(x + iw, top - 4.0)],
                Stroke::new(1.0, theme::BORDER),
            );
            p.galley(pos2(x, top + 2.0), g, *theme::DIM);
        }
        if !details.is_empty() {
            if resp.clicked() {
                env.fold = Some((k, Fold::Details));
            }
            resp.on_hover_ui(|ui| {
                ui.set_max_width(360.0);
                if let Some(f) = failure {
                    ui.label(egui::RichText::new(f.label()).strong());
                    ui.label(f.hint());
                }
                ui.label(egui::RichText::new(&details).size(theme::FONT_SMALL));
                ui.label(
                    egui::RichText::new(if details_open {
                        "Click to hide the details"
                    } else {
                        "Click to keep the details open"
                    })
                    .size(theme::FONT_CAPTION)
                    .color(theme::FAINT),
                );
            });
        }
    }

    /// The sources: domains ranked by use, each opening to its URLs.
    fn sources_ui(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        trail: &ResearchTrail,
        prefs: &ResearchPrefs,
    ) {
        let inner = rect.shrink2(vec2(theme::PAD - 2.0, 0.0));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("research_sources")
                .max_rect(inner),
        );
        child.set_clip_rect(rect.intersect(ui.clip_rect()));
        let mut toggle: Option<String> = None;
        let mut open_url: Option<String> = None;
        egui::ScrollArea::vertical()
            .id_salt("research_sources_scroll")
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(6.0);
                for s in &trail.sources {
                    let open = self.open_sources.contains(&s.domain);
                    let w = ui.available_width();
                    let (row, resp) = ui.allocate_exact_size(vec2(w, SOURCE_H), Sense::click());
                    let resp = resp.on_hover_text(if open {
                        "Hide its pages"
                    } else {
                        "Show its pages"
                    });
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(egui::Role::Button, true, open, &s.domain)
                    });
                    if resp.clicked() {
                        toggle = Some(s.domain.clone());
                    }
                    if ui.is_rect_visible(row) {
                        let p = ui.painter_at(row);
                        if resp.hovered() {
                            p.rect_filled(row, CornerRadius::same(6), theme::SURFACE_2);
                        }
                        let cy = row.center().y;
                        p.text(
                            pos2(row.min.x + 8.0, cy),
                            egui::Align2::CENTER_CENTER,
                            if open {
                                theme::icon::CARET_DOWN
                            } else {
                                theme::icon::CARET_RIGHT
                            },
                            FontId::proportional(12.0),
                            *theme::FAINT,
                        );
                        let mut parts = Vec::new();
                        if s.reads > 0 {
                            parts.push(format!("{} read", s.reads));
                        }
                        if s.results > 0 {
                            parts.push(count(s.results, "result", "results"));
                        }
                        let stats = parts.join(" \u{b7} ");
                        let sg = p.layout_no_wrap(stats, theme::caption(), *theme::FAINT);
                        let sx = row.max.x - 8.0 - sg.size().x;
                        let dx = row.min.x + 18.0;
                        let fits = sx - dx > 90.0;
                        if fits {
                            p.galley(pos2(sx, cy - sg.size().y / 2.0), sg, *theme::FAINT);
                        }
                        let room = if fits {
                            sx - dx - 8.0
                        } else {
                            row.max.x - dx - 8.0
                        };
                        let icon = prefs.opened_icon(&s.domain, s.reads > 0);
                        if let Some(pill) = site_pill(&p, &s.domain, theme::small(), room) {
                            paint_site_pill(&p, pos2(dx, cy), &s.domain, pill, icon, *theme::TEXT);
                        } else {
                            paint_badge(&p, pos2(dx + 9.0, cy), 18.0, &s.domain, icon);
                        }
                    }
                    if open {
                        for u in &s.urls {
                            let (r, resp) = ui.allocate_exact_size(
                                vec2(ui.available_width(), SOURCE_URL_H),
                                Sense::click(),
                            );
                            let label = if u.title.is_empty() {
                                let p = url_path(&u.url);
                                if p.is_empty() {
                                    u.url.clone()
                                } else {
                                    p.to_owned()
                                }
                            } else {
                                u.title.clone()
                            };
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::Role::Link, true, &label)
                            });
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            let resp = resp.on_hover_text(&u.url);
                            if resp.clicked() && openable(&u.url) {
                                open_url = Some(u.url.clone());
                            }
                            if !ui.is_rect_visible(r) {
                                continue;
                            }
                            let p = ui.painter_at(r);
                            if resp.hovered() {
                                p.rect_filled(
                                    Rect::from_min_max(
                                        pos2(r.min.x + 18.0, r.min.y),
                                        pos2(r.max.x - 8.0, r.max.y),
                                    ),
                                    CornerRadius::same(4),
                                    theme::SURFACE_2,
                                );
                            }
                            let cy = r.center().y;
                            let x = r.min.x + 32.0;
                            if u.read {
                                activity::paint_check(&p, pos2(x - 4.0, cy), *theme::OK);
                            } else {
                                p.circle_filled(pos2(x - 4.0, cy), 2.0, theme::FAINT_DECOR);
                            }
                            let g = one_line(
                                &p,
                                label,
                                theme::small(),
                                if u.read { *theme::TEXT } else { *theme::DIM },
                                r.max.x - x - 16.0,
                            );
                            p.galley(pos2(x + 8.0, cy - g.size().y / 2.0), g, *theme::TEXT);
                        }
                        ui.add_space(4.0);
                    }
                }
                let more = (trail.rollup.sources as usize).saturating_sub(trail.sources.len());
                if more > 0 {
                    ui.add_space(4.0);
                    caption_row(ui, &format!("{more} more sources not shown"), *theme::FAINT);
                }
                ui.add_space(6.0);
            });
        if let Some(d) = toggle
            && !self.open_sources.remove(&d)
        {
            if self.open_sources.len() >= MAX_TOGGLES {
                self.open_sources.clear();
            }
            self.open_sources.insert(d);
        }
        if let Some(url) = open_url {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    }
}

/// What drawing the cards needs and asks for.
struct CardEnv {
    now: Instant,
    clock_ms: u64,
    time_s: f64,
    /// Not a replay: running steps spin and tick.
    live: bool,
    reduce: bool,
    scope: egui::Id,
    /// The card to scroll to.
    jump: Option<u64>,
    spinning: bool,
    ticking: bool,
    open_url: Option<String>,
    fold: Option<(u64, Fold)>,
    /// The jump's card was scrolled to.
    jumped: bool,
    prefs: ResearchPrefs,
}

/// The accessible label of a step's card: its line, and for a failed one the error ("Couldn't
/// read docs.rs: Not found (Request failed with status code 404)" with plain-English errors).
fn step_label(step: &Step, friendly: bool) -> String {
    let mut s = step.line();
    let error = step
        .error
        .as_deref()
        .filter(|_| step.status == StepStatus::Failed);
    match (friendly.then(|| step.failure()).flatten(), error) {
        (Some(f), Some(e)) => s.push_str(&format!(": {} ({})", f.label(), e.trim())),
        (Some(f), None) => s.push_str(&format!(": {}", f.label())),
        (None, Some(e)) => {
            s.push_str(": ");
            s.push_str(e);
        }
        (None, None) => {}
    }
    s
}

/// The raw details of a step, one per line: its status code, size and redirect ("HTTP 404 ·
/// 34 KB"), the exact error, the full URL of a page. `""` when there are none.
fn raw_details(step: &Step) -> String {
    let mut lines = Vec::new();
    let mut meta = Vec::new();
    if let Some(c) = step.code() {
        meta.push(format!("HTTP {c}"));
    }
    if let Some(b) = step.bytes() {
        meta.push(size_text(b));
    }
    if let Some(to) = step.redirect_to() {
        meta.push(format!("redirects to {to}"));
    }
    if step.truncated() {
        meta.push("answer cut".to_owned());
    }
    if !meta.is_empty() {
        lines.push(meta.join(" \u{b7} "));
    }
    if let Some(e) = step
        .error
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        && step.status == StepStatus::Failed
    {
        lines.push(e.to_owned());
    }
    if step.kind != StepKind::Search && openable(&step.target) {
        lines.push(step.target.trim().to_owned());
    }
    lines.join("\n")
}

/// Paints a failure's tag right-aligned at `right` (not left of `min_x`). Returns its rect, or
/// `None` when it does not fit.
fn failure_tag(
    p: &egui::Painter,
    right: f32,
    cy: f32,
    f: Failure,
    color: Color32,
    min_x: f32,
) -> Option<Rect> {
    let g = p.layout_no_wrap(
        f.label().to_owned(),
        FontId::new(theme::FONT_CAPTION, egui::FontFamily::Name("medium".into())),
        color,
    );
    let w = g.size().x + 12.0;
    if right - w < min_x {
        return None;
    }
    let r = Rect::from_min_size(
        pos2(right - w, cy - theme::CHIP_H / 2.0),
        vec2(w, theme::CHIP_H),
    );
    p.rect_filled(
        r,
        CornerRadius::same(theme::CHIP_ROUNDING),
        theme::tint(color, theme::TINT_CHIP),
    );
    p.galley(r.center() - g.size() / 2.0, g, color);
    Some(r)
}

/// A page read's status code, size and redirect: "200 · 47 KB", "→ example.com". `""` when
/// none are known.
fn read_meta(step: &Step) -> String {
    let mut parts = Vec::new();
    // A failed read says why above; its status code would only repeat it.
    if let Some(c) = step.code().filter(|_| step.status != StepStatus::Failed) {
        parts.push(c.to_string());
    }
    if let Some(b) = step.bytes() {
        parts.push(size_text(b));
    }
    if let Some(to) = step.redirect_to() {
        let d = glassbox_core::research::domain(to);
        parts.push(format!(
            "redirects to {}",
            if d.is_empty() { to.to_owned() } else { d }
        ));
    }
    if step.truncated() {
        parts.push("answer cut".to_owned());
    }
    parts.join(" \u{b7} ")
}

/// A caption line in the list.
fn caption_row(ui: &mut egui::Ui, text: &str, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    if ui.is_rect_visible(r) {
        let p = ui.painter_at(r);
        let g = one_line(
            &p,
            text.to_owned(),
            theme::caption(),
            color,
            r.width() - 8.0,
        );
        p.galley(
            pos2(r.min.x + 4.0, r.center().y - g.size().y / 2.0),
            g,
            color,
        );
    }
}

/// The badge over a run of steps by one agent: the subagent's type and its task, or Claude
/// (the main thread) after a subagent.
fn agent_row(ui: &mut egui::Ui, step: &Step) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), AGENT_H), Sense::hover());
    let (kind, desc) = match &step.agent {
        Some(a) => (
            a.agent_type
                .clone()
                .unwrap_or_else(|| "subagent".to_owned()),
            a.description.clone().unwrap_or_default(),
        ),
        None => ("Claude".to_owned(), String::new()),
    };
    resp.widget_info(|| {
        let label = if desc.is_empty() {
            kind.clone()
        } else {
            format!("{kind}: {desc}")
        };
        egui::WidgetInfo::labeled(egui::Role::Label, true, label)
    });
    if !ui.is_rect_visible(r) {
        return;
    }
    let p = ui.painter_at(r);
    let cy = r.center().y + 1.0;
    let (glyph, color) = if step.agent.is_some() {
        (theme::icon::ROBOT, *theme::AGENT)
    } else {
        (theme::icon::SPARKLE, *theme::INFO)
    };
    let label_g = p.layout_no_wrap(kind, theme::caption(), color);
    let chip = Rect::from_min_size(
        pos2(r.min.x + 2.0, cy - 9.0),
        vec2(label_g.size().x + 30.0, 18.0),
    );
    p.rect_filled(
        chip,
        CornerRadius::same(9),
        theme::tint(color, theme::TINT_CHIP),
    );
    p.text(
        pos2(chip.min.x + 11.0, cy),
        egui::Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(12.0),
        color,
    );
    p.galley(
        pos2(chip.min.x + 21.0, cy - label_g.size().y / 2.0),
        label_g,
        color,
    );
    if !desc.is_empty() {
        let room = r.max.x - chip.max.x - 12.0;
        if room > 24.0 {
            let g = one_line(&p, desc, theme::small(), *theme::DIM, room);
            p.galley(
                pos2(chip.max.x + 8.0, cy - g.size().y / 2.0),
                g,
                *theme::DIM,
            );
        }
    }
}

/// A Read or Visit card's title: the page's site pill then its path, a link to it. `None` when
/// the step has no URL (a browser read the page it was on).
fn url_title(
    p: &egui::Painter,
    ui: &egui::Ui,
    left_center: egui::Pos2,
    room: f32,
    url: &str,
    env: &mut CardEnv,
    id: (u64, usize),
) -> Option<()> {
    let site = sites::site(url);
    let pill = site_pill(p, &site, theme::small(), room);
    let Some(pill) = pill else {
        if url.trim().is_empty() {
            return None;
        }
        let g = one_line(p, url.trim().to_owned(), theme::label(), *theme::TEXT, room);
        p.galley(left_center - vec2(0.0, g.size().y / 2.0), g, *theme::TEXT);
        return Some(());
    };
    let dw = pill.width;
    let x = left_center.x;
    let cy = left_center.y;
    let path = path_after_site(url, &site);
    let path_room = room - dw - 6.0;
    let pg = (!path.is_empty() && path_room > 60.0).then(|| {
        let fitted = activity::fit_summary(p, "WebFetch", path, &theme::small(), path_room);
        one_line(p, fitted, theme::small(), *theme::FAINT, path_room)
    });
    let total = dw + pg.as_ref().map_or(0.0, |g| 6.0 + g.size().x);
    let hit = Rect::from_min_size(pos2(x, cy - 10.0), vec2(total, 20.0));
    let resp = ui.interact(hit, env.scope.with(("research_url", id)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, url));
    let hovered = resp.hovered();
    let text_c = if hovered { *theme::INFO } else { *theme::TEXT };
    let icon = env.prefs.icon(&site);
    paint_site_pill(p, pos2(x, cy), &site, pill, icon, text_c);
    if let Some(g) = pg {
        let c = if hovered { *theme::INFO } else { *theme::FAINT };
        p.galley_with_override_text_color(pos2(x + dw + 6.0, cy - g.size().y / 2.0), g, c);
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.on_hover_text(url).clicked() && openable(url) {
        env.open_url = Some(url.to_owned());
    }
    Some(())
}

/// One search result: the title, the site's pill and a check when opened (the badge alone
/// when the pill does not fit).
fn link_row(
    ui: &egui::Ui,
    p: &egui::Painter,
    row: Rect,
    link: &glassbox_core::event::WebLink,
    opened: bool,
    env: &mut CardEnv,
    id: (u64, usize),
) {
    let resp = ui.interact(row, env.scope.with(("research_link", id)), Sense::click());
    let title = if link.title.trim().is_empty() {
        link.url.clone()
    } else {
        link.title.trim().to_owned()
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &title));
    if resp.hovered() {
        p.rect_filled(row, CornerRadius::same(5), theme::SURFACE_3);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let cy = row.center().y;
    let site = sites::site(&link.url);
    let mut right = row.max.x - 6.0;
    if opened {
        activity::paint_check(p, pos2(right - 6.0, cy), *theme::OK);
        right -= 18.0;
    }
    let x = row.min.x + 8.0;
    let room = (right - x).max(0.0);
    let icon = (!site.is_empty())
        .then(|| env.prefs.opened_icon(&site, opened))
        .flatten();
    let title_room = match site_pill(p, &site, theme::caption(), room * 0.45) {
        Some(pill) => {
            let w = pill.width;
            paint_site_pill(p, pos2(right - w, cy), &site, pill, icon, *theme::DIM);
            room - w - 8.0
        }
        None if !site.is_empty() && room > 80.0 => {
            paint_badge(p, pos2(right - 8.0, cy), 16.0, &site, icon);
            room - 24.0
        }
        None => room,
    };
    let color = if opened { *theme::TEXT } else { *theme::DIM };
    let g = one_line(p, title, theme::small(), color, title_room);
    p.galley(pos2(x, cy - g.size().y / 2.0), g, color);
    let tip = if opened {
        format!("{}\nOpened later in the research", link.url)
    } else {
        link.url.clone()
    };
    if resp.on_hover_text(tip).clicked() && openable(&link.url) {
        env.open_url = Some(link.url.clone());
    }
}

/// A small "Show more" style link at `at` (top-left). True when clicked.
fn toggle_link(
    ui: &egui::Ui,
    p: &egui::Painter,
    at: egui::Pos2,
    label: &str,
    scope: egui::Id,
    id: (u64, &str),
) -> bool {
    let g = p.layout_no_wrap(label.to_owned(), theme::caption(), *theme::INFO);
    let r = Rect::from_min_size(at, vec2(g.size().x + 8.0, TOGGLE_H));
    let resp = ui.interact(r, scope.with(("research_toggle", id)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let c = if resp.hovered() {
        *theme::TEXT
    } else {
        *theme::INFO
    };
    p.galley(pos2(r.min.x, r.center().y - g.size().y / 2.0), g, c);
    resp.clicked()
}

/// What the live line says when nothing runs: the latest step that ended (with a check, or a
/// cross when it failed), and that step. A step whose end never came is skipped: it is not
/// running, and saying it is would be wrong. `None` when no step ended.
fn ended_line(trail: &ResearchTrail) -> Option<(String, &Step)> {
    trail
        .steps
        .iter()
        .rev()
        .find(|s| s.status != StepStatus::Running)
        .map(|s| (s.line(), s))
}

/// The live line on top of the panel: a spinner and the running step ("Searching "…"…"), or the
/// latest step that ended, then the chat's name (`chat`, where several are shown) and the
/// counts as chips (beside it when they fit, else under it). With plain-English errors
/// (`friendly`), a failed step's line ends with its failure ("Couldn't read docs.rs · Not
/// found"). Returns its height.
#[allow(clippy::too_many_arguments)]
fn live_strip(
    ui: &egui::Ui,
    content: Rect,
    trail: &ResearchTrail,
    chat: Option<&str>,
    clock_ms: u64,
    live: bool,
    friendly: bool,
    fx: &mut FrameCtx,
) -> f32 {
    let p = ui.painter_at(content);
    let inner = content.shrink2(vec2(theme::PAD + 2.0, 0.0));
    let current = trail.current_at(clock_ms);
    let ended = ended_line(trail);
    let failed = current.is_none()
        && ended
            .as_ref()
            .is_some_and(|(_, s)| s.status == StepStatus::Failed);
    let line = match (current, &ended) {
        (Some(s), _) => s.line(),
        (None, Some((l, s))) => match s.failure().filter(|_| friendly && failed) {
            Some(f) => format!("{l} \u{b7} {}", f.label()),
            None => l.clone(),
        },
        (None, None) => "No step has finished".to_owned(),
    };
    let r = &trail.rollup;
    let pages = r.reads + r.visits;
    let mut chips: Vec<(String, Color32)> = Vec::new();
    if let Some(name) = chat {
        chips.push((name.to_owned(), *theme::DIM));
    }
    if r.searches > 0 {
        chips.push((count(r.searches, "search", "searches"), *theme::INFO));
    }
    if pages > 0 {
        chips.push((count(pages, "page", "pages"), *theme::SCENE));
    }
    if r.sources > 0 {
        chips.push((count(r.sources, "source", "sources"), *theme::DIM));
    }
    if r.failed > 0 {
        chips.push((format!("{} failed", r.failed), *theme::ERR));
    }
    let chip_w = |t: &str| {
        p.layout_no_wrap(
            t.to_owned(),
            FontId::new(theme::FONT_CAPTION, egui::FontFamily::Name("medium".into())),
            *theme::TEXT,
        )
        .size()
        .x + 12.0
    };
    let widths: Vec<f32> = chips.iter().map(|(t, _)| chip_w(t)).collect();
    let chips_w = widths.iter().sum::<f32>() + 6.0 * widths.len().saturating_sub(1) as f32;
    let lead = 22.0;
    let line_w = p
        .layout_no_wrap(line.clone(), theme::label(), *theme::TEXT)
        .size()
        .x;
    let beside = lead + line_w.min(260.0) + 16.0 + chips_w <= inner.width();
    let two_rows = !beside && content.height() >= 150.0 && !chips.is_empty();
    let h = if two_rows {
        LIVE_ROW_H + CHIP_ROW_H
    } else {
        LIVE_ROW_H
    }
    .min(content.height());
    let strip = Rect::from_min_size(content.min, vec2(content.width(), h));
    // Accessible: the line and the counts.
    let resp = ui.interact(
        strip,
        crate::view::scope(ui).with("research_live"),
        Sense::hover(),
    );
    resp.widget_info(|| {
        let mut s = line.clone();
        if let Some(name) = chat {
            s.push_str(" \u{b7} in ");
            s.push_str(name);
        }
        let counts = rollup_text(r);
        if !counts.is_empty() {
            s.push_str(" \u{b7} ");
            s.push_str(&counts);
        }
        egui::WidgetInfo::labeled(egui::Role::Label, true, s)
    });
    let cy = content.min.y + LIVE_ROW_H / 2.0;
    let x = inner.min.x;
    if current.is_some() {
        let t = if fx.reduce_motion || !live {
            0.0
        } else {
            fx.time_s
        };
        activity::paint_spinner(&p, pos2(x + 6.0, cy), 5.5, t, *theme::ACCENT);
        if !fx.reduce_motion && live {
            fx.clock.want_in(Duration::ZERO, Class::Indicator);
        }
    } else if failed {
        activity::paint_cross(&p, pos2(x + 6.0, cy), *theme::ERR);
    } else if ended.is_some() {
        theme::state_glyph(
            &p,
            pos2(x + 6.0, cy),
            6.0,
            theme::StateGlyph::Check,
            *theme::FAINT_DECOR,
        );
    }
    let chips_x = if beside {
        inner.max.x - chips_w
    } else {
        inner.min.x
    };
    let line_room = if beside {
        chips_x - (x + lead) - 12.0
    } else {
        inner.max.x - (x + lead)
    };
    let (font, color) = if current.is_some() {
        (theme::label(), *theme::TEXT)
    } else {
        (theme::body(), *theme::DIM)
    };
    let g = one_line(&p, line, font, color, line_room.max(8.0));
    p.galley(pos2(x + lead, cy - g.size().y / 2.0), g, color);
    if beside || two_rows {
        let ccy = if beside {
            cy
        } else {
            content.min.y + LIVE_ROW_H + CHIP_ROW_H / 2.0 - 6.0
        };
        let mut cx = chips_x;
        for ((t, c), w) in chips.iter().zip(&widths) {
            theme::chip(&p, pos2(cx, ccy), t, *c, theme::tint(*c, theme::TINT_CHIP));
            cx += w + 6.0;
        }
    }
    theme::hairline_below(&p, strip, fx.opacity);
    h + 2.0
}

/// The floating "↓ 3 new · Resume" pill at the bottom of `area`. True when clicked.
fn resume_pill(ui: &egui::Ui, area: Rect, id: egui::Id, text: &str) -> bool {
    let p = ui.painter_at(area);
    let g = p.layout_no_wrap(text.to_owned(), theme::small(), *theme::TEXT);
    let w = (g.size().x + 24.0).min(area.width() - 8.0);
    if w < 40.0 || area.height() < PILL_H + 16.0 {
        return false;
    }
    let r = Rect::from_center_size(
        pos2(area.center().x, area.max.y - 8.0 - PILL_H / 2.0),
        vec2(w, PILL_H),
    );
    let resp = ui.interact(r, id, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    let resp = resp.on_hover_text("Back to the newest step");
    let radius = CornerRadius::same(theme::PILL_ROUNDING);
    p.add(theme::ELEV_RAISED.as_shape(r, radius));
    p.rect(
        r,
        radius,
        if resp.hovered() {
            theme::BORDER_STRONG
        } else {
            theme::SURFACE_3
        },
        Stroke::new(1.0, theme::BORDER_STRONG),
        egui::StrokeKind::Inside,
    );
    let g = one_line(
        &p,
        text.to_owned(),
        theme::small(),
        *theme::TEXT,
        r.width() - 16.0,
    );
    p.galley(r.center() - g.size() / 2.0, g, *theme::TEXT);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use glassbox_core::model::Model;
    use glassbox_core::normalize::Normalizer;
    use glassbox_core::protocol::{Envelope, Source};
    use serde_json::{Value, json};

    use super::*;

    const S: &str = "chat-research";

    /// Hook payloads through the real normaliser into a model.
    struct Feed {
        n: Normalizer,
        m: Model,
        ts: u64,
    }

    impl Feed {
        fn new() -> Self {
            Self {
                n: Normalizer::new(),
                m: Model::new(5_000),
                ts: 1_000_000,
            }
        }

        fn hook(&mut self, session: &str, event: &str, extra: Value) {
            self.ts += 1_000;
            let mut p = json!({"session_id": session, "hook_event_name": event, "cwd": "/w"});
            for (k, v) in extra.as_object().expect("object") {
                p[k] = v.clone();
            }
            let mut env = Envelope::new(Source::Hook, p);
            env.ts_ms = self.ts;
            for e in self.n.normalize(&env) {
                self.m.push(e);
            }
        }

        fn search(&mut self, session: &str, id: &str, q: &str, urls: &[&str], end: bool) {
            let input = json!({"query": q});
            // A search ended here that was started before has no start of its own.
            if self.m.tool(id).is_none() {
                self.hook(
                    session,
                    "PreToolUse",
                    json!({"tool_name": "WebSearch", "tool_input": input, "tool_use_id": id}),
                );
            }
            if end {
                let links: Vec<Value> = urls
                    .iter()
                    .map(|u| json!({"title": format!("About {u}"), "url": u}))
                    .collect();
                self.hook(
                    session,
                    "PostToolUse",
                    json!({"tool_name": "WebSearch", "tool_input": input, "tool_use_id": id,
                           "tool_response": {"query": q, "durationSeconds": 1.5,
                               "results": [{"tool_use_id": "x", "content": links}, "A summary."]}}),
                );
            }
        }

        fn fetch(&mut self, id: &str, url: &str, code: u16) {
            let input = json!({"url": url, "prompt": "What does it say?"});
            self.hook(
                S,
                "PreToolUse",
                json!({"tool_name": "WebFetch", "tool_input": input, "tool_use_id": id}),
            );
            self.hook(
                S,
                "PostToolUse",
                json!({"tool_name": "WebFetch", "tool_input": input, "tool_use_id": id,
                       "tool_response": {"url": url, "code": code, "codeText": "OK",
                           "bytes": 34_816, "durationMs": 900, "result": "It says **yes**."}}),
            );
        }
        /// A page fetch that failed with `error` (`PostToolUseFailure`).
        fn fail_fetch(&mut self, id: &str, url: &str, error: &str) {
            let input = json!({"url": url, "prompt": "What does it say?"});
            self.hook(
                S,
                "PreToolUse",
                json!({"tool_name": "WebFetch", "tool_input": input, "tool_use_id": id}),
            );
            self.hook(
                S,
                "PostToolUseFailure",
                json!({"tool_name": "WebFetch", "tool_input": input, "tool_use_id": id,
                       "error": error}),
            );
        }
    }

    #[test]
    fn research_line_says_what_runs_then_what_ran_recently() {
        let mut f = Feed::new();
        f.search(S, "s1", "egui viewports", &[], false);
        let t = glassbox_core::research::trail(&f.m, &SessionKey::new(S));
        let now = f.ts + 500;
        assert_eq!(
            research_line(&t, now).as_deref(),
            Some("Searching \"egui viewports\"\u{2026}")
        );
        f.search(S, "s1", "egui viewports", &["https://docs.rs/egui"], true);
        let t = glassbox_core::research::trail(&f.m, &SessionKey::new(S));
        assert_eq!(
            research_line(&t, f.ts + 1_000).as_deref(),
            Some("Searched \"egui viewports\"")
        );
        assert_eq!(research_line(&t, f.ts + RECENT_MS + 1), None);
        assert_eq!(research_line(&ResearchTrail::default(), now), None);
    }

    #[test]
    fn rollup_and_sizes_read_plainly() {
        let r = Rollup {
            searches: 1,
            reads: 3,
            visits: 1,
            sources: 9,
            ..Rollup::default()
        };
        assert_eq!(rollup_text(&r), "1 search \u{b7} 4 pages \u{b7} 9 sources");
        assert_eq!(rollup_text(&Rollup::default()), "");
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(34_816), "34 KB");
        assert_eq!(size_text(5 * 1024 * 1024 / 2), "2.5 MB");
    }

    #[test]
    fn feed_chips_count_results_and_show_status() {
        let mut f = Feed::new();
        f.search(
            S,
            "s1",
            "q",
            &["https://a.example.com/1", "https://b.example.com/2"],
            true,
        );
        f.fetch("f1", "https://a.example.com/1", 200);
        f.fetch("f2", "https://b.example.com/gone", 404);
        f.fail_fetch(
            "f3",
            "https://nosuch.example/",
            "getaddrinfo ENOTFOUND nosuch.example",
        );
        let chip = |m: &Model, id: &str, friendly: bool| {
            feed_chip(m.tool(id).expect("call"), friendly).map(|c| (c.text, c.failed))
        };
        let short =
            |m: &Model, id: &str| feed_chip(m.tool(id).expect("call"), false).and_then(|c| c.short);
        let raw = |m: &Model, id: &str, friendly: bool| {
            feed_chip(m.tool(id).expect("call"), friendly).and_then(|c| c.raw)
        };
        for friendly in [false, true] {
            assert_eq!(
                chip(&f.m, "s1", friendly),
                Some(("2 results".to_owned(), false))
            );
            assert_eq!(
                chip(&f.m, "f1", friendly),
                Some(("200 \u{b7} 34 KB".to_owned(), false))
            );
            assert_eq!(
                raw(&f.m, "f1", friendly),
                None,
                "a success has no raw details"
            );
        }
        // Raw: the status code, or "failed".
        assert_eq!(chip(&f.m, "f2", false), Some(("404".to_owned(), true)));
        assert_eq!(chip(&f.m, "f3", false), Some(("failed".to_owned(), true)));
        assert_eq!(raw(&f.m, "f2", false), None);
        // Plain English, as the Research panel names them, with the raw text in the hover.
        assert_eq!(chip(&f.m, "f2", true), Some(("Not found".to_owned(), true)));
        assert_eq!(
            raw(&f.m, "f2", true).as_deref(),
            Some("The page is not there.\nHTTP 404 OK")
        );
        assert_eq!(
            chip(&f.m, "f3", true),
            Some(("Couldn't reach".to_owned(), true))
        );
        let hover = raw(&f.m, "f3", true).expect("hover");
        assert!(
            hover.ends_with("getaddrinfo ENOTFOUND nosuch.example"),
            "{hover}"
        );
        // Tight rows: a read keeps its status code; a count and a failure have no shorter form.
        assert_eq!(short(&f.m, "f1").as_deref(), Some("200"));
        assert_eq!(short(&f.m, "s1"), None);
        assert_eq!(short(&f.m, "f2"), None);
        // Still running: no chip yet.
        f.search(S, "s2", "more", &[], false);
        assert!(chip(&f.m, "s2", true).is_none());
    }

    #[test]
    fn badges_use_the_site_name() {
        assert_eq!(badge_of("developer.mozilla.org").0, 'M');
        assert_eq!(badge_of("mozilla.org"), badge_of("developer.mozilla.org"));
        assert_eq!(badge_of("github.com/emilk"), badge_of("github.com"));
        // Shared hosts: each site under them is its own.
        assert_eq!(badge_of("someone.github.io").0, 'S');
        assert_eq!(badge_of("docs.example.org").0, 'D');
        assert_eq!(
            path_after_site("https://github.com/emilk/egui/issues", "github.com/emilk"),
            "/egui/issues"
        );
        assert_eq!(
            path_after_site("https://github.com/Emilk/", "github.com/emilk"),
            ""
        );
        assert_eq!(
            path_after_site("https://github.com/emilkx/y", "github.com/emilk"),
            "/emilkx/y"
        );
        assert_eq!(
            path_after_site("https://git.sr.ht/~me/repo", "sr.ht/me"),
            "/repo"
        );
        assert_eq!(path_after_site("https://docs.rs/egui", "docs.rs"), "/egui");
        assert_eq!(url_path("https://docs.rs/egui/latest/"), "/egui/latest/");
        assert_eq!(url_path("https://docs.rs/"), "");
        assert_eq!(url_path("docs.rs"), "");
    }

    #[test]
    fn view_follows_the_researching_chat_and_lands_new_steps() {
        let mut f = Feed::new();
        f.search("other", "o1", "something else", &[], true);
        f.search(S, "s1", "first", &["https://a.example.com/x"], true);
        let mut v = ResearchView::default();
        let now = Instant::now();
        // Every session shown: the one that researched last.
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new(S)));
        assert_eq!(v.trail().steps.len(), 1);
        assert!(v.arrivals.is_empty(), "the first sight lands nothing");
        let sig = v.signature();
        // Unchanged model: the same trail, the same signature.
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(v.signature(), sig);
        // A new step lands, and changes the signature; scrolled away, it counts as unseen.
        v.at_bottom = false;
        f.fetch("f1", "https://a.example.com/x", 200);
        v.refresh(&f.m, None, None, None, now);
        assert_ne!(v.signature(), sig);
        assert_eq!(v.arrivals.len(), 1);
        assert_eq!(v.unseen, 1);
        // Another chat's trail: nothing lands, nothing unseen.
        v.refresh(&f.m, Some(&SessionKey::new("other")), None, None, now);
        assert_eq!(v.trail().steps.len(), 1);
        assert!(v.arrivals.is_empty());
        assert_eq!(v.unseen, 0);
        // A chat without research: the empty trail.
        v.refresh(&f.m, Some(&SessionKey::new("quiet")), None, None, now);
        assert!(v.trail().is_empty());
    }

    #[test]
    fn the_every_chat_view_follows_chats_still_shown_that_research() {
        let mut f = Feed::new();
        f.search(S, "s1", "first", &["https://a.example.com/x"], true);
        f.search("gone", "g1", "private", &[], true);
        let mut v = ResearchView::default();
        let now = Instant::now();
        // The newest research is a chat turned off: not shown.
        let shown: HashSet<SessionKey> = [SessionKey::new(S)].into();
        v.refresh(&f.m, None, Some(&shown), None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new(S)));
        // Clicks and screenshots in a browser make no step: they do not take the panel over.
        let click = json!({"action": "left_click", "coordinate": [1, 2]});
        f.hook(
            "clicker",
            "PreToolUse",
            json!({"tool_name": "mcp__Claude_Browser__computer", "tool_input": click,
                   "tool_use_id": "c1"}),
        );
        f.hook(
            "clicker",
            "PostToolUse",
            json!({"tool_name": "mcp__Claude_Browser__computer", "tool_input": click,
                   "tool_use_id": "c1", "tool_response": "Clicked"}),
        );
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(
            v.trail().session.as_ref(),
            Some(&SessionKey::new("gone")),
            "all chats: the newest real research"
        );
        v.refresh(&f.m, None, Some(&shown), None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new(S)));
        // A chip of a chat no longer shown does not keep it.
        v.show_step("g1".to_owned());
        v.refresh(&f.m, None, Some(&shown), None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new(S)));
    }

    #[test]
    fn a_replaced_model_lands_nothing_as_new() {
        let mut f = Feed::new();
        f.search(S, "s1", "live", &[], true);
        let mut v = ResearchView::default();
        let now = Instant::now();
        let key = SessionKey::new(S);
        v.refresh(&f.m, Some(&key), None, None, now);
        v.at_bottom = false;
        // The chat's history arrives: a model with earlier steps too, under the same chat.
        let mut history = Feed::new();
        for k in 0..5 {
            history.search(S, &format!("h{k}"), "older", &[], true);
        }
        history.search(S, "s1", "live", &[], true);
        v.model_replaced();
        v.refresh(&history.m, Some(&key), None, None, now);
        assert_eq!(v.trail().steps.len(), 6);
        assert!(v.arrivals.is_empty(), "history does not land as new");
        assert_eq!(v.unseen, 0);
        // A step after it does.
        history.search(S, "s2", "newer", &[], true);
        v.refresh(&history.m, Some(&key), None, None, now);
        assert_eq!(v.arrivals.len(), 1);
        assert_eq!(v.unseen, 1);
    }

    #[test]
    fn a_chip_shows_its_own_chat_in_the_every_chat_view() {
        let mut f = Feed::new();
        f.search(S, "s1", "first", &["https://a.example.com/x"], true);
        f.fetch("f1", "https://a.example.com/x", 404);
        f.search("other", "o1", "something else", &[], true);
        let mut v = ResearchView::default();
        let now = Instant::now();
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new("other")));
        // A chip of the first chat: its trail, at the step.
        v.show_step("f1".to_owned());
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new(S)));
        assert!(v.trail().step_of("f1").is_some());
        assert_eq!(v.jump.as_deref(), Some("f1"));
        // It stays while nothing newer comes, even as the other chat's call ends.
        f.search("other", "o2", "more", &[], false);
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(
            v.trail().session.as_ref(),
            Some(&SessionKey::new("other")),
            "newer research elsewhere unpins"
        );
        // Pinned again, then the view picks a chat: the pin is gone for good.
        v.show_step("f1".to_owned());
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new(S)));
        v.refresh(&f.m, Some(&SessionKey::new("other")), None, None, now);
        v.refresh(&f.m, None, None, None, now);
        assert_eq!(v.trail().session.as_ref(), Some(&SessionKey::new("other")));
        // Several chats: the live line names the one shown.
        assert_eq!(v.chat.as_deref(), Some("w"));
    }

    #[test]
    fn live_line_says_how_the_last_step_ended() {
        let mut f = Feed::new();
        f.search(S, "s1", "first", &["https://a.example.com/x"], true);
        f.fetch("f1", "https://a.example.com/x", 404);
        let t = glassbox_core::research::trail(&f.m, &SessionKey::new(S));
        let (line, step) = ended_line(&t).expect("a step ended");
        assert_eq!(line, "Couldn't read a.example.com");
        assert_eq!(step.status, StepStatus::Failed);
        assert_eq!(step.failure(), Some(Failure::NotFound));
        assert_eq!(
            step_label(step, true),
            "Couldn't read a.example.com: Not found (HTTP 404 OK)"
        );
        assert_eq!(
            step_label(step, false),
            "Couldn't read a.example.com: HTTP 404 OK"
        );
        assert_eq!(
            raw_details(step),
            "HTTP 404 \u{b7} 34 KB\nHTTP 404 OK\nhttps://a.example.com/x"
        );
        // A step whose end never came is passed over.
        f.search(S, "s2", "lost", &[], false);
        let t = glassbox_core::research::trail(&f.m, &SessionKey::new(S));
        assert_eq!(
            ended_line(&t).map(|(l, _)| l),
            Some("Couldn't read a.example.com".to_owned())
        );
    }

    #[test]
    fn hud_line_adds_counts_when_the_capsule_names_the_step() {
        let mut f = Feed::new();
        f.search(S, "s1", "first", &["https://a.example.com/x"], true);
        f.search(S, "s2", "second", &[], false);
        let mut v = ResearchView::default();
        let s = SessionKey::new(S);
        let now = f.ts + 100;
        let prefs = ResearchPrefs::default();
        let text = |v: &mut ResearchView, now: u64, call: Option<&str>| {
            v.hud_line(&f.m, &s, now, call, &prefs).map(|r| r.text)
        };
        assert_eq!(
            text(&mut v, now, Some("s2")).as_deref(),
            Some("So far: 2 searches \u{b7} 1 source")
        );
        assert_eq!(
            text(&mut v, now, Some("agent")).as_deref(),
            Some("Searching \"second\"\u{2026}")
        );
        assert_eq!(
            text(&mut v, now + glassbox_core::model::SPIN_LIMIT_MS, None),
            None
        );
    }

    #[test]
    fn hud_line_names_a_pages_site_as_a_pill() {
        let mut f = Feed::new();
        f.hook(
            S,
            "PreToolUse",
            json!({"tool_name": "WebFetch", "tool_use_id": "f1",
                   "tool_input": {"url": "https://github.com/emilk/egui/issues", "prompt": "?"}}),
        );
        let mut v = ResearchView::default();
        let r = v
            .hud_line(
                &f.m,
                &SessionKey::new(S),
                f.ts + 100,
                None,
                &ResearchPrefs::default(),
            )
            .expect("a running read");
        assert_eq!(r.text, "Reading");
        assert_eq!(r.site.as_deref(), Some("github.com/emilk"));
        assert_eq!(r.icon, None, "site icons are off");
    }

    /// Draws `v` once into a `w`×400 window at `now`.
    fn draw(v: &mut ResearchView, ctx: &egui::Context, w: f32, now: Instant, clock_ms: u64) {
        draw_as(v, ctx, w, now, clock_ms, true, true);
    }

    /// Draws the panel once (`live`: not a replay); returns the frame the clock was asked for.
    fn draw_as(
        v: &mut ResearchView,
        ctx: &egui::Context,
        w: f32,
        now: Instant,
        clock_ms: u64,
        live: bool,
        reduce_motion: bool,
    ) -> Option<(Instant, Class)> {
        let prefs = ResearchPrefs::default();
        draw_with(v, ctx, (w, now, clock_ms), live, reduce_motion, &prefs)
    }

    /// [`draw_as`] with `prefs`; `at` is the width, the instant and the clock.
    fn draw_with(
        v: &mut ResearchView,
        ctx: &egui::Context,
        at: (f32, Instant, u64),
        live: bool,
        reduce_motion: bool,
        prefs: &ResearchPrefs,
    ) -> Option<(Instant, Class)> {
        let (w, now, clock_ms) = at;
        let mut clock = motion::AnimClock::new(now, clock_ms);
        let mut actions = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(w, 400.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let mut fx = FrameCtx {
                now_ms: clock_ms,
                time_s: 0.0,
                clock: &mut clock,
                reduce_motion,
                last_event_at: None,
                density: crate::settings::Density::Comfortable,
                opacity: 1.0,
                selected: None,
                actions: &mut actions,
            };
            let rect = ui.max_rect();
            v.ui(ui, rect, Rect::NOTHING, clock_ms, live, prefs, &mut fx);
        });
        out.textures_delta.clear();
        clock.pending()
    }

    /// With site icons on, only sites the agent opened are asked for: a search result it only
    /// listed is never contacted, in the trail or in the sources list.
    #[test]
    fn icons_are_asked_only_for_sites_the_agent_opened() {
        struct NoFetch;
        impl crate::favicons::Fetch for NoFetch {
            fn fetch(&self, _host: &str) -> crate::favicons::Fetched {
                crate::favicons::Fetched::NoIcon
            }
        }
        let mut f = Feed::new();
        f.search(
            S,
            "s1",
            "egui",
            &["https://docs.rs/egui", "https://crates.io/crates/egui"],
            true,
        );
        f.fetch("f1", "https://docs.rs/egui", 200);
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let icons = Favicons::new(std::path::PathBuf::new(), Some(Arc::new(NoFetch)));
        icons.begin_frame(&ctx, true);
        let prefs = ResearchPrefs {
            friendly_errors: true,
            icons: Some(icons.clone()),
        };
        let mut v = ResearchView::default();
        let now = Instant::now();
        v.refresh(&f.m, None, None, None, now);
        for sources in [false, true] {
            v.sources = sources;
            draw_with(&mut v, &ctx, (600.0, now, f.ts + 500), true, true, &prefs);
        }
        assert_eq!(icons.asked(), ["docs.rs"]);
        // The search result's site is drawn (its pill is there), just without an icon request.
        let t = glassbox_core::research::trail(&f.m, &SessionKey::new(S));
        assert_eq!(t.sources.len(), 2, "both sites listed");
    }

    #[test]
    fn a_paused_replay_inside_a_running_step_asks_for_no_frames() {
        let mut f = Feed::new();
        f.search(S, "s1", "egui viewports", &[], false);
        let mut v = ResearchView::default();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let now = Instant::now();
        v.refresh(&f.m, None, None, None, now);
        let at = f.ts + 500;
        for reduce in [false, true] {
            // Live, the step spins (or, with Reduce Motion, its clock ticks).
            let live = draw_as(&mut v, &ctx, 600.0, now, at, true, reduce);
            assert!(live.is_some(), "reduce motion: {reduce}");
            // At the same moment of a replay, nothing moves.
            assert_eq!(draw_as(&mut v, &ctx, 600.0, now, at, false, reduce), None);
        }
    }

    #[test]
    fn a_jump_scrolls_to_its_card_and_flashes_it() {
        let mut f = Feed::new();
        for i in 0..30 {
            f.search(
                S,
                &format!("s{i}"),
                &format!("query {i}"),
                &["https://a.example.com/x"],
                true,
            );
        }
        let mut v = ResearchView::default();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let now = Instant::now();
        v.refresh(&f.m, None, None, None, now);
        for _ in 0..3 {
            draw(&mut v, &ctx, 600.0, now, f.ts);
        }
        let first = step_key(&v.trail().steps[0]);
        v.show_step("s0".to_owned());
        v.refresh(&f.m, None, None, None, now);
        for _ in 0..3 {
            draw(&mut v, &ctx, 600.0, now, f.ts);
        }
        assert!(v.jump.is_none(), "the jump was made");
        assert_eq!(v.flash.map(|(k, _)| k), Some(first), "its card flashes");
        assert!(!v.at_bottom, "scrolled up to the first card");
    }

    #[test]
    fn resizing_lays_out_only_the_cards_in_view() {
        let mut f = Feed::new();
        for i in 0..60 {
            f.search(
                S,
                &format!("s{i}"),
                &format!("query {i}"),
                &["https://a.example.com/x"],
                true,
            );
        }
        let mut v = ResearchView::default();
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let now = Instant::now();
        v.refresh(&f.m, None, None, None, now);
        for _ in 0..3 {
            draw(&mut v, &ctx, 600.0, now, f.ts);
        }
        let before: HashSet<u32> = v.md.iter().map(|(k, _)| k.width8).collect();
        // Another width: only the cards on screen lay their text out again.
        draw(&mut v, &ctx, 500.0, now, f.ts);
        let at_500 =
            v.md.iter()
                .filter(|(k, _)| !before.contains(&k.width8))
                .count();
        assert!(at_500 > 0, "the cards in view are laid out");
        assert!(at_500 < 20, "off-screen cards keep their heights: {at_500}");
    }

    #[test]
    fn a_jump_shows_the_trail() {
        let mut v = ResearchView {
            sources: true,
            ..ResearchView::default()
        };
        v.show_step("f1".to_owned());
        assert!(!v.sources);
        assert_eq!(v.jump.as_deref(), Some("f1"));
        for k in 0..(MAX_TOGGLES as u64 + 10) {
            v.flip(k, Fold::Text);
        }
        assert!(v.folds.len() <= MAX_TOGGLES);
    }
}
