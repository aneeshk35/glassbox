//! The box-headed worker and what it acts out: thick strokes and simple joints. Scenes are drawn
//! in their own units: 400 high, at least 696 wide, the ground near 340.

use std::f32::consts::{PI, TAU};

use egui::{Color32, Pos2, Rect, Vec2, pos2, vec2};

use crate::kit::{Affine, Ink, Path, ease, fade, mix};

/// The colours of the screen.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Pal {
    pub back: Color32,
    pub ink: Color32,
    /// What is white in the drawing.
    pub paper: Color32,
    /// The words on the screen (the drawing's ink, but white on a failure).
    pub words: Color32,
}

/// What is acted out.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Ready,
    Asked,
    Think,
    Read,
    Search,
    Web,
    Plug,
    Wait,
    Edit,
    Run,
    Cheer,
    Fail,
    Tool,
    Needs,
    Done,
    Stopped,
}

/// The moment of it.
#[derive(Clone, Copy, Debug)]
pub struct Beat {
    /// The clock of living motion.
    pub t: f32,
    /// 0..=1 while it arrives, and since it ended.
    pub enter: f32,
    pub over: f32,
    pub open: bool,
    /// Results found.
    pub found: usize,
    /// Characters typed.
    pub typed: f32,
    /// 0..=1: how lively a call for attention is (it fades to a held pose).
    pub call: f32,
    /// Seconds since the call began.
    pub since: f32,
}

/// Strokes and fills in a scene's units.
pub struct Pen<'a> {
    pub ink: &'a mut Ink,
    pub m: Affine,
    pub pal: Pal,
}

pub fn v(x: f32, y: f32) -> Pos2 {
    pos2(x, y)
}

impl Pen<'_> {
    fn k(&self) -> f32 {
        (self.m.a * self.m.d - self.m.b * self.m.c).abs().sqrt()
    }
    /// The same pen moved, turned and scaled.
    pub fn at(&mut self, x: f32, y: f32, turn: f32, sx: f32, sy: f32) -> Pen<'_> {
        Pen {
            m: Affine::scale(sx, sy)
                .then(Affine::turn(turn))
                .then(Affine::shift(vec2(x, y)))
                .then(self.m),
            pal: self.pal,
            ink: self.ink,
        }
    }
    pub fn stroke(&mut self, p: &Path, w: f32, c: Color32) {
        self.ink.stroke(&p.transform(&self.m), w * self.k(), c);
    }
    pub fn line(&mut self, pts: &[(f32, f32)], w: f32) {
        let pts: Vec<Pos2> = pts.iter().map(|(x, y)| v(*x, *y)).collect();
        let c = self.pal.ink;
        self.stroke(&Path::poly(&pts, false), w, c);
    }
    pub fn fill(&mut self, p: &Path, c: Color32) {
        self.ink.fill(&p.transform(&self.m), c);
    }
    /// White with a black outline.
    pub fn both(&mut self, p: &Path, w: f32) {
        let (a, b) = (self.pal.paper, self.pal.ink);
        self.fill(p, a);
        self.stroke(p, w, b);
    }
    pub fn dot(&mut self, x: f32, y: f32, r: f32) {
        let c = self.pal.ink;
        self.fill(&Path::circle(v(x, y), r), c);
    }
    fn block(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
        Path::rounded(Rect::from_min_size(v(x, y), vec2(w, h)), r)
    }
}

/// Two bones of length `l` from `a` towards `b`, bent to side `d`: the joint and the end.
fn joint(a: Pos2, b: Pos2, l: f32, d: f32) -> (Pos2, Pos2) {
    let to = b - a;
    let k = to.length().max(0.01);
    let reach = k.min(2.0 * l - 0.01);
    let u = to / k;
    let h = (l * l - reach * reach / 4.0).max(0.0).sqrt() * d;
    (a + u * (reach / 2.0) + vec2(-u.y, u.x) * h, a + u * reach)
}

/// A pose, in units where the worker is about 130 high and stands on 0.
#[derive(Clone, Copy)]
pub struct Pose {
    pub hip: Vec2,
    pub lean: f32,
    pub head: f32,
    pub feet: [Vec2; 2],
    pub hands: [Vec2; 2],
    pub look: Vec2,
    pub blink: f32,
    pub elbow: f32,
    /// 1: smiles, -1: sad.
    pub mouth: f32,
    /// Both arms up: the elbows bend outwards.
    pub up: bool,
}

impl Default for Pose {
    fn default() -> Pose {
        Pose {
            hip: vec2(0.0, -48.5),
            lean: 0.0,
            head: 0.0,
            feet: [vec2(-9.0, 0.0), vec2(9.0, 0.0)],
            hands: [vec2(-14.0, -44.0), vec2(14.0, -44.0)],
            look: Vec2::ZERO,
            blink: 0.0,
            elbow: 1.0,
            mouth: 0.0,
            up: false,
        }
    }
}

pub fn blink(t: f32) -> f32 {
    let k = t % 3.7;
    if t > 0.2 && k < 0.14 {
        (k / 0.14 * PI).sin()
    } else {
        0.0
    }
}

/// Draws the worker. The pen stands between its feet.
pub fn worker(p: &mut Pen, o: &Pose) {
    let ink = p.pal.ink;
    let neck = o.hip + vec2(o.lean.sin(), -o.lean.cos()) * 40.0;
    let limb = |p: &mut Pen, from: Vec2, to: Vec2, l: f32, d: f32, foot: bool| {
        let (j, e) = joint(from.to_pos2(), to.to_pos2(), l, d);
        let mut pts = vec![(from.x, from.y), (j.x, j.y), (e.x, e.y)];
        if foot {
            pts.push((e.x + 9.0, e.y));
        }
        p.line(&pts, 7.0);
    };
    limb(
        p,
        neck + vec2(-1.0, 9.0),
        o.hands[0],
        22.0,
        if o.up { -1.0 } else { o.elbow },
        false,
    );
    limb(p, o.hip - vec2(3.0, 0.0), o.feet[0], 25.0, -1.0, true);
    p.line(&[(o.hip.x, o.hip.y - 4.0), (neck.x, neck.y + 9.0)], 21.0);
    limb(p, o.hip + vec2(3.0, 0.0), o.feet[1], 25.0, -1.0, true);
    {
        let mut h = p.at(neck.x, neck.y - 4.0, o.head + o.lean * 0.4, 1.0, 1.0);
        let b = h.block(-22.0, -42.0, 44.0, 40.0, 9.0);
        h.both(&b, 5.0);
        let c = fade(ink, 0.3);
        h.stroke(
            &Path::poly(&[v(-14.0, -34.0), v(-14.0, -25.0)], false),
            2.5,
            c,
        );
        for e in [-8.0, 8.0] {
            let eye = Path::ellipse(
                v(e + o.look.x * 5.0 + 2.0, -24.0 + o.look.y * 4.0),
                3.7,
                (4.8 * (1.0 - o.blink)).max(0.7),
            );
            h.fill(&eye, ink);
        }
        let x = 2.0 + o.look.x * 5.0;
        if o.mouth > 0.0 {
            h.stroke(&Path::arc(v(x, -16.0), 6.0, 0.4, 2.74), 3.0, ink);
        } else if o.mouth < 0.0 {
            h.stroke(&Path::arc(v(x, -6.0), 5.0, 3.6, 5.8), 3.0, ink);
        }
    }
    limb(
        p,
        neck + vec2(1.0, 9.0),
        o.hands[1],
        22.0,
        if o.up { 1.0 } else { o.elbow },
        false,
    );
}

/// Both arms in the air.
pub fn cheer() -> Pose {
    Pose {
        hands: [vec2(-38.0, -106.0), vec2(38.0, -106.0)],
        up: true,
        mouth: 1.0,
        ..Pose::default()
    }
}

/// Draws `act` in a scene `w` wide. `ground` is false where something else stands there.
pub fn scene(p: &mut Pen, act: Act, w: f32, b: &Beat) {
    match act {
        Act::Ready => ready(p, w, b),
        Act::Asked => asked(p, w, b),
        Act::Think => think(p, w, b),
        Act::Read => read(p, w, b),
        Act::Search => search(p, w, b),
        Act::Web => web(p, w, b),
        Act::Plug => plug(p, w, b),
        Act::Wait => wait(p, w, b),
        Act::Edit => edit(p, w, b),
        Act::Run => run(p, w, b),
        Act::Cheer => {
            p.line(&[(0.0, 340.0), (w, 340.0)], 5.0);
            hurdles(p, w, 0.0, 1);
            let hop = ease::bump((b.over * 2.0).fract()) * (1.0 - b.over) * 34.0;
            worker(
                &mut p.at(w - 150.0, 337.0 - hop, 0.0, 1.5, 1.5),
                &Pose {
                    blink: blink(b.t),
                    ..cheer()
                },
            );
        }
        Act::Fail => fail(p, w, b),
        Act::Tool => tool(p, w, b),
        Act::Needs => needs(p, w, b),
        Act::Done => {}
        Act::Stopped => {
            p.line(&[(0.0, 340.0), (w, 340.0)], 5.0);
            let mut q = p.at(w - 150.0, 337.0, 0.0, 1.7, 1.7);
            worker(
                &mut q,
                &Pose {
                    head: 0.1,
                    look: vec2(-0.2, 0.9),
                    hands: [vec2(-17.0, -40.0), vec2(17.0, -40.0)],
                    ..Pose::default()
                },
            );
        }
    }
}

fn ready(p: &mut Pen, w: f32, b: &Beat) {
    p.line(&[(0.0, 340.0), (w, 340.0)], 5.0);
    // A reel to sit by, waiting to be used.
    let (x, y) = (w - 330.0, 278.0);
    let ink = p.pal.ink;
    p.both(&Path::circle(v(x, y), 58.0), 6.0);
    for i in 0..3_u8 {
        let a = f32::from(i) * TAU / 3.0 + 0.5;
        let c = v(x + a.cos() * 32.0, y + a.sin() * 32.0);
        let back = p.pal.back;
        p.fill(&Path::circle(c, 14.0), back);
        p.stroke(&Path::circle(c, 14.0), 5.0, ink);
    }
    p.dot(x, y, 7.0);
    let pose = Pose {
        mouth: 1.0,
        hands: [vec2(-17.0, -52.0), vec2(28.0, -104.0)],
        look: vec2(-0.5, 0.0),
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(w - 160.0, 337.0, 0.0, 1.7, 1.7), &pose);
}

fn asked(p: &mut Pen, w: f32, b: &Beat) {
    p.line(&[(0.0, 335.0), (w, 335.0)], 5.0);
    let wave = (b.t * 5.0).sin();
    let pose = Pose {
        hands: [
            vec2(-14.0, -44.0),
            vec2(26.0 + wave * 3.0, -104.0 - wave.abs() * 4.0),
        ],
        mouth: 1.0,
        look: vec2(-0.6, 0.0),
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(w - 136.0, 332.0, 0.0, 1.7, 1.7), &pose);
}

fn think(p: &mut Pen, w: f32, b: &Beat) {
    // A thread that comes undone and tangles again for as long as it thinks.
    let k = 0.5 - 0.46 * (b.t * 0.55 + 0.5).cos();
    let (x0, span) = (286.0, w - 326.0);
    let turns = 46.0 * (span / 370.0).clamp(1.0, 2.2);
    let n = 260_u16;
    let pts: Vec<Pos2> = (0..=n)
        .map(|i| {
            let u = f32::from(i) / f32::from(n);
            let e = (u * PI).sin().max(0.0).powf(0.6);
            let a = u * turns;
            let amp = (1.0 - k) * e;
            v(
                x0 + u * span + amp * ((a * 1.3).sin() * 70.0 + (a * 0.53).cos() * 36.0),
                208.0
                    + amp * (a.cos() * 58.0 + (a * 0.71 + 1.0).sin() * 30.0)
                    + (u * 9.0 + b.t * 1.5).sin() * 3.0 * k,
            )
        })
        .collect();
    let ink = p.pal.ink;
    p.stroke(&Path::poly(&pts, false), 5.0, ink);
    p.line(&[(0.0, 338.0), (w, 338.0)], 5.0);
    let seat = p.block(88.0, 286.0, 66.0, 52.0, 5.0);
    p.both(&seat, 5.0);
    let pose = Pose {
        hip: vec2(2.0, -36.0),
        lean: 0.16,
        feet: [vec2(24.0, 0.0), vec2(33.0, 0.0)],
        hands: [
            vec2(30.0, -40.0),
            vec2(104.0, -84.0 + (b.t * 2.0).sin() * 2.0),
        ],
        look: vec2(0.9, -0.4),
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(120.0, 335.0, 0.0, 1.55, 1.55), &pose);
}

fn read(p: &mut Pen, w: f32, b: &Beat) {
    let (cx, cy) = (w / 2.0, 216.0);
    let ink = p.pal.ink;
    let (paper, back) = (p.pal.paper, p.pal.back);
    let s = b.t * 0.9;
    let scan = if b.open || b.over < 1.0 {
        (s % 1.0).max(0.12)
    } else {
        0.5
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let row = (s as usize) % 3;
    let px = mix(
        -24.0,
        24.0,
        if scan < 0.86 {
            scan / 0.86
        } else {
            1.0 - (scan - 0.86) / 0.14
        },
    );
    #[allow(clippy::cast_precision_loss)]
    let down = row as f32 * 3.0;
    let lid = mix(-38.0, 64.0, blink(b.t + 1.5));
    for e in [-88.0, 88.0] {
        let x = cx + e;
        p.fill(&Path::circle(v(x, cy), 70.0), paper);
        p.dot(x + px, cy + 24.0 + down, 25.0);
        p.fill(&Path::circle(v(x + px - 8.0, cy + 16.0 + down), 7.0), paper);
        // The lid: the part of the glass above its edge.
        let a = (lid / 70.0).clamp(-0.98, 0.98).asin();
        let mut cut = Path::arc(v(x, cy), 69.0, PI - a, TAU + a);
        cut.close();
        p.fill(&cut, back);
        let r = 70.0 * a.cos();
        p.line(&[(x - r, cy + lid), (x + r, cy + lid)], 6.0);
        p.stroke(&Path::circle(v(x, cy), 70.0), 6.0, ink);
    }
    p.stroke(&Path::arc(v(cx, cy - 2.0), 18.0, 3.5, 5.92), 6.0, ink);
    p.line(&[(cx - 158.0, cy - 10.0), (cx - 308.0, cy - 38.0)], 6.0);
    p.line(&[(cx + 158.0, cy - 10.0), (cx + 308.0, cy - 38.0)], 6.0);
    let x = cx - 348.0;
    p.both(
        &Path::poly(
            &[
                v(x + 96.0, 358.0),
                v(x + 112.0, 302.0),
                v(x + 584.0, 302.0),
                v(x + 600.0, 358.0),
            ],
            true,
        ),
        6.0,
    );
    for (i, l) in [404.0, 330.0, 430.0].into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let f = i as f32;
        p.line(
            &[
                (x + 134.0 - f * 4.0, 316.0 + f * 14.0),
                (x + 134.0 - f * 4.0 + l, 316.0 + f * 14.0),
            ],
            if i == row { 6.0 } else { 3.5 },
        );
    }
}

fn bone(p: &mut Pen, x: f32, y: f32, s: f32) {
    let mut q = p.at(x, y, -0.4, s, s);
    let ends = [(-17.0, -7.0), (-17.0, 7.0), (17.0, -7.0), (17.0, 7.0)];
    let ink = q.pal.ink;
    let paper = q.pal.paper;
    let bar = q.block(-16.0, -6.0, 32.0, 12.0, 4.0);
    q.stroke(&bar, 6.0, ink);
    for (x, y) in ends {
        q.dot(x, y, 10.0);
    }
    for (x, y) in ends {
        q.fill(&Path::circle(v(x, y), 5.0), paper);
    }
    q.fill(&bar, paper);
}

fn search(p: &mut Pen, w: f32, b: &Beat) {
    let gy = 336.0;
    let ink = p.pal.ink;
    let paper = p.pal.paper;
    // It paces along the trail and back while the search runs.
    let go = if b.open {
        0.5 - 0.5 * (b.t * 0.6).cos()
    } else {
        0.75
    };
    let x = mix(w * 0.46, w - 96.0, go * ease::out(b.enter));
    let step = if b.open { b.t * 11.0 } else { 0.7 };
    p.line(&[(0.0, gy), (w, gy)], 5.0);
    let mut trail = Path::new();
    let mut i = x + 84.0;
    let mut first = true;
    while i < w {
        let q = v(i, gy - 26.0 + (i * 0.035).sin() * 13.0);
        if first {
            trail.to(q);
        } else {
            trail.line(q);
        }
        first = false;
        i += 5.0;
    }
    {
        let k = p.k();
        let t = trail.transform(&p.m);
        p.ink.dash(&t, 6.0 * k, (2.0 * k, 15.0 * k), 0.0, ink, true);
    }
    let by = gy - 58.0 + (step * 2.0).sin() * 1.5;
    let l = 226.0;
    let leg = |p: &mut Pen, lx: f32, ph: f32| {
        let f = (step + ph).sin() * 13.0;
        let u = (step + ph).cos().max(0.0) * 8.0;
        p.line(
            &[
                (lx, by + 18.0),
                (lx + f * 0.4, by + 36.0),
                (lx + f, gy - 5.0 - u),
                (lx + f + 9.0, gy - 5.0 - u),
            ],
            11.0,
        );
    };
    leg(p, x - l - 14.0, 0.0);
    leg(p, x - 74.0, 2.0);
    let wag = (b.t * 16.0).sin() * if b.open { 16.0 } else { 5.0 };
    let mut tail = Path::new();
    tail.to(v(x - l - 34.0, by - 6.0)).quad(
        v(x - l - 62.0, by - 22.0),
        v(x - l - 74.0 + wag * 0.5, by - 62.0 - wag.abs() * 0.3),
    );
    p.stroke(&tail, 9.0, ink);
    let trunk = p.block(x - l - 44.0, by - 29.0, l + 6.0, 56.0, 28.0);
    p.both(&trunk, 6.0);
    p.line(&[(x - 104.0, by - 26.0), (x - 104.0, by + 25.0)], 6.0);
    p.line(&[(x - 94.0, by - 27.0), (x - 94.0, by + 26.0)], 6.0);
    leg(p, x - l + 8.0, PI);
    leg(p, x - 54.0, 5.1);
    let nod = if b.open {
        (b.t * 17.0).sin() * 2.0
    } else {
        0.0
    };
    {
        let mut h = p.at(x - 52.0, by - 14.0 + nod, 0.42, 1.0, 1.0);
        let mut f = Path::new();
        f.to(v(-26.0, -20.0))
            .quad(v(0.0, -38.0), v(24.0, -22.0))
            .line(v(66.0, -8.0))
            .quad(v(76.0, 4.0), v(62.0, 11.0))
            .line(v(6.0, 20.0))
            .quad(v(-24.0, 20.0), v(-26.0, -4.0))
            .close();
        h.fill(&f, paper);
        h.stroke(&f, 6.0, ink);
        h.dot(67.0, -3.0, 8.0);
        h.dot(23.0, -9.0, 4.0);
        let mut e = h.at(-13.0, 8.0, 0.25 + nod * 0.03, 1.0, 1.0);
        e.fill(&Path::ellipse(Pos2::ZERO, 13.0, 27.0), ink);
    }
    // One bone per result.
    let room = ((w - 120.0) / 74.0).max(1.0);
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    for i in 0..b.found.min(room as usize).min(12) {
        let s = ease::back((b.over * 1.6 - i as f32 * 0.09).clamp(0.0, 1.0) / 0.5);
        if s > 0.02 {
            bone(p, 60.0 + i as f32 * 74.0, 172.0, s);
        }
    }
}

fn web(p: &mut Pen, w: f32, b: &Beat) {
    let (gx, gy, r) = (w - 136.0, 232.0, 88.0);
    let ink = p.pal.ink;
    p.line(&[(0.0, 338.0), (w - 196.0, 338.0)], 5.0);
    p.both(&Path::circle(v(gx, gy), r), 5.0);
    p.line(&[(gx - r, gy), (gx + r, gy)], 3.5);
    for h in [-0.5_f32, 0.5] {
        let x = r * h.asin().cos();
        p.line(&[(gx - x, gy + h * r), (gx + x, gy + h * r)], 3.5);
    }
    let turn = b.t * 0.29;
    for i in 0..5_u8 {
        let u = ((turn + f32::from(i) / 5.0) % 1.0) * 2.0 - 1.0;
        let rx = r * (u * PI / 2.0).sin();
        let mut m = Path::new();
        // Half an ellipse, from pole to pole.
        let k = 0.5523;
        m.to(v(gx, gy - r))
            .cubic(
                v(gx + rx * k, gy - r),
                v(gx + rx, gy - r * k),
                v(gx + rx, gy),
            )
            .cubic(
                v(gx + rx, gy + r * k),
                v(gx + rx * k, gy + r),
                v(gx, gy + r),
            );
        p.stroke(&m, 3.5, ink);
    }
    let pose = Pose {
        lean: -0.04,
        hands: [vec2(-14.0, -44.0), vec2(31.0, -101.0)],
        look: vec2(0.7, -0.1),
        mouth: 1.0,
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(118.0, 335.0, 0.0, 1.75, 1.75), &pose);
    let can = |p: &mut Pen, x: f32, y: f32, d: f32| {
        let mut q = p.at(x, y, 0.0, d, 1.0);
        let c = q.block(0.0, -20.0, 34.0, 40.0, 1.0);
        q.both(&c, 5.0);
        q.line(&[(9.0, -20.0), (9.0, 20.0)], 4.5);
        q.line(&[(25.0, -20.0), (25.0, 20.0)], 4.5);
    };
    can(p, 164.0, 162.0, 1.0);
    let (x1, y1, x2, y2) = (200.0, 162.0, gx - 126.0, 218.0);
    let phase = (b.t * 1.2) % 1.3 - 0.15;
    let live = if b.open { 1.0 } else { 0.0 };
    let line: Vec<Pos2> = (0..=80_u8)
        .map(|i| {
            let u = f32::from(i) / 80.0;
            let e = (u * PI).sin();
            let pulse =
                (u * 46.0 - b.t * 22.0).sin() * 15.0 * (-((1.0 - u) - phase).powi(2) * 26.0).exp();
            v(
                mix(x1, x2, u),
                mix(y1, y2, u) + e * (pulse * live + 7.0 + (x2 - x1) * 0.02),
            )
        })
        .collect();
    p.stroke(&Path::poly(&line, false), 4.0, ink);
    can(p, gx - 90.0, 218.0, -1.0);
}

fn plug(p: &mut Pen, w: f32, b: &Beat) {
    let k = ease::both(b.enter);
    let dx = ((w - 696.0) / 2.0).clamp(0.0, 260.0);
    let y = 214.0;
    let x = mix(150.0, 266.0, k) + dx;
    let ink = p.pal.ink;
    let mut cable = Path::new();
    cable.to(v(-10.0, y + 90.0)).cubic(
        v(60.0 + dx * 0.5, y + 110.0),
        v(40.0 + dx, y),
        v(x - 70.0, y),
    );
    p.stroke(&cable, 12.0, ink);
    let grip = p.block(x - 74.0, y - 42.0, 110.0, 84.0, 16.0);
    p.both(&grip, 6.0);
    for i in 0..3_u8 {
        let lx = x - 52.0 + f32::from(i) * 14.0;
        p.line(&[(lx, y - 20.0), (lx, y + 20.0)], 6.0);
    }
    for o in [-22.0, 22.0] {
        let pin = p.block(x + 36.0, y + o - 7.0, 54.0, 14.0, 3.0);
        p.fill(&pin, ink);
    }
    let socket = p.block(302.0 + dx, y - 62.0, 120.0, 124.0, 18.0);
    p.both(&socket, 6.0);
    if k < 1.0 {
        for o in [-22.0, 22.0] {
            let hole = p.block(302.0 + dx, y + o - 9.0, 30.0, 18.0, 3.0);
            p.fill(&hole, ink);
        }
    }
    let mut out = Path::new();
    out.to(v(422.0 + dx, y))
        .cubic(
            v(480.0 + dx, y),
            v(470.0 + dx, y + 90.0),
            v(540.0 + dx, y + 96.0),
        )
        .line(v(w + 10.0, y + 96.0));
    p.stroke(&out, 12.0, ink);
    let up = k > 0.9;
    let pose = Pose {
        mouth: 1.0,
        look: vec2(-0.8, -0.1),
        hands: if up {
            [vec2(-22.0, -96.0), vec2(24.0, -96.0)]
        } else {
            [vec2(-14.0, -44.0), vec2(14.0, -44.0)]
        },
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(560.0 + dx, y + 91.0, 0.0, 1.5, 1.5), &pose);
    // Sparks as it clicks in.
    let a = ((b.enter - 0.82) / 0.18).clamp(0.0, 1.0);
    if a > 0.0 && a < 1.0 {
        for i in 0..7_u8 {
            let h = -2.6 + f32::from(i) * 0.34;
            let (c, s) = (h.cos(), h.sin());
            p.line(
                &[
                    (
                        302.0 + dx + c * (70.0 + a * 26.0),
                        y + s * (76.0 + a * 26.0),
                    ),
                    (
                        302.0 + dx + c * (84.0 + a * 34.0),
                        y + s * (90.0 + a * 34.0),
                    ),
                ],
                5.0,
            );
        }
    }
}

fn wait(p: &mut Pen, w: f32, b: &Beat) {
    // It sits and taps its foot while the helpers work.
    p.line(&[(0.0, 338.0), (w, 338.0)], 5.0);
    let x = w - 170.0;
    let seat = p.block(x - 32.0, 286.0, 66.0, 52.0, 5.0);
    p.both(&seat, 5.0);
    let tap = (b.t * 7.0).sin().max(0.0) * 5.0;
    let pose = Pose {
        hip: vec2(2.0, -36.0),
        lean: 0.05,
        feet: [vec2(24.0, 0.0), vec2(33.0, -tap)],
        hands: [vec2(20.0, -44.0), vec2(26.0, -46.0)],
        look: vec2(-0.7, -0.2),
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(x, 335.0, 0.0, 1.55, 1.55), &pose);
    // The clock it looks at.
    let c = v(x - 180.0, 214.0);
    p.both(&Path::circle(c, 46.0), 6.0);
    let a = b.t * 0.8 - 1.0;
    p.line(
        &[(c.x, c.y), (c.x + a.sin() * 30.0, c.y - a.cos() * 30.0)],
        5.0,
    );
    let a = a / 12.0 + 2.0;
    p.line(
        &[(c.x, c.y), (c.x + a.sin() * 20.0, c.y - a.cos() * 20.0)],
        6.0,
    );
}

/// The worker turns the crank that feeds the sheet of code (drawn by the screen itself).
fn edit(p: &mut Pen, w: f32, b: &Beat) {
    let a = b.typed * 0.17;
    let (cx, cy, r) = (112.0, 296.0, 25.0);
    let ink = p.pal.ink;
    p.line(&[(0.0, 342.0), (140.0, 342.0)], 5.0);
    let hand = vec2(
        (cx - 44.0 + a.cos() * r) / 1.46,
        (cy - 340.0 + a.sin() * r) / 1.46,
    );
    let pose = Pose {
        lean: 0.12 + a.sin() * 0.09,
        hip: vec2(a.sin() * 2.0, -44.0),
        feet: [vec2(-12.0, 0.0), vec2(12.0, 0.0)],
        hands: [hand, hand],
        look: vec2(0.8, 0.35),
        blink: blink(b.t),
        mouth: if b.open { 0.0 } else { 1.0 },
        ..Pose::default()
    };
    worker(&mut p.at(44.0, 340.0, 0.0, 1.46, 1.46), &pose);
    p.stroke(&Path::circle(v(cx, cy), r + 9.0), 5.0, ink);
    for i in 0..4_u8 {
        let h = a + f32::from(i) * PI / 2.0;
        p.line(
            &[
                (cx, cy),
                (cx + h.cos() * (r + 9.0), cy + h.sin() * (r + 9.0)),
            ],
            5.0,
        );
    }
    p.dot(cx, cy, 7.0);
    p.dot(cx + a.cos() * r, cy + a.sin() * r, 7.5);
    p.line(&[(cx, cy + 34.0), (cx - 12.0, 342.0)], 5.0);
    p.line(&[(cx, cy + 34.0), (cx + 12.0, 342.0)], 5.0);
    let roller = p.block(141.0, 334.0, w - 144.0, 15.0, 7.0);
    p.both(&roller, 5.0);
    let y = 341.5 + (a * 2.0).sin() * 3.0;
    p.line(&[(152.0, y), (w - 14.0, y)], 3.0);
}

/// One hurdle standing at `x`, or lying down (`down` 1).
fn hurdle(p: &mut Pen, x: f32, gy: f32, down: f32) {
    let mut q = p.at(x - down * 20.0, gy, -down * 1.5, 1.0, 1.0);
    q.line(&[(0.0, 0.0), (0.0, -58.0)], 6.0);
    q.line(&[(-12.0, 0.0), (14.0, 0.0)], 6.0);
    let top = q.block(-9.0, -64.0, 18.0, 20.0, 3.0);
    q.both(&top, 6.0);
}

const STRIDE: f32 = 420.0;
const SPEED: f32 = 205.0;

/// The hurdles of the track after the runner went `far`. `over`: how many to leave out in front.
fn hurdles(p: &mut Pen, w: f32, far: f32, ahead: u8) {
    let gy = 340.0;
    {
        let ink = p.pal.ink;
        let k = p.k();
        let l = Path::poly(&[v(0.0, gy + 9.0), v(w, gy + 9.0)], false).transform(&p.m);
        p.ink.dash(
            &l,
            3.0 * k,
            (26.0 * k, 44.0 * k),
            (far % 70.0) * k,
            ink,
            true,
        );
    }
    let rx = w - 188.0;
    let mut x = rx + 230.0 - far % STRIDE;
    if ahead > 0 {
        x -= STRIDE;
    }
    while x > -40.0 {
        if x < w + 60.0 {
            hurdle(p, x, gy, 0.0);
        }
        x -= STRIDE;
    }
}

fn run(p: &mut Pen, w: f32, b: &Beat) {
    let gy = 340.0;
    let (rx, s) = (w - 188.0, 1.36);
    p.line(&[(0.0, gy), (w, gy)], 5.0);
    let far = b.t * SPEED;
    hurdles(p, w, far, 0);
    // How high over the nearest hurdle.
    let x = 230.0 - far % STRIDE;
    let near = [x, x + STRIDE, x - STRIDE]
        .into_iter()
        .fold(f32::MAX, |a: f32, v| {
            if (v - 8.0).abs() < a.abs() {
                v - 8.0
            } else {
                a
            }
        });
    let up = (1.0 - (near / (0.32 * SPEED)).powi(2)).max(0.0);
    let ph = b.t * 11.0 + 0.7;
    let foot = |q: f32| vec2(q.cos() * 25.0, -q.sin().max(0.0) * 19.0);
    let air = up > 0.02;
    let pose = Pose {
        lean: 0.24,
        hip: vec2(0.0, -45.0),
        feet: if air {
            [vec2(-31.0, -20.0), vec2(34.0, -24.0)]
        } else {
            [foot(ph + PI), foot(ph)]
        },
        hands: if air {
            [vec2(-26.0, -70.0), vec2(42.0, -84.0)]
        } else {
            [
                vec2(ph.cos() * 31.0 + 4.0, -58.0 - ph.cos().max(0.0) * 14.0),
                vec2(-ph.cos() * 31.0 + 12.0, -58.0 - (-ph.cos()).max(0.0) * 14.0),
            ]
        },
        look: vec2(0.8, 0.0),
        elbow: -1.0,
        ..Pose::default()
    };
    worker(&mut p.at(rx, gy - 3.0 - up * 58.0, 0.0, s, s), &pose);
}

fn fail(p: &mut Pen, w: f32, b: &Beat) {
    let gy = 340.0;
    let rx = w - 188.0;
    let s = 1.36;
    p.line(&[(0.0, gy), (w, gy)], 5.0);
    // Falls first, then sits up.
    let fall = (b.over / 0.45).clamp(0.0, 1.0);
    let sit = ((b.over - 0.45) / 0.55).clamp(0.0, 1.0);
    hurdle(p, rx - 10.0, gy, ease::out(fall));
    if fall < 1.0 {
        let pose = Pose {
            lean: 0.1,
            hip: vec2(0.0, -46.0),
            feet: [vec2(-14.0, -4.0), vec2(4.0, -8.0)],
            hands: [vec2(-10.0, -116.0), vec2(20.0, -112.0)],
            mouth: -1.0,
            ..Pose::default()
        };
        let e = ease::out(fall);
        worker(
            &mut p.at(
                rx - fall * 22.0,
                gy - 3.0 - (fall * PI).sin() * 26.0 - e * 26.0,
                e * 1.5,
                s,
                s,
            ),
            &pose,
        );
        return;
    }
    let e = ease::out(sit);
    let pose = Pose {
        hip: vec2(0.0, -10.0),
        lean: -0.12 * e,
        feet: [vec2(30.0, 0.0), vec2(38.0, -2.0)],
        hands: [
            vec2(-22.0, -4.0),
            vec2(14.0, -60.0 + (b.t * 3.0).sin() * 2.0),
        ],
        look: vec2(0.4, -0.7),
        mouth: -1.0,
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(
        &mut p.at(rx + 30.0, gy - 3.0, 0.0, s * 1.12, s * 1.12),
        &pose,
    );
    let c = p.pal.words;
    for i in 0..3_u8 {
        let h = b.t * 2.4 + 0.4 + f32::from(i) * TAU / 3.0;
        let (x, y) = (rx + 42.0 + h.cos() * 46.0, gy - 164.0 + h.sin() * 11.0);
        p.stroke(&Path::poly(&[v(x - 6.0, y), v(x + 6.0, y)], false), 4.0, c);
        p.stroke(&Path::poly(&[v(x, y - 6.0), v(x, y + 6.0)], false), 4.0, c);
    }
}

/// A crank that drives two wheels: some other tool at work.
fn tool(p: &mut Pen, w: f32, b: &Beat) {
    let gy = 340.0;
    let ink = p.pal.ink;
    p.line(&[(0.0, gy), (w, gy)], 5.0);
    let cx = w - 230.0;
    let a = b.t * 1.5 + 0.3;
    let gear = |p: &mut Pen, x: f32, y: f32, r: f32, teeth: u8, turn: f32| {
        let mut g = Path::new();
        let n = f32::from(teeth);
        for i in 0..teeth {
            for (o, k) in [(0.0, 1.0), (0.22, 1.24), (0.5, 1.24), (0.72, 1.0)] {
                let h = turn + (f32::from(i) + o) * TAU / n;
                let q = v(x + h.cos() * r * k, y + h.sin() * r * k);
                if i == 0 && o == 0.0 {
                    g.to(q);
                } else {
                    g.line(q);
                }
            }
        }
        g.close();
        p.both(&g, 6.0);
        for i in 0..5_u8 {
            let h = turn + f32::from(i) * TAU / 5.0;
            p.line(
                &[
                    (x + h.cos() * r * 0.3, y + h.sin() * r * 0.3),
                    (x + h.cos() * r * 0.66, y + h.sin() * r * 0.66),
                ],
                5.0,
            );
        }
        p.dot(x, y, r * 0.2);
    };
    gear(p, cx + 74.0, 188.0, 40.0, 10, -a * 1.5 + 0.12);
    gear(p, cx, 256.0, 60.0, 15, a);
    p.line(&[(cx - 14.0, gy), (cx, 256.0), (cx + 14.0, gy)], 6.0);
    p.dot(cx, 256.0, 13.0);
    // The crank and who turns it.
    let h = a;
    let (hx, hy) = (cx + h.cos() * 34.0, 256.0 + h.sin() * 34.0);
    let base = v(cx - 128.0, gy - 2.0);
    let s = 1.5;
    let hand = vec2((hx - base.x) / s, (hy - base.y) / s);
    let pose = Pose {
        lean: 0.2 + h.cos() * 0.07,
        hip: vec2(0.0, -45.0),
        hands: [hand, hand],
        look: vec2(0.8, 0.2),
        blink: blink(b.t),
        ..Pose::default()
    };
    worker(&mut p.at(base.x, base.y, 0.0, s, s), &pose);
    p.stroke(&Path::poly(&[v(cx, 256.0), v(hx, hy)], false), 8.0, ink);
    p.dot(hx, hy, 9.0);
}

fn needs(p: &mut Pen, w: f32, b: &Beat) {
    let gy = 340.0;
    let px = w - 210.0;
    p.line(&[(0.0, gy), (w, gy)], 5.0);
    let t = b.since;
    let wave = (t * 6.0).sin() * 5.0 * b.call;
    let tap = (t * 9.0).sin().max(0.0) * 6.0 * b.call;
    let pose = Pose {
        look: vec2(-0.15, 0.0),
        hands: [vec2(-17.0, -52.0), vec2(27.0, -104.0 - wave)],
        feet: [vec2(-10.0, -tap), vec2(12.0, 0.0)],
        blink: blink(t * b.call),
        ..Pose::default()
    };
    worker(&mut p.at(w - 92.0, gy - 3.0, 0.0, 1.95, 1.95), &pose);
    let ink = p.pal.ink;
    let bar = Rect::from_min_size(v(px - 34.0, gy - 104.0), vec2(300.0, 24.0));
    let shape = Path::rounded(bar, 4.0);
    p.both(&shape, 5.0);
    let mut x = bar.left() + 8.0;
    while x < bar.right() {
        p.fill(
            &Path::poly(
                &[
                    v(x, bar.top()),
                    v(x + 18.0, bar.top()),
                    v(x + 4.0, bar.bottom()),
                    v(x - 14.0, bar.bottom()),
                ]
                .map(|q| v(q.x.max(bar.left()), q.y)),
                true,
            ),
            ink,
        );
        x += 36.0;
    }
    p.stroke(&shape, 5.0, ink);
    let post = p.block(px - 13.0, gy - 116.0, 26.0, 116.0, 4.0);
    p.both(&post, 5.0);
}

/// The job in a small space: the worker alone with one thing in its hands. The pen stands between
/// its feet, in the worker's own units.
pub fn small_scene(p: &mut Pen, act: Act, b: &Beat) {
    let ink = p.pal.ink;
    let t = b.t;
    let mut o = Pose {
        blink: blink(t),
        ..Pose::default()
    };
    match act {
        Act::Edit => {
            let a = b.typed * 0.17;
            let c = v(40.0, -27.0);
            let hand = vec2(c.x + a.cos() * 13.0, c.y + a.sin() * 13.0);
            o = Pose {
                lean: 0.12 + a.sin() * 0.08,
                hands: [hand, hand],
                look: vec2(0.8, 0.3),
                ..o
            };
            worker(p, &o);
            p.stroke(&Path::circle(c, 21.0), 4.5, ink);
            for i in 0..4_u8 {
                let h = a + f32::from(i) * PI / 2.0;
                p.line(
                    &[(c.x, c.y), (c.x + h.cos() * 21.0, c.y + h.sin() * 21.0)],
                    4.5,
                );
            }
        }
        Act::Run => {
            let ph = t * 11.0 + 0.7;
            let foot = |q: f32| vec2(q.cos() * 25.0, -q.sin().max(0.0) * 19.0);
            o = Pose {
                lean: 0.24,
                hip: vec2(0.0, -45.0),
                feet: [foot(ph + PI), foot(ph)],
                hands: [
                    vec2(ph.cos() * 31.0 + 4.0, -60.0),
                    vec2(-ph.cos() * 31.0 + 12.0, -60.0),
                ],
                look: vec2(0.8, 0.0),
                elbow: -1.0,
                ..o
            };
            worker(p, &o);
        }
        Act::Cheer | Act::Done => worker(
            p,
            &Pose {
                blink: o.blink,
                ..cheer()
            },
        ),
        Act::Fail => {
            o = Pose {
                hip: vec2(0.0, -10.0),
                lean: -0.12,
                feet: [vec2(30.0, 0.0), vec2(38.0, -2.0)],
                hands: [vec2(-22.0, -4.0), vec2(14.0, -60.0)],
                look: vec2(0.4, -0.5),
                mouth: -1.0,
                ..o
            };
            worker(p, &o);
        }
        Act::Needs => {
            let wave = (b.since * 6.0).sin() * 5.0 * b.call;
            o = Pose {
                hands: [vec2(-17.0, -52.0), vec2(30.0, -108.0 - wave)],
                look: vec2(-0.2, 0.0),
                blink: 0.0,
                ..o
            };
            worker(p, &o);
        }
        Act::Read => {
            let k = (t * 0.9).fract();
            o = Pose {
                hands: [vec2(18.0, -58.0), vec2(30.0, -56.0)],
                look: vec2(mix(-0.5, 0.9, k), 0.9),
                ..o
            };
            worker(p, &o);
            let page = p.block(6.0, -76.0, 40.0, 36.0, 3.0);
            p.both(&page, 4.0);
            for i in 0..3_u8 {
                let y = -67.0 + f32::from(i) * 9.0;
                p.line(&[(13.0, y), (38.0 - f32::from(i) * 5.0, y)], 2.8);
            }
        }
        Act::Search => {
            let y = -76.0 + (t * 3.0).sin() * 6.0;
            o = Pose {
                lean: 0.2,
                hands: [vec2(-14.0, -44.0), vec2(34.0, y + 6.0)],
                look: vec2(0.9, 0.2),
                ..o
            };
            worker(p, &o);
            p.both(&Path::circle(v(44.0, y - 10.0), 13.0), 5.0);
        }
        Act::Web => {
            o = Pose {
                hands: [vec2(-14.0, -44.0), vec2(30.0, -101.0)],
                look: vec2(0.7, -0.1),
                mouth: 1.0,
                ..o
            };
            worker(p, &o);
            let can = p.block(28.0, -116.0, 20.0, 27.0, 1.0);
            p.both(&can, 4.0);
            let mut cord = Path::new();
            cord.to(v(48.0, -102.0)).quad(
                v(
                    58.0,
                    -92.0 + (t * 16.0).sin() * if b.open { 3.0 } else { 0.0 },
                ),
                v(70.0, -96.0),
            );
            p.stroke(&cord, 3.5, ink);
        }
        Act::Tool => {
            let a = t * 1.5;
            let c = v(42.0, -30.0);
            let hand = vec2(c.x + a.cos() * 12.0, c.y + a.sin() * 12.0);
            o = Pose {
                lean: 0.14,
                hands: [hand, hand],
                look: vec2(0.8, 0.3),
                ..o
            };
            worker(p, &o);
            p.stroke(&Path::circle(c, 17.0), 5.0, ink);
            for i in 0..8_u8 {
                let h = a + f32::from(i) * PI / 4.0;
                p.line(
                    &[
                        (c.x + h.cos() * 19.0, c.y + h.sin() * 19.0),
                        (c.x + h.cos() * 25.0, c.y + h.sin() * 25.0),
                    ],
                    7.0,
                );
            }
        }
        Act::Plug | Act::Wait => {
            o = Pose {
                hands: [vec2(-14.0, -44.0), vec2(22.0, -62.0)],
                look: vec2(-0.7, 0.0),
                ..o
            };
            worker(p, &o);
        }
        Act::Asked | Act::Ready => {
            let wave = if act == Act::Asked {
                (t * 5.0).sin().abs() * 4.0
            } else {
                0.0
            };
            o = Pose {
                hands: [vec2(-14.0, -44.0), vec2(27.0, -104.0 - wave)],
                look: vec2(-0.6, 0.0),
                mouth: 1.0,
                ..o
            };
            worker(p, &o);
        }
        Act::Think => {
            o = Pose {
                hands: [vec2(-14.0, -44.0), vec2(14.0, -84.0)],
                look: vec2(-0.4, -0.5 + (t * 1.0).sin() * 0.2),
                ..o
            };
            worker(p, &o);
        }
        Act::Stopped => {
            o = Pose {
                head: 0.1,
                look: vec2(-0.2, 0.9),
                ..o
            };
            worker(p, &o);
        }
    }
}
