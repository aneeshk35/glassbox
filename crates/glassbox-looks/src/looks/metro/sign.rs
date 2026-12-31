//! The station sign: what happens now, in the biggest letters; and the red signal that takes its
//! place when the agent needs the user.

use egui::{Align2, Color32, Rect, Ui, Vec2, pos2, vec2};

use super::draw::{
    self, AMBER, BLACK, Big, COAL, Fit, HEAVY, Keep, MONO, MONO_BOLD, PRINT, Palette, SEMI, SIGNAL,
    SIGNAL_DARK, Words,
};
use crate::host::{Cx, LookAction};
use crate::kit::code::{CodeStyle, Syntax, TermStyle, code, term, verdict};
use crate::kit::{Ink, Path, blend, ease, fade, hit, rgb, rgba, text};
use crate::story::{Kind, Mood, Needs, Step, Story, clock};

/// What fills the sign below its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Big words.
    Big,
    /// Big words over the lines that say what failed.
    Trouble,
    Code(usize),
    Output,
    Finds,
    Totals,
}

/// What the sign says.
#[derive(Clone, Debug, PartialEq)]
pub struct Say {
    pub agent: usize,
    pub kind: Kind,
    pub step: Option<usize>,
    pub verb: String,
    pub name: String,
    pub sub: String,
    /// Lines added and removed.
    pub num: String,
    pub failed: bool,
    pub on: f32,
    pub mode: Mode,
}

impl Say {
    /// What its tile shows.
    pub fn tile(&self, mood: Mood) -> draw::Sign {
        if self.failed {
            draw::Sign::Failed
        } else if mood == Mood::Stopped {
            draw::Sign::Stopped
        } else {
            draw::Sign::Kind(self.kind)
        }
    }
}

/// What a step that ended was.
pub fn did(st: &Step) -> &'static str {
    match st.kind {
        Kind::Edit if st.failed() => "Edit failed",
        Kind::Edit if st.verb == "Writing" => "Written",
        Kind::Edit => "Edited",
        Kind::Run => match (st.ok, st.tests) {
            (Some(false), _) => "Failed",
            (Some(true), Some(_)) => "Passed",
            (Some(true), None) => "Done",
            (None, _) => "Stopped",
        },
        Kind::Read | Kind::Web => "Read",
        Kind::Search => "Searched",
        Kind::Tool if st.failed() => "Failed",
        Kind::Tool => "Used",
        k => k.doing(),
    }
}

/// The first sentence or line, and what follows it.
fn sentence(t: &str) -> (String, String) {
    let t = t.trim();
    let end = t.char_indices().find_map(|(i, c)| {
        let next = &t[i + c.len_utf8()..];
        match c {
            '\n' => Some(i),
            '!' | '?' if next.starts_with([' ', '\n']) => Some(i + 1),
            // Not after "e.g.": a sentence begins with a capital.
            '.' if next.starts_with('\n')
                || next.starts_with(' ')
                    && next
                        .trim_start()
                        .chars()
                        .next()
                        .is_some_and(|c| !c.is_lowercase()) =>
            {
                Some(i + 1)
            }
            '\u{3002}' if !next.is_empty() => Some(i + c.len_utf8()),
            _ => None,
        }
    });
    match end {
        Some(e) => (t[..e].trim().to_owned(), t[e..].trim().to_owned()),
        None => (t.to_owned(), String::new()),
    }
}

/// Reads the sign off the story; `follow` is a helper the user picked.
pub fn say(story: &Story, follow: Option<usize>) -> Say {
    let mut s = Say {
        agent: story.now.agent,
        kind: story.now.kind,
        step: story.now.step,
        verb: story.now.verb.clone(),
        name: story.now.target.clone(),
        sub: String::new(),
        num: String::new(),
        failed: story.now.failed,
        on: story.now.on,
        mode: Mode::Big,
    };
    if let Some(a) = follow
        && let Some(agent) = story.agents.get(a)
    {
        s.agent = a;
        s.step = agent.step;
        let Some(st) = agent.step.and_then(|i| story.steps.get(i)) else {
            s.kind = Kind::Spawn;
            s.verb.clone_from(&agent.name);
            s.name.clone_from(&agent.task);
            "Setting off".clone_into(&mut s.sub);
            s.on = agent.on;
            s.failed = false;
            return s;
        };
        (s.kind, s.verb, s.name) = (st.kind, st.verb.clone(), st.target.clone());
        (s.failed, s.on) = (st.failed(), st.on);
    } else {
        match story.mood {
            Mood::Empty => {
                s.kind = Kind::Prompt;
                "Ready".clone_into(&mut s.name);
                story.main_name().clone_into(&mut s.verb);
                "Ask for something and the line starts here".clone_into(&mut s.sub);
                return s;
            }
            Mood::Done => {
                let (a, b) = sentence(if story.reply.is_empty() {
                    &story.prompt
                } else {
                    &story.reply
                });
                (s.name, s.sub) = (a, b);
                s.mode = Mode::Totals;
                return s;
            }
            Mood::Stopped => {
                "You stopped it here".clone_into(&mut s.name);
                // The step it was on, if the user cut one short, or the last one.
                let last = story.steps.iter().rev().find(|s| s.kind.is_work());
                if let Some(l) = last {
                    s.sub = format!("Last stop: {}", l.target);
                }
                s.mode = Mode::Totals;
                return s;
            }
            Mood::Failed => {
                (s.name, s.sub) = sentence(if story.reply.is_empty() {
                    "It ended with an error"
                } else {
                    &story.reply
                });
                s.mode = Mode::Totals;
                return s;
            }
            _ => {}
        }
    }
    let Some(st) = s.step.and_then(|i| story.steps.get(i)) else {
        if s.name.is_empty() {
            s.name = std::mem::replace(&mut s.verb, story.main_name().to_owned());
        } else if s.kind == Kind::Spawn {
            s.name = format!("{} {}", s.verb, s.name);
            story.main_name().clone_into(&mut s.verb);
        }
        trouble(story, &mut s);
        if story.quiet {
            "Nothing heard for a while".clone_into(&mut s.sub);
        }
        return s;
    };
    let step = s.step.unwrap_or(0);
    if !st.open() {
        did(st).clone_into(&mut s.verb);
    }
    match st.kind {
        Kind::Edit => {
            let code = story
                .agents
                .get(s.agent)
                .and_then(|a| a.code)
                .filter(|c| story.codes.get(*c).is_some_and(|c| c.step == Some(step)));
            let (add, del) = match code.and_then(|c| story.codes.get(c)) {
                Some(c) if st.add + st.del == 0 => (c.added, c.removed),
                _ => (st.add, st.del),
            };
            s.num = super::plan::plus_minus(add, del).replace(' ', "  ");
            if let Some(c) = code {
                s.mode = Mode::Code(c);
            } else {
                s.sub.clone_from(&st.full);
            }
        }
        Kind::Run => {
            if story.term.as_ref().is_some_and(|t| t.step == step) {
                s.mode = Mode::Output;
            }
        }
        Kind::Read | Kind::Web => s.sub.clone_from(&st.full),
        Kind::Search => {
            s.sub = if st.open() {
                String::new()
            } else {
                st.result.clone()
            };
            if !st.open()
                && story
                    .finds
                    .as_ref()
                    .is_some_and(|f| f.step == step && !f.items.is_empty())
            {
                s.mode = Mode::Finds;
            }
        }
        Kind::Prompt => "You asked".clone_into(&mut s.verb),
        Kind::Spawn => {
            "Starting a helper".clone_into(&mut s.verb);
            if let Some(a) = st.spawned.and_then(|a| story.agents.get(a)) {
                s.name.clone_from(&a.name);
                s.sub.clone_from(&a.task);
            }
        }
        Kind::Tool => {
            s.sub = st
                .full
                .strip_prefix(st.target.as_str())
                .map_or(st.full.as_str(), |r| r.trim_start_matches([':', ' ']))
                .to_owned();
        }
        Kind::Think => trouble(story, &mut s),
        Kind::Reply => {}
    }
    if s.sub == s.name {
        s.sub.clear();
    }
    if s.agent != 0
        && let Some(a) = story.agents.get(s.agent)
        && st.kind != Kind::Spawn
    {
        s.verb = format!("{}: {}", a.name, s.verb.to_lowercase());
    }
    if story.quiet && st.open() {
        s.verb.push_str(", quiet for a while");
    }
    s
}

/// While the agent thinks about a failure, what failed stays in sight.
fn trouble(story: &Story, s: &mut Say) {
    if let Some(t) = &story.term
        && t.ok == Some(false)
        && t.lines.iter().any(|l| verdict(l) == Some(false))
        && t.step + 3 >= story.steps.len()
    {
        s.mode = Mode::Trouble;
    }
}

/// What the sign draws with, kept from frame to frame.
#[derive(Default)]
pub struct Kit {
    pub keep: Keep,
    pub words: Words,
    pub led: Option<egui::TextureHandle>,
    /// How big the closing words and what follows them are set, and for what.
    close: Option<(u64, f32, f32)>,
}

/// The colours of code on a plate.
pub fn syntax(pal: &Palette) -> (Color32, Syntax, Color32, Color32) {
    if pal.night {
        let s = Syntax {
            plain: rgb(0xc4_d0d6),
            keyword: Color32::WHITE,
            string: rgb(0x7f_b1ff),
            number: rgb(0x7f_b1ff),
            comment: rgb(0x7d_8d96),
            function: rgb(0xf4_f7f8),
            types: Color32::WHITE,
            punct: rgb(0x9f_afb7),
        };
        (rgb(0x0b_1014), s, rgb(0x72_828b), rgb(0x1a_2a36))
    } else {
        let s = Syntax {
            plain: rgb(0x2b_363d),
            keyword: Color32::BLACK,
            string: rgb(0x0b_47c9),
            number: rgb(0x0b_47c9),
            comment: rgb(0x66_737c),
            function: Color32::BLACK,
            types: Color32::BLACK,
            punct: rgb(0x46_535b),
        };
        (Color32::WHITE, s, rgb(0x66_737c), rgb(0xe3_f0f6))
    }
}

/// A command that has printed nothing: itself, what it is for, and a clock.
fn silent(p: &egui::Painter, r: Rect, story: &Story, u: f32, min: f32, kit: &mut Kit) {
    let Some(t) = &story.term else { return };
    let Some(step) = story.steps.get(t.step) else {
        return;
    };
    let low = r.height() < 200.0 * u;
    let clock_h = if low { 0.46 } else { 0.42 } * r.height();
    let gap = 12.0 * u;
    let room = r.height() - clock_h - gap;
    // The command as big as fits, with what it is for below it.
    let mut size = (if low { 19.0 } else { 34.0 } * u).max(min);
    let (cmd, why) = loop {
        let cmd = text::wrapped(
            p,
            &format!("$ {}", t.cmd.trim()),
            MONO_BOLD,
            size,
            1.35,
            r.width(),
            ((room / (size * 1.35)) as usize).clamp(1, 6),
            AMBER,
        );
        let why = (!t.why.is_empty()).then(|| {
            let s = (size * 0.72).max(min);
            text::wrapped(p, &t.why, SEMI, s, 1.3, r.width(), 2, fade(AMBER, 0.82))
        });
        let tall = cmd.size().y + why.as_ref().map_or(0.0, |w| w.size().y + size * 0.3);
        let fits = tall <= room && !cmd.elided && (cmd.rows.len() == 1 || size < 24.0 * u);
        if fits || size <= min {
            break (cmd, why.filter(|_| tall <= room));
        }
        size = (size * 0.92).max(min);
    };
    let h = cmd.size().y;
    p.galley(r.min, cmd, AMBER);
    if let Some(w) = why {
        p.galley(r.min + vec2(0.0, h + size * 0.3), w, AMBER);
    }
    let fit = Fit {
        face: MONO_BOLD,
        max: clock_h * 1.12,
        min: 11.0,
        lead: 1.0,
        gap: 0.0,
        rows: 1,
    };
    let took = clock(step.took_ms(story.now_ms));
    let id = draw::key(&(&took, draw::bits(r)));
    let set = kit
        .words
        .set(&took, vec2(r.width() * 0.6, r.height()), &fit);
    let words = &mut kit.words;
    let m = kit.keep.get("clock", id, p, |ink| {
        let at = pos2(r.left() - set.size * 0.05, r.bottom() - set.size * 0.86);
        words.ink(ink, &set, &fit, at, AMBER);
    });
    p.add(m);
    let small = (if low { 13.0 } else { 19.0 } * u).max(min);
    let wide = set.size * 0.62 * took.chars().count() as f32;
    text::put(
        p,
        pos2(r.left() + wide + 14.0 * u, r.bottom() - small * 0.1),
        Align2::LEFT_BOTTOM,
        if t.open { "so far" } else { "in all" },
        SEMI,
        small,
        fade(AMBER, 0.82),
    );
}

/// The LED text of a command: what it printed, or itself while it has printed nothing.
pub fn output(
    p: &egui::Painter,
    r: Rect,
    story: &Story,
    u: f32,
    size: f32,
    min: f32,
    kit: &mut Kit,
) {
    let Some(t) = &story.term else { return };
    let shown = t.shown.min(t.lines.len());
    if shown == 0 {
        silent(p, r, story, u, min, kit);
        return;
    }
    // As big as lets the lines fit, down to `min`.
    let rows = t.lines.len().max(1) as f32;
    let wide = t
        .lines
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1)
        .max(1) as f32;
    let size = size
        .min(r.height() / rows / 1.5)
        .min(r.width() / wide / 0.625)
        .max(min);
    let lead = (r.height() / rows / size).clamp(1.45, 2.3);
    let row = (size * lead).max(4.0);
    let fit = ((r.height() / row).floor() as usize).max(1);
    let lines = &t.lines[..shown];
    let lines = &lines[lines.len().saturating_sub(fit)..];
    for (i, l) in lines
        .iter()
        .enumerate()
        .filter(|(_, l)| verdict(l) == Some(false))
    {
        let y = r.top() + row * (i as f32 + 0.5);
        let w = text::width(p, l, MONO_BOLD, size);
        let bar = Rect::from_min_max(
            pos2(r.left() - size * 0.35, y - size * 0.78),
            pos2(
                (r.left() + w + size * 0.35).min(r.right() + size * 0.35),
                y + size * 0.78,
            ),
        );
        p.rect_filled(bar, 2.0, AMBER);
    }
    let st = TermStyle {
        face: MONO_BOLD,
        size,
        lead,
        ink: AMBER,
        good: AMBER,
        bad: COAL,
    };
    term(p, r, t, &st);
}

/// Draws code on a plate with the line being typed lit and a block for a cursor.
#[allow(clippy::too_many_arguments)]
pub fn typed(
    p: &egui::Painter,
    r: Rect,
    story: &Story,
    c: usize,
    size: f32,
    pal: &Palette,
    caret: Color32,
    cx: &mut Cx,
) {
    let Some(code_now) = story.codes.get(c) else {
        return;
    };
    let (_, syntax, numbers, lit) = syntax(pal);
    let st = CodeStyle {
        face: MONO,
        size,
        lead: 1.46,
        syntax,
        numbers: Some(numbers),
        wash: None,
        caret: Color32::TRANSPARENT,
    };
    let under = p.with_clip_rect(r.expand2(vec2(size, 0.0)).intersect(p.clip_rect()));
    let slot = under.add(egui::Shape::Noop);
    let spot = code(p, r, code_now, &st, cx);
    let open = code_now
        .step
        .and_then(|s| story.steps.get(s))
        .is_some_and(|s| s.open() || spot.typing);
    if open {
        let row = Rect::from_x_y_ranges(
            r.left() - size..=r.right() + size,
            spot.caret.y - size * 0.73..=spot.caret.y + size * 0.73,
        );
        under.set(slot, egui::epaint::RectShape::filled(row, 0.0, lit));
        let block = Rect::from_min_size(
            spot.caret + vec2(1.0, -size * 0.57),
            vec2(size * 0.62, size * 1.14),
        );
        under.rect_filled(block, 0.0, caret);
    }
}

/// Draws the sign in `r`; `u` is points per unit of a sign 640 units wide.
#[allow(clippy::too_many_lines)]
pub fn sign(ui: &Ui, r: Rect, u: f32, s: &Say, pal: &Palette, kit: &mut Kit, cx: &mut Cx) {
    let story = cx.story;
    let p = ui.painter().clone();
    let c = if s.agent == 0 || story.mood == Mood::Done {
        pal.sign
    } else {
        pal.line(s.agent)
    };
    let on = if s.agent == 0 {
        pal.on_sign
    } else {
        draw::on(c)
    };
    let corner = 16.0 * u;
    let shade = if pal.night {
        rgba(0, 0.5)
    } else {
        rgba(0x14_3246, 0.34)
    };
    draw::soft_shadow(
        &p,
        r.translate(vec2(3.0, 16.0) * u).shrink(6.0 * u),
        corner,
        34.0 * u,
        shade,
    );
    let plate = kit.keep.get(
        "sign",
        draw::key(&(draw::bits(r), c.to_array())),
        &p,
        |ink| {
            ink.fill(
                &Path::rounded(r.translate(vec2(3.0, 8.0) * u), corner),
                rgba(0x14_3246, 0.13),
            );
            draw::enamel(ink, r, corner, u, c, true);
        },
    );
    p.add(plate);
    let inside = p.with_clip_rect(r.shrink(2.0 * u).intersect(p.clip_rect()));
    let t = cx.t01(s.on, 0.0, 0.5);
    let slide = 1.0 - ease::back(t);
    let seen = ((s.on / 0.16) + 0.25).clamp(0.0, 1.0);
    let seen = if t >= 1.0 { 1.0 } else { seen };
    let (w, h) = (r.width() / u, r.height() / u);
    let at = |x: f32, y: f32| r.min + vec2(x, y) * u;
    let sub_size = |v: f32, cx: &Cx| (v * u * cx.small).max(11.0);
    let head = matches!(s.mode, Mode::Code(_) | Mode::Output | Mode::Finds);
    let id = draw::key(&(
        draw::bits(r),
        &s.name,
        on.to_array(),
        s.mode == Mode::Totals,
        s.mode == Mode::Trouble,
        head,
        s.sub.is_empty(),
        &s.num,
    ));
    let plate_top = if head { 96.0 } else { h };
    let plate = Rect::from_min_max(at(9.0, plate_top), at(w - 9.0, h - 9.0));

    if head {
        let tile = Rect::from_min_size(at(24.0, 16.0), Vec2::splat(66.0 * u));
        let m = kit.keep.get(
            "tile",
            draw::key(&(draw::bits(tile), s.tile(story.mood))),
            &p,
            |ink| {
                draw::tile(ink, tile, s.tile(story.mood), u);
            },
        );
        p.add(m);
        let num = if s.num.is_empty() {
            0.0
        } else {
            let size = (34.0 * u).min(58.0);
            text::put(
                &p,
                at(w - 30.0, 51.0),
                Align2::RIGHT_CENTER,
                &s.num,
                HEAVY,
                size,
                on,
            )
            .width()
                / u
                + 24.0
        };
        let verb = sub_size(21.0, cx);
        draw::line(
            &inside,
            at(105.0, 27.0),
            Align2::LEFT_CENTER,
            &s.verb,
            HEAVY,
            verb,
            (w - 135.0 - num) * u,
            on,
        );
        let room = Rect::from_min_max(at(104.0, 38.0), at(w - 26.0 - num, 92.0));
        let fit = Fit {
            face: BLACK,
            max: 46.0 * u,
            min: 20.0 * u,
            lead: 1.06,
            gap: -0.014,
            rows: if s.name.chars().count() > 26 { 2 } else { 1 },
        };
        words(
            &inside,
            "head",
            id,
            &s.name,
            room,
            &fit,
            on,
            false,
            kit,
            vec2(0.0, slide * 10.0 * u),
            seen,
        );
    } else {
        let totals = s.mode == Mode::Totals;
        let trouble = s.mode == Mode::Trouble;
        let foot = if totals {
            107.0
        } else if trouble {
            131.0
        } else {
            0.0
        };
        let small = h < 330.0;
        let side = if small {
            60.0
        } else if totals {
            68.0
        } else {
            84.0
        };
        let top = if totals || small { 28.0 } else { 34.0 };
        let tile = Rect::from_min_size(at(38.0, top), Vec2::splat(side * u));
        let m = kit.keep.get(
            "tile",
            draw::key(&(draw::bits(tile), s.tile(story.mood))),
            &p,
            |ink| {
                draw::tile(ink, tile, s.tile(story.mood), u);
            },
        );
        let d = vec2(0.0, -slide * 26.0 * u);
        inside.add(draw::moved(&m, d, seen));
        let verb = (if small { 34.0 } else { 46.0 } * u).min(58.0);
        let room = (w - 38.0 - side - 20.0 - 30.0) * u;
        text::put_fit(
            &inside,
            at(38.0 + side + 20.0, top + side * 0.53) + d,
            Align2::LEFT_CENTER,
            &s.verb,
            HEAVY,
            verb,
            verb * 0.5,
            room,
            fade(on, seen),
        );
        let mut low = h - foot - if totals || trouble { 14.0 } else { 26.0 };
        let mut max = if totals || s.kind == Kind::Prompt && story.mood != Mood::Empty {
            88.0
        } else if s.name.chars().count() > 60 {
            66.0
        } else {
            148.0
        };
        if totals && !s.sub.is_empty() {
            // The first line gives way until what follows can be read.
            let room = vec2(w - 61.0, low - (top + side + 12.0)) * u;
            let (head, size) = closing(&p, s, room, u, cx.small, id, kit);
            max = head / u;
            let g = text::wrapped(
                &p,
                &s.sub,
                SEMI,
                size,
                1.24,
                (w - 72.0) * u,
                ((room.y - head) / (size * 1.24)).max(1.0) as usize,
                fade(on, seen),
            );
            low -= g.size().y / u;
            inside.galley(at(38.0, low) + d, g, on);
            low -= CLOSE_GAP;
        } else if !s.sub.is_empty() {
            let size = sub_size(23.0, cx);
            let g = if s.sub.contains(' ') || s.sub.chars().count() < 40 {
                text::wrapped(
                    &p,
                    &s.sub,
                    SEMI,
                    size,
                    1.22,
                    (w - 72.0) * u,
                    1,
                    fade(on, seen),
                )
            } else {
                // A path keeps its end.
                let n = ((w - 72.0) * u / size / 0.52) as usize;
                text::galley(
                    &p,
                    &super::plan::shorten(&s.sub, n),
                    SEMI,
                    size,
                    fade(on, seen),
                )
            };
            low -= g.size().y / u;
            inside.galley(at(38.0, low) + d, g, on);
            low -= 13.0;
        }
        let room = Rect::from_min_max(at(35.0, top + side + 12.0), at(w - 26.0, low));
        let fit = if totals {
            Fit {
                max: max * u,
                ..close_fit(&s.name, u)
            }
        } else {
            Fit {
                face: BLACK,
                max: max * u,
                min: (17.0 * u).max(12.0),
                lead: 0.98,
                gap: -0.02,
                rows: 5,
            }
        };
        words(
            &inside, "name", id, &s.name, room, &fit, on, true, kit, d, seen,
        );
        if trouble {
            let r = Rect::from_min_max(at(9.0, h - 131.0), at(w - 9.0, h - 9.0));
            let led = draw::led(ui.ctx(), &mut kit.led);
            draw::panel(&p, r, 9.0 * u, led, u);
            let mut bad: Vec<String> = story
                .term
                .iter()
                .flat_map(|t| &t.lines)
                .filter(|l| verdict(l) == Some(false))
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect();
            let n = bad.len().saturating_sub(2);
            bad.drain(..n);
            let size = (22.5 * u * cx.small).max(11.0);
            let row = 57.0 * u;
            let top = r.center().y - row * (bad.len() as f32 - 1.0) / 2.0;
            for (i, l) in bad.iter().enumerate() {
                let y = top + row * i as f32;
                let (t, size) = text::fit(&p, l, MONO_BOLD, size, 11.0, r.width() - 34.0 * u);
                let w = text::width(&p, &t, MONO_BOLD, size);
                let bar = Rect::from_min_max(
                    pos2(r.left() + 12.0 * u, y - size * 0.85),
                    pos2(r.left() + 28.0 * u + w, y + size * 0.85),
                );
                inside.rect_filled(bar, 2.0, AMBER);
                text::put(
                    &inside,
                    pos2(r.left() + 20.0 * u, y + size * 0.04),
                    Align2::LEFT_CENTER,
                    &t,
                    MONO_BOLD,
                    size,
                    COAL,
                );
            }
        }
        if totals {
            let t = cx.t01(story.mood_on, 0.0, 0.6);
            let d = vec2(0.0, ((1.0 - ease::back(t)) * 120.0).max(-3.0) * u);
            let r = Rect::from_min_max(at(9.0, h - 107.0), at(w - 9.0, h - 9.0));
            stats(&inside, r.translate(d), u, story, pal, kit, cx);
        }
    }
    // The plate below the words.
    let up = vec2(0.0, (slide * (h - 96.0)).max(-3.0) * u);
    match s.mode {
        Mode::Code(c) => {
            let r = plate.translate(up);
            let (paper, ..) = syntax(pal);
            inside.rect_filled(r, 9.0 * u, paper);
            let size = (14.4 * u * cx.small).max(11.0);
            let area = r.shrink2(vec2(14.0, 7.0) * u);
            let mark = if s.agent == 0 {
                pal.main
            } else {
                pal.line(s.agent)
            };
            typed(
                &inside.with_clip_rect(r.intersect(inside.clip_rect())),
                area,
                story,
                c,
                size,
                pal,
                mark,
                cx,
            );
        }
        Mode::Output => {
            let r = plate.translate(up);
            let led = draw::led(ui.ctx(), &mut kit.led);
            draw::panel(&inside, r, 9.0 * u, led, u);
            output(
                &inside,
                r.shrink2(vec2(20.0, 16.0) * u),
                story,
                u,
                22.5 * u * cx.small,
                11.0,
                kit,
            );
        }
        Mode::Finds => {
            let r = plate.translate(up);
            let (paper, code, faint, _) = syntax(pal);
            inside.rect_filled(r, 9.0 * u, paper);
            let Some(f) = &story.finds else { return };
            let size = (19.0 * u * cx.small).max(11.0);
            let area = r.shrink2(vec2(20.0, 12.0) * u);
            let row = (area.height() / f.items.len() as f32).clamp(size * 2.0, size * 2.7);
            let n = (area.height() / row).floor() as usize;
            for (i, (title, host)) in f.items.iter().take(n).enumerate() {
                let y = area.top() + row * (i as f32 + 0.5);
                let host_w =
                    text::width(&p, host, SEMI, (size * 0.85).max(11.0)).min(area.width() * 0.4);
                draw::line(
                    &inside,
                    pos2(area.left(), y),
                    Align2::LEFT_CENTER,
                    title,
                    HEAVY,
                    size,
                    area.width() - host_w - 16.0 * u,
                    code.keyword,
                );
                draw::line(
                    &inside,
                    pos2(area.right(), y),
                    Align2::RIGHT_CENTER,
                    host,
                    SEMI,
                    (size * 0.85).max(11.0),
                    area.width() * 0.4,
                    faint,
                );
            }
        }
        _ => {}
    }
    // Screws.
    let screws = kit
        .keep
        .get("screws", draw::key(&draw::bits(r)), &p, |ink| {
            for x in [13.5, w - 13.5] {
                let c = at(x, 13.5);
                ink.fill(&Path::circle(c + vec2(0.0, 1.0) * u, 4.7 * u), rgba(0, 0.4));
                ink.fill(
                    &Path::circle(c, 4.5 * u),
                    blend(rgb(0x8b_979e), Color32::WHITE, 0.45),
                );
                ink.fill(
                    &Path::circle(c - vec2(0.9, 0.9) * u, 2.4 * u),
                    rgb(0xf4_f7f8),
                );
            }
        });
    p.add(screws);
}

/// Between the closing words and what follows them.
const CLOSE_GAP: f32 = 12.0;

/// How the closing words are set. A long line is lighter and has more air, so it reads as text.
fn close_fit(t: &str, u: f32) -> Fit {
    let long = t.chars().count() > 110;
    Fit {
        face: if long { HEAVY } else { BLACK },
        max: 88.0 * u,
        min: (17.0 * u).max(12.0),
        lead: if long { 1.16 } else { 0.98 },
        gap: if long { 0.0 } else { -0.02 },
        rows: 8,
    }
}

/// How big the closing words and the lines after them can be set (points) so all of it shows.
fn closing(
    p: &egui::Painter,
    s: &Say,
    room: Vec2,
    u: f32,
    small: f32,
    id: u64,
    kit: &mut Kit,
) -> (f32, f32) {
    let id = draw::key(&(id, &s.sub, small.to_bits(), u.to_bits()));
    if let Some((k, a, b)) = kit.close
        && k == id
    {
        return (a, b);
    }
    let mut last = (24.0 * u, (16.0 * u * small).max(11.0));
    // Smaller letters below only when the first line would get small.
    for (body, least) in [(24.0, 46.0), (21.0, 38.0), (18.5, 30.0), (16.0, 22.0)] {
        let size = (body * u * small).max(11.0);
        let g = text::wrapped(p, &s.sub, SEMI, size, 1.24, room.x - 11.0 * u, 40, PRINT);
        let left = room.y - CLOSE_GAP * u - g.size().y;
        let fit = close_fit(&s.name, u);
        if left < fit.min {
            continue;
        }
        let (head, cut) = if text::has_all(fit.face, &s.name) {
            let set = kit.words.set(&s.name, vec2(room.x, left), &fit);
            (set.size, set.cut)
        } else {
            let mut size = fit.max.min(58.0);
            loop {
                let g = text::wrapped(p, &s.name, fit.face, size, 1.1, room.x, 8, PRINT);
                let cut = g.elided || g.size().y > left;
                if !cut || size <= fit.min {
                    break (size, cut);
                }
                size *= 0.94;
            }
        };
        if !cut {
            last = (head, size);
            if head >= least * u {
                break;
            }
        }
    }
    kit.close = Some((id, last.0, last.1));
    last
}

/// Big words, kept while they stay the same.
#[allow(clippy::too_many_arguments)]
fn words(
    p: &egui::Painter,
    slot: &'static str,
    id: u64,
    t: &str,
    r: Rect,
    f: &Fit,
    c: Color32,
    low: bool,
    kit: &mut Kit,
    d: Vec2,
    a: f32,
) {
    if t.is_empty() || r.height() < 8.0 || r.width() < 8.0 {
        return;
    }
    if text::has_all(f.face, t) {
        let words = &mut kit.words;
        let id = draw::key(&(id, draw::bits(r)));
        let m = kit.keep.get(slot, id, p, |ink| {
            let set = words.set(t, r.size(), f);
            let at = if low {
                pos2(r.left(), r.bottom() - set.height())
            } else {
                r.min
            };
            words.ink(ink, &set, f, at, c);
        });
        p.add(draw::moved(&m, d, a));
    } else {
        Big::new(p, &mut kit.words, t, r, f, c, low).paint(p, d, a);
    }
}

/// The totals of the task, on a white plate.
fn stats(p: &egui::Painter, r: Rect, u: f32, story: &Story, pal: &Palette, kit: &mut Kit, cx: &Cx) {
    let (paper, code, faint, _) = syntax(pal);
    p.rect_filled(r, 9.0 * u, paper);
    let t = &story.totals;
    let mut cells = vec![(clock(story.elapsed_ms()), "from start to end".to_owned())];
    if t.files > 0 {
        cells.push((
            t.files.to_string(),
            if t.files == 1 {
                "file changed"
            } else {
                "files changed"
            }
            .to_owned(),
        ));
        if t.add + t.del > 0 {
            cells.push((super::plan::plus_minus(t.add, t.del), "lines".to_owned()));
        }
    } else if t.steps > 0 {
        cells.push((
            t.steps.to_string(),
            if t.steps == 1 { "step" } else { "steps" }.to_owned(),
        ));
    }
    if let Some(x) = t.tests {
        let (n, word) = if x.failed > 0 {
            (x.failed, "failed")
        } else {
            (x.passed, "passed")
        };
        cells.push((
            n.to_string(),
            format!("test{} {word}", if n == 1 { "" } else { "s" }),
        ));
    } else if t.files > 0 {
        cells.push((
            t.steps.to_string(),
            if t.steps == 1 { "step" } else { "steps" }.to_owned(),
        ));
    }
    let small = (16.0 * u * cx.small).max(11.0);
    let wide: Vec<f32> = cells
        .iter()
        .map(|(a, b)| {
            text::width(p, a, BLACK, (35.0 * u).min(58.0)).max(text::width(p, b, SEMI, small))
        })
        .collect();
    let inner = r.width() - 52.0 * u;
    while cells.len() > 1
        && wide[..cells.len()].iter().sum::<f32>() + 12.0 * u * cells.len() as f32 > inner
    {
        cells.pop();
    }
    let gap = if cells.len() > 1 {
        (inner - wide[..cells.len()].iter().sum::<f32>()) / (cells.len() - 1) as f32
    } else {
        0.0
    };
    let mut x = r.left() + 26.0 * u;
    for (i, (a, b)) in cells.iter().enumerate() {
        text::put(
            p,
            pos2(x, r.top() + 38.0 * u),
            Align2::LEFT_CENTER,
            a,
            BLACK,
            (35.0 * u).min(58.0),
            code.keyword,
        );
        text::put(
            p,
            pos2(x, r.bottom() - 28.0 * u),
            Align2::LEFT_CENTER,
            b,
            SEMI,
            small,
            blend(faint, code.keyword, 0.5),
        );
        x += wide[i] + gap.min(90.0 * u);
    }
    let _ = kit;
}

/// The signal's two lights; `glow` 0..=1 is how hard the upper one burns, `go`: it lets you pass.
pub fn lamps(ink: &mut Ink, r: Rect, glow: f32, go: bool) {
    let k = r.width() / 164.0;
    let corner = 26.0 * k;
    ink.fill(
        &Path::rounded(r.translate(vec2(6.0, 7.0) * k), corner),
        rgba(0x5c_040c, 0.55),
    );
    ink.fill(&Path::rounded(r, corner), PRINT);
    ink.stroke(
        &Path::rounded(r.shrink(1.5 * k), corner - 1.5 * k),
        3.0 * k,
        rgb(0x46_535a),
    );
    let rad = (r.width() * 0.415).min(r.height() * 0.205);
    let k = rad / 68.0;
    for i in 0..2u8 {
        let c = pos2(
            r.center().x,
            r.top() + r.height() * if i == 0 { 0.264 } else { 0.72 },
        );
        ink.fill(&Path::circle(c, rad), rgb(0x05_080a));
        let lit = match (i, go) {
            (0, false) => SIGNAL,
            (0, true) => rgb(0x3a_1013),
            (_, false) => rgb(0x23_3239),
            (_, true) => Color32::WHITE,
        };
        ink.fill(&Path::circle(c, 57.0 * k), lit);
        // The hood.
        let hood = "M-68 -6A68 68 0 0 1 68 -6L64 -22A72 72 0 0 0 -64 -22Z";
        let m = crate::kit::Affine::scale(k, k).then(crate::kit::Affine::shift(c.to_vec2()));
        ink.fill(&Path::svg(hood).transform(&m), rgb(0x2c_373d));
        if i == 0 && !go {
            ink.fill(&Path::circle(c, (34.0 + 8.0 * glow) * k), rgb(0xff_5a4f));
            ink.fill(&Path::circle(c, (17.0 + 8.0 * glow) * k), rgb(0xff_d9cf));
        }
    }
}

/// How hard the red light burns: it pulses for three seconds, then holds.
pub fn glow(on: f32, cx: &mut Cx) -> f32 {
    if cx.t01(on, 0.0, 3.0) >= 1.0 {
        return 0.5;
    }
    0.5 - 0.5 * (on * std::f32::consts::TAU * 1.0).cos() * (1.0 - on / 3.0).max(0.0).sqrt()
}

/// A white button with a dark foot. Returns whether it was pressed.
pub fn button(ui: &mut Ui, r: Rect, label: &str, k: f32, size: f32) -> bool {
    let hit = hit(ui, r, label, label);
    let d = if hit.is_pointer_button_down_on() {
        3.0
    } else if hit.hovered() {
        -1.0
    } else {
        0.0
    } * k;
    let p = ui.painter();
    let corner = (10.0 * k).max(5.0);
    let mut ink = Ink::for_ui(ui);
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, 5.0 * k)), corner),
        SIGNAL_DARK,
    );
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, d)), corner),
        Color32::WHITE,
    );
    if hit.has_focus() {
        ink.stroke(
            &Path::rounded(r.expand(4.0 * k), corner + 3.0 * k),
            3.0 * k,
            PRINT,
        );
    }
    ink.paint(p);
    text::put(
        p,
        r.center() + vec2(0.0, d + size * 0.05),
        Align2::CENTER_CENTER,
        label,
        BLACK,
        size,
        PRINT,
    );
    hit.clicked()
}

/// Where everything on the red board goes, in units from its corner.
pub struct Board {
    /// Points per unit.
    u: f32,
    lamp_w: f32,
    x: f32,
    head: Rect,
    /// Top of the question, of the plate with the command, and of the reason.
    ask: f32,
    plate: Rect,
    why: f32,
    what: std::sync::Arc<egui::Galley>,
    note: Option<std::sync::Arc<egui::Galley>>,
    button: Rect,
    /// Points of the command's letters; all of it shows.
    size: f32,
    pub whole: bool,
}

const HEAD: Fit = Fit {
    face: BLACK,
    max: 91.0,
    min: 30.0,
    lead: 1.0,
    gap: -0.03,
    rows: 1,
};

fn head_fit(u: f32) -> Fit {
    Fit {
        max: HEAD.max * u,
        min: HEAD.min * u,
        ..HEAD
    }
}

impl Board {
    pub fn new(p: &egui::Painter, r: Rect, u: f32, n: &Needs, small: f32, kit: &mut Kit) -> Board {
        let (w, h) = (r.width() / u, r.height() / u);
        let lamp_w = 164.0_f32.min(w * 0.235);
        let x = 36.0 + lamp_w + 30.0;
        let wide = w - x - 38.0;
        let head = Rect::from_min_size(pos2(x - 4.0, 40.0), vec2(wide, 92.0));
        let set = kit.words.set("Needs you", head.size() * u, &head_fit(u));
        let ask = 40.0 + set.size / u + 8.0;
        let top = ask + (32.0 * u).clamp(12.0, 58.0) * 1.3 / u + 8.0;
        let button_h = (78.0 * u).max(30.0) / u;
        let button = Rect::from_min_max(pos2(x, h - 40.0 - button_h), pos2(w - 38.0, h - 40.0));
        let floor = button.top() - 14.0;
        // The reason keeps its room: a line or two of it.
        let note_size = (21.0 * u * small).max(11.0);
        let note = (!n.why.is_empty())
            .then(|| text::wrapped(p, &n.why, SEMI, note_size, 1.3, wide * u, 3, Color32::WHITE));
        let note_h = note.as_ref().map_or(0.0, |g| g.size().y / u + 12.0);
        let face = if n.permission { MONO_BOLD } else { HEAVY };
        let pad = 11.0_f32.min((floor - top) * 0.05).max(3.0);
        let mut size = (32.0 * u).clamp(11.0, 58.0);
        // The command as written: big when it is short, over a few lines when it is not.
        let what = loop {
            let rows = ((floor - top - note_h - 2.0 * pad) * u / (size * 1.25)).max(1.0) as usize;
            let wide = (wide - 40.0) * u;
            let g = text::wrapped(p, &n.what, face, size, 1.25, wide, rows, PRINT);
            if (!g.elided && (g.rows.len() == 1 || size < (25.0 * u).max(16.0))) || size <= 11.0 {
                break g;
            }
            size = (size * 0.92).max(11.0);
        };
        let tall = (what.size().y / u + 2.0 * pad)
            .max(46.0)
            .min((floor - top - note_h).max(what.size().y / u));
        let plate = Rect::from_min_max(pos2(x, top), pos2(w - 38.0, top + tall));
        let note = note.filter(|_| plate.bottom() + note_h <= floor + 1.0);
        Board {
            u,
            lamp_w,
            x,
            head,
            ask,
            plate,
            why: plate.bottom() + 12.0,
            whole: !what.elided && (n.why.is_empty() || note.as_ref().is_some_and(|g| !g.elided)),
            what,
            note,
            button,
            size,
        }
    }
}

/// The board that takes the sign's place. It stands in `r`, and grows down to `low` (and then to
/// the left, as far as `left`) when the command is long. `gone`: 0..=1 of its way out (then
/// nothing on it works).
#[allow(clippy::too_many_arguments)]
pub fn stop(
    ui: &mut Ui,
    r: Rect,
    (left, low): (f32, f32),
    post_to: f32,
    n: &Needs,
    gone: f32,
    kit: &mut Kit,
    cx: &mut Cx,
) {
    let u = (r.width() / 704.0).min(r.height() / 474.0);
    let leaving = gone > 0.0;
    let p = ui.painter().clone();
    let low = low.max(r.bottom());
    let left = left.min(r.left());
    let mut r = r;
    let mut b = Board::new(&p, r, u, n, cx.small, kit);
    let good = (15.5 * cx.small).min(32.0 * u);
    for i in 1..=8 {
        if b.whole && b.size >= good {
            break;
        }
        let t = i as f32;
        // Down first, then to the left as well.
        r.max.y += (low - r.bottom()) * (t / 5.0).min(1.0);
        if i > 5 {
            r.min.x += (left - r.left()) * ((t - 5.0) / 3.0);
        }
        b = Board::new(&p, r, u, n, cx.small, kit);
    }
    let drop = if leaving {
        -ease::into(gone)
    } else {
        ease::bounce(cx.t01(n.on, 0.05, 0.75)) - 1.0
    };
    let lift = vec2(0.0, drop * (r.bottom() + 40.0 * u - ui.clip_rect().top()));
    let post = if leaving {
        1.0 - gone
    } else {
        ease::out(cx.t01(n.on, 0.0, 0.16))
    };
    if post_to > r.bottom() + 20.0 * u {
        let x = r.right() - 8.0 * u;
        let full = post_to - r.top() - 24.0 * u;
        let pole = Rect::from_min_max(
            pos2(x - 6.0 * u, post_to - full * post),
            pos2(x + 6.0 * u, post_to),
        );
        let mut ink = Ink::for_ui(ui);
        let shine = crate::kit::Paint::Linear {
            from: pole.left_top(),
            to: pole.right_top(),
            a: rgb(0x5a_666d),
            b: rgb(0x16_1c20),
        };
        ink.fill(&Path::rounded(pole, 3.0 * u), shine);
        let foot = Rect::from_center_size(pos2(x, post_to), vec2(26.0, 10.0) * u);
        ink.fill(&Path::rounded(foot, 3.0 * u), rgb(0x16_1c20));
        ink.paint(&p);
    }
    let r = r.translate(lift);
    if !leaving {
        // Stations under the board cannot be pressed through it.
        ui.interact(r, ui.scope_id().with("board"), egui::Sense::click());
    }
    draw::soft_shadow(
        &p,
        r.translate(vec2(10.0, 20.0) * u),
        18.0 * u,
        44.0 * u,
        rgba(0x3c_0a14, 0.42),
    );
    let at = |x: f32, y: f32| r.min + vec2(x, y) * u;
    let on = |q: Rect| Rect::from_min_size(at(q.left(), q.top()), q.size() * b.u);
    let lamp = Rect::from_min_size(at(36.0, 38.0), vec2(b.lamp_w * u, r.height() - 78.0 * u));
    let burn = if leaving { 0.0 } else { glow(n.on, cx) };
    let mut ink = Ink::for_ui(ui);
    ink.fill(
        &Path::rounded(r.translate(vec2(0.0, 4.0 * u)), 18.0 * u),
        rgb(0x7d_0610),
    );
    draw::enamel(&mut ink, r, 18.0 * u, u, SIGNAL, false);
    ink.stroke(
        &Path::rounded(r.shrink(11.5 * u), 10.0 * u),
        3.0 * u,
        Color32::WHITE,
    );
    lamps(&mut ink, lamp, burn, leaving);
    let white = Color32::WHITE;
    let head = on(b.head);
    let fit = head_fit(u);
    let set = kit.words.set("Needs you", head.size(), &fit);
    kit.words.ink(&mut ink, &set, &fit, head.min, white);
    let plate = on(b.plate);
    ink.fill(&Path::rounded(plate, 8.0 * u), white);
    ink.paint(&p);
    text::put_fit(
        &p,
        at(b.x, b.ask),
        Align2::LEFT_TOP,
        &n.ask,
        HEAVY,
        (32.0 * u).clamp(12.0, 58.0),
        11.0,
        plate.width(),
        white,
    );
    let h = b.what.size().y;
    p.with_clip_rect(plate.intersect(p.clip_rect())).galley(
        pos2(
            plate.left() + 20.0 * u,
            plate.center().y - h / 2.0 + 1.0 * u,
        ),
        b.what,
        PRINT,
    );
    if let Some(g) = b.note {
        p.galley(at(b.x, b.why), g, white);
    }
    let button = on(b.button);
    let size = (31.0 * u).clamp(13.0, 58.0);
    if leaving {
        let mut ink = Ink::for_ui(ui);
        ink.fill(&Path::rounded(button, 10.0 * u), white);
        ink.paint(&p);
        text::put(
            &p,
            button.center() + vec2(0.0, size * 0.05),
            Align2::CENTER_CENTER,
            "Open chat",
            BLACK,
            size,
            PRINT,
        );
    } else if self::button(ui, button, "Open chat", u, size) {
        cx.act(LookAction::OpenChat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_sentence_is_the_headline() {
        let two = |t: &str| {
            let (a, b) = sentence(t);
            format!("{a}|{b}")
        };
        assert_eq!(
            two("Done.\nHere's what I built:"),
            "Done.|Here's what I built:"
        );
        assert_eq!(two("Here's the plan:\nOne"), "Here's the plan:|One");
        assert_eq!(
            two("Set e.g. the port. Then run it."),
            "Set e.g. the port.|Then run it."
        );
        assert_eq!(
            two("\u{5b8c}\u{6210}\u{3002}\u{597d}"),
            "\u{5b8c}\u{6210}\u{3002}|\u{597d}"
        );
        assert_eq!(two("version 1.2"), "version 1.2|");
        assert_eq!(two(" \n "), "|");
    }
}
