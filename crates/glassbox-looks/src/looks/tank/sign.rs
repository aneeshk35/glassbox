//! The question when the agent needs the user: a sign held to the glass by two suction cups.

use std::sync::Arc;

use egui::{Align2, Color32, Galley, Painter, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::Tank;
use super::draw::{self, BOLD, MONO_BOLD, PINK, TEXT, WHITE, lay, put_plate, words_fit};
use super::full::{Plan, helper_name};
use crate::host::{Cx, LookAction};
use crate::kit::{self, ease, rgb, text};
use crate::story::{self, Needs, Story};

const INK: Color32 = rgb(0x0006_324f);

/// The sign, laid out: it is as high as what it says needs, as far as the window lets it.
pub struct Sign {
    pub rect: Rect,
    /// Points per design pixel.
    k: f32,
    ask: String,
    /// What it asks about, on its own ground.
    what: Option<(Arc<Galley>, Rect)>,
    why: Option<(Arc<Galley>, egui::Pos2)>,
    button: Rect,
}

impl Sign {
    pub fn new(p: &Painter, pl: &Plan, story: &Story, n: &Needs) -> Sign {
        let g = pl.glass;
        let what = story::one_line(&n.what);
        let long = what.chars().count() > 160;
        let w = (if long { 600.0 } else { 520.0 } * pl.u)
            .max(300.0)
            .min((g.width() - 24.0).max(120.0));
        // In a low window it hangs down over the sand.
        let low = pl.base.top() - 6.0;
        let most = (low - g.top() - 22.0).max(120.0);
        let k = (w / if long { 600.0 } else { 520.0 }).min(most / 250.0);
        let (x, inner) = (34.0 * k, w - 68.0 * k);
        // From the top: the question, what it is about, why, the button.
        let top = 78.0 * k;
        let foot = 24.0 * k;
        let button_h = (if long { 64.0 } else { 76.0 } * k)
            .max(36.0)
            .min(most * 0.3);
        let who = story
            .agents
            .get(n.agent)
            .filter(|_| n.agent > 0)
            .map(|a| format!("Asked by {}. ", helper_name(&a.name)))
            .unwrap_or_default();
        let why = format!("{who}{}", story::one_line(&n.why));
        let why_size = (18.0 * k).max(11.5 * pl.small);
        let free = most - top - button_h - foot;
        let why_of = |keep: bool| {
            let g = (keep && !why.is_empty() && free > why_size * 5.0).then(|| {
                // Its lines never take the room the command needs.
                let rows = if free > why_size * 9.0 { 3 } else { 2 };
                let ink = rgb(0x001c_4a63);
                text::wrapped(p, &why, TEXT, why_size, 1.3, inner - 4.0 * k, rows, ink)
            });
            let h = g.as_ref().map_or(12.0 * k, |g| g.size().y + 30.0 * k);
            (g, h, (free - h).max(20.0))
        };

        // Big when it is short; else as big as lets all of it be read.
        let pad = 13.0 * k;
        let text_w = inner - 34.0 * k;
        let face = if n.permission { MONO_BOLD } else { BOLD };
        let what_of = |room: f32| {
            let size = (28.0 * k).max(14.0);
            if text::width(p, &what, face, size) <= text_w {
                return text::galley(p, &what, face, size, INK);
            }
            let least = 12.0 * pl.small.max(1.0);
            let mut size = (21.0 * k).max(least);
            loop {
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let rows = (((room - pad * 2.0) / (size * 1.24)) as usize).max(1);
                let g = text::wrapped(p, &what, face, size, 1.24, text_w, rows, INK);
                // Up to four lines may be large, more are smaller.
                let calm = g.rows.len() <= 4 || size <= 17.5 * k;
                if size <= least || (!g.elided && calm) {
                    return g;
                }
                size = (size - 1.0).max(least);
            }
        };
        let (mut why_g, mut why_h, mut room) = why_of(true);
        let mut what_g = (!what.is_empty()).then(|| what_of(room));
        if why_g.is_some() && what_g.as_ref().is_some_and(|g| g.elided) {
            // The command matters more; the card below gives the reason too.
            (why_g, why_h, room) = why_of(false);
            what_g = Some(what_of(room));
        }
        let what_h = what_g
            .as_ref()
            .map_or(0.0, |g| (g.size().y + pad * 2.0).max(54.0 * k).min(room));
        let h = (top + what_h + why_h + button_h + foot)
            .max(292.0 * k)
            .min(most);

        let wide = g.width() > w * 1.5;
        let left = if wide {
            g.right() - w - g.width() * 0.055
        } else {
            g.right() - w - 12.0
        };
        let y = g.top() + ((low - g.top() - h) * 0.46).min(74.0 * pl.u).max(16.0);
        let rect = Rect::from_min_size(pos2(left, y), vec2(w, h));
        let button = Rect::from_min_size(
            pos2(rect.left() + x - 2.0 * k, rect.bottom() - button_h - foot),
            vec2(inner + 4.0 * k, button_h),
        );
        let ground =
            Rect::from_min_size(pos2(rect.left() + x, rect.top() + top), vec2(inner, what_h));
        let why = why_g.map(|g| {
            let y = f32::midpoint(ground.bottom(), button.top()) - g.size().y / 2.0;
            (g, pos2(rect.left() + x + 2.0 * k, y))
        });
        Sign {
            rect,
            k,
            ask: n.ask.clone(),
            what: what_g.map(|g| (g, ground)),
            why,
            button,
        }
    }

    /// Draws it; it drops in from above.
    pub fn draw(self, tank: &mut Tank, ui: &mut Ui, p: &Painter, pl: &Plan, cx: &mut Cx) {
        let Some(n) = &cx.story.needs else { return };
        let on = cx.t01(n.on, 0.0, 0.6);
        let r = self.rect;
        let drop = vec2(
            0.0,
            (ease::back(on) - 1.0) * (r.bottom() - pl.glass.top() + 40.0),
        );
        let r = r.translate(drop);
        let p = &p.with_clip_rect(
            pl.all
                .with_min_y(pl.lid.bottom() - 2.0)
                .intersect(p.clip_rect()),
        );
        let k = self.k;
        let rad = 26.0 * k;
        draw::shadow(
            p,
            r.expand(8.0 * k),
            rad + 8.0 * k,
            14.0 * k,
            24.0 * k,
            Color32::from_black_alpha(110),
        );
        for (out, c) in [(9.0, WHITE), (6.5, PINK), (0.0, WHITE)] {
            let out = out * k;
            put_plate(p, r.expand(out), rad + out, &[(0.0, c), (1.0, c)]);
        }
        for x in [r.left() + 70.0 * k, r.right() - 70.0 * k] {
            if let Some(c) = tank
                .art
                .get(ui, "cup", Vec2::splat(54.0 * k), 0, || draw::CUP.to_owned())
            {
                c.paint(
                    p,
                    Rect::from_center_size(pos2(x, r.top() - 5.0 * k), Vec2::splat(54.0 * k)),
                    WHITE,
                );
            }
        }
        words_fit(
            p,
            pos2(r.left() + 34.0 * k, r.top() + 50.0 * k),
            Align2::LEFT_CENTER,
            &self.ask,
            BOLD,
            (37.0 * k).min(58.0),
            14.0,
            r.width() - 68.0 * k,
            INK,
        );
        if let Some((g, box_)) = self.what {
            let box_ = box_.translate(drop);
            put_plate(
                p,
                box_,
                12.0 * k,
                &[
                    (0.0, rgb(0x00c9_dfe9)),
                    (
                        (6.0 * k / box_.height().max(1.0)).min(0.2),
                        rgb(0x00e4_f1f7),
                    ),
                    (1.0, rgb(0x00ea_f5fa)),
                ],
            );
            if g.elided {
                // The rest of a very long one.
                let all = story::one_line(&n.what);
                ui.interact(box_, ui.scope_id().with("asks"), Sense::hover())
                    .on_hover_text(all);
            }
            lay(
                p,
                pos2(box_.left() + 17.0 * k, box_.center().y),
                Align2::LEFT_CENTER,
                g,
                INK,
            );
        }
        if let Some((g, at)) = self.why {
            p.galley(at + drop, g, INK);
        }
        open_chat(
            ui,
            p,
            self.button.translate(drop),
            true,
            (30.0 * k).clamp(16.0, 56.0),
            cx,
        );
    }
}

/// The one button that helps when the agent waits.
pub fn open_chat(ui: &mut Ui, p: &Painter, r: Rect, pink: bool, size: f32, cx: &mut Cx) {
    let hit = kit::hit(ui, r, "open chat", "Open chat");
    let down = hit.is_pointer_button_down_on();
    draw::gel(p, r, pink, down, hit.hovered());
    let c = r.center() + vec2(0.0, if down { r.height() * 0.03 } else { 0.0 });
    words_fit(
        p,
        c,
        Align2::CENTER_CENTER,
        "Open chat",
        BOLD,
        size.min(r.height() * 0.62),
        11.0,
        r.width() - r.height() * 0.5,
        if pink { WHITE } else { rgb(0x00a8_0056) },
    );
    if hit.clicked() {
        cx.act(LookAction::OpenChat);
    }
}
