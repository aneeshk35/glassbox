//! What the town says: the signs on the houses, the helpers' boards, the notice board with its
//! sheets, and the steps on the quay.

use std::sync::Arc;

use egui::{Align, Align2, Color32, Galley, Painter, Pos2, Rect, Ui, pos2, vec2};

use super::life::{Shown, Sign, Tone, coat};
use super::wood::{self, Board};
use super::{
    BIG, CREAM, DARK, GREEN, HONEY, LOG, Lay, MONO, MONO_BOLD, NEED, NEED_LOW, PAPER, RED, TEXT,
    TIGHT, Town, WOOD, WOOD_LIGHT, YELLOW, big, panel, subject,
};
use crate::host::{Cx, LookAction};
use crate::kit::code::{self, CodeStyle, Syntax, TermStyle};
use crate::kit::text::{fit, galley, put, put_fit, width, wrapped};
use crate::kit::{Affine, Art, Face, Ink, Path, ease, fade, rgb, rgba};
use crate::story::{Kind, Mood, Step, clock};

const BLUE: Color32 = rgb(0x17_4a6b);
const BLUE_LOW: Color32 = rgb(0x0f_3550);
const CHALK: Color32 = rgb(0xf3_f8f4);
const WHITE: Color32 = rgb(0xfb_faf3);
const WHITE_LOW: Color32 = rgb(0xd5_cfbb);
const SOFT: Color32 = rgb(0x5c_4a39);
/// Bad news on dark wood.
const SALMON: Color32 = rgb(0xff_b39c);

/// A person in the agent's coat, `h` points high with the feet at `at`.
pub(super) fn peg(art: &mut Art, ui: &Ui, at: Pos2, h: f32, agent: usize) {
    let c = coat(agent);
    let size = vec2(h * 14.0 / 18.0, h);
    if let Some(b) = art.get(ui, &format!("peg{c:x}@{h:.1}"), size, 0, || wood::peg(c)) {
        b.paint(
            ui.painter(),
            Rect::from_min_size(pos2(at.x - size.x / 2.0, at.y - h), size),
            Color32::WHITE,
        );
    }
}

/// "Looking back", and the way out.
pub(super) fn back_to_now(ui: &mut Ui, cx: &mut Cx, mid: Pos2, k: f32) {
    let size = (17.0 * k).max(12.5);
    let w = width(ui.painter(), "Back to now", BIG, size) + 30.0 * k;
    let head = Rect::from_center_size(mid, vec2(w.max(150.0 * k), size * 1.35));
    let b = Rect::from_center_size(
        pos2(mid.x, head.bottom() + size * 1.05),
        vec2(w, size * 1.9),
    );
    let r = crate::kit::hit(ui, b, "back", "Back to now");
    let p = ui.painter();
    let all = head.union(b).expand(7.0 * k);
    panel(p, all, 8.0 * k, WOOD, rgb(0x38_220f), 4.0 * k);
    put(
        p,
        head.center(),
        Align2::CENTER_CENTER,
        "Looking back",
        TEXT,
        size,
        CREAM,
    );
    p.rect_filled(b, 6.0 * k, rgb(0xd7_9f27));
    let face = if r.hovered() { rgb(0xff_e59a) } else { YELLOW };
    p.rect_filled(
        Rect::from_min_max(b.min, b.max - vec2(0.0, 3.0 * k)),
        6.0 * k,
        face,
    );
    put(
        p,
        b.center() - vec2(0.0, 1.5 * k),
        Align2::CENTER_CENTER,
        "Back to now",
        BIG,
        size,
        DARK,
    );
    if r.clicked() {
        cx.act(LookAction::GoLive);
    }
}

/// The big pink button that opens the chat.
pub(super) fn open_chat(ui: &mut Ui, cx: &mut Cx, r: Rect, size: f32) {
    let q = crate::kit::hit(ui, r, "chat", "Open chat");
    let low = (r.height() * 0.08).max(2.0);
    let down = if q.is_pointer_button_down_on() {
        low * 0.7
    } else {
        0.0
    };
    let p = ui.painter();
    p.rect_filled(r, r.height() * 0.13, NEED_LOW);
    let face = Rect::from_min_max(r.min + vec2(0.0, down), r.max - vec2(0.0, low - down));
    p.rect_filled(
        face,
        r.height() * 0.13,
        if q.hovered() { rgb(0xec_2a70) } else { NEED },
    );
    put(
        p,
        face.center(),
        Align2::CENTER_CENTER,
        "Open chat",
        BIG,
        size,
        Color32::WHITE,
    );
    if q.clicked() {
        cx.act(LookAction::OpenChat);
    }
}

/// The same button on a pink board: white with pink words.
pub(super) fn open_chat_light(ui: &mut Ui, cx: &mut Cx, r: Rect, size: f32) {
    let q = crate::kit::hit(ui, r, "chat", "Open chat");
    let low = (r.height() * 0.09).max(1.5);
    let p = ui.painter();
    p.rect_filled(r, r.height() * 0.2, rgb(0xf2_b6cb));
    let face = Rect::from_min_max(r.min, r.max - vec2(0.0, low));
    p.rect_filled(
        face,
        r.height() * 0.2,
        if q.hovered() {
            rgb(0xff_eaf1)
        } else {
            Color32::WHITE
        },
    );
    put(
        p,
        face.center(),
        Align2::CENTER_CENTER,
        "Open chat",
        BIG,
        size,
        rgb(0xa8_0a42),
    );
    if q.clicked() {
        cx.act(LookAction::OpenChat);
    }
}

/// A step's verb once it is over.
pub(super) fn past(s: &Step) -> String {
    match s.kind {
        Kind::Prompt => "Asked",
        Kind::Think => "Thought",
        Kind::Read | Kind::Web => "Read",
        Kind::Search => "Searched",
        Kind::Spawn => "Called",
        Kind::Edit if s.verb == "Writing" => "Wrote",
        Kind::Edit => "Edited",
        Kind::Run => "Ran",
        Kind::Tool => "Used",
        Kind::Reply => "Finished",
    }
    .to_owned()
}

/// The drawing on the plan for a kind of step: white lines, then yellow ones, 504 by 268.
fn drawing(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Read | Kind::Edit => (
            "M60 246H444M150 246V130H354V246M132 130L252 52L372 130ZM228 246V186H276V246M176 158H212V194H176ZM292 158H328V194H292ZM194 158V194M310 158V194M176 176H212M292 176H328M316 88V60H340V104M240 90A12 12 0 1 0 264 90A12 12 0 1 0 240 90",
            "M406 246V176M394 176H418L414 150H398ZM406 150V138",
        ),
        Kind::Search | Kind::Web => (
            "M60 246H444M216 246L232 108H272L288 246M222 200H282M228 154H277M222 108H282M236 108V76H268V108M228 76L252 46L276 76ZM242 246V220H262V246",
            "M282 84L430 44M282 98L430 128M222 84L74 44M222 98L74 128",
        ),
        Kind::Spawn => (
            "M70 214H222C214 242 200 248 180 248H112C92 248 78 240 70 214ZM140 214V70M132 84C112 130 96 168 76 196H132M148 92L206 196H148M286 214H438C430 242 416 248 396 248H328C308 248 294 240 286 214ZM356 214V70M348 84C328 130 312 168 292 196H348M364 92L422 196H364",
            "M140 70L170 60L140 50V70M356 70L386 60L356 50V70",
        ),
        Kind::Tool | Kind::Run => (
            "M60 246H444M146 246V150H358V246M130 150L156 92H348L374 150ZM182 92L172 150M228 92L224 150M276 92L280 150M322 92L332 150M130 150C140 170 162 170 172 150C184 170 212 170 224 150C238 170 266 170 280 150C292 170 320 170 332 150C342 170 364 170 374 150M146 204H358",
            "M206 204V184L196 176V166L206 174H214L224 166V176L214 184V204M288 204V166M280 166H306V178H280Z",
        ),
        _ => (
            "M252 30V56M210 92L252 56L294 92ZM218 92L206 196H298L286 92M198 196H306V214H198ZM234 56A18 18 0 1 1 270 56",
            "M252 178C226 178 230 150 252 124C274 150 278 178 252 178ZM168 140H132M336 140H372M174 96L146 78M330 96L358 78",
        ),
    }
}

/// What hangs on the board.
#[derive(Clone, Copy, PartialEq)]
enum Hang {
    Ask,
    End,
    Code(usize),
    Out,
    Plan(Kind),
}

/// The sheet for the moment. A thought keeps up what was there before it.
fn hang(cx: &Cx) -> (Hang, String) {
    let s = cx.story;
    match s.mood {
        Mood::Needs => return (Hang::Ask, "ask".to_owned()),
        Mood::Done | Mood::Failed | Mood::Stopped => {
            return (Hang::End, format!("end{:?}", s.mood));
        }
        Mood::Empty => return (Hang::Plan(Kind::Think), "empty".to_owned()),
        Mood::Working => {}
    }
    // Steps with the same drawing share a sheet: only its words change.
    let plan = |k: Kind| (Hang::Plan(k), format!("plan{:p}", drawing(k).0));
    let mut step = s.now_step();
    if s.now.kind == Kind::Think {
        let before = s
            .steps_of(s.now.agent)
            .rev()
            .find(|x| x.kind != Kind::Think);
        if let Some(b) = before.filter(|b| matches!(b.kind, Kind::Run | Kind::Edit)) {
            step = Some(b);
        }
    }
    let Some(step) = step else {
        return plan(s.now.kind);
    };
    let key = format!("{}", step.seq);
    match step.kind {
        Kind::Run
            if s.term
                .as_ref()
                .is_some_and(|t| s.steps.get(t.step).is_some_and(|x| x.seq == step.seq)) =>
        {
            (Hang::Out, key)
        }
        Kind::Edit => {
            let i = s.codes.iter().position(|c| {
                c.step
                    .and_then(|i| s.steps.get(i))
                    .is_some_and(|x| x.seq == step.seq)
            });
            match i.filter(|i| s.codes.get(*i).is_some_and(|c| !c.lines.is_empty())) {
                Some(i) => (Hang::Code(i), key),
                None => plan(step.kind),
            }
        }
        k => plan(k),
    }
}

/// The plank with the project's name, without its shadow.
pub(super) fn name_plank(lay: &Lay) -> Rect {
    if lay.focus.width() < 420.0 {
        return Rect::NOTHING;
    }
    let k = lay.st.k;
    Rect::from_min_size(lay.focus.min + vec2(22.0 * k, 0.0), vec2(166.0, 84.0) * k)
}

/// Where a word may go: takes the first place that touches nothing.
fn free(r: Rect, taken: &[Rect]) -> bool {
    !taken.iter().any(|t| t.intersects(r))
}

impl Town {
    /// A board for each helper that is here, over the water.
    pub(super) fn rafts(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay) -> Vec<Rect> {
        let s = cx.story;
        let k = lay.st.k;
        let f = lay.focus;
        let here: Vec<(usize, usize)> = s
            .helpers()
            .filter(|(_, a)| a.off.is_none_or(|o| o < 2.4))
            .filter_map(|(i, a)| Some((i, self.life.berth(&a.id)?)))
            .collect();
        if here.is_empty() {
            return Vec::new();
        }
        let gap = 14.0 * k;
        let size = (17.0 * k).max(12.0);
        let small = (14.5 * k).max(11.0) * cx.small.max(1.0);
        let n = here.len().max(2) as f32;
        let w = ((f.width() - gap * (n + 1.0)) / n)
            .min(312.0 * k)
            .max(size * 9.0);
        let h = size * 1.3 + small * 1.35 + 8.0 * k;
        let mut out = Vec::new();
        for (i, berth) in &here {
            let Some(a) = s.agents.get(*i) else { continue };
            // Above the boat it came with.
            let x = match berth {
                0 => f.right() - gap * 1.4 - w,
                1 => f.left() + gap,
                _ => f.center().x - w / 2.0,
            };
            let up = ease::back(cx.t01(a.on, 0.9, 0.6));
            let gone = a.off.map_or(0.0, |o| cx.t01(o, 1.9, 0.4));
            let alpha = (up * 2.0).clamp(0.0, 1.0) * (1.0 - gone);
            let r = Rect::from_min_size(
                pos2(x, f.bottom() - h - 4.0 * k + (1.0 - up) * 20.0 * k),
                vec2(w, h),
            );
            out.push(r);
            if alpha <= 0.0 {
                continue;
            }
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(ui.max_rect()));
            ui.multiply_opacity(alpha);
            panel(ui.painter(), r, 8.0 * k, WOOD, rgb(0x38_220f), 4.0 * k);
            ui.painter().hline(
                (r.left() + 8.0 * k)..=(r.right() - 8.0 * k),
                r.top() + 1.0,
                (1.5, rgb(0x94_683f)),
            );
            peg(
                &mut self.art,
                &ui,
                pos2(r.left() + 23.0 * k, r.bottom() - 9.0 * k),
                (h - 18.0 * k).min(34.0 * k),
                *i,
            );
            let step = a
                .step
                .and_then(|i| s.steps.get(i))
                .filter(|x| x.kind.is_work());
            let title = match (a.done(), step) {
                // A task the user stopped takes its helpers with it: they did not finish.
                (true, _) if s.mood == Mood::Stopped => format!("{} has stopped", a.name),
                (true, _) => format!("{} is done", a.name),
                (_, Some(x)) => format!("{}: {} {}", a.name, x.verb.to_lowercase(), x.target),
                _ => format!("{} is starting", a.name),
            };
            let left = r.left() + 44.0 * k;
            let room = r.right() - left - 10.0 * k;
            let p = ui.painter();
            put_fit(
                p,
                pos2(left, r.top() + 5.0 * k + size * 0.62),
                Align2::LEFT_CENTER,
                &title,
                TIGHT,
                size,
                size.min(13.0),
                room,
                CREAM,
            );
            let y = r.bottom() - 6.0 * k - small * 0.7;
            // What it types now, else what it was asked to do.
            let line = s
                .code_of(*i)
                .filter(|c| step.is_some_and(|x| x.kind == Kind::Edit) && !c.lines.is_empty())
                .and_then(|c| c.shown(c.head().0))
                .map(str::trim)
                .filter(|l| !l.is_empty());
            match line {
                Some(l) if !a.done() => put_fit(
                    p,
                    pos2(left, y),
                    Align2::LEFT_CENTER,
                    l,
                    MONO,
                    small,
                    small,
                    room,
                    HONEY,
                ),
                _ => put_fit(
                    p,
                    pos2(left, y),
                    Align2::LEFT_CENTER,
                    &a.task,
                    LOG,
                    small,
                    small,
                    room,
                    HONEY,
                ),
            };
        }
        out
    }

    /// The signs in front of the houses. The important ones choose first; one that finds no room
    /// stays away.
    pub(super) fn signs(
        &mut self,
        ui: &mut Ui,
        cx: &mut Cx,
        lay: &Lay,
        cam: &super::gpu::Camera,
        shown: &Shown,
        taken: &[Rect],
    ) {
        let which = cx.choice("signs");
        if which == "none" {
            return;
        }
        let k = lay.st.k;
        let size = (15.0 * k).max(12.0) * cx.small.clamp(0.95, 1.15);
        let f = lay.focus;
        let covered = taken;
        let mut taken: Vec<Rect> = covered.iter().map(|r| r.expand(2.0)).collect();
        let mut hit = None;
        for (n, sign) in shown.signs.iter().enumerate() {
            if which == "work" && matches!(sign.tone, Tone::Plain | Tone::Place) {
                continue;
            }
            let at = lay.view.min + cam.point(sign.at).to_vec2();
            let p = &ui.painter().clone();
            let counts = counts(p, sign, (size * 0.94).max(11.0));
            let second = if counts.is_some() { size * 1.1 } else { 0.0 };
            let pad = vec2(9.0 * k, 3.5 * k);
            let mut done = false;
            let limit = (f.width() * 0.3).min(300.0 * k);
            // The long name when it fits, else the short one; each a little lower or higher.
            'words: for (j, w) in sign.words.iter().enumerate() {
                let last = j + 1 == sign.words.len();
                let (text, s) = fit(
                    p,
                    w,
                    TIGHT,
                    size,
                    if last { (size * 0.9).max(11.0) } else { size },
                    if last { limit } else { limit * 0.8 },
                );
                if !last && text != *w {
                    continue;
                }
                let g = galley(p, &text, TIGHT, s, Color32::PLACEHOLDER);
                let wide = g.size().x.max(counts.as_ref().map_or(0.0, |c| c.0)) + pad.x * 2.0;
                let high = g.size().y.max(size * 1.15) + second + pad.y * 2.0;
                let step = high * 0.55;
                for (dx, dy) in [
                    (0.0, 0.0),
                    (0.0, 1.0),
                    (-0.3, 0.6),
                    (0.3, 0.6),
                    (0.0, -1.0),
                    (-0.5, 0.0),
                    (0.5, 0.0),
                ] {
                    let c = pos2(at.x + dx * wide, at.y - 4.0 * k + dy * step + high / 2.0);
                    let mut r = Rect::from_center_size(c, vec2(wide, high));
                    // Slide in from the edges, but only a little: a sign belongs to its house.
                    let over = (f.left() + 4.0 - r.left()).max(0.0)
                        - (r.right() - f.right() + 4.0).max(0.0);
                    if over.abs() > wide * 0.6 {
                        continue;
                    }
                    r = r.translate(vec2(over, 0.0));
                    if r.bottom() > f.bottom() - 2.0 || r.top() < f.top() || !free(r, &taken) {
                        continue;
                    }
                    taken.push(r.expand(2.0));
                    let (face, low, ink) = match sign.tone {
                        Tone::Plain => (PAPER, rgb(0xdc_c49a), DARK),
                        Tone::Live => (YELLOW, rgb(0xd7_9f27), DARK),
                        Tone::Bad => (rgb(0x9f_2213), rgb(0x6d_1308), Color32::WHITE),
                        Tone::Place => (WOOD, WOOD, CREAM),
                    };
                    panel(p, r, 6.0 * k, face, low, 3.0 * k);
                    if sign.tone == Tone::Place {
                        p.hline(
                            (r.left() + 5.0 * k)..=(r.right() - 5.0 * k),
                            r.top() + 1.0,
                            (1.5, WOOD_LIGHT),
                        );
                    }
                    let y = r.top() + pad.y * 0.7;
                    p.galley(pos2(r.center().x - g.size().x / 2.0, y), g.clone(), ink);
                    if let Some((w, parts)) = &counts {
                        let mut x = r.center().x - w / 2.0;
                        for (g, c) in parts {
                            p.galley(
                                pos2(x, y + size * 1.12),
                                g.clone(),
                                if sign.tone == Tone::Bad {
                                    Color32::WHITE
                                } else {
                                    *c
                                },
                            );
                            x += g.size().x + size * 0.45;
                        }
                    }
                    if let Some(i) = sign.step {
                        let name = sign.words.last().map_or("", String::as_str);
                        if crate::kit::hit(
                            ui,
                            r,
                            ("sign", n),
                            &format!("Go to the last step on {name}"),
                        )
                        .clicked()
                        {
                            hit = Some(i);
                        }
                    }
                    done = true;
                    break 'words;
                }
            }
            if !done
                && sign.tone == Tone::Live
                && f.shrink2(vec2(0.0, 30.0 * k)).contains(at)
                && !covered.iter().any(|r| r.contains(at))
            {
                // The house being worked on always has its name, whatever it covers.
                let (text, s) = fit(
                    p,
                    sign.words.last().map_or("", String::as_str),
                    TIGHT,
                    size,
                    11.0,
                    limit,
                );
                let g = galley(p, &text, TIGHT, s, DARK);
                let mut r = Rect::from_center_size(at, g.size() + pad * 2.0);
                r = r.translate(vec2(
                    (f.left() + 4.0 - r.left()).max(0.0) - (r.right() - f.right() + 4.0).max(0.0),
                    0.0,
                ));
                panel(p, r, 6.0 * k, YELLOW, rgb(0xd7_9f27), 3.0 * k);
                p.galley(r.min + pad * vec2(1.0, 0.7), g, DARK);
                taken.push(r);
            }
        }
        if let Some(i) = hit {
            cx.seek_step(i);
        }
    }

    /// The hanging sign with the project's name.
    pub(super) fn name(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay) {
        let k = lay.st.k;
        if lay.focus.width() < 420.0 {
            return;
        }
        // The picture has room around the plank for its soft shadow.
        let (w, h, rope) = (202.0, 110.0, 22.0);
        let r = Rect::from_min_size(lay.focus.min + vec2(4.0 * k, 0.0), vec2(w, h) * k);
        if let Some(b) = self
            .art
            .get(ui, "name", r.size(), 0, || wood::hanging(w, h, rope))
        {
            b.paint(ui.painter(), r, Color32::WHITE);
        }
        let p = ui.painter();
        let mid = r.center().x;
        let s = cx.story;
        let project = if s.project.is_empty() {
            &s.title
        } else {
            &s.project
        };
        let top = r.top() + rope * k;
        if project.is_empty() {
            put(
                p,
                pos2(mid, top + 31.0 * k),
                Align2::CENTER_CENTER,
                "GlassBox",
                BIG,
                25.0 * k,
                CREAM,
            );
        } else {
            put(
                p,
                pos2(mid, top + 22.0 * k),
                Align2::CENTER_CENTER,
                "GlassBox",
                BIG,
                24.0 * k,
                CREAM,
            );
            put_fit(
                p,
                pos2(mid, top + 45.0 * k),
                Align2::CENTER_CENTER,
                project,
                TEXT,
                (14.0 * k).max(11.0),
                11.0,
                150.0 * k,
                HONEY,
            );
        }
    }

    /// The notice board: what happens in big words, and the sheet with the real thing.
    pub(super) fn board(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay) {
        let s = cx.story;
        let k = lay.st.k;
        let snow = cx.choice("season") == "snow";
        let out = if lay.roof {
            Rect::from_min_max(
                pos2(lay.board.left() - 22.0 * k, lay.st.rect.top()),
                pos2(lay.board.right() + 22.0 * k, lay.ground + 8.0 * k),
            )
        } else {
            lay.board.expand(10.0 * k)
        };
        let u = |r: Rect| {
            Rect::from_min_max(
                ((r.min - out.min) / k).to_pos2(),
                ((r.max - out.min) / k).to_pos2(),
            )
        };
        let b = Board {
            size: out.size() / k,
            board: u(lay.board),
            head: u(lay.head),
            ground: out.height() / k,
            roof: lay.roof,
            snow,
        };
        if let Some(a) = self.timber(
            ui,
            "board",
            out.size(),
            super::BOARD_PIXELS,
            u64::from(snow) + (k * 512.0) as u64 * 2,
            || wood::board(&b),
        ) {
            a.paint(ui.painter(), out, Color32::WHITE);
        } else {
            ui.painter().rect_filled(lay.board, 9.0 * k, WOOD);
        }

        // The words.
        let r = lay.head;
        let (h, w) = (r.height(), r.width());
        let needs = s.needs.as_ref();
        if let Some(n) = needs {
            let calm = cx.t01(n.on, 0.0, 3.0);
            let beat = if calm < 1.0 {
                (n.on * 6.0).sin().abs() * 5.0 * k * (1.0 - calm)
            } else {
                0.0
            };
            let q = r.shrink2(vec2(9.0, 8.0) * k).expand(beat);
            let p = ui.painter();
            p.rect_filled(q, 6.0 * k, NEED_LOW);
            p.rect_filled(
                Rect::from_min_max(q.min, q.max - vec2(0.0, 5.0 * k)),
                6.0 * k,
                NEED,
            );
            p.hline(
                (q.left() + 6.0 * k)..=(q.right() - 6.0 * k),
                q.top() + 1.5 * k,
                (3.0 * k, rgb(0xff_6d9f)),
            );
        }
        let left = r.left() + if lay.roof { 30.0 } else { 24.0 } * k;
        let room = w - if lay.roof { 60.0 } else { 44.0 } * k;
        let verb = super::verb(s);
        let (mut what, mut is_code) = subject(cx);
        let ask = if s.prompt.is_empty() {
            s.title.clone()
        } else {
            format!("You asked: {}", s.prompt)
        };
        let who = s
            .agents
            .get(s.now.agent)
            .filter(|a| !a.is_main() && s.mood == Mood::Working)
            .map(|a| a.name.clone());
        let ask = who.map_or(ask.clone(), |n| format!("{n}, a helper"));
        let ink = if needs.is_some() {
            Color32::WHITE
        } else {
            CREAM
        };
        let soft = if needs.is_some() {
            Color32::WHITE
        } else {
            HONEY
        };
        let p = ui.painter().clone();
        // The sheet below holds all of a long command; half of it here would only repeat it.
        if let Some(n) = needs
            && (lay.roof || n.what.len() > 80)
            && width(&p, &what, MONO, 12.5) > room
        {
            what = format!(
                "Waiting since {}",
                clock(n.since_ms.saturating_sub(s.start_ms))
            );
            is_code = false;
        }
        if lay.roof {
            let v = h / 142.0;
            // Without a request above them the words sit in the middle.
            let r = r.translate(vec2(0.0, if ask.is_empty() { -14.0 * v } else { 0.0 }));
            let small = (16.0 * v).max(12.0);
            let one = (58.0 * v).min(58.0 * k * 1.2);
            put_fit(
                &p,
                pos2(left, r.top() + 29.0 * v),
                Align2::LEFT_CENTER,
                &ask,
                TEXT,
                small,
                small,
                room,
                soft,
            );
            big(
                &mut self.words,
                &p,
                "now",
                &verb,
                pos2(left, r.top() + 72.0 * v),
                one,
                room,
                ink,
            );
            let size = (21.5 * v).max(13.0);
            let face = if is_code { MONO } else { TEXT };
            let name = if matches!(s.now.kind, Kind::Read | Kind::Edit) && s.mood == Mood::Working {
                s.now.target.as_str()
            } else {
                what.as_str()
            };
            let what = short_path(&p, &what, name, face, (size * 0.72).max(12.0), room);
            put_fit(
                &p,
                pos2(left, r.top() + 113.0 * v),
                Align2::LEFT_CENTER,
                what,
                face,
                size,
                (size * 0.72).max(12.0),
                room,
                ink,
            );
        } else {
            let one = (58.0 * k).min(room * 0.27).max(26.0);
            let small = (16.0 * k).max(12.0);
            let g = wrapped(&p, &ask, TEXT, small, 1.25, room, 3, soft);
            let y = r.top() + 24.0 * k;
            let gh = g.size().y;
            p.galley(pos2(left, y), g, soft);
            let y = y + gh + one * 0.75;
            big(
                &mut self.words,
                &p,
                "now",
                &verb,
                pos2(left, y),
                one,
                room,
                ink,
            );
            let size = (21.5 * k).max(13.0);
            let rows =
                (((r.bottom() - y - one * 0.6 - 10.0 * k) / (size * 1.25)) as usize).clamp(1, 4);
            let g = wrapped(
                &p,
                &what,
                if is_code { MONO } else { TEXT },
                size,
                1.25,
                room,
                rows,
                ink,
            );
            p.galley(pos2(left, y + one * 0.6), g, ink);
        }
        self.sheets(ui, cx, lay);
    }

    /// The sheet of paper on the board.
    fn sheets(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay) {
        let k = lay.st.k;
        let (what, key) = hang(cx);
        let old = self.sheet.as_ref().map(|s| s.0.clone());
        if old.as_ref() != Some(&key) {
            let since = if old.is_none() || cx.jump || cx.still {
                -1.0e6
            } else {
                cx.time
            };
            self.sheet = Some((key.clone(), since));
        }
        let since = self.sheet.as_ref().map_or(-1.0e6, |s| s.1);
        let open = cx.t01((cx.time - since) as f32, 0.0, 0.35);
        let r = lay.sheet;
        let tall = r.height() * ease::back(0.3 + 0.7 * open).min(1.012);
        let cut = Rect::from_min_size(r.min, vec2(r.width(), tall));
        let dark = matches!(what, Hang::Code(_) | Hang::Plan(_));
        let (face, low) = if dark {
            (BLUE, BLUE_LOW)
        } else {
            (WHITE, WHITE_LOW)
        };
        let p = ui.painter();
        p.rect_filled(
            cut.translate(vec2(0.0, 7.0 * k)).expand2(vec2(1.0, 0.0)),
            3.0 * k,
            Color32::from_black_alpha(60),
        );
        p.rect_filled(cut.with_max_y(cut.bottom() + 4.5 * k), 3.0 * k, low);
        p.rect_filled(cut, 3.0 * k, face);
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(r));
        ui.set_clip_rect(cut.intersect(ui.clip_rect()));
        if dark {
            let mut x = r.left() + 21.0 * k;
            let line = (1.0_f32, Color32::from_white_alpha(11));
            while x < r.right() {
                ui.painter().vline(x, r.y_range(), line);
                x += 21.0 * k;
            }
            let mut y = r.top() + 21.0 * k;
            while y < r.bottom() {
                ui.painter().hline(r.x_range(), y, line);
                y += 21.0 * k;
            }
        }
        match what {
            Hang::Ask => ask(&mut ui, cx, r, k),
            Hang::End => self.end(&mut ui, cx, r, k),
            Hang::Code(i) => code_sheet(&ui, cx, r, k, i),
            Hang::Out => self.output(&ui, cx, r, k),
            Hang::Plan(kind) => self.plan(&ui, cx, r, k, kind, since),
        }
    }

    /// A drawing of what goes on, for steps that have nothing to read.
    fn plan(&mut self, ui: &Ui, cx: &mut Cx, r: Rect, k: f32, kind: Kind, since: f64) {
        let s = cx.story;
        let p = ui.painter();
        let step = s.now_step().filter(|x| x.kind == kind);
        let open = step.is_some_and(Step::open);
        let mut titles: Vec<String> = Vec::new();
        let mut code_title = false;
        let (title, sub) = match kind {
            _ if s.mood == Mood::Empty => (
                "Ready when you are".to_owned(),
                "Ask for something in your chat,\nand the town builds it here".to_owned(),
            ),
            _ if super::hushed(s) => match super::last_step(s) {
                Some((what, ago)) => (what, format!("The last step, {ago}")),
                None => (s.prompt.clone(), "Nothing new for a while".to_owned()),
            },
            Kind::Prompt => (s.prompt.clone(), "Getting started".to_owned()),
            Kind::Search | Kind::Web => {
                if let Some(f) = s
                    .finds
                    .as_ref()
                    .filter(|f| s.now.step == Some(f.step) && !open)
                {
                    titles = f
                        .items
                        .iter()
                        .map(|i| {
                            if i.0.is_empty() {
                                i.1.clone()
                            } else {
                                i.0.clone()
                            }
                        })
                        .collect();
                }
                let said = match step.and_then(|x| x.results) {
                    _ if step.is_some_and(Step::failed) => "It did not work".to_owned(),
                    Some(n) if !open => {
                        format!("{n} result{} found", if n == 1 { "" } else { "s" })
                    }
                    _ if kind == Kind::Web => if open {
                        "Opening the page"
                    } else {
                        "Page read"
                    }
                    .to_owned(),
                    _ => if open { "Searching" } else { "Search finished" }.to_owned(),
                };
                (s.now.target.clone(), said)
            }
            Kind::Read | Kind::Edit => {
                code_title = true;
                let t = step.map_or(&s.now.target, |x| {
                    if x.full.is_empty() {
                        &x.target
                    } else {
                        &x.full
                    }
                });
                let said = match (kind, open, step.is_some_and(Step::failed)) {
                    (_, _, true) => "It did not work",
                    (Kind::Read, true, _) => "Opening it",
                    (Kind::Read, ..) => "Read",
                    (_, true, _) => "The change is on its way",
                    _ => "Changed",
                };
                (t.clone(), said.to_owned())
            }
            Kind::Spawn => {
                let n = s.helpers().filter(|(_, a)| !a.done()).count();
                let title = match n {
                    0 => "A helper is on its way".to_owned(),
                    1 => "One helper at work".to_owned(),
                    n => format!("{n} helpers at work"),
                };
                (
                    title,
                    step.and_then(|x| x.spawned)
                        .and_then(|i| s.agents.get(i))
                        .map_or_else(String::new, |a| a.task.clone()),
                )
            }
            Kind::Tool => (
                s.now.target.clone(),
                if open {
                    "Waiting for the tool"
                } else {
                    "Tool finished"
                }
                .to_owned(),
            ),
            Kind::Run => (s.now.target.clone(), String::new()),
            Kind::Think | Kind::Reply => {
                let t = if s.now.target.is_empty() {
                    s.prompt.clone()
                } else {
                    s.now.target.clone()
                };
                (t, "Thinking about the next step".to_owned())
            }
        };
        let size = (28.0 * k).max(15.0).min(r.width() * 0.075);
        let small = (19.0 * k).max(12.5);
        let room = r.width() - 40.0 * k;
        // Pages found take the place of the last lines.
        let line = (16.5 * k).max(12.0) * cx.small.clamp(0.95, 1.1);
        let most = (((r.height() - 330.0 * k) / (line * 1.7)) as usize).clamp(0, 5);
        let titles = &titles[..titles
            .len()
            .min(most.max(usize::from(r.height() > 260.0) * 2))];
        let list =
            titles.len() as f32 * line * 1.7 + if titles.is_empty() { 0.0 } else { 14.0 * k };
        let g = middle(
            p,
            &title,
            if code_title { MONO_BOLD } else { BIG },
            if code_title { size * 0.86 } else { size },
            1.2,
            room,
            if r.height() > 330.0 * k { 3 } else { 2 },
            CHALK,
        );
        let sub = middle(p, &sub, TEXT, small, 1.3, room, 2, rgb(0xff_e7ae));
        let words = g.size().y + sub.size().y + 8.0 * k + list;
        let pic = (r.height() - words - 44.0 * k)
            .min(r.width() * 0.56)
            .min(300.0 * k);
        let free = (r.height() - words - pic.max(0.0) - 14.0 * k).max(0.0);
        let mut y = r.top() + free * 0.45;
        if pic > 54.0 {
            let t = cx.t01((cx.time - since) as f32, 0.05, 0.8);
            let scale = pic / 268.0;
            let at = pos2(r.center().x - 252.0 * scale, y);
            let key = format!("{kind:?}{scale:.4}{at:?}");
            if t < 1.0 || self.drawing.as_ref().is_none_or(|d| d.0 != key) {
                let m = Affine::scale(scale, scale).then(Affine::shift(at.to_vec2()));
                let (white, yellow) = drawing(kind);
                let mut ink = Ink::for_ui(ui);
                let w = (3.0 * scale).max(1.4);
                ink.stroke_to(
                    &Path::svg(white).transform(&m),
                    w,
                    ease::both(t),
                    rgb(0xea_f5f2),
                );
                ink.stroke_to(
                    &Path::svg(yellow).transform(&m),
                    w,
                    ease::both((t - 0.5) * 2.0),
                    rgb(0xff_d34d),
                );
                self.drawing = Some((if t < 1.0 { String::new() } else { key }, ink.into_mesh()));
            }
            if let Some((_, m)) = &self.drawing {
                p.add(m.clone());
            }
            y += pic;
        }
        y += 8.0 * k;
        let gh = g.size().y;
        p.galley(pos2(r.center().x, y), g, CHALK);
        p.galley(pos2(r.center().x, y + gh + 6.0 * k), sub, CHALK);
        y += words - list + 10.0 * k;
        for t in titles {
            let x = r.left() + 34.0 * k;
            p.circle_filled(pos2(x, y + line * 0.8), 3.0 * k, rgb(0xff_d34d));
            put_fit(
                p,
                pos2(x + 14.0 * k, y + line * 0.8),
                Align2::LEFT_CENTER,
                t,
                TEXT,
                line,
                line,
                r.width() - 72.0 * k,
                CHALK,
            );
            y += line * 1.7;
        }
    }

    /// The latest command and what it printed.
    fn output(&mut self, ui: &Ui, cx: &mut Cx, r: Rect, k: f32) {
        let s = cx.story;
        let Some(t) = &s.term else { return };
        let p = ui.painter();
        let head = (44.0 * k).max(26.0);
        let size = (19.0 * k).max(13.0);
        let bar = Rect::from_min_size(r.min, vec2(r.width(), head));
        put_fit(
            p,
            bar.left_center() + vec2(16.0 * k, 0.0),
            Align2::LEFT_CENTER,
            &format!("$ {}", one_line(&t.cmd)),
            MONO_BOLD,
            size,
            12.5,
            r.width() - 32.0 * k,
            DARK,
        );
        p.extend(egui::Shape::dashed_line(
            &[bar.left_bottom(), bar.right_bottom()],
            (1.6 * k, rgb(0xcb_bf9f)),
            7.0 * k,
            5.0 * k,
        ));
        let step = s.steps.get(t.step);
        let off = step.and_then(|x| x.off).filter(|_| !t.open);
        let mark = (92.0 * k).min(r.height() * 0.24);
        let body = Rect::from_min_max(
            pos2(r.left() + 18.0 * k, bar.bottom() + 9.0 * k),
            pos2(r.right() - 12.0 * k, r.bottom() - 8.0 * k),
        );
        // Few lines are written large, many smaller.
        let n = t.lines.len().max(1) as f32;
        let floor = (13.5 * k).max(11.0);
        let line = (((body.height() - mark * 1.5) / n / 1.72).clamp(floor, (17.5 * k).max(12.0))
            * cx.small.clamp(0.95, 1.12))
        .max(11.0);
        let lead = if line > floor * 1.12 { 1.72 } else { 1.42 };
        let st = TermStyle {
            face: MONO,
            size: line,
            lead,
            ink: DARK,
            good: GREEN,
            bad: RED,
        };
        let used = code::term(p, body, t, &st) as f32 * line * lead;
        if t.lines.is_empty() && t.open {
            put(
                p,
                body.min + vec2(0.0, 12.0 * k),
                Align2::LEFT_TOP,
                "No output yet",
                TEXT,
                (17.0 * k).max(12.5),
                SOFT,
            );
            // Until there is something to read: how long it has been.
            if let Some(x) = step {
                let took = clock(x.took_ms(s.now_ms));
                let mid = pos2(r.center().x, body.center().y);
                put(
                    p,
                    mid,
                    Align2::CENTER_CENTER,
                    &took,
                    BIG,
                    (54.0 * k).max(24.0),
                    DARK,
                );
                let below = mid + vec2(0.0, (46.0 * k).max(24.0));
                put(
                    p,
                    below,
                    Align2::CENTER_CENTER,
                    "so far",
                    TEXT,
                    (18.0 * k).max(12.5),
                    SOFT,
                );
            }
        } else if t.lines.is_empty() {
            put(
                p,
                body.min + vec2(0.0, 12.0 * k),
                Align2::LEFT_TOP,
                "It printed nothing",
                TEXT,
                (17.0 * k).max(12.5),
                SOFT,
            );
        }
        // The stamp.
        if let (Some(off), Some(ok)) = (off, t.ok) {
            let slam = cx.t01(off, 0.1, 0.4);
            if slam <= 0.0 {
                return;
            }
            let word = if !ok {
                "Failed"
            } else if t.tests.is_some_and(|x| x.passed > 0) {
                "Passed"
            } else {
                "Done"
            };
            let ink = if ok { GREEN } else { RED };
            // In the free room below, or in the corner over long output.
            let left = body.height() - used;
            let wide = (mark * 3.8).min(r.width() * 0.76);
            let (mid, mark, wide) = if left > mark * 1.25 {
                (pos2(r.center().x, body.bottom() - left / 2.0), mark, wide)
            } else {
                let m = mark * 0.62;
                (
                    pos2(r.right() - wide * 0.36 - 12.0 * k, r.bottom() - m * 0.95),
                    m,
                    wide * 0.62,
                )
            };
            let big = 1.0 + 0.9 * (1.0 - ease::back(slam));
            let key = format!("{word}{mid:?}{mark:.2}{wide:.2}");
            if slam < 1.0 || self.stamp.as_ref().is_none_or(|d| d.0 != key) {
                let mut l = crate::kit::text::outline(BIG, word, mark * 0.68, 0.0);
                if l.width > wide * 0.86 {
                    l = crate::kit::text::outline(
                        BIG,
                        word,
                        mark * 0.68 * wide * 0.86 / l.width,
                        0.0,
                    );
                }
                let turn = Affine::scale(big, big)
                    .then(Affine::turn(-0.07 - 0.14 * (1.0 - slam)))
                    .then(Affine::shift(mid.to_vec2()));
                let frame = Rect::from_center_size(Pos2::ZERO, vec2(wide, mark));
                let a = (slam * 3.0).min(1.0);
                let mut i = Ink::for_ui(ui);
                i.fill(
                    &Path::rounded(frame, mark * 0.15).transform(&turn),
                    fade(WHITE, 0.92 * a),
                );
                i.stroke(
                    &Path::rounded(frame.shrink(mark * 0.04), mark * 0.13).transform(&turn),
                    mark * 0.075,
                    fade(ink, a),
                );
                i.fill(
                    &l.at(pos2(-l.width / 2.0, l.cap / 2.0)).transform(&turn),
                    fade(ink, a),
                );
                self.stamp = Some((if slam < 1.0 { String::new() } else { key }, i.into_mesh()));
            }
            if let Some((_, m)) = &self.stamp {
                p.add(m.clone());
            }
        }
    }

    /// How it ended.
    fn end(&mut self, ui: &mut Ui, cx: &mut Cx, r: Rect, k: f32) {
        let s = cx.story;
        let p = ui.painter().clone();
        let t = &s.totals;
        let mut stats: Vec<Stat> = Vec::new();
        if t.files > 0 {
            stats.push((
                t.files.to_string(),
                None,
                if t.files == 1 {
                    "file changed"
                } else {
                    "files changed"
                },
            ));
            let gone = (t.del > 0).then(|| format!("\u{2212}{}", t.del));
            stats.push((
                format!("+{}", t.add),
                gone,
                if t.del > 0 {
                    "lines added and removed"
                } else {
                    "lines added"
                },
            ));
        }
        if let Some(x) = t.tests {
            stats.push(if x.failed > 0 {
                (x.failed.to_string(), None, "tests failed")
            } else {
                (
                    x.passed.to_string(),
                    None,
                    if x.passed == 1 {
                        "test passed"
                    } else {
                        "tests passed"
                    },
                )
            });
        }
        if stats.len() != 3 && t.steps > 0 {
            stats.push((
                t.steps.to_string(),
                None,
                if t.steps == 1 { "step" } else { "steps" },
            ));
        }
        stats.push((clock(s.elapsed_ms()), None, "start to finish"));
        stats.truncate(4);
        if s.mood == Mood::Failed {
            failed(&p, cx, r, k, &stats);
            return;
        }
        let rows = stats.len().div_ceil(2) as f32;
        let one = (52.0 * k).min(r.height() * 0.13).max(20.0);
        let cap = (18.0 * k).max(12.0);
        let each = one + cap * 2.3;
        let text = match s.mood {
            Mood::Stopped if s.reply.is_empty() => {
                "You stopped it here. What was built stays.".to_owned()
            }
            _ if s.reply.is_empty() => "The task is finished.".to_owned(),
            _ => s.reply.clone(),
        };
        let space = r.height() - rows * each - 46.0 * k;
        let g = said(&p, &text, r.width() - 52.0 * k, space, k);
        let gh = g.size().y;
        let free = (r.height() - rows * each - gh - 40.0 * k).max(0.0);
        let mut y = r.top() + 18.0 * k + free * 0.28;
        p.galley(pos2(r.center().x, y), g, DARK);
        y += gh + 14.0 * k + free * 0.36;
        for (i, stat) in stats.iter().enumerate() {
            let alone = i % 2 == 0 && i + 1 == stats.len();
            let x = r.left()
                + r.width()
                    * if alone {
                        0.5
                    } else if i % 2 == 0 {
                        0.27
                    } else {
                        0.73
                    };
            let at = pos2(x, y + (i / 2) as f32 * each);
            number(&p, at, stat, one, cap, r.width() * 0.46);
        }
    }

    /// Every step, written on the planks of the quay.
    pub(super) fn quay(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay) {
        let s = cx.story;
        let k = lay.st.k;
        let r = lay.quay;
        let snow = cx.choice("season") == "snow";
        let edge = 13.0 * k;
        let left = r.left() + 14.0 * k;
        let cols = lay.cols;
        let col = (r.width() - 14.0 * k) / cols as f32;
        let (rows, pitch) = (lay.rows, lay.pitch);
        let p = ui.painter().clone();
        p.rect_filled(
            r.expand2(vec2(0.0, 5.0 * k)),
            0.0,
            Color32::from_black_alpha(40),
        );
        // A wide quay is laid with the same few metres of planks again and again.
        let part = col
            * (cols as f32 / (r.width() * ui.pixels_per_point() / 1900.0).ceil().max(1.0))
                .ceil()
                .max(1.0)
            + if cols == 1 { r.width() } else { 0.0 };
        let size = vec2(part, r.height());
        let tag = u64::from(snow) + rows as u64 * 2;
        if let Some(a) = self.timber(ui, "quay", size, super::QUAY_PIXELS, tag, || {
            wood::quay(part / k, r.height() / k, edge / k, pitch / k, col / k, snow)
        }) {
            let mut x = r.left();
            while x < r.right() {
                a.paint(
                    &p.with_clip_rect(r.intersect(p.clip_rect())),
                    Rect::from_min_size(pos2(x, r.top()), size),
                    Color32::WHITE,
                );
                x += part;
            }
        } else {
            p.rect_filled(r, 0.0, rgb(0x4e_301c));
        }
        let all = s.steps.len() + s.ahead.len();
        let total = all.div_ceil(rows).max(1);
        // The latest step stays in view; scrolling looks further back.
        let end = s.steps.len().div_ceil(rows).max(1);
        let base = (end
            .max(total.min(end + usize::from(!s.ahead.is_empty())))
            .saturating_sub(cols)) as f32;
        let over = ui
            .input(|i| i.pointer.hover_pos())
            .is_some_and(|q| r.contains(q))
            && total > cols;
        if over {
            let d = ui.input(|i| i.smooth_scroll_delta());
            let d = if d.y.abs() > d.x.abs() { d.y } else { d.x };
            self.log_back = (self.log_back + d / col).clamp(base - (total - cols) as f32, base);
        } else {
            self.log_back = 0.0;
        }
        let first = if over && self.log_back != 0.0 {
            let v = base - self.log_back;
            self.log_first.put(v);
            v
        } else {
            self.log_first.to(cx, base, 0.12, 0.002)
        };
        let clip = p.with_clip_rect(r.intersect(p.clip_rect()));
        let mut go = None;
        let from = first.floor().max(0.0) as usize * rows;
        for i in from..all.min(from + (cols + 1) * rows) {
            let ahead = i >= s.steps.len();
            let Some(x) = (if ahead {
                s.ahead.get(i - s.steps.len())
            } else {
                s.steps.get(i)
            }) else {
                continue;
            };
            let at = pos2(
                left + ((i / rows) as f32 - first) * col,
                r.top() + edge + 2.0 * k + (i % rows) as f32 * pitch,
            );
            let slot = Rect::from_min_size(at, vec2(col - 14.0 * k, pitch - 1.4 * k));
            let needs =
                !ahead && s.mood == Mood::Needs && s.needs.as_ref().and_then(|n| n.step) == Some(i);
            let live = !ahead && !needs && (x.active || x.open()) && s.mood == Mood::Working;
            let drop = if ahead {
                1.0
            } else {
                ease::back(cx.t01(x.on, 0.0, 0.35))
            };
            let a = if ahead { 0.42 } else { 1.0 };
            let resp = crate::kit::hit(
                ui,
                slot.intersect(r),
                ("step", i),
                &format!("Go to {}", clock(x.start_ms.saturating_sub(s.start_ms))),
            );
            if resp.clicked() {
                go = Some((i, ahead));
            }
            let slot = slot.translate(vec2(0.0, (1.0 - drop) * -14.0 * k));
            if needs {
                clip.rect_filled(slot, 5.0 * k, NEED);
            } else if live {
                clip.rect_filled(
                    slot,
                    5.0 * k,
                    if resp.hovered() {
                        rgb(0xff_e08a)
                    } else {
                        YELLOW
                    },
                );
            } else if resp.hovered() {
                clip.rect_filled(slot, 5.0 * k, rgb(0x7a_5232));
            }
            let (ink, soft, res) = if needs {
                (Color32::WHITE, Color32::WHITE, Color32::WHITE)
            } else if live {
                (DARK, DARK, DARK)
            } else {
                (
                    CREAM,
                    rgb(0xe9_cfa2),
                    if x.failed() {
                        rgb(0xff_b39c)
                    } else {
                        rgb(0xff_df9c)
                    },
                )
            };
            let (ink, soft, res) = (fade(ink, a), fade(soft, a), fade(res, a));
            let y = slot.center().y;
            let size = lay.tiny;
            let time = put(
                &clip,
                pos2(slot.left() + 7.0 * k, y),
                Align2::LEFT_CENTER,
                &clock(x.start_ms.saturating_sub(s.start_ms)),
                LOG,
                size,
                soft,
            );
            let mut q = (slot.left() + 7.0 * k + size * 2.4).max(time.right() + 6.0 * k);
            let hp = size * 1.18;
            if !ahead && r.contains(pos2(q, y)) {
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
                child.set_clip_rect(clip.clip_rect());
                peg(
                    &mut self.art,
                    &child,
                    pos2(q + hp * 0.39, y + hp * 0.5),
                    hp,
                    x.agent,
                );
            }
            q += hp * 0.8 + 6.0 * k;
            // While it is being typed, the lines so far.
            let typed = s
                .codes
                .iter()
                .find(|c| !ahead && c.step == Some(i) && c.typing());
            let part = typed.map_or(1.0, |c| c.typed as f32 / c.chars.max(1) as f32);
            let result = result(x, needs, live, part);
            let end = slot.right() - 7.0 * k;
            let mut room = end - q;
            if !result.is_empty() {
                let (t, z) = fit(&clip, &result, TIGHT, size, size, room * 0.5);
                let b = put(&clip, pos2(end, y), Align2::RIGHT_CENTER, &t, TIGHT, z, res);
                room = b.left() - 8.0 * k - q;
            }
            let verb = if needs {
                "Asks you".to_owned()
            } else if live {
                x.verb.clone()
            } else {
                past(x)
            };
            let v = put_fit(
                &clip,
                pos2(q, y),
                Align2::LEFT_CENTER,
                &verb,
                TIGHT,
                size,
                size,
                room,
                ink,
            );
            let what = match x.kind {
                Kind::Spawn => x
                    .spawned
                    .and_then(|a| s.agents.get(a))
                    .map_or_else(|| x.target.clone(), |a| format!("a helper: {}", a.name)),
                Kind::Read | Kind::Edit if !x.full.is_empty() => {
                    // The path when it fits, else the name.
                    let left = room - v.width() - 6.0 * k;
                    if width(&clip, &x.full, LOG, size) <= left {
                        x.full.clone()
                    } else {
                        x.target.clone()
                    }
                }
                Kind::Reply => String::new(),
                _ => x.target.clone(),
            };
            let left = room - v.width() - 6.0 * k;
            if left > size * 2.0 && !what.is_empty() {
                put_fit(
                    &clip,
                    pos2(v.right() + 6.0 * k, y),
                    Align2::LEFT_CENTER,
                    &what,
                    LOG,
                    size,
                    size,
                    left,
                    ink,
                );
            }
        }
        if all == 0 {
            let at = pos2(left + 8.0 * k, r.top() + edge + pitch * 0.5);
            put_fit(
                &p,
                at,
                Align2::LEFT_CENTER,
                "Every step will be written here",
                LOG,
                lay.tiny * 1.1,
                11.0,
                r.width() - 40.0 * k,
                rgb(0xe9_cfa2),
            );
        }
        if first > 0.4 {
            // More to the left.
            let mut m = egui::Mesh::default();
            let w = 30.0 * k;
            let (a, b) = (rgba(0x2a_1709, 0.9), rgba(0x2a_1709, 0.0));
            m.colored_vertex(pos2(r.left(), r.top() + edge), a);
            m.colored_vertex(pos2(r.left() + w, r.top() + edge), b);
            m.colored_vertex(pos2(r.left(), r.bottom()), a);
            m.colored_vertex(pos2(r.left() + w, r.bottom()), b);
            m.add_triangle(0, 1, 2);
            m.add_triangle(1, 3, 2);
            p.add(m);
        }
        if let Some((i, ahead)) = go {
            if ahead {
                if let Some(x) = s.ahead.get(i - s.steps.len()) {
                    cx.act(LookAction::Seek(x.end_ms.unwrap_or(x.start_ms)));
                }
            } else {
                cx.seek_step(i);
            }
        }
    }

    /// What things mean, in a few words.
    pub(super) fn key(&mut self, ui: &mut Ui, cx: &mut Cx, lay: &Lay) {
        if !cx.legend {
            return;
        }
        let k = lay.st.k;
        let p = ui.painter();
        let size = ((13.5 * k).max(11.0) * cx.small.clamp(0.95, 1.1)).max(11.0);
        let lines = [
            "A house is a file: a row of bricks for each added line",
            "Yellow is at work now, pink needs you",
        ];
        if !lay.roof {
            // Below the words of the board, there is room.
            let h = lay.head;
            let ink = if cx.story.mood == Mood::Needs {
                Color32::WHITE
            } else {
                HONEY
            };
            let g = wrapped(
                p,
                &lines.join("\n"),
                TEXT,
                size,
                1.3,
                h.width() - 48.0 * k,
                4,
                ink,
            );
            p.galley(
                pos2(h.left() + 24.0 * k, h.bottom() - g.size().y - 20.0 * k),
                g,
                ink,
            );
            return;
        }
        let b = lay.board;
        let tall = lay.ground - b.bottom();
        let side = if tall > size * 3.0 {
            64.0 * k
        } else {
            58.0 * k
        };
        let r = Rect::from_min_max(
            pos2(b.left() + side, b.bottom() + tall * 0.09),
            pos2(b.right() - side, lay.ground - tall * 0.05),
        );
        panel(p, r, 6.0 * k, PAPER, rgb(0xdc_c49a), 3.0 * k);
        if tall > size * 3.0 {
            let room = r.width() - 14.0 * k;
            let house = [lines[0], "House: a file. Bricks: added lines"]
                .into_iter()
                .find(|t| width(p, t, TEXT, 11.0) <= room)
                .unwrap_or("A house is a file");
            for (i, t) in [house, lines[1]].into_iter().enumerate() {
                let y = r.top() + r.height() * (0.29 + 0.4 * i as f32);
                put_fit(
                    p,
                    pos2(r.center().x, y),
                    Align2::CENTER_CENTER,
                    t,
                    TEXT,
                    size,
                    11.0,
                    room,
                    DARK,
                );
            }
        } else {
            let room = r.width() - 14.0 * k;
            let short = [
                "Yellow is at work, pink needs you",
                "Yellow: at work, pink: needs you",
                "Pink needs you",
            ];
            let one = lines.join(".  ");
            let t = std::iter::once(one.as_str())
                .chain(short)
                .find(|t| width(p, t, TEXT, size) <= room)
                .unwrap_or("Pink needs you");
            put_fit(
                p,
                r.center() - vec2(0.0, k),
                Align2::CENTER_CENTER,
                t,
                TEXT,
                size,
                11.0,
                room,
                DARK,
            );
        }
    }
}

/// `text` without its line breaks.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A path, or only the file's name when the path would lose its end.
fn short_path<'a>(
    p: &Painter,
    path: &'a str,
    name: &'a str,
    face: Face,
    min: f32,
    room: f32,
) -> &'a str {
    if name.is_empty() || width(p, path, face, min) <= room {
        path
    } else {
        name
    }
}

/// Lines added and removed, in short.
pub(super) fn changed(add: u32, del: u32) -> String {
    match (add, del) {
        (a, 0) => format!("+{a}"),
        (0, d) => format!("\u{2212}{d}"),
        (a, d) => format!("+{a} \u{2212}{d}"),
    }
}

/// The number of lines under a file's name, or the words that stand there instead.
type Counts = (f32, Vec<(Arc<Galley>, Color32)>);
fn counts(p: &Painter, s: &Sign, size: f32) -> Option<Counts> {
    let mut parts = Vec::new();
    if s.note.is_empty() {
        if s.add > 0 || s.del > 0 {
            parts.push((
                galley(p, &format!("+{}", s.add), TIGHT, size, Color32::PLACEHOLDER),
                GREEN,
            ));
            if s.del > 0 {
                parts.push((
                    galley(
                        p,
                        &format!("\u{2212}{}", s.del),
                        TIGHT,
                        size,
                        Color32::PLACEHOLDER,
                    ),
                    rgb(0xa1_3319),
                ));
            }
        }
    } else {
        parts.push((
            galley(p, &s.note, TIGHT, size, Color32::PLACEHOLDER),
            Color32::WHITE,
        ));
    }
    let gaps = parts.len().saturating_sub(1) as f32 * size * 0.45;
    let w = parts.iter().map(|g| g.0.size().x).sum::<f32>() + gaps;
    (!parts.is_empty()).then_some((w, parts))
}

/// A step's result at the end of its line.
fn result(x: &Step, needs: bool, live: bool, part: f32) -> String {
    if needs {
        return "waiting".to_owned();
    }
    if x.kind == Kind::Edit && (x.add > 0 || x.del > 0) {
        let so_far = |n: u32| (n as f32 * part).round() as u32;
        return changed(so_far(x.add), so_far(x.del));
    }
    if live && x.open() {
        return String::new();
    }
    if x.result.is_empty() && x.failed() {
        "failed".to_owned()
    } else {
        x.result.clone()
    }
}

/// Lays `text` out in at most `rows` lines, each in the middle: draw it at the middle of its top.
#[allow(clippy::too_many_arguments)]
pub(super) fn middle(
    p: &Painter,
    text: &str,
    face: Face,
    size: f32,
    lead: f32,
    max_w: f32,
    rows: usize,
    color: Color32,
) -> Arc<Galley> {
    let mut job = (*wrapped(p, text, face, size, lead, max_w, rows, color).job).clone();
    job.halign = Align::Center;
    p.layout_job(job)
}

/// A number of the closing sheet: how many, how many gone, and of what.
type Stat = (String, Option<String>, &'static str);

/// A number and what it counts, the middle of its top at `at`.
fn number(p: &Painter, at: Pos2, (a, b, label): &Stat, one: f32, cap: f32, room: f32) {
    let ink = if label.contains("failed") {
        RED
    } else if label.starts_with("lines") {
        GREEN
    } else {
        DARK
    };
    let both = format!("{a}{}", b.as_deref().unwrap_or(""));
    let (_, size) = fit(p, &both, BIG, one.min(60.0), 14.0, room * 0.87);
    let ga = galley(p, a, BIG, size, ink);
    let gb = b.as_ref().map(|b| galley(p, b, BIG, size, RED));
    let w = ga.size().x + gb.as_ref().map_or(0.0, |g| g.size().x + size * 0.2);
    let next = ga.size().x + size * 0.2;
    p.galley(pos2(at.x - w / 2.0, at.y), ga, ink);
    if let Some(g) = gb {
        p.galley(pos2(at.x - w / 2.0 + next, at.y), g, RED);
    }
    // A narrow sheet gets a shorter word, not a cut one.
    let label = if fit(p, label, TEXT, cap, 11.0, room).0 == *label {
        label
    } else {
        brief(label)
    };
    put_fit(
        p,
        pos2(at.x, at.y + size * 1.22 + cap * 0.5),
        Align2::CENTER_CENTER,
        label,
        TEXT,
        cap,
        11.0,
        room,
        SOFT,
    );
}

/// The same in one word.
fn brief(label: &str) -> &str {
    match label {
        "start to finish" => "in all",
        "file changed" => "file",
        "files changed" => "files",
        "tests failed" => "failed",
        "test passed" | "tests passed" => "passed",
        l if l.starts_with("lines") => "lines",
        l => l,
    }
}

/// The part of the output to show in `n` lines: its end, or from the line that says what went
/// wrong when that is further up.
fn telling(lines: &[String], n: usize) -> &[String] {
    let n = n.min(lines.len());
    let from = lines.len() - n;
    let bad = |l: &String| code::verdict(l) == Some(false);
    let from = if lines[from..].iter().any(bad) {
        from
    } else {
        lines[..from].iter().rposition(bad).unwrap_or(from)
    };
    &lines[from..from + n]
}

/// The agent's own words, as large as all of them fit in `space` points.
fn said(p: &Painter, text: &str, room: f32, space: f32, k: f32) -> Arc<Galley> {
    let mut size = (33.0 * k).max(16.0);
    let floor = (15.0 * k).max(12.0);
    loop {
        let most = ((space / (size * 1.28)) as usize).max(1);
        let face = if size > 22.0 * k { BIG } else { TEXT };
        let g = middle(p, text, face, size, 1.28, room, most, DARK);
        if !g.elided || size <= floor {
            return g;
        }
        size = (size * 0.9).max(floor);
    }
}

/// How it went wrong: the agent's words, and what the last step printed.
fn failed(p: &Painter, cx: &Cx, r: Rect, k: f32, stats: &[Stat]) {
    let s = cx.story;
    let room = r.width() - 44.0 * k;
    // The numbers matter less now: one row of them.
    let (one, cap) = ((30.0 * k).max(17.0), (15.0 * k).max(11.0));
    let foot = one + cap * 1.9 + 10.0 * k;
    let what = super::culprit(s);
    let size = (15.5 * k).max(11.5) * cx.small.clamp(0.96, 1.1);
    let row = size * 1.45;
    let pad = 11.0 * k;
    let lines: Vec<String> = what
        .and_then(|(i, _)| s.term.as_ref().filter(|t| t.step == i))
        .map(|t| {
            t.lines
                .iter()
                .filter(|l| !l.trim().is_empty())
                .map(|l| l.trim_end().to_owned())
                .collect()
        })
        .unwrap_or_default();
    let high = |n: usize| row * (1.0 + n as f32) + pad * 2.0;
    // The words come first; the output gets what they leave.
    let text = if s.reply.is_empty() {
        "It ended with an error."
    } else {
        &s.reply
    };
    let whole = r.height() - foot - 40.0 * k;
    let strip = if what.is_some() {
        high(lines.len().min(1))
    } else {
        0.0
    };
    let words = said(p, text, room, (whole - strip - 12.0 * k).max(size), k);
    let left = whole - words.size().y - 12.0 * k;
    let n = if what.is_none() {
        0
    } else {
        ((((left - pad * 2.0) / row) as usize).saturating_sub(1))
            .min(lines.len())
            .min(7)
    };
    let strip = if what.is_some() && left >= high(0) {
        high(n)
    } else {
        0.0
    };
    let free = (left - strip).max(0.0);
    let mut y = r.top() + 20.0 * k + free * 0.3;
    let wh = words.size().y;
    p.galley(pos2(r.center().x, y), words, DARK);
    y += wh + 14.0 * k + free * 0.3;
    if let Some((_, x)) = what.filter(|_| strip > 0.0) {
        let b = Rect::from_min_size(pos2(r.center().x - room / 2.0, y), vec2(room, strip));
        p.rect_filled(b, 8.0 * k, DARK);
        let at = |i: usize| pos2(b.left() + 14.0 * k, b.top() + pad + row * (i as f32 + 0.5));
        let tag = put(
            p,
            pos2(b.right() - 14.0 * k, at(0).y),
            Align2::RIGHT_CENTER,
            "failed",
            BIG,
            size,
            SALMON,
        );
        let what = if x.kind == Kind::Run {
            format!("$ {}", one_line(&x.full))
        } else {
            format!("{} {}", past(x), x.target)
        };
        put_fit(
            p,
            at(0),
            Align2::LEFT_CENTER,
            &what,
            MONO_BOLD,
            size,
            size,
            tag.left() - at(0).x - 12.0 * k,
            PAPER,
        );
        for (i, l) in telling(&lines, n).iter().enumerate() {
            let bad = code::verdict(l) == Some(false);
            put_fit(
                p,
                at(i + 1),
                Align2::LEFT_CENTER,
                l,
                MONO,
                size,
                size,
                room - 28.0 * k,
                if bad { SALMON } else { HONEY },
            );
        }
    }
    let each = r.width() * 0.94 / stats.len().max(1) as f32;
    for (i, (a, b, label)) in stats.iter().enumerate() {
        let label = if label.starts_with("lines") {
            "lines"
        } else {
            label
        };
        let at = pos2(
            r.left() + r.width() * 0.03 + each * (i as f32 + 0.5),
            r.bottom() - foot,
        );
        number(p, at, &(a.clone(), b.clone(), label), one, cap, each * 0.94);
    }
}

/// The question, and the way to answer it.
fn ask(ui: &mut Ui, cx: &mut Cx, r: Rect, k: f32) {
    let s = cx.story;
    let Some(n) = &s.needs else { return };
    let p = ui.painter().clone();
    // All of a long command must be there to read: what is around it makes room.
    let long = n.what.chars().count() > 110;
    let room = r.width() - if long { 40.0 } else { 52.0 } * k;
    let big = if long { 29.0 * k } else { 38.0 * k }
        .max(18.0)
        .min(r.height() * 0.13);
    // In a small window the rest shrinks further, so the command keeps its room.
    let tight = long && r.height() < n.what.chars().count() as f32 * 1.3;
    let text = if long { 17.0 * k } else { 20.0 * k }.max(if tight { 11.0 } else { 13.0 });
    let button = if long { 64.0 * k } else { 92.0 * k }
        .min(r.height() * 0.25)
        .max(if tight { 30.0 } else { 36.0 });
    let mut one = big;
    let title = loop {
        let g = middle(&p, &n.ask, BIG, one, 1.18, room, 2, DARK);
        if g.rows.len() < 2
            || one <= if tight { 14.0 } else { 17.0 }
            || r.height() > 330.0 * k.max(1.0)
        {
            break g;
        }
        one = (one * 0.9).max(if tight { 14.0 } else { 17.0 });
    };
    let who = s
        .agents
        .get(n.agent)
        .filter(|a| !a.is_main())
        .map(|a| format!("{} asks", a.name));
    let why = if n.why.is_empty() {
        who.unwrap_or_default()
    } else {
        n.why.clone()
    };
    let spare = r.height() - button - title.size().y - text * 1.3 - 54.0 * k;
    let why = middle(
        &p,
        &why,
        TEXT,
        text,
        1.3,
        room,
        ((spare / (text * 1.3)) as usize).clamp(1, if tight { 2 } else { 3 }),
        DARK,
    );
    let is_code = n.permission || n.kind == Kind::Run;
    // The command itself, as large as it fits.
    let space = (r.height()
        - button
        - title.size().y
        - if why.is_empty() { 0.0 } else { why.size().y }
        - if tight { 48.0 } else { 74.0 } * k)
        .max(24.0);
    let mut size = if is_code { 33.0 * k } else { 27.0 * k }.max(14.0);
    let floor = (13.0 * k).max(11.0);
    let (face, ink) = if is_code { (MONO, PAPER) } else { (TEXT, DARK) };
    let lead = if long { 1.22 } else { 1.3 };
    let what = loop {
        let rows = (((space - 20.0 * k) / (size * lead)) as usize).max(1);
        // Long ones start at the left, as in a terminal.
        let lay = if long { wrapped } else { middle };
        let g = lay(&p, &n.what, face, size, lead, room - 30.0 * k, rows, ink);
        if (!g.elided && (g.rows.len() <= 2 || size < 22.0 * k)) || size <= floor {
            break g;
        }
        size = (size * 0.92).max(floor);
    };
    let hw = if n.what.is_empty() {
        0.0
    } else {
        what.size().y + if is_code { 26.0 * k } else { 8.0 * k }
    };
    let all = title.size().y + hw + why.size().y + button + 40.0 * k;
    let gap = ((r.height() - all) / 4.0).clamp(2.0, 34.0 * k);
    let mut y = r.top() + ((r.height() - all - gap * 3.0) / 2.0).max(8.0 * k) + 8.0 * k;
    let mid = r.center().x;
    let th = title.size().y;
    p.galley(pos2(mid, y), title, DARK);
    y += th + gap;
    if hw > 0.0 {
        let b = Rect::from_min_size(pos2(r.left() + 26.0 * k, y), vec2(room, hw));
        if is_code {
            p.rect_filled(b, 10.0 * k, DARK);
        }
        let top = y + (hw - what.size().y) / 2.0;
        let x = if long { b.left() + 15.0 * k } else { mid };
        if what.elided {
            // The rest of a command that no small window can hold.
            ui.interact(b, ui.scope_id().with("whole command"), egui::Sense::hover())
                .on_hover_text(&n.what);
        }
        p.galley(pos2(x, top), what, ink);
        y += hw + gap * 0.8;
    }
    let wh = why.size().y;
    p.galley(pos2(mid, y), why, DARK);
    y += wh + gap;
    let b = Rect::from_min_size(
        pos2(r.left() + 26.0 * k, y.min(r.bottom() - button - 12.0 * k)),
        vec2(room, button),
    );
    open_chat(ui, cx, b, (36.0 * k).max(16.0).min(button * 0.5));
}

/// The file being changed.
fn code_sheet(ui: &Ui, cx: &mut Cx, r: Rect, k: f32, i: usize) {
    let s = cx.story;
    let Some(c) = s.codes.get(i) else { return };
    let p = ui.painter();
    let head = (44.0 * k).max(26.0);
    let size = (18.0 * k).max(13.0);
    let bar = Rect::from_min_size(r.min, vec2(r.width(), head));
    let y = bar.center().y;
    let step = c.step.and_then(|i| s.steps.get(i));
    let (add, del) = step.map_or((c.added, c.removed), |x| (x.add, x.del));
    let f = if c.chars == 0 {
        1.0
    } else {
        c.typed as f32 / c.chars as f32
    };
    let part = |n: u32| (n as f32 * f).round() as u32;
    let mut x = r.right() - 16.0 * k;
    if del > 0 {
        x = put(
            p,
            pos2(x, y),
            Align2::RIGHT_CENTER,
            &format!("\u{2212}{}", part(del)),
            BIG,
            size,
            rgb(0xff_c0a0),
        )
        .left()
            - 10.0 * k;
    }
    if add > 0 || del == 0 {
        x = put(
            p,
            pos2(x, y),
            Align2::RIGHT_CENTER,
            &format!("+{}", part(add)),
            BIG,
            size,
            rgb(0xff_dc7a),
        )
        .left()
            - 12.0 * k;
    }
    put_fit(
        p,
        pos2(r.left() + 16.0 * k, y),
        Align2::LEFT_CENTER,
        short_path(p, &c.path, &c.name, BIG, 12.5, x - r.left() - 16.0 * k),
        BIG,
        size,
        12.5,
        x - r.left() - 16.0 * k,
        CHALK,
    );
    p.hline(
        bar.x_range(),
        bar.bottom(),
        (2.0 * k, Color32::from_white_alpha(70)),
    );
    // When all of it is new, marking it would say nothing.
    let part_of = c.changed.1.saturating_sub(c.changed.0) * 5 < c.lines.len() * 4;
    let teal = rgb(0x9f_e3dc);
    let syntax = Syntax {
        keyword: teal,
        string: rgb(0xff_dc7a),
        number: rgb(0xff_dc7a),
        comment: rgb(0xa9_c4d2),
        types: teal,
        ..Syntax::one(CHALK)
    };
    let body = Rect::from_min_max(
        pos2(r.left() + 14.0 * k, bar.bottom() + 8.0 * k),
        r.max - vec2(8.0, 6.0) * k,
    );
    let numbers = r.width() > 560.0;
    // A little smaller when that is all a long line needs to fit.
    let most = c
        .lines
        .iter()
        .take(60)
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0) as f32
        + if numbers { 6.0 } else { 1.0 };
    let full = (15.6 * k).max(12.0) * cx.small;
    let line = (body.width() / most / 0.5).clamp((full * 0.86).max(11.0), full * 1.2);
    let st = CodeStyle {
        face: MONO,
        size: line,
        lead: 1.4,
        syntax,
        numbers: numbers.then_some(rgb(0x7f_a5ba)),
        wash: part_of.then_some(Color32::from_white_alpha(13)),
        caret: rgb(0xff_d34d),
    };
    let c = c.clone();
    code::code(p, body, &c, &st, cx);
}
