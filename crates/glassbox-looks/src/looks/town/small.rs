//! The small form: a board with a window that follows the builder around the same town.

use egui::{Align2, Color32, CornerRadius, Rect, Stroke, StrokeKind, Ui, pos2, vec2};

use super::gpu::Camera;
use super::words::{changed, open_chat_light, peg};
use super::{
    BIG, CREAM, DARK, HONEY, MONO, NEED, NEED_LOW, TEXT, Town, YELLOW, big, sky, subject, wood,
};
use crate::host::{Cx, LookAction};
use crate::kit::text::{put, put_fit, width, wrapped};
use crate::kit::{fade, hit, mix, rgb, rgba};
use crate::story::{Kind, Mood, Story, clock};

const FRAME: Color32 = rgb(0x3a_220f);

/// How the parts lie.
struct Plan {
    window: Option<Rect>,
    text: Rect,
    roof: f32,
    /// Sizes of the big words, the line under them and the last line.
    sizes: [f32; 3],
}

fn plan(r: Rect) -> Plan {
    let (w, h) = (r.width(), r.height());
    if h < 92.0 {
        let one = (h * 0.4).clamp(18.0, 27.0);
        let text = Rect::from_min_max(r.min + vec2(16.0, 5.0), r.max - vec2(14.0, 6.0));
        return Plan {
            window: None,
            text,
            roof: 0.0,
            sizes: [one, one * 0.62, 11.0],
        };
    }
    let roof = 18.0;
    if h > 200.0 && w < h * 2.1 {
        // The picture above, the words below.
        let words = 116.0_f32.min(h * 0.46);
        let window = Rect::from_min_max(
            r.min + vec2(14.0, roof + 4.0),
            pos2(r.right() - 14.0, r.bottom() - words - 10.0),
        );
        let text = Rect::from_min_max(
            pos2(r.left() + 18.0, window.bottom() + 4.0),
            r.max - vec2(18.0, 13.0),
        );
        return Plan {
            window: Some(window),
            text,
            roof,
            sizes: [33.0, 16.0, 14.0],
        };
    }
    let k = (h / 150.0).clamp(0.7, 1.9);
    let window = Rect::from_min_max(
        r.min + vec2(14.0, roof + 4.0),
        pos2(r.left() + 14.0 + (w - 28.0) * 0.445, r.bottom() - 14.0),
    );
    let text = Rect::from_min_max(
        pos2(window.right() + 14.0, window.top()),
        pos2(r.right() - 20.0, window.bottom()),
    );
    Plan {
        window: Some(window),
        text,
        roof,
        sizes: [
            33.0 * k.min(1.5),
            16.0 * k.min(1.4),
            14.0 * k.clamp(0.86, 1.3),
        ],
    }
}

/// The last line: the newest thing written, printed or counted, and whether it is code or bad news.
fn more(s: &Story) -> (String, bool, bool) {
    let step = s.now_step();
    match s.mood {
        Mood::Done | Mood::Failed | Mood::Stopped => {
            let t = &s.totals;
            let line = if t.files > 0 {
                format!(
                    "{} file{}, {}",
                    t.files,
                    if t.files == 1 { "" } else { "s" },
                    changed(t.add, t.del)
                )
            } else {
                format!(
                    "{} step{} in {}",
                    t.steps,
                    if t.steps == 1 { "" } else { "s" },
                    clock(s.elapsed_ms())
                )
            };
            return (line, false, false);
        }
        Mood::Empty => return ("The town builds what you ask for".to_owned(), false, false),
        Mood::Working if super::hushed(s) => {
            let line = super::last_step(s).map(|(what, ago)| format!("{what}, {ago}"));
            return (line.unwrap_or_default(), false, false);
        }
        _ => {}
    }
    let kind = step.map(|x| x.kind);
    match kind {
        Some(Kind::Edit) => {
            let line = s
                .code()
                .filter(|c| c.step == s.now.step)
                .and_then(|c| c.shown(c.head().0))
                .map(|l| l.trim().to_owned())
                .unwrap_or_default();
            (line, true, false)
        }
        Some(Kind::Run) => {
            let line = s
                .term
                .as_ref()
                .filter(|t| Some(t.step) == s.now.step)
                .and_then(|t| {
                    t.lines
                        .iter()
                        .take(t.shown)
                        .rev()
                        .find(|l| !l.trim().is_empty())
                })
                .map(|l| l.trim().to_owned())
                .unwrap_or_default();
            if line.is_empty()
                && let Some(x) = step.filter(|x| x.open())
            {
                return (
                    format!("{} so far", clock(x.took_ms(s.now_ms))),
                    false,
                    false,
                );
            }
            let bad = crate::kit::code::verdict(&line) == Some(false)
                || step.is_some_and(crate::story::Step::failed);
            (line, true, bad)
        }
        _ => (
            step.map(|x| x.result.clone()).unwrap_or_default(),
            false,
            step.is_some_and(crate::story::Step::failed),
        ),
    }
}

impl Town {
    pub(super) fn small(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx) {
        let s = cx.story;
        let plan = plan(rect);
        let snow = cx.choice("season") == "snow";
        // The board. Only it takes clicks; the corners around it are empty.
        let size = rect.size();
        let own = plan.window.map(|w| w.translate(-rect.min.to_vec2()));
        let tag = u64::from(snow) + own.map_or(0, |w| w.width().to_bits() as u64);
        let solid = Color32::WHITE.gamma_multiply(cx.opacity.clamp(0.2, 1.0));
        if let Some(b) = self.timber(ui, "small", size, 1.0, tag, || {
            wood::small(size.x, size.y, own, plan.roof, snow)
        }) {
            b.paint(ui.painter(), rect, solid);
        } else {
            ui.painter()
                .rect_filled(rect.shrink(7.0), 9.0, fade(rgb(0x59_361e), cx.opacity));
        }

        if let Some(w) = plan.window {
            self.view(ui, cx, w);
        } else {
            self.gpu = None;
        }

        let needs = s.mood == Mood::Needs;
        let r = plan.text;
        let verb = super::verb(s);
        let (mut what, mut is_code) = subject(cx);
        // In one line the agent's own words say more than what they are about.
        if s.mood == Mood::Failed && plan.window.is_none() && !s.reply.is_empty() {
            what = s.reply.replace('\n', " ");
            is_code = false;
        }
        if s.mood == Mood::Working
            && matches!(s.now.kind, Kind::Read | Kind::Edit)
            && what.chars().count() > 26
        {
            what.clone_from(&s.now.target);
        }
        let face = if is_code { MONO } else { TEXT };
        let [one, two, three] = plan.sizes;
        let p = ui.painter().clone();
        let words = cx.small.clamp(0.95, 1.12);

        if needs {
            let on = s.needs.as_ref().map_or(9.0, |n| n.on);
            let calm = cx.t01(on, 0.0, 3.0);
            let beat = if calm < 1.0 {
                (on * 6.0).sin().abs() * 2.5 * (1.0 - calm)
            } else {
                0.0
            };
            let q = if plan.window.is_some() {
                r.expand2(vec2(8.0, 2.0))
            } else {
                r.expand2(vec2(7.0, 1.0))
            }
            .expand(beat);
            p.rect_filled(q, 6.0, NEED_LOW);
            p.rect_filled(q.with_max_y(q.bottom() - 4.0), 6.0, NEED);
            p.hline(
                (q.left() + 5.0)..=(q.right() - 5.0),
                q.top() + 1.5,
                (2.5, rgb(0xff_6d9f)),
            );
        }

        if plan.window.is_none() {
            self.line(ui, cx, r, one, two * words, &verb, &what, face);
            return;
        }

        let left = r.left();
        // Helpers wait their turn in the corner.
        let crew: Vec<usize> = s
            .helpers()
            .filter(|(_, a)| !a.done())
            .map(|(i, _)| i)
            .take(4)
            .collect();
        let helpers = s.helpers().filter(|(_, a)| !a.done()).count();
        let mut room = r.width();
        if !needs && !crew.is_empty() {
            let hp = one * 0.78;
            let step = hp * 0.86;
            let mut x = r.right() - hp * 0.35;
            if helpers > crew.len() {
                let t = put(
                    &p,
                    pos2(r.right(), r.top() + one * 0.62),
                    Align2::RIGHT_CENTER,
                    &format!("+{}", helpers - crew.len()),
                    BIG,
                    three,
                    CREAM,
                );
                x = t.left() - hp * 0.5;
            }
            for i in crew.iter().rev() {
                peg(
                    &mut self.art,
                    ui,
                    pos2(x, r.top() + one * 0.62 + hp * 0.5),
                    hp,
                    *i,
                );
                x -= step;
            }
            room = x - left + hp * 0.3;
        }
        let ink = if needs { Color32::WHITE } else { CREAM };
        big(
            &mut self.words,
            &p,
            "small",
            &verb,
            pos2(left, r.top() + one * 0.62),
            one,
            room,
            ink,
        );
        let y = r.top() + one * 1.2 + two * 0.62;
        let bar = r.bottom() - 11.0;
        // What went wrong, in as many lines as there are.
        if s.mood == Mood::Failed && !s.reply.is_empty() {
            let top = r.top() + one * 1.2;
            let space = bar - 13.0 - top;
            let mut size = two * words;
            let g = loop {
                let rows = ((space / (size * 1.22)) as usize).max(1);
                let g = wrapped(&p, &s.reply, TEXT, size, 1.22, r.width(), rows, ink);
                if !g.elided || size <= 12.0 {
                    break g;
                }
                size = (size - 1.0).max(12.0);
            };
            p.galley(pos2(left, top), g, ink);
            self.bar(ui, cx, r, bar);
            return;
        }
        // A command too long for one line gets two, so more of it can be read.
        let long = needs && width(&p, &what, face, 13.0) > r.width();
        let mut top = y + two * 0.85;
        if long {
            let g = wrapped(&p, &what, face, 12.0, 1.2, r.width(), 2, ink);
            let at = r.top() + one * 1.18;
            top = at + g.size().y + 3.0;
            p.galley(pos2(left, at), g, ink);
        } else {
            put_fit(
                &p,
                pos2(left, y),
                Align2::LEFT_CENTER,
                &what,
                face,
                two * words,
                12.0,
                r.width(),
                ink,
            );
        }
        if needs {
            let b = Rect::from_min_max(
                pos2(left, top.max(r.bottom() - 48.0)),
                pos2(r.right(), r.bottom() - 6.0),
            );
            // The question itself, when there is room for it.
            if b.top() - top > three * 1.5
                && let Some(n) = &s.needs
            {
                put_fit(
                    &p,
                    pos2(left, top + three * 0.7),
                    Align2::LEFT_CENTER,
                    &n.ask,
                    TEXT,
                    three,
                    11.0,
                    r.width(),
                    Color32::WHITE,
                );
            }
            open_chat_light(ui, cx, b, (b.height() * 0.52).min(21.0));
            if s.replay {
                self.now_button(ui, cx, pos2(r.right(), r.top() + one * 0.62));
            }
            return;
        }
        let y3 = y + two * 0.7 + three * 0.85;
        if bar - y3 > three * 0.9 {
            let (line, code, bad) = more(s);
            let c = if bad { rgb(0xff_b39c) } else { HONEY };
            put_fit(
                &p,
                pos2(left, y3),
                Align2::LEFT_CENTER,
                &line,
                if code { MONO } else { TEXT },
                three * words,
                11.0,
                r.width(),
                c,
            );
        }
        self.bar(ui, cx, r, bar);
    }

    /// The timeline at the bottom, and the way back from the past beside it.
    fn bar(&mut self, ui: &mut Ui, cx: &mut Cx, r: Rect, y: f32) {
        let mut wire = Rect::from_min_max(
            pos2(r.left() + 4.0, y - 10.0),
            pos2(r.right() - 2.0, y + 10.0),
        );
        if cx.story.replay {
            let b = self.now_button(ui, cx, pos2(r.right(), y));
            wire.set_right(b.left() - 14.0);
        }
        self.straight(ui, cx, wire, 1.0);
    }

    /// The picture in the window.
    fn view(&mut self, ui: &mut Ui, cx: &mut Cx, w: Rect) {
        let (at, zoom) = self.life.aim(cx.story);
        let want = [at.x, at.y, at.z, zoom];
        let mut eye = [0.0; 4];
        for (i, v) in want.into_iter().enumerate() {
            eye[i] = self.eye[i].to(cx, v, 0.24, if i == 3 { 0.002 } else { 0.01 });
        }
        let s = 21.0 * (w.width() / 192.0).min(w.height() / 114.0) * eye[3];
        let origin = Camera {
            s,
            cx: 0.0,
            cy: 0.0,
            w: w.width(),
            h: w.height(),
        };
        let to = origin.point(glam::vec3(eye[0], eye[1], eye[2]));
        let camera = Camera {
            cx: w.width() / 2.0 - to.x,
            cy: w.height() / 2.0 - to.y,
            ..origin
        };
        let horizon = w.top() + camera.point(glam::vec3(0.0, 0.0, -11.4)).y;
        let p = ui.painter().with_clip_rect(w.intersect(ui.clip_rect()));
        sky(&p, w, horizon, &self.life.day());
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(w));
        child.set_clip_rect(p.clip_rect());
        let eye = self.eye(cx, camera, true);
        self.picture(
            &child,
            cx,
            w,
            &eye,
            if eye.mirror { 0.6 } else { 0.16 },
            1.6,
        );
        // The edge of the window, over the corners of the picture.
        let p = ui.painter();
        p.rect_stroke(
            w.expand(1.0),
            CornerRadius::same(5),
            Stroke::new(4.0, FRAME),
            StrokeKind::Middle,
        );
        for i in 0..4 {
            let i = i as f32;
            p.hline(
                (w.left() + 2.0)..=(w.right() - 2.0),
                w.top() + 2.0 + i,
                (1.0, Color32::from_black_alpha((70.0 - i * 17.0) as u8)),
            );
        }
    }

    /// One line: what it does, on what, and the way in when it needs you.
    #[allow(clippy::too_many_arguments)]
    fn line(
        &mut self,
        ui: &mut Ui,
        cx: &mut Cx,
        r: Rect,
        one: f32,
        two: f32,
        verb: &str,
        what: &str,
        face: crate::kit::Face,
    ) {
        let s = cx.story;
        let p = ui.painter().clone();
        let mut right = r.right();
        let y = r.center().y - if s.mood == Mood::Needs { 0.0 } else { 3.0 };
        if s.mood == Mood::Needs {
            let w = width(&p, "Open chat", BIG, 16.0) + 22.0;
            let b = Rect::from_min_max(
                pos2(right - w, r.top() + 5.0),
                pos2(right, r.bottom() - 8.0),
            );
            open_chat_light(ui, cx, b, 16.0);
            right = b.left() - 10.0;
        } else if s.replay {
            right = self.now_button(ui, cx, pos2(right, y)).left() - 10.0;
        } else {
            right = put(
                &p,
                pos2(right, y),
                Align2::RIGHT_CENTER,
                &clock(s.elapsed_ms()),
                BIG,
                13.0,
                HONEY,
            )
            .left()
                - 10.0;
        }
        let ink = if s.mood == Mood::Needs {
            Color32::WHITE
        } else {
            CREAM
        };
        let room = right - r.left();
        // The verb may take a little more than half: what it is about must show too.
        let w = big(
            &mut self.words,
            &p,
            "small",
            verb,
            pos2(r.left(), y),
            one,
            if what.is_empty() { room } else { room * 0.56 },
            ink,
        );
        let left = r.left() + w + 10.0;
        if right - left > 40.0 {
            put_fit(
                &p,
                pos2(left, y + 1.0),
                Align2::LEFT_CENTER,
                what,
                face,
                two.max(13.0),
                12.0,
                right - left,
                ink,
            );
        }
        if s.mood != Mood::Needs {
            let y = r.bottom() - 3.0;
            self.straight(
                ui,
                cx,
                Rect::from_min_max(
                    pos2(r.left() + 2.0, y - 6.0),
                    pos2(r.right() - 2.0, y + 6.0),
                ),
                0.5,
            );
        }
    }

    /// "Back to now", its right edge at `at`. Returns its place.
    fn now_button(&mut self, ui: &mut Ui, cx: &mut Cx, at: egui::Pos2) -> Rect {
        let w = width(ui.painter(), "Back to now", BIG, 12.5) + 16.0;
        let b = Rect::from_min_max(pos2(at.x - w, at.y - 10.5), pos2(at.x, at.y + 10.5));
        let r = hit(ui, b, "back", "Back to now");
        let p = ui.painter();
        p.rect_filled(b, 5.0, rgb(0xd7_9f27));
        p.rect_filled(
            b.with_max_y(b.bottom() - 2.0),
            5.0,
            if r.hovered() { rgb(0xff_e59a) } else { YELLOW },
        );
        put(
            p,
            b.center() - vec2(0.0, 1.0),
            Align2::CENTER_CENTER,
            "Back to now",
            BIG,
            12.5,
            DARK,
        );
        if r.clicked() {
            cx.act(LookAction::GoLive);
        }
        b
    }

    /// The sun's wire laid out straight: the timeline.
    fn straight(&mut self, ui: &mut Ui, cx: &mut Cx, r: Rect, k: f32) {
        let s = cx.story;
        // Laid out straight nothing is in its way: at the end it reaches the end.
        let (full, _) = self.life.sun(s);
        let full = if super::over(s) { 1.0 } else { full };
        let full = self.reach.to(cx, full, 0.25, 0.001).max(0.02);
        let at = full * s.cursor();
        let y = r.center().y;
        let x = |f: f32| mix(r.left(), r.right(), f);
        let q = crate::kit::drag(ui, r.expand2(vec2(6.0, 3.0)), "timeline", "Timeline");
        if (q.dragged() || q.clicked())
            && let Some(m) = q.interact_pointer_pos()
        {
            cx.scrub(((m.x - r.left()) / r.width() / full).clamp(0.0, 1.0));
        }
        let p = ui.painter();
        if full < 1.0 {
            p.extend(egui::Shape::dashed_line(
                &[pos2(x(full), y), pos2(x(1.0), y)],
                Stroke::new(1.6, rgba(0xe9_cfa2, 0.38)),
                2.0,
                5.0,
            ));
        }
        p.hline(x(at)..=x(full), y, (2.0, rgba(0xea_b64c, 0.4)));
        p.hline(x(0.0)..=x(at), y, (4.4 * k.max(0.7), rgb(0x2a_1709)));
        p.hline(x(0.0)..=x(at), y, (2.4 * k.max(0.7), rgb(0xea_b64c)));
        let mut last = -100.0;
        for (step, ahead) in s
            .steps
            .iter()
            .filter(|x| x.agent == 0)
            .map(|x| (x, false))
            .chain(s.ahead.iter().map(|x| (x, true)))
        {
            let q = x(full * s.axis.pos(step.start_ms));
            if q - last < 7.0 && !step.failed() {
                continue;
            }
            last = q;
            let c = if step.failed() {
                rgb(0xe0_4a30)
            } else {
                rgb(0xff_e3a0)
            };
            p.circle(
                pos2(q, y),
                2.6 * k.max(0.75),
                fade(c, if ahead { 0.5 } else { 1.0 }),
                Stroke::new(1.0, rgb(0x2a_1709)),
            );
        }
        let side = 26.0 * k.max(0.62);
        let night = match cx.choice("sky") {
            "night" => true,
            "follow" => super::finished(cx),
            _ => false,
        };
        let (name, svg) = if night {
            ("moon", wood::MOON)
        } else {
            ("sun", wood::SUN)
        };
        if let Some(b) = self
            .art
            .get(ui, name, vec2(side, side), 0, || svg.to_owned())
        {
            b.paint_turned(
                ui.painter(),
                pos2(x(at), y),
                vec2(side, side),
                if night { 0.0 } else { at * 3.8 },
                Color32::WHITE,
            );
        }
    }
}
