//! The agent waits for the user: the question, what it is about, why, and the way to the chat, all
//! whole if the page can hold them. Everything here is places, so it can be tested without a
//! window: nothing may stand on anything else, and the sign that says "hold" last of all.

use egui::{Rect, pos2, vec2};

use super::block::{Block, Kind, Letters, Set, Space, block, flow, simple};
use super::labels::top;
use super::plan::{Fig, System};
use super::sheet::Page;
use crate::story::{self, Needs};

/// Where the words of the question begin.
pub const X: f32 = 52.0;

/// The question as it is laid out, in design units.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    /// The music stands at the foot of the page to make room.
    pub low: bool,
    /// How big "Needs you" is next to its usual size.
    pub verb: f32,
    pub what: Block,
    pub ask: Vec<(f32, String)>,
    pub why: Vec<(f32, String)>,
    /// The size of those words.
    pub size: f32,
    pub button: Rect,
    /// Everything that must be read or pressed.
    pub boxes: Vec<Rect>,
    /// Nothing is missing.
    pub whole: bool,
}

/// How wide a row may be whose lower edge is at `y`, so that it stays clear of notes and names.
pub fn room(page: &Page, x: f32, y: f32) -> f32 {
    let c = &page.curve;
    let end = if page.small.is_empty() {
        page.cut.w - 60.0
    } else {
        page.small_x[0] - 30.0
    };
    let clear = |r: f32| {
        let s = c.s(r);
        let name = if r < 240.0 { 5.4 * s + 26.0 } else { 0.0 };
        y < c.y(r) - name.max(6.5 * s)
    };
    // The stave is not always lowest at its start: a big first note makes it bigger there.
    if !clear(x) || !clear(x + 90.0) {
        return 0.0;
    }
    let mut w = end - x;
    while w >= 120.0 {
        if clear(x + w) && clear(x + w * 0.6) {
            return w;
        }
        w -= 12.0;
    }
    0.0
}

/// What the page is asked for.
pub struct Want<'a> {
    pub needs: &'a Needs,
    /// The page as it is, or with the music at its foot.
    pub page: &'a dyn Fn(bool) -> Page,
    pub letters: &'a Letters<'a>,
    /// Multiplies small text.
    pub small: f32,
    /// The smallest letters that can be read, in design units.
    pub least: f32,
    /// How wide "Needs you" is at size 1, and the words on the button.
    pub verb: f32,
    pub button: f32,
}

/// The reason with a full stop.
pub fn sentence(s: &str) -> String {
    let mut s = s.trim().to_owned();
    if !s.is_empty() && !s.ends_with(['.', '?', '!', ':', '\u{2026}', '\u{3002}']) {
        s.push('.');
    }
    s
}

fn kind(n: &Needs) -> Kind {
    if !n.permission {
        if n.what.chars().count() <= 24 {
            Kind::Name
        } else {
            Kind::Prose
        }
    } else if simple(&n.what) || n.kind == story::Kind::Edit && n.what.chars().count() <= 24 {
        Kind::Name
    } else {
        Kind::Code
    }
}

pub fn ask(want: &Want) -> Option<Ask> {
    let kind = kind(want.needs);
    // First the page as it is; then with the music out of the way; then with a smaller heading.
    let enough: f32 = match kind {
        Kind::Name => 56.0,
        Kind::Prose => 31.0,
        Kind::Code => 26.0,
    };
    let mut best = None;
    for (low, verb, enough) in [
        (false, 1.0, enough),
        (true, 1.0, enough.min(28.0)),
        (true, 0.72, 20.0),
        (true, 0.5, 0.0),
    ] {
        let page = (want.page)(low);
        if let Some(a) = lay(want, &page, kind, verb, enough, false) {
            let whole = a.whole;
            best = Some(a);
            if whole {
                break;
            }
        }
    }
    // A window smaller than any page: the words go over the music rather than away.
    best.or_else(|| lay(want, &(want.page)(true), kind, 0.5, 0.0, true))
}

fn lay(want: &Want, page: &Page, kind: Kind, verb: f32, enough: f32, over: bool) -> Option<Ask> {
    let (n, u, l) = (want.needs, page.u, want.letters);
    let base = 82.0 + 148.0 * u * verb;
    let top = base + 50.0 * u * verb;
    let size = (21.0 * u.max(0.86) * want.small).max(want.least);
    let lead = size * 1.34;
    let wide = |y: f32| {
        if over {
            (page.cut.w - X - 40.0).max(120.0)
        } else {
            room(page, X, y)
        }
    };
    let why = sentence(&n.why);
    // The question, the reason and the button under whatever they are about.
    let under = |foot: f32, rows: usize| {
        #[allow(clippy::cast_precision_loss)]
        let words = |s: &str, set: Set, y: f32| {
            let (r, whole) = flow(
                s,
                &|i| (wide(y + i as f32 * lead + size * 0.3) - 6.0).min(size * 0.5 * 84.0),
                &|c| l.width(set, c.encode_utf8(&mut [0; 4])) * size,
                rows,
            );
            let r: Vec<(f32, String)> = r
                .into_iter()
                .enumerate()
                .map(|(i, r)| (y + i as f32 * lead, r))
                .collect();
            let y = r.last().map_or(y, |r| r.0 + lead);
            (r, y, whole)
        };
        let y = foot + 18.0 * u * verb.max(0.6) + size;
        let (ask, y, a) = words(&n.ask, Set::Bold, y);
        let (why, y, b) = words(&why, Set::Text, y);
        let t = y - lead + size * 0.95;
        let button = Rect::from_min_size(pos2(58.0, t), vec2(want.button, 56.0 * u.max(0.86)));
        let fits = wide(button.bottom() + 6.0) >= want.button + 6.0;
        (ask, why, button, a && b, fits)
    };
    let ends = |rows: usize| {
        move |foot: f32| {
            let r = under(foot, rows);
            (r.3 || rows < 9) && r.4
        }
    };
    let space = Space {
        x: X + 4.0,
        top,
        room: &wide,
        u,
        least: want.least,
    };
    // All of it, or (on a very small page) at least the beginning of every part.
    let (what, rows) = [9, 3, 1].into_iter().find_map(|rows| {
        if enough > 0.0 && rows < 9 {
            return None;
        }
        let b = if n.what.trim().is_empty() {
            let b = Block {
                first: base + 6.0 * u,
                whole: true,
                ..Block::default()
            };
            Some(b)
        } else {
            block(&n.what, kind, &space, l, &ends(rows), enough)
        };
        b.filter(|b| (ends(rows))(b.foot())).map(|b| (b, rows))
    })?;
    let (ask, why, button, all, _) = under(what.foot(), rows);
    let v = 172.0 * u * verb;
    let mut boxes = vec![Rect::from_min_max(
        pos2(X, base - 0.74 * v),
        pos2(X + want.verb * v, base + 0.24 * v),
    )];
    boxes.extend(what.boxes(space.x, l));
    for (set, rows) in [(Set::Bold, &ask), (Set::Text, &why)] {
        boxes.extend(rows.iter().map(|(y, r)| {
            Rect::from_min_max(
                pos2(58.0, y - size * 0.8),
                pos2(58.0 + l.width(set, r) * size, y + size * 0.3),
            )
        }));
    }
    boxes.push(button.expand(3.0));
    Some(Ask {
        low: page.cut.low,
        verb,
        whole: what.whole && all,
        what,
        ask,
        why,
        size,
        button,
        boxes,
    })
}

/// Everything on the page that the sign must leave alone: the question, notes with their beams,
/// words above the stave, older lines, and the line at the top.
pub fn taken(
    ask: &[Rect],
    page: &Page,
    sys: &System,
    place: &dyn Fn(f32) -> f32,
    grow: f32,
) -> Vec<Rect> {
    let mut v = ask.to_vec();
    v.push(Rect::from_min_max(pos2(0.0, 0.0), pos2(page.cut.w, 26.0)));
    v.push(Rect::from_min_max(pos2(0.0, 0.0), pos2(780.0, 72.0)));
    let c = &page.curve;
    for i in sys
        .items
        .iter()
        .filter(|i| i.lane == 0 && i.fig != Fig::Silent)
    {
        let (a, b) = (place(i.q[0]), place(i.q[1]));
        let words = i.fig == Fig::Rest;
        let b = if words { b.max(a + 130.0 * grow) } else { b };
        let high = |x: f32| c.y(x) - (top(i) + if words { 0.6 } else { 0.2 }) * c.s(x);
        let y = high(a).min(high(b)) - if words { 54.0 * grow } else { 0.0 };
        v.push(Rect::from_min_max(pos2(a, y), pos2(b, c.y(a).max(c.y(b)))));
    }
    let [a, b] = page.small_x;
    for o in &page.small {
        for i in 0..4u8 {
            let x = |k: u8| a + (b - a) * f32::from(k) / 4.0;
            let (l, r) = (x(i), x(i + 1));
            v.push(Rect::from_min_max(
                pos2(l - 8.0, o.y(l).min(o.y(r)) - 5.0 * o.s(l)),
                pos2(r + 8.0, o.y(l).max(o.y(r)) + 3.0 * o.s(l)),
            ));
        }
    }
    v
}

/// Where the sign stands at `x`.
pub fn foot(page_curve: &super::stave::Curve, x: f32) -> f32 {
    page_curve.y(x) - 2.0 * page_curve.s(x) - 15.0
}

/// How big the sign can be at `x` without touching anything; too small to draw when under 10.
pub fn radius(x: f32, foot: f32, w: f32, big: f32, taken: &[Rect]) -> f32 {
    const AIR: f32 = 10.0;
    // It beats a little when it arrives.
    let r = taken
        .iter()
        .filter(|t| t.top() < foot)
        .map(|t| {
            let side = (t.left() - x).max(x - t.right());
            let over = foot - t.bottom();
            side.max(over) - AIR
        })
        .fold(big.min(w - 26.0 - x), f32::min);
    (r / 1.05).max(0.0)
}

/// The place for the sign: it stands over the middle of a bar that lasts as long as the wait, so
/// it may be anywhere from where the bar begins.
pub fn hold(page: &Page, from: f32, to: f32, big: f32, taken: &[Rect]) -> f32 {
    let s = page.curve.s(from);
    let (a, b) = (from + 3.2 * s, (to - 40.0).max(from + 3.3 * s));
    let at = |i: u8| a + (b - a) * f32::from(i) / 24.0;
    let r = |x: f32| radius(x, foot(&page.curve, x), page.cut.w, big, taken);
    let best = (0..=24).map(|i| r(at(i))).fold(0.0, f32::max);
    (0..=24).map(at).find(|x| r(*x) >= best * 0.93).unwrap_or(a)
}

#[cfg(test)]
pub fn covers(x: f32, foot: f32, r: f32) -> Rect {
    Rect::from_min_max(pos2(x - r, foot - r), pos2(x + r, foot))
}

#[cfg(test)]
mod tests {
    use super::super::layout;
    use super::super::plan::tests::story as told;
    use super::super::sheet::Cut;
    use super::*;
    use crate::demo::Scene;
    use crate::story::{Scope, Story};

    const REASON: &str =
        "Builds the site and copies it to the staging server, keeping the release before it";

    fn check(s: &Story, w: f32, h: f32, k: f32, straight: bool, small: f32) -> Ask {
        let mut cut = Cut {
            w,
            h,
            straight,
            column: true,
            foot: 30.0,
            letter: 8.8,
            zoom: 1.0,
            lanes: 0,
            low: false,
        };
        let caps = layout::caps(cut);
        let p = layout::music(s, caps);
        let i = layout::on_show(&p);
        let sys = &p.systems[i];
        let [zoom, wide] = layout::zoom(&p, &caps[0]);
        cut.zoom = zoom;
        cut.lanes = sys.spans.iter().map(|s| s.lane).max().unwrap_or(0);
        let n = s.needs.as_ref().unwrap();
        let l = Letters::guess();
        let page = |low| {
            Page::new(
                Cut { low, ..cut },
                i > 0,
                sys.spans.iter().any(|s| s.carried),
            )
        };
        let a = super::ask(&Want {
            needs: n,
            page: &page,
            letters: &l,
            small,
            least: 11.0 / k * small,
            verb: 4.6,
            button: 190.0,
        })
        .unwrap();
        let about = format!(
            "{w} x {h} straight={straight} small={small}, {} letters: {:.30}",
            n.what.chars().count(),
            n.what
        );
        assert!(a.button.is_positive(), "no button at {about}");
        assert!(
            !a.what.rows.is_empty() && !a.ask.is_empty(),
            "no question at {about}"
        );
        let page = page(a.low);
        // Every part on the page, above the music, and clear of the others.
        for (i, b) in a.boxes.iter().enumerate() {
            assert!(
                b.right() < w - 20.0 && b.bottom() < h - 24.0,
                "{b:?} is off the page at {about}"
            );
            if i > 0 {
                for x in [b.left(), b.right()] {
                    let c = &page.curve;
                    assert!(
                        b.bottom() < c.y(x) - 5.0 * c.s(x),
                        "{b:?} stands in the music ({} +- {}) at {about}",
                        c.y(x),
                        c.s(x)
                    );
                }
            }
            for o in &a.boxes[i + 1..] {
                let both = b.intersect(*o);
                assert!(
                    !(both.width() > 1.0 && both.height() > b.height().min(o.height()) * 0.45),
                    "{b:?} is on {o:?} at {about}"
                );
            }
        }
        // The sign touches none of it, wherever it stands.
        let fit = layout::spread(sys, &page.caps(page.x[0]), false, wide);
        let r = page.ruler();
        let place = |q: f32| if q < 0.0 { layout::EDGE } else { r.x(q * fit) };
        let it = sys
            .items
            .iter()
            .rev()
            .find(|i| i.fig == Fig::Silent)
            .expect("a bar to wait in");
        let taken = taken(&a.boxes, &page, sys, &place, 1.0);
        let x = hold(&page, place(it.q[0]), w, 154.0, &taken);
        let foot = foot(&page.curve, x);
        let r = radius(x, foot, w, 154.0, &taken) * 1.05;
        if r >= 10.0 {
            let sign = covers(x, foot, r);
            assert!(sign.right() < w && sign.top() > 20.0, "{sign:?} at {about}");
            for b in &taken {
                assert!(
                    !sign.intersects(*b),
                    "the sign {sign:?} is on {b:?} at {about}"
                );
            }
        }
        a
    }

    #[test]
    fn nothing_covers_the_question_or_the_button_at_any_size() {
        let asks = told(Scene::Asks, 8.0, Scope::Task);
        let mut harbor = told(Scene::Harbor, 44.0, Scope::Task);
        let mut cases = vec![asks.clone(), harbor.clone()];
        for (what, permission) in [
            ("x".to_owned(), true),
            ("a b ".repeat(150), true),
            ("averyveryverylongname".repeat(28), true),
            (
                "Which of the two tables should keep the old rows, and may I drop the other one?"
                    .to_owned(),
                false,
            ),
            ("Yes?".to_owned(), false),
            ("\u{8bf7}\u{5e2e}\u{6211}\u{4fee}".repeat(40), false),
        ] {
            for s in [&asks, &harbor] {
                let mut s = s.clone();
                if let Some(n) = &mut s.needs {
                    n.what = what.clone();
                    n.permission = permission;
                    n.why = if permission {
                        REASON.repeat(2)
                    } else {
                        String::new()
                    };
                }
                cases.push(s);
            }
        }
        // A helper waits, on its own stave.
        if let Some(n) = &mut harbor.needs {
            n.why = String::new();
        }
        cases.push(harbor);
        for s in &cases {
            for (w, h, k) in [
                (1440.0, 900.0, 0.91),
                (1800.0, 900.0, 0.71),
                (1032.0, 677.0, 0.62),
                (1440.0, 1760.0, 0.625),
                (2200.0, 900.0, 1.0),
                (1451.0, 968.0, 0.62),
            ] {
                for straight in [false, true] {
                    for small in [0.9, 1.0, 1.2] {
                        check(s, w, h, k, straight, small);
                    }
                }
            }
        }
    }

    #[test]
    fn a_long_command_and_its_reason_are_shown_whole() {
        let s = told(Scene::Asks, 8.0, Scope::Task);
        for (w, h, k) in [
            (1440.0, 818.0 / 0.909, 0.909),
            (1800.0, 900.0, 0.71),
            (1032.0, 677.0, 0.62),
            (1440.0, 1760.0, 0.625),
            (2200.0, 900.0, 1.0),
        ] {
            let a = check(&s, w, h, k, false, 1.0);
            let n = s.needs.as_ref().unwrap();
            let squeeze = |s: &str| s.replace(' ', "");
            assert!(a.whole, "cut at {w} x {h}: {a:?}");
            assert!(a.what.code);
            assert_eq!(
                squeeze(&a.what.rows.concat()),
                squeeze(&n.what),
                "{w} x {h}"
            );
            let why: String = a.why.iter().map(|r| r.1.as_str()).collect();
            assert!(squeeze(&why).starts_with(&squeeze(&n.why)));
        }
    }
}
