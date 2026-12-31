//! Where everything is, for any size of window. Pure numbers, in points from the window's corner.

use egui::{Rect, pos2, vec2};

/// What the layout depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ask {
    pub w: f32,
    pub h: f32,
    /// Pixels per point: flaps start and end on whole pixels, so their letters are sharp.
    pub ppp: f32,
    /// Size of small text.
    pub small: f32,
    /// Rows of the board; a small window gets fewer.
    pub rows: usize,
    pub hall: bool,
    pub trains: bool,
    pub legend: bool,
    /// Flaps a time takes.
    pub time: usize,
}

/// A column of the board: where it starts and how wide each of its flaps is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Col {
    pub x: f32,
    /// From one flap to the next.
    pub pitch: f32,
    pub n: usize,
}

impl Col {
    pub fn right(&self) -> f32 {
        self.x + self.pitch * self.n as f32
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// The window's corner on screen; every place below is from there.
    pub origin: egui::Pos2,
    pub k: f32,
    pub w: f32,
    pub h: f32,
    /// The beam with the big row, and the dark well its flaps hang in.
    pub beam: Rect,
    pub well: Rect,
    /// The strip above the big row, for the prompt and the counts.
    pub strip: Rect,
    /// Letters of a big row (the picture flap comes on top), and how many rows.
    pub letters: usize,
    pub lines: usize,
    pub big: egui::Vec2,
    pub line_step: f32,
    /// The board: its frame, its dark inside, the first flap row.
    pub board: Rect,
    pub inside: Rect,
    pub rows_top: f32,
    pub row_h: f32,
    pub rows: usize,
    pub pitch: f32,
    pub time: Col,
    pub what: Col,
    /// `n` is 0 when there is no room for names (the time then has the helper's colour).
    pub who: Col,
    pub place: Col,
    pub status: Col,
    pub clock: egui::Pos2,
    pub clock_r: f32,
    /// The poster case, when there is room.
    pub case: Option<Rect>,
    /// Top of the trackside.
    pub track: f32,
    /// One line under everything for the key.
    pub key: Option<Rect>,
}

pub fn layout(a: &Ask) -> Layout {
    let (w, h) = (a.w.max(80.0), a.h.max(60.0));
    let snap = |v: f32| (v * a.ppp).round() / a.ppp;
    let k = (w / 1440.0).min(h / 900.0).clamp(0.4, 3.4);
    let m = snap((20.0 * k).max(8.0));
    let tall = w < h * 1.05;

    // The trackside at the bottom.
    let track_h = if a.hall || a.trains {
        (124.0 * k)
            .max(if h < 480.0 { 50.0 } else { 62.0 })
            .min(h * 0.17)
    } else if a.legend && h > 480.0 {
        (30.0 * k).max(26.0) * a.small
    } else {
        m
    };
    let track = snap(h - track_h);

    // The big row. Wide windows get more letters, tall ones a second row.
    let side = (12.0 * k).max(5.0);
    let inner = w - 2.0 * (m + side);
    let (lines, want) = if tall {
        (2usize, h * 0.105)
    } else {
        (1, h * 0.1534)
    };
    let letters = (inner / (want / 2.226) - 1.0).floor();
    let letters = (letters as usize).clamp(if tall { 13 } else { 21 }, 30);
    let big_pitch = inner / (letters + 1) as f32;
    let big_h = snap(want.min(big_pitch * 2.35));
    let strip_h = (42.0 * k).max(24.0) * a.small;
    let beam_y = if a.hall && h > 560.0 {
        m
    } else {
        (m * 0.7).max(6.0)
    };
    let gap = (8.0 * k).max(5.0);
    let foot = (8.0 * k).max(4.0);
    let line_gap = (6.0 * k).max(3.0);
    let beam_h = |big_h: f32| {
        strip_h + 2.0 * k + (big_h + line_gap) * lines as f32 - line_gap + 4.0 * k + foot
    };

    // The board and the right side.
    let frame = (12.0 * k).max(6.0);
    let names = (25.0 * k).max(18.0) * a.small;
    let col_gap = snap((14.0 * k).max(8.0));
    let top = snap(beam_y + beam_h(big_h) + gap);
    let avail = track - 3.0 * k - top;
    let low = if tall {
        (avail * 0.36).clamp(130.0, 420.0 * k.max(0.7))
    } else {
        0.0
    };
    let right_w = if tall {
        0.0
    } else if w < 900.0 {
        (w * 0.29).min(avail * 1.1)
    } else {
        (w * 0.3403).min(avail * 1.15)
    };
    let board_w = if tall {
        w - 2.0 * m
    } else {
        w - 2.0 * m - col_gap - right_w + (4.0 * k)
    };
    let in_w = board_w - 2.0 * frame;
    // The rows never move anything else: their number changes while a task grows.
    let board_h = snap(avail - low - if tall { gap } else { 0.0 });
    let in_h = board_h - 2.0 * snap(frame) - names;
    // Rows are whole pixels high; what is left over goes to the names of the columns.
    let split = |in_h: f32, most: usize, small: f32| {
        let rows = most.min((in_h / (18.0 * small)).floor().max(1.0) as usize);
        let row_h = ((in_h / rows as f32 * a.ppp + 0.01).floor() / a.ppp).max(4.0);
        (rows, row_h)
    };
    // The rows as they are beside labels of the usual size. Larger labels take a row away: they
    // must not make the letters of the board smaller.
    let usual_h = in_h + (strip_h + names) * (1.0 - 1.0 / a.small);
    let (most, usual) = split(usual_h, a.rows.max(1), 1.0);
    let most = if a.small > 1.0 {
        most.min((in_h / usual).max(1.0) as usize)
    } else {
        most
    };
    let (rows, row_h) = split(in_h, most, a.small);
    // Flaps stand close, so words hold together. Few rows have bigger letters, as long as a
    // name of some length still fits.
    let least = 7.0 * a.small;
    let pitch = (usual * 0.44).clamp(least, (in_w / 54.0).max(least));

    let beam = Rect::from_min_size(
        pos2(m, snap(beam_y)),
        vec2(w - 2.0 * m, snap(beam_h(big_h))),
    );
    let strip = Rect::from_min_size(beam.min, vec2(beam.width(), snap(strip_h)));
    let well = Rect::from_min_max(
        pos2(snap(m + side), strip.bottom()),
        pos2(snap(w - m - side), beam.bottom() - snap(foot)),
    );
    let board = Rect::from_min_size(pos2(m, top), vec2(snap(board_w), board_h));
    let inside = board.shrink(snap(frame));
    let rows_top = inside.bottom() - row_h * rows as f32;

    // Columns, left to right.
    let left = snap(inside.left() + 2.0 * k.max(0.7));
    let right = snap(inside.right() - 2.0 * k.max(0.7));
    let sp = snap(pitch * 0.42);
    let p = ((pitch * a.ppp).round() / a.ppp).max(2.0 / a.ppp);
    let cells = (right - left) / p;
    let status_w = snap((p * 6.3).max(row_h * 2.5).min(p * 7.0));
    let who_w = if cells >= 55.0 {
        snap((p * 5.2).max(row_h * 2.2).min(p * 5.6))
    } else {
        0.0
    };
    let with_time = cells >= 40.0;
    let mut x = left;
    let time = Col {
        x,
        pitch: p,
        n: if with_time { a.time } else { 0 },
    };
    x = if with_time { time.right() + sp } else { x };
    let what = Col { x, pitch: p, n: 9 };
    x = what.right() + sp;
    let who = Col {
        x,
        pitch: who_w,
        n: usize::from(who_w > 0.0),
    };
    x = if who.n > 0 { who.right() + sp } else { x };
    let room = right - x - sp - status_w;
    let place = Col {
        x,
        pitch: p,
        n: (room / p).floor().max(1.0) as usize,
    };
    let sx = place.right() + sp;
    let status = Col {
        x: sx,
        pitch: right - sx,
        n: 1,
    };

    // The clock and the poster case.
    let (clock, clock_r, case) = if tall {
        let y0 = board.bottom() + gap;
        let low = (track - 4.0 * k - y0).max(20.0);
        let cw = (low * 1.02).min(w * 0.4);
        let r = (cw * 0.5 - 4.0).min(low * 0.5 - 2.0);
        let case = Rect::from_min_max(
            pos2(m, snap(y0)),
            pos2(snap(w - m - cw - gap), snap(y0 + low)),
        );
        (
            pos2(w - m - cw / 2.0, y0 + low / 2.0),
            r,
            (case.width() > 200.0).then_some(case),
        )
    } else {
        let x0 = board.right() + col_gap;
        let cw = w - x0 - (16.0 * k).max(8.0);
        let ch = board.height();
        let case_h = (cw * 0.588).max(150.0 * a.small).min(ch * 0.56);
        let fits = cw >= 215.0 && ch >= 285.0 && ch - case_h >= 110.0;
        let zone = if fits { ch - case_h } else { ch };
        let r = (cw * 0.44).min(zone * if fits { 0.482 } else { 0.46 });
        let cy = board.top() + zone * if fits { 0.49 } else { 0.5 };
        let case = Rect::from_min_max(
            pos2(snap(x0), snap(board.bottom() - case_h)),
            pos2(snap(x0 + cw), board.bottom()),
        );
        (pos2(x0 + cw / 2.0, cy), r, fits.then_some(case))
    };
    let key = (a.legend && h > 480.0).then(|| {
        let kh = (22.0 * k).max(17.0) * a.small;
        Rect::from_min_max(pos2(m, h - kh - 1.0 * k), pos2(w - m, h - 1.0 * k))
    });
    Layout {
        origin: egui::Pos2::ZERO,
        k,
        w,
        h,
        beam,
        well,
        strip,
        letters,
        lines,
        big: vec2(big_pitch, big_h),
        line_step: big_h + line_gap,
        board,
        inside,
        rows_top,
        row_h,
        rows,
        pitch: p,
        time,
        what,
        who,
        place,
        status,
        clock,
        clock_r,
        case,
        track,
        key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_fits_at_any_size() {
        for (w, h) in [
            (1440.0, 900.0),
            (640.0, 420.0),
            (900.0, 620.0),
            (760.0, 900.0),
            (900.0, 1100.0),
            (700.0, 900.0),
            (2200.0, 900.0),
            (2560.0, 900.0),
            (1024.0, 600.0),
            (3840.0, 2100.0),
        ] {
            for small in [0.9, 1.0, 1.2] {
                for rows in [8, 14, 20] {
                    for (hall, trains) in [(true, true), (false, false), (false, true)] {
                        for ppp in [1.0, 1.5] {
                            let a = Ask {
                                w,
                                h,
                                ppp,
                                small,
                                rows,
                                hall,
                                trains,
                                legend: true,
                                time: 5,
                            };
                            let l = layout(&a);
                            let what = format!("{a:?}\n{l:?}");
                            let all = Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h));
                            assert!(
                                all.contains_rect(l.beam) && all.contains_rect(l.board),
                                "{what}"
                            );
                            assert!(l.beam.bottom() <= l.board.top() + 0.1, "{what}");
                            assert!(l.board.bottom() <= l.track + 1.0 && l.track <= h, "{what}");
                            assert!(l.letters >= 13 && l.rows >= 5 && l.place.n >= 16, "{what}");
                            assert!(
                                l.place.right() <= l.status.x
                                    && l.status.right() <= l.inside.right(),
                                "{what}"
                            );
                            assert!(
                                l.status.pitch > l.pitch * 5.5 && l.pitch >= 7.0 * small - 1.0,
                                "{what}"
                            );
                            assert!(l.rows_top >= l.inside.top() + 12.0, "{what}");
                            assert!(l.clock_r >= 55.0, "{what}");
                            assert!(
                                l.well.height() + 0.6
                                    >= l.line_step * (l.lines - 1) as f32 + l.big.y,
                                "{what}"
                            );
                            assert!(
                                l.clock.x + l.clock_r <= w
                                    && l.clock.y + l.clock_r <= l.track + 2.0,
                                "{what}"
                            );
                            if let Some(c) = l.case {
                                assert!(
                                    all.contains_rect(c)
                                        && c.height() >= 120.0
                                        && c.width() >= 200.0,
                                    "{what}"
                                );
                                assert!(!c.intersects(l.board), "{what}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_usual_window_is_laid_out_as_drawn() {
        let l = layout(&Ask {
            w: 1440.0,
            h: 900.0,
            ppp: 1.0,
            small: 1.0,
            rows: 20,
            hall: true,
            trains: true,
            legend: true,
            time: 4,
        });
        assert_eq!((l.letters, l.lines, l.rows), (21, 1, 20), "{l:?}");
        assert!(l.place.n >= 34 && l.who.n == 1, "{l:?}");
        assert!((l.row_h - 25.0).abs() <= 1.0, "{l:?}");
    }

    #[test]
    fn more_rows_move_nothing_but_the_rows() {
        for (w, h) in [(1440.0, 818.0), (640.0, 420.0), (900.0, 1100.0)] {
            let at = |rows| {
                layout(&Ask {
                    w,
                    h,
                    ppp: 1.0,
                    small: 1.0,
                    rows,
                    hall: true,
                    trains: true,
                    legend: true,
                    time: 4,
                })
            };
            let (a, b) = (at(10), at(20));
            assert_eq!(
                (a.beam, a.well, a.big, a.board, a.inside, a.clock, a.case),
                (b.beam, b.well, b.big, b.board, b.inside, b.clock, b.case)
            );
            assert!(a.row_h > b.row_h && a.pitch >= b.pitch, "{a:?} {b:?}");
            assert!(a.place.n >= 20, "{a:?}");
        }
    }
}
