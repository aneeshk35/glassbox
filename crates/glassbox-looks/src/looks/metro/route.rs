//! The router: puts the stations of a [`Plan`] on a map.
//!
//! Everything is in design units. The same plan and area always give the same map, and a new
//! station never moves the ones before it (until the map is full and changes its form):
//!
//! * [`Form::Poster`]: the whole line fits. It starts under the title, runs down at 45 degrees and
//!   on under the sign.
//! * [`Form::Long`]: it does not fit. The line runs in a band below the sign, as wide as it needs
//!   to be, and the look shows a part of it.
//!
//! Helpers get lanes beside the main line. They leave and come back at 45 degrees.

use egui::{Pos2, Rect, Vec2, pos2, vec2};

use super::plan::{Plan, Stop};
use crate::story::Kind;

const SQ: f32 = std::f32::consts::FRAC_1_SQRT_2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Poster,
    Long,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Names {
    All,
    Important,
    None,
}

/// Where the map may go.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// Width of the view.
    pub w: f32,
    /// The first station of a poster.
    pub start: Pos2,
    /// Height of the level part of a poster.
    pub level: f32,
    /// The band that is free from edge to edge.
    pub top: f32,
    pub bottom: f32,
    /// Where names may not go on a poster.
    pub keep: Vec<Rect>,
    pub flowing: bool,
    /// Size of the names.
    pub font: f32,
    /// How much smaller a name may be where there is no room for it (1: not at all).
    pub small: f32,
    pub names: Names,
}

/// A station on the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    pub pos: Pos2,
    pub dir: Vec2,
    /// How far along its line it is.
    pub q: f32,
    /// The same for the second time the line comes by (a failed station that worked later).
    pub again: Option<f32>,
    /// No helper's line runs beside it.
    pub solo: bool,
}

/// A line as points close together.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    pub pts: Vec<Pos2>,
    pub cum: Vec<f32>,
}

impl Track {
    pub fn new(mut pts: Vec<Pos2>) -> Track {
        pts.dedup_by(|a, b| a.distance(*b) < 0.05);
        let mut sum = 0.0;
        let mut cum = Vec::with_capacity(pts.len());
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                sum += p.distance(pts[i - 1]);
            }
            cum.push(sum);
        }
        Track { pts, cum }
    }
    pub fn len(&self) -> f32 {
        self.cum.last().copied().unwrap_or(0.0)
    }
    /// The point `q` along it, and its direction there.
    pub fn at(&self, q: f32) -> (Pos2, Vec2) {
        let n = self.pts.len();
        if n < 2 {
            return (
                self.pts.first().copied().unwrap_or(Pos2::ZERO),
                vec2(1.0, 0.0),
            );
        }
        let i = self.cum.partition_point(|c| *c <= q).clamp(1, n - 1);
        let (a, b) = (self.pts[i - 1], self.pts[i]);
        let l = (self.cum[i] - self.cum[i - 1]).max(1.0e-3);
        let t = ((q - self.cum[i - 1]) / l).clamp(0.0, 1.0);
        (a + (b - a) * t, (b - a) / l)
    }
    /// The part between two distances.
    pub fn cut(&self, from: f32, to: f32) -> Vec<Pos2> {
        let (from, to) = (from.max(0.0), to.min(self.len()));
        if to - from < 0.05 || self.pts.len() < 2 {
            return Vec::new();
        }
        let mut v = vec![self.at(from).0];
        let a = self.cum.partition_point(|c| *c <= from + 0.02);
        let b = self.cum.partition_point(|c| *c < to - 0.02);
        if a < b {
            v.extend_from_slice(&self.pts[a..b]);
        }
        v.push(self.at(to).0);
        v
    }
    /// The place on it nearest to `p`, at least `from` along; the first one when it comes by twice.
    pub fn near(&self, p: Pos2, from: f32) -> f32 {
        let (mut best, mut at) = (f32::MAX, from);
        for i in 1..self.pts.len() {
            if self.cum[i] < from {
                continue;
            }
            let (a, b) = (self.pts[i - 1], self.pts[i]);
            let l = self.cum[i] - self.cum[i - 1];
            let d = (b - a) / l.max(1.0e-3);
            let q = ((p - a).dot(d)).clamp((from - self.cum[i - 1]).max(0.0), l);
            let far = (a + d * q).distance(p);
            if far < best - 0.5 {
                best = far;
                at = self.cum[i - 1] + q;
            }
        }
        at
    }
}

/// A line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub agent: usize,
    pub track: Track,
    /// Its name plate.
    pub tag: Option<Rect>,
    /// It ends at the main line.
    pub home: bool,
}

/// A line of a name.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Middle of its left edge.
    pub at: Pos2,
    pub size: Vec2,
    pub name: String,
    pub note: String,
}

/// A name on the map, on one line or a few.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub stop: usize,
    /// Clockwise.
    pub angle: f32,
    /// Its size, against the other names.
    pub k: f32,
    pub rows: Vec<Row>,
}

impl Label {
    /// Where it ends.
    pub fn right(&self) -> f32 {
        self.rows
            .iter()
            .map(|r| r.at.x + r.size.x * self.angle.cos())
            .fold(f32::MIN, f32::max)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Net {
    pub form: Form,
    /// One for each stop of the plan.
    pub nodes: Vec<Node>,
    /// The main line first.
    pub lines: Vec<Line>,
    pub labels: Vec<Label>,
    /// Stretches of the main line with a white core: the way round from a failure to its fix.
    pub cores: Vec<(f32, f32)>,
    /// Size of helpers' lines and stations, of the main ones, and of trains.
    pub z: f32,
    /// So many helpers that their plates stand on their lines.
    pub crowd: bool,
    pub mark: f32,
    pub train: f32,
    pub width: f32,
    /// The highest and lowest thing below the sign.
    pub reach: (f32, f32),
}

impl Net {
    pub fn line(&self, agent: usize) -> Option<&Line> {
        self.lines.iter().find(|l| l.agent == agent)
    }
}

/// Rounds the corners of a line.
fn round(v: &[Pos2], r: f32, flowing: bool) -> Track {
    let mut v: Vec<Pos2> = v.to_vec();
    v.dedup_by(|a, b| a.distance(*b) < 0.5);
    // Points on a straight line are no corners.
    let mut c: Vec<Pos2> = Vec::with_capacity(v.len());
    for p in v {
        while let [.., a, b] = c[..] {
            if (b - a).normalized().dot((p - b).normalized()) > 0.9999 {
                c.pop();
            } else {
                break;
            }
        }
        c.push(p);
    }
    let Some((first, last)) = c.first().copied().zip(c.last().copied()) else {
        return Track::default();
    };
    let mut out = vec![first];
    for w in c.windows(3) {
        let (p, c, n) = (w[0], w[1], w[2]);
        let (a, b) = (p - c, n - c);
        let (la, lb) = (a.length(), b.length());
        let r = if flowing {
            (r * 4.0).min(la * 0.5).min(lb * 0.5)
        } else {
            r.min(la / 2.2).min(lb / 2.2)
        };
        let (s, e) = (c + a * (r / la), c + b * (r / lb));
        let n = (r / 5.0).clamp(4.0, 24.0) as usize;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            out.push(
                (s.to_vec2() * (u * u) + c.to_vec2() * (2.0 * u * t) + e.to_vec2() * (t * t))
                    .to_pos2(),
            );
        }
    }
    out.push(last);
    Track::new(out)
}

/// A lane for each branch: the nearest one that is free, below and above in turn.
fn lanes(plan: &Plan) -> Vec<i32> {
    const ORDER: [i32; 12] = [-1, 1, 2, -2, 3, -3, 4, -4, 5, -5, 6, -6];
    let mut out: Vec<i32> = Vec::new();
    for (i, b) in plan.branches.iter().enumerate() {
        let taken = |l: i32| {
            plan.branches[..i]
                .iter()
                .zip(&out)
                .any(|(o, ol)| *ol == l && o.to.is_none_or(|t| t > b.from))
        };
        out.push(
            ORDER
                .into_iter()
                .find(|l| !taken(*l))
                .unwrap_or(if i % 2 == 0 { 6 } else { -6 }),
        );
    }
    out
}

struct Bench<'a> {
    plan: &'a Plan,
    area: &'a Area,
    form: Form,
    lanes: Vec<i32>,
    lane: f32,
    /// Added between the main line and the first lane, for the big trains of the main line.
    clear: f32,
    z: f32,
    base: f32,
    pos: Vec<Pos2>,
    solo: Vec<bool>,
    trunk: Vec<Pos2>,
    /// The main line's latest place, and the furthest anything got.
    x: f32,
    y: f32,
    front: f32,
    /// Nothing on the main line before this.
    min_x: f32,
    last: Vec<Option<f32>>,
}

/// Where several helpers leave or come back on one side, the outer lanes turn off first.
fn rank(plan: &Plan, lanes: &[i32], b: usize, start: bool) -> f32 {
    let end = |i: usize| {
        if start {
            Some(plan.branches[i].from)
        } else {
            plan.branches[i].to
        }
    };
    let mine = lanes[b];
    (0..lanes.len())
        .filter(|o| {
            *o != b
                && end(*o) == end(b)
                && lanes[*o].signum() == mine.signum()
                && lanes[*o].abs() > mine.abs()
        })
        .count() as f32
}

impl Bench<'_> {
    fn beside(&self, i: usize) -> bool {
        self.plan
            .branches
            .iter()
            .any(|b| b.from < i && b.to.is_none_or(|t| t >= i))
    }
    fn step(&self) -> f32 {
        27.0 * self.z
    }
    fn lane_y(&self, b: usize) -> f32 {
        let l = self.lanes[b] as f32;
        self.base + l * self.lane + l.signum() * self.clear
    }

    fn helper(&mut self, i: usize, pitch: f32) {
        let s = &self.plan.stops[i];
        let Some(b) = self.plan.branches.iter().position(|b| b.agent == s.agent) else {
            return;
        };
        let y = self.lane_y(b);
        let x = match self.last[s.agent] {
            Some(x) => x + pitch,
            None => self.first_x(b),
        };
        let x = x.max(self.front - pitch);
        self.last[s.agent] = Some(x);
        self.front = self.front.max(x);
        self.pos[i] = pos2(x, y);
        self.solo[i] = false;
    }

    /// Where a helper's first station can be.
    fn first_x(&self, b: usize) -> f32 {
        let from = self.pos[self.plan.branches[b].from];
        let turn = (self.lane_y(b) - from.y).abs();
        // In a crowd the name plate stands on its line, before the first station.
        let plate = if self.clear > 0.0 {
            self.area.font * 11.5
        } else {
            0.0
        };
        from.x
            + plate
            + rank(self.plan, &self.lanes, b, true) * self.step()
            + turn
            + 74.0 * self.z.max(0.8)
    }

    /// Draws the main line on to height `y`, turning off `run` after the last station.
    fn change_level(&mut self, y: f32, run: f32) {
        let d = (y - self.y).abs();
        if d < 1.0 {
            return;
        }
        self.trunk.push(pos2(self.x + run, self.y));
        self.trunk.push(pos2(self.x + run + d, y));
        self.min_x = self.min_x.max(self.x + run + d + 78.0);
        self.y = y;
    }
}

/// Puts the stations down. `None`: they do not fit on a poster with this much room between them.
pub fn place(plan: &Plan, area: &Area, form: Form, pitch: f32) -> Option<Net> {
    let lanes = lanes(plan);
    let up = lanes.iter().map(|l| (-l).max(0)).max().unwrap_or(0) as f32;
    let down = lanes.iter().map(|l| (*l).max(0)).max().unwrap_or(0) as f32;
    let poster = form == Form::Poster;
    let (mark, train) = if poster { (1.14, 1.0) } else { (1.0, 0.74) };
    let (head, foot) = (area.font * 1.2 + 26.0, 24.0);
    let room = area.bottom - area.top;
    let (lane, clear, base) = if poster {
        let lane = 72.0;
        if (up > 0.0 && area.level - up * lane - head < area.top)
            || area.level + down * lane + foot > area.bottom
        {
            return None;
        }
        (lane, 0.0, area.level)
    } else {
        let clear = if up + down > 3.0 {
            ((room - head - foot) * 0.06).clamp(4.0, 13.0)
        } else {
            0.0
        };
        let sides = if up > 0.0 && down > 0.0 { 2.0 } else { 1.0 };
        let lane = if up + down > 0.0 {
            ((room - head - foot - sides * clear) / (up + down)).clamp(12.0, 72.0)
        } else {
            72.0
        };
        let lo = area.top + head + up * lane + if up > 0.0 { clear } else { 0.0 };
        let hi = (area.bottom - foot - down * lane - if down > 0.0 { clear } else { 0.0 }).max(lo);
        (lane, clear, (area.top + room * 0.52).clamp(lo, hi))
    };
    let z = (lane / 60.0).clamp(0.4, 1.0);
    let (alone, beside) = if poster {
        (pitch, pitch)
    } else {
        (84.0, if lane > 50.0 { 150.0 } else { 108.0 })
    };
    let n = plan.stops.len();
    let mut b = Bench {
        plan,
        area,
        form,
        lanes,
        lane,
        clear,
        z,
        base,
        pos: vec![Pos2::ZERO; n],
        solo: vec![true; n],
        trunk: Vec::new(),
        x: 0.0,
        y: base,
        front: f32::MIN,
        min_x: f32::MIN,
        last: vec![
            None;
            plan.stops
                .iter()
                .map(|s| s.agent + 1)
                .chain(plan.branches.iter().map(|b| b.agent + 1))
                .max()
                .unwrap_or(1)
        ],
    };
    let mut cores: Vec<(usize, Option<usize>)> = Vec::new();
    // On a poster the line first runs down from the title.
    let drop = area.level - area.start.y;
    let slope = if poster {
        ((drop - 72.0) / 66.0).floor().max(0.0) as usize + 1
    } else {
        0
    };
    let mut sloping = poster && drop > 72.0;
    let mut count = 0;
    let mut run = 0;
    let mut skip = 0;
    // After a loop on a poster the line goes on above it.
    let mut above = false;
    if sloping {
        b.trunk.push(area.start);
    }
    for i in 0..n {
        let s = &plan.stops[i];
        if s.agent != 0 {
            b.helper(i, beside);
            continue;
        }
        if skip > 0 {
            skip -= 1;
            continue;
        }
        let detour = plan.detours.iter().find(|d| d.at == i);
        let forks = plan.branches.iter().any(|b| b.from == i);
        let busy = b.beside(i);
        b.solo[i] = !busy && !forks;
        if sloping {
            if !forks && detour.is_none() && count < slope {
                let d = 66.0 * count as f32;
                b.pos[i] = area.start + vec2(d, d);
                b.x = b.pos[i].x;
                b.front = b.x;
                b.y = b.pos[i].y;
                count += 1;
                continue;
            }
            sloping = false;
            b.trunk.push(area.start + vec2(drop, drop));
            b.y = area.level;
            b.x = area.start.x + drop + 58.0 - pitch;
            b.front = b.x;
            b.min_x = area.start.x + drop + 58.0;
            if count == 0 {
                b.min_x = f32::MIN;
                b.trunk.clear();
                b.x = area.start.x - pitch;
            }
        } else if count == 0 {
            b.x = if poster { area.start.x } else { 78.0 } - alone;
        }
        let first = count == 0;
        count += 1;
        let p = if busy { beside } else { alone };
        // Now and then a long line changes its level, as lines in a city do.
        if form == Form::Long && !first {
            let low = b.y > base + 1.0;
            let level =
                busy || forks || detour.is_some() || matches!(s.kind, Kind::Run | Kind::Spawn);
            let d = (area.bottom - 34.0 - base).min(72.0);
            if low && (level || run >= 6) {
                b.change_level(base, 66.0);
                run = 0;
            } else if !low && !level && run >= 3 && d > 36.0 {
                b.change_level(base + d, 36.0);
                run = 0;
            }
        }
        run += 1;
        let mut x = (b.x + if s.merge() { p * 0.8 } else { p }).max(b.min_x);
        if busy {
            x = x.max(b.front - p);
        }
        for (k, br) in plan
            .branches
            .iter()
            .enumerate()
            .filter(|(_, br)| br.to == Some(i))
        {
            let end = b.last[br.agent].map_or_else(|| b.first_x(k), |x| x + 60.0 * z.max(0.8));
            let turn = (b.lane_y(k) - base).abs() + rank(plan, &b.lanes, k, false) * b.step();
            x = x.max(end + turn);
        }
        b.x = x;
        b.front = b.front.max(x);
        b.pos[i] = pos2(x, b.y);
        b.trunk.push(b.pos[i]);
        let Some(d) = detour else { continue };
        if above {
            return None;
        }
        // The way round: out along the line, down, and back from below.
        let k = d.inner.len();
        let (w, h, top, side) = if poster && k <= 3 {
            (224.0, 152.0, 1, true)
        } else {
            let top = if k <= 4 { 2 } else { 4 };
            let h = if poster {
                152.0
            } else {
                (area.bottom - 34.0 - base).clamp(60.0, 124.0)
            };
            (top as f32 * 112.0 + 60.0, h, top, false)
        };
        if poster && (x + w > area.w - 58.0 || b.y + h > area.bottom - 12.0) {
            return None;
        }
        let y = b.y;
        for (j, stop) in d.inner.iter().enumerate() {
            b.pos[*stop] = if j < top {
                pos2(x + w * (j + 1) as f32 / (top + 1) as f32, y)
            } else if side && j == top {
                pos2(x + w, y + h * 0.5)
            } else {
                let j = j - top - usize::from(side);
                let of = if side { 1 } else { top };
                pos2(
                    x + w * (of.saturating_sub(j)) as f32 / (of + 1) as f32,
                    y + h,
                )
            };
            b.solo[*stop] = false;
        }
        b.solo[i] = false;
        skip = k;
        b.trunk
            .extend([pos2(x + w, y), pos2(x + w, y + h), pos2(x, y + h)]);
        b.front = b.front.max(x + w);
        if !d.given_up {
            cores.push((i, None));
        }
        if d.closed {
            let rise = if poster {
                110.0
            } else {
                (base - area.top - head).clamp(40.0, 84.0)
            };
            b.trunk.extend([pos2(x, y), pos2(x, y - rise)]);
            b.y = y - rise;
            if poster {
                above = true;
                b.min_x = x + 152.0;
            } else {
                b.x = x + w;
                b.change_level(base, 20.0);
                run = 0;
            }
        } else {
            b.trunk.push(pos2(x, y + 60.0));
        }
    }
    let half = 62.0 * train;
    // Room for the train past a closed last station.
    let shut = |agent: usize| {
        plan.stops
            .iter()
            .rfind(|s| s.agent == agent && !s.merge())
            .is_some_and(|s| s.shut)
    };
    let more = if shut(0) { past(half, mark) } else { 0.0 };
    // The main line runs on a little past its last station.
    if let Some(last) = b.trunk.last().copied()
        && !plan.detours.last().is_some_and(|d| !d.closed)
    {
        let end = if sloping {
            last.max(area.start + vec2(66.0, 66.0) * (count.max(1) - 1) as f32)
                + Vec2::splat(90.0 + more * SQ)
        } else {
            pos2(last.x.max(b.min_x - 40.0) + half + 26.0 + more, b.y)
        };
        b.trunk.push(end);
    }
    if poster {
        let end = b.pos.iter().map(|p| p.x).fold(0.0, f32::max);
        if end + half + 22.0 > area.w || b.x + half + 22.0 + more > area.w - 24.0 {
            return None;
        }
    }
    Some(b.finish(&cores, mark, train))
}

impl Bench<'_> {
    fn finish(self, cores: &[(usize, Option<usize>)], mark: f32, train: f32) -> Net {
        let (plan, area) = (self.plan, self.area);
        let mut nodes: Vec<Node> = self
            .pos
            .iter()
            .zip(&self.solo)
            .map(|(p, s)| Node {
                pos: *p,
                dir: vec2(1.0, 0.0),
                q: 0.0,
                again: None,
                solo: *s,
            })
            .collect();
        let mut lines = vec![Line {
            agent: 0,
            track: round(&self.trunk, 56.0, area.flowing),
            tag: None,
            home: false,
        }];
        for (i, b) in plan.branches.iter().enumerate() {
            let from = self.pos[b.from];
            let y = self.lane_y(i);
            let turn = (y - from.y).abs();
            let x0 = from.x + rank(plan, &self.lanes, i, true) * self.step();
            let mut v = vec![pos2(x0, from.y), pos2(x0 + turn, y)];
            if let Some(to) = b.to {
                let end = self.pos[to].x - rank(plan, &self.lanes, i, false) * self.step();
                let turn = (y - self.pos[to].y).abs();
                v.extend([pos2(end - turn, y), pos2(end, self.pos[to].y)]);
            } else {
                let last = self.last[b.agent].unwrap_or_else(|| self.first_x(i));
                let shut = plan
                    .stops
                    .iter()
                    .rfind(|s| s.agent == b.agent)
                    .is_some_and(|s| s.shut);
                let more = if shut {
                    past(43.0 * train, mark) * self.z
                } else {
                    0.0
                };
                v.push(pos2(last + 62.0 * self.z.max(0.7) + more, y));
            }
            lines.push(Line {
                agent: b.agent,
                track: round(&v, 26.0, area.flowing),
                tag: None,
                home: b.to.is_some(),
            });
        }
        for l in &lines {
            let mut q = 0.0;
            let mut put = |i: usize, again: bool| {
                q = l.track.near(nodes[i].pos, q);
                if again {
                    nodes[i].again = Some(q);
                } else {
                    nodes[i].q = q;
                    (nodes[i].pos, nodes[i].dir) = l.track.at(q);
                }
            };
            let mut close: Option<(usize, usize)> = None;
            for (i, s) in plan
                .stops
                .iter()
                .enumerate()
                .filter(|(_, s)| s.agent == l.agent)
            {
                if let Some((at, end)) = close
                    && i > end
                {
                    put(at, true);
                    close = None;
                }
                put(i, false);
                if l.agent == 0
                    && let Some(d) = plan.detours.iter().find(|d| d.at == i && d.closed)
                {
                    close = Some((i, d.inner.last().copied().unwrap_or(i)));
                }
                let _ = s;
            }
            if let Some((at, _)) = close {
                put(at, true);
            }
        }
        let len = lines[0].track.len();
        let mut core: Vec<(f32, f32)> = cores
            .iter()
            .map(|(i, _)| (nodes[*i].q, nodes[*i].again.unwrap_or(len)))
            .collect();
        core.extend(plan.fixing.iter().map(|(a, b)| (nodes[*a].q, nodes[*b].q)));
        let ends = lines
            .iter()
            .filter_map(|l| l.track.pts.last())
            .chain(nodes.iter().map(|n| &n.pos));
        let width = ends.map(|p| p.x).fold(0.0, f32::max).max(self.front);
        let under: Vec<f32> = nodes
            .iter()
            .map(|n| n.pos.y)
            .filter(|y| *y > area.top)
            .collect();
        let reach = (
            under.iter().copied().fold(f32::MAX, f32::min),
            under.iter().copied().fold(f32::MIN, f32::max),
        );
        Net {
            form: self.form,
            nodes,
            lines,
            labels: Vec::new(),
            cores: core,
            z: self.z,
            crowd: self.clear > 0.0,
            mark,
            train,
            width,
            reach,
        }
    }
}

/// A box that may be turned.
#[derive(Clone, Copy, Debug)]
pub struct Tilted {
    c: Pos2,
    half: Vec2,
    /// Along its text.
    d: Vec2,
}

impl Tilted {
    /// From the middle of its left edge.
    pub fn new(at: Pos2, size: Vec2, angle: f32) -> Tilted {
        let d = Vec2::angled(angle);
        Tilted {
            c: at + d * (size.x * 0.5),
            half: size * 0.5,
            d,
        }
    }
    pub fn flat(r: Rect) -> Tilted {
        Tilted {
            c: r.center(),
            half: r.size() * 0.5,
            d: vec2(1.0, 0.0),
        }
    }
    pub fn bounds(&self) -> Rect {
        let n = self.d.rot90();
        let e = vec2(
            self.d.x.abs() * self.half.x + n.x.abs() * self.half.y,
            self.d.y.abs() * self.half.x + n.y.abs() * self.half.y,
        );
        Rect::from_center_size(self.c, e * 2.0)
    }
    pub fn hits(&self, o: &Tilted) -> bool {
        let gap = o.c - self.c;
        [self.d, self.d.rot90(), o.d, o.d.rot90()].iter().all(|a| {
            let reach = |t: &Tilted| {
                (t.d.dot(*a)).abs() * t.half.x + (t.d.rot90().dot(*a)).abs() * t.half.y
            };
            gap.dot(*a).abs() < reach(self) + reach(o)
        })
    }
    /// Whether a line from `a` to `b`, `r` thick to each side, touches it.
    pub fn near(&self, a: Pos2, b: Pos2, r: f32) -> bool {
        let own = |p: Pos2| {
            let v = p - self.c;
            vec2(v.dot(self.d), v.dot(self.d.rot90()))
        };
        let (a, b) = (own(a), own(b));
        let h = self.half + Vec2::splat(r);
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for (p, d, h) in [(a.x, b.x - a.x, h.x), (a.y, b.y - a.y, h.y)] {
            if d.abs() < 1.0e-6 {
                if p.abs() >= h {
                    return false;
                }
                continue;
            }
            let (s, e) = ((-h - p) / d, (h - p) / d);
            lo = lo.max(s.min(e));
            hi = hi.min(s.max(e));
        }
        lo < hi
    }
}

enum Thing {
    Seg(Pos2, Pos2, f32),
    Box(Tilted),
}

/// Things names must keep clear of, sorted into columns so a long map stays quick.
struct Clutter {
    cols: Vec<Vec<usize>>,
    all: Vec<Thing>,
}

const COL: f32 = 160.0;

impl Clutter {
    fn cols(&self, a: f32, b: f32) -> (usize, usize) {
        let i = |x: f32| ((x / COL).max(0.0) as usize).min(self.cols.len() - 1);
        (i(a), i(b))
    }
    fn add(&mut self, t: Thing) {
        let r = match &t {
            Thing::Seg(a, b, r) => Rect::from_two_pos(*a, *b).expand(*r),
            Thing::Box(b) => b.bounds(),
        };
        let (a, b) = self.cols(r.left(), r.right());
        for c in &mut self.cols[a..=b] {
            c.push(self.all.len());
        }
        self.all.push(t);
    }
    fn free(&self, t: &Tilted) -> bool {
        let r = t.bounds();
        let (a, b) = self.cols(r.left(), r.right());
        self.cols[a..=b]
            .iter()
            .flatten()
            .all(|i| match &self.all[*i] {
                Thing::Seg(a, b, r) => !t.near(*a, *b, *r),
                Thing::Box(o) => !t.hits(o),
            })
    }
}

/// How far a station's mark reaches up, and to the side.
pub fn extent(s: &Stop) -> Vec2 {
    if s.failed && !s.fixed {
        return vec2(23.0, 23.0);
    }
    match s.kind {
        Kind::Think => vec2(10.5, 10.5),
        Kind::Spawn => vec2(16.5, 26.5),
        Kind::Run => vec2(20.5, 20.5),
        Kind::Reply => vec2(22.0, 22.0),
        Kind::Tool => vec2(17.5, 17.5),
        _ => vec2(15.5, 15.5),
    }
}

/// How far past a closed station the middle of a train of half length `half` stands.
pub fn past(half: f32, mark: f32) -> f32 {
    half + 23.0 * mark + 9.0
}

/// Room between a mark and its name.
const GAP: f32 = 6.0;
/// Size of a name's second part.
pub const NOTE: f32 = 0.88;

/// Names the stations. `width` measures text at a part of
/// [`Area::font`] (`true`: the bold part). `now`: the
/// stops with a train; `plates`: each line's name plate text.
pub fn label(
    net: &mut Net,
    plan: &Plan,
    area: &Area,
    now: &[usize],
    plates: &[String],
    width: &dyn Fn(&str, bool, f32) -> f32,
) {
    let long = net.form == Form::Long;
    let far = if long { net.width + 400.0 } else { area.w };
    let mut c = Clutter {
        cols: vec![Vec::new(); (far / COL).ceil().max(1.0) as usize],
        all: Vec::new(),
    };
    if !long {
        for r in &area.keep {
            c.add(Thing::Box(Tilted::flat(*r)));
        }
    }
    for (i, l) in net.lines.iter().enumerate() {
        let r = if i == 0 {
            12.0 * net.mark.min(1.0)
        } else {
            9.5 * net.z
        } + 3.0;
        for w in l.track.pts.windows(2) {
            c.add(Thing::Seg(w[0], w[1], r));
        }
    }
    let size = |i: usize| -> (Vec2, f32) {
        let s = &plan.stops[i];
        let k = if s.agent == 0 {
            net.mark
        } else {
            net.mark * net.z
        };
        (extent(s) * k, k)
    };
    for (i, n) in net.nodes.iter().enumerate() {
        let (e, _) = size(i);
        c.add(Thing::Seg(
            n.pos - vec2(0.0, e.y - e.x).max(Vec2::ZERO),
            n.pos + vec2(0.0, e.y - e.x).max(Vec2::ZERO),
            e.x,
        ));
        if now.contains(&i) {
            let t = if plan.stops[i].agent == 0 {
                net.train
            } else {
                net.train * net.z
            };
            let main = plan.stops[i].agent == 0;
            let half = if main { 52.0 } else { 30.0 } * t;
            let at = if plan.stops[i].shut {
                let k = if main { 1.0 } else { net.z };
                let on = past(if main { 63.5 } else { 42.0 } * t, net.mark * k);
                net.line(plan.stops[i].agent)
                    .map_or(n.pos, |l| l.track.at(n.q + on).0)
            } else {
                n.pos
            };
            c.add(Thing::Seg(at - n.dir * half, at + n.dir * half, 26.0 * t));
        }
    }
    // Name plates of the lines, left of where each lane begins.
    let high = (area.font * 1.62).max(20.0);
    let mut plated: Vec<Rect> = Vec::new();
    for i in 1..net.lines.len() {
        let l = &net.lines[i];
        let Some(text) = plates.get(l.agent) else {
            continue;
        };
        let w = width(text, true, 1.0) + 18.0;
        // Where the lane is level.
        let level = l
            .track
            .pts
            .windows(2)
            .find(|p| (p[1].y - p[0].y).abs() < 0.2 && p[1].x - p[0].x > 1.0);
        let Some(p) = level.map(|p| p[0]) else {
            continue;
        };
        let mut spots = [
            Rect::from_min_size(
                pos2(p.x - 36.0 * net.z - w, p.y - high / 2.0),
                vec2(w, high),
            ),
            Rect::from_min_size(pos2(p.x - 6.0, p.y - high - 14.0 * net.z), vec2(w, high)),
            Rect::from_min_size(pos2(p.x - 6.0, p.y + 14.0 * net.z), vec2(w, high)),
            Rect::from_min_size(pos2(p.x + 4.0, p.y - high / 2.0), vec2(w, high)),
        ];
        if net.crowd {
            spots[0] = spots[3];
        }
        let r = if net.crowd {
            // Lanes too close for every plate: the helper's train still tells who it is.
            if plated
                .iter()
                .any(|o: &Rect| o.intersects(spots[0].shrink(1.5)))
            {
                continue;
            }
            &spots[0]
        } else {
            let fits =
                |r: &&Rect| r.bottom() < area.bottom + 4.0 && c.free(&Tilted::flat(r.shrink(2.0)));
            spots.iter().find(fits).unwrap_or(&spots[0])
        };
        plated.push(r.shrink(1.5));
        c.add(Thing::Box(Tilted::flat(r.expand(3.0))));
        net.lines[i].tag = Some(*r);
    }
    if area.names == Names::None {
        return;
    }
    let bound = if long {
        Rect::from_min_max(
            pos2(4.0, area.top - 4.0),
            pos2(net.width + 390.0, area.bottom + 4.0),
        )
    } else {
        Rect::from_min_max(pos2(14.0, 14.0), pos2(area.w - 14.0, area.bottom + 4.0))
    };
    // The current ones first, then what matters, then the rest; each in order of time.
    let mut order: Vec<usize> = (0..plan.stops.len())
        .filter(|i| !plan.stops[*i].name.is_empty())
        .collect();
    order.sort_by_key(|i| {
        let s = &plan.stops[*i];
        (
            !now.contains(i),
            !s.failed,
            std::cmp::Reverse(s.weight),
            s.kind != Kind::Edit,
            *i,
        )
    });
    for i in order {
        let s = &plan.stops[i];
        let here = now.contains(&i);
        if area.names == Names::Important && s.weight < 2 && !here {
            continue;
        }
        let (e, _) = size(i);
        let e = if here && !s.shut {
            e.max(Vec2::splat(
                25.0 * net.train * if s.agent == 0 { 1.0 } else { net.z },
            ))
        } else {
            e
        };
        let n = net.nodes[i];
        let texts = texts(s);
        let whole = texts.iter().take_while(|t| t.whole).count();
        let special = s.kind == Kind::Spawn || s.failed;
        let slope = n.dir.x.abs() >= 0.35 && n.dir.y.abs() > 0.35;
        let fit = |t: &Text, first: Option<usize>, k: f32| -> Option<Label> {
            let row_h = area.font * 1.16 * k;
            let wide: Vec<f32> = t
                .rows
                .iter()
                .map(|(name, note)| {
                    let a = if name.is_empty() {
                        0.0
                    } else {
                        width(name, true, k)
                    };
                    let b = if note.is_empty() {
                        0.0
                    } else {
                        width(note, false, k)
                    };
                    a + b
                        + if a > 0.0 && b > 0.0 {
                            area.font * 0.28 * k
                        } else {
                            0.0
                        }
                })
                .collect();
            let size = vec2(
                wide.iter().copied().fold(0.0, f32::max),
                row_h * wide.len() as f32,
            );
            spots(&n, e, size, s, long)
                .into_iter()
                .take(first.unwrap_or(usize::MAX))
                // Only one line can be turned.
                .filter(|(_, angle)| wide.len() == 1 || *angle == 0.0)
                .find_map(|(at, angle)| {
                    // Lines of a name stand against their station.
                    let mid = at.x + size.x * 0.5 - n.pos.x;
                    let lean = if mid < -size.x * 0.4 {
                        1.0
                    } else if mid > size.x * 0.4 {
                        0.0
                    } else {
                        0.5
                    };
                    let rows: Vec<Row> = t
                        .rows
                        .iter()
                        .zip(&wide)
                        .enumerate()
                        .map(|(j, ((name, note), w))| Row {
                            at: at
                                + vec2(
                                    (size.x - w) * lean,
                                    row_h * (j as f32 - (wide.len() - 1) as f32 * 0.5),
                                ),
                            size: vec2(*w, row_h),
                            name: name.clone(),
                            note: note.clone(),
                        })
                        .collect();
                    let clear = rows.iter().all(|r| {
                        let t = Tilted::new(r.at, r.size, angle);
                        bound.contains_rect(t.bounds()) && c.free(&t)
                    });
                    clear.then_some(Label {
                        stop: i,
                        angle,
                        k,
                        rows,
                    })
                })
        };
        // All of its words close by, on a few lines if need be; then anywhere; then a little
        // smaller; then fewer words.
        let close = if special || (long && n.solo) { 2 } else { 4 };
        let found = texts[..whole]
            .iter()
            .filter(|_| !slope)
            .find_map(|t| fit(t, Some(close), 1.0))
            .or_else(|| texts[..whole].iter().find_map(|t| fit(t, None, 1.0)))
            .or_else(|| {
                let less = area.small < 1.0;
                let mut all = texts[..whole].iter().filter(|_| less);
                all.find_map(|t| fit(t, None, area.small))
            })
            .or_else(|| texts[whole..].iter().find_map(|t| fit(t, None, 1.0)))
            .or_else(|| texts[whole..].iter().find_map(|t| fit(t, None, area.small)));
        if let Some(l) = found {
            for r in &l.rows {
                c.add(Thing::Box(Tilted::new(
                    r.at - Vec2::angled(l.angle) * 5.0,
                    r.size + vec2(10.0, 2.0),
                    l.angle,
                )));
            }
            net.labels.push(l);
        }
    }
}

/// A way to write a stop's words.
#[derive(Clone, Debug, PartialEq)]
struct Text {
    /// (name, note) of each line.
    rows: Vec<(String, String)>,
    /// Nothing is left out.
    whole: bool,
}

/// A name on two lines of about the same length.
fn halves(t: &str) -> Option<(String, String)> {
    let all = t.chars().count();
    if all < 15 {
        return None;
    }
    let mut best: Option<(usize, usize)> = None;
    for (n, (at, c)) in t.char_indices().enumerate() {
        if c == ' ' && n > 0 && n + 1 < all {
            let long = n.max(all - n - 1);
            if best.is_none_or(|(b, _)| long < b) {
                best = Some((long, at));
            }
        }
    }
    let (_, at) = best?;
    Some((
        t[..at].trim_end().to_owned(),
        t[at..].trim_start().to_owned(),
    ))
}

/// A stop's words, from all of them to the fewest that still say something.
fn texts(s: &Stop) -> Vec<Text> {
    let cut = |n| super::plan::shorten(&s.name, n);
    let none = String::new;
    let mut v: Vec<Text> = Vec::new();
    let mut put = |rows: Vec<(String, String)>, whole: bool| {
        let t = Text { rows, whole };
        if !v.iter().any(|o| o.rows == t.rows) {
            v.push(t);
        }
    };
    put(vec![(s.name.clone(), s.note.clone())], true);
    let two = halves(&s.name);
    if !s.note.is_empty() {
        put(
            vec![(s.name.clone(), none()), (none(), s.note.clone())],
            true,
        );
        if let Some((a, b)) = s.note.split_once(", then ") {
            put(
                vec![
                    (s.name.clone(), none()),
                    (none(), format!("{a},")),
                    (none(), format!("then {b}")),
                ],
                true,
            );
        }
        if let Some((a, b)) = &two {
            put(
                vec![
                    (a.clone(), none()),
                    (b.clone(), none()),
                    (none(), s.note.clone()),
                ],
                true,
            );
        }
        put(vec![(cut(20), none()), (none(), s.note.clone())], false);
        put(vec![(s.name.clone(), none())], false);
    } else if let Some((a, b)) = &two {
        put(vec![(a.clone(), none()), (b.clone(), none())], true);
    }
    if let Some((a, b)) = &two {
        put(vec![(a.clone(), none()), (b.clone(), none())], false);
    }
    put(vec![(cut(16), none())], false);
    // Three letters of a sentence say nothing; of a file's name they still do.
    if s.weight > 0 && !s.name.contains(' ') {
        put(vec![(cut(10), none())], false);
    }
    v
}

/// Where a name can go, best first: the middle of its left edge, and its angle.
fn spots(n: &Node, e: Vec2, size: Vec2, s: &Stop, long: bool) -> Vec<(Pos2, f32)> {
    let (x, y) = (n.pos.x, n.pos.y);
    let (w, h) = (size.x, size.y);
    let turn = std::f32::consts::FRAC_PI_4;
    let above = y - e.y - GAP - h * 0.5;
    let below = y + e.y + GAP + h * 0.5;
    let right = pos2(x + e.x + GAP + 4.0, y);
    let left = pos2(x - e.x - GAP - 4.0 - w, y);
    let rise = (pos2(x + h * 0.32 + 1.0, y - e.y - GAP - h * 0.42), -turn);
    let fall = (pos2(x + h * 0.32 + 1.0, y + e.y + GAP + h * 0.42), turn);
    let flat = |x: f32, y: f32| (pos2(x, y), 0.0);
    if n.dir.x.abs() < 0.35 {
        return vec![
            (left, 0.0),
            (right, 0.0),
            flat(left.x, y - 14.0),
            flat(right.x, y + 14.0),
        ];
    }
    if n.dir.y.abs() > 0.35 {
        // On a slope the names stand clear of the line on both sides.
        let d = e.x.max(16.0) + 16.0;
        let side = n.dir.x * n.dir.y > 0.0;
        let (a, b) = if side {
            (y - h * 0.8, y + h * 0.8)
        } else {
            (y + h * 0.8, y - h * 0.8)
        };
        return vec![
            flat(x + d, a),
            flat(x - d - w, b),
            flat(x + d + 6.0, a - 6.0 * SQ),
            flat(x - d - w - 6.0, b + 6.0),
        ];
    }
    let mut v = vec![flat(x - w * 0.5, above), flat(x - w * 0.5, below)];
    let corner = [
        flat(x - e.x - 2.0 - w, below),
        flat(x - e.x - 2.0 - w, above),
        flat(x + e.x + 2.0, below),
        flat(x + e.x + 2.0, above),
    ];
    let slid = [
        flat(x - w + e.x, above),
        flat(x - e.x, above),
        flat(x - w + e.x, below),
        flat(x - e.x, below),
    ];
    if s.kind == Kind::Spawn || s.failed {
        v.splice(0..0, corner);
    } else {
        v.extend(slid);
        v.extend(corner);
    }
    if long && n.solo {
        v.insert(0, rise);
        v.insert(1, fall);
    } else {
        v.push(rise);
        v.push(fall);
    }
    // Beside the mark a name can come closer to the line than under it.
    let snug = 17.0 + h * 0.5;
    if e.y + GAP > 17.0 {
        for (x, y) in [
            (x + e.x + 7.0, y + snug),
            (x - e.x - 7.0 - w, y + snug),
            (x + e.x + 7.0, y - snug),
            (x - e.x - 7.0 - w, y - snug),
        ] {
            v.push(flat(x, y));
        }
    }
    v
}

/// The map of a plan: the roomiest poster that holds it, or a long line.
pub fn best(plan: impl Fn(super::plan::Fold) -> Plan, area: &Area, long: &Area) -> (Plan, Net) {
    use super::plan::Fold;
    for fold in [Fold::None, Fold::Same] {
        let p = plan(fold);
        // A wide window spreads the stations out.
        let wide = 146.0 * ((area.w - 600.0) / 840.0).clamp(1.0, 1.5);
        for pitch in [wide, 146.0, 122.0] {
            if let Some(n) = place(&p, area, Form::Poster, pitch) {
                return (p, n);
            }
        }
    }
    let p = plan(Fold::All);
    let n = place(&p, long, Form::Long, 0.0).unwrap_or_else(|| Net {
        form: Form::Long,
        nodes: Vec::new(),
        lines: Vec::new(),
        labels: Vec::new(),
        cores: Vec::new(),
        z: 1.0,
        crowd: false,
        mark: 1.0,
        train: 1.0,
        width: area.w,
        reach: (area.level, area.level),
    });
    (p, n)
}

#[cfg(test)]
mod tests {
    use super::super::plan::{self, tests::story};
    use super::*;
    use crate::demo::Scene;
    use crate::kit::Face;
    use crate::kit::text::{Font, outline};
    use crate::story::Scope;

    fn area(w: f32, h: f32) -> Area {
        let sign = Rect::from_min_size(pos2(w * 0.53, 30.0), vec2(w * 0.44, h * 0.48));
        Area {
            w,
            start: pos2(96.0, 226.0),
            level: h - 268.0,
            top: sign.bottom() + 24.0,
            bottom: h - 125.0,
            keep: vec![
                sign,
                Rect::from_min_size(pos2(56.0, 30.0), vec2(480.0, 136.0)),
            ],
            flowing: false,
            font: 17.0,
            small: 1.0,
            names: Names::All,
        }
    }

    fn map(scene: Scene, t: f64, scope: Scope, area: &Area) -> (Plan, Net) {
        let s = story(scene, t, scope);
        let (p, mut n) = best(|f| plan::plan(&s, f), area, area);
        let now: Vec<usize> = s
            .agents
            .iter()
            .filter_map(|a| Some(p.of_step[a.step?]))
            .collect();
        let plates: Vec<String> = s.agents.iter().map(|a| a.name.clone()).collect();
        let face = |b| Face::new(Font::Overpass, if b { 800 } else { 600 });
        label(&mut n, &p, area, &now, &plates, &|t, b, k| {
            outline(face(b), t, area.font * if b { k } else { k * NOTE }, 0.0).width
        });
        (p, n)
    }

    fn check(what: &str, p: &Plan, n: &Net, area: &Area) {
        let (names, boxes): (Vec<(usize, &str)>, Vec<Tilted>) = n
            .labels
            .iter()
            .flat_map(|l| l.rows.iter().map(move |r| (l, r)))
            .map(|(l, r)| {
                let words = if r.name.is_empty() { &r.note } else { &r.name };
                ((l.stop, words.as_str()), Tilted::new(r.at, r.size, l.angle))
            })
            .unzip();
        for (i, a) in boxes.iter().enumerate() {
            for (j, b) in boxes[..i].iter().enumerate() {
                assert!(
                    names[i].0 == names[j].0 || !a.hits(b),
                    "{what}: {:?} is on another name",
                    names[i].1
                );
            }
            let r = a.bounds();
            assert!(
                r.top() > 0.0 && r.bottom() < area.bottom + 6.0,
                "{what}: {:?} is outside",
                names[i].1
            );
            for (k, node) in n.nodes.iter().enumerate() {
                assert!(
                    !a.near(node.pos, node.pos, 8.0),
                    "{what}: {:?} is on station {k}",
                    names[i].1
                );
            }
            if n.form == Form::Poster {
                assert!(
                    r.left() > 0.0 && r.right() < area.w,
                    "{what}: {:?} is cut",
                    names[i].1
                );
                assert!(
                    area.keep.iter().all(|k| !Tilted::flat(*k).hits(a)),
                    "{what}: {:?}",
                    names[i].1
                );
            }
        }
        for (k, node) in n.nodes.iter().enumerate() {
            assert!(node.pos.is_finite(), "{what}: {k}");
            assert!(
                node.pos.x > 10.0 && node.pos.x < n.width + 1.0,
                "{what}: station {k} at {:?}",
                node.pos
            );
            assert!(
                node.pos.y > 0.0 && node.pos.y < area.bottom + 1.0,
                "{what}: station {k} at {:?}",
                node.pos
            );
            if n.form == Form::Poster {
                assert!(node.pos.x < area.w - 20.0, "{what}: station {k}");
            } else {
                assert!(node.pos.y > area.top, "{what}: station {k}");
            }
            for (j, other) in n.nodes[..k].iter().enumerate() {
                let d = other.pos.distance(node.pos);
                assert!(d > 11.0, "{what}: stations {j} and {k} are {d} apart");
            }
        }
        // Along a line stations come in order.
        for l in &n.lines {
            let q: Vec<f32> = (0..p.stops.len())
                .filter(|i| p.stops[*i].agent == l.agent)
                .map(|i| n.nodes[i].q)
                .collect();
            assert!(q.windows(2).all(|w| w[1] > w[0]), "{what}: {q:?}");
        }
    }

    #[test]
    fn every_session_gets_a_clean_map() {
        for (w, h) in [
            (1440.0, 900.0),
            (960.0, 640.0),
            (2200.0, 900.0),
            (1040.0, 1240.0),
        ] {
            let area = area(w, h);
            for scene in Scene::ALL {
                let times: Vec<f64> = match scene {
                    Scene::Harbor => (0..63).map(f64::from).collect(),
                    Scene::Long => (0..56).map(|i| f64::from(i) * 20.0).collect(),
                    Scene::Messy => (0..42).map(f64::from).collect(),
                    _ => vec![1.0, 5.0],
                };
                for t in times {
                    for scope in [Scope::Task, Scope::Chat] {
                        for flowing in [false, true] {
                            let area = Area {
                                flowing,
                                ..area.clone()
                            };
                            let (p, n) = map(scene, t, scope, &area);
                            check(
                                &format!("{} at {t} ({w}x{h}, {scope:?}, {flowing})", scene.id()),
                                &p,
                                &n,
                                &area,
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn what_matters_keeps_its_name() {
        let area = area(1440.0, 900.0);
        for (scene, t) in [
            (Scene::Harbor, 62.0),
            (Scene::Long, 300.0),
            (Scene::Long, 900.0),
            (Scene::Messy, 41.0),
        ] {
            let (p, n) = map(scene, t, Scope::Task, &area);
            let named = |i: usize| n.labels.iter().any(|l| l.stop == i);
            let must: Vec<usize> = (0..p.stops.len())
                .filter(|i| p.stops[*i].failed || p.stops[*i].kind == Kind::Edit)
                .collect();
            let missing: Vec<&str> = must
                .iter()
                .filter(|i| !named(**i))
                .map(|i| p.stops[*i].name.as_str())
                .collect();
            assert!(
                missing.len() * 8 <= must.len(),
                "{} at {t}: no name for {missing:?} of {}",
                scene.id(),
                must.len()
            );
        }
    }

    #[test]
    fn a_new_station_leaves_the_old_ones_where_they_are() {
        let area = area(1440.0, 900.0);
        let mut before: Option<(Plan, Net)> = None;
        for t in 0..29 {
            let (p, n) = map(Scene::Harbor, f64::from(t), Scope::Task, &area);
            assert_eq!(n.form, Form::Poster);
            if let Some((_, b)) = &before {
                for (a, b) in b.nodes.iter().zip(&n.nodes).filter(|(a, _)| a.q > 0.0) {
                    assert!(
                        a.pos.distance(b.pos) < 1.0,
                        "at {t}: {:?} moved to {:?}",
                        a.pos,
                        b.pos
                    );
                }
            }
            before = Some((p, n));
        }
    }
}
