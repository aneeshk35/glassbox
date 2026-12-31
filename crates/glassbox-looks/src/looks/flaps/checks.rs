//! Checks of the whole picture: when it rests, a wrong clock, and what the text size changes.

use egui::{Pos2, Rect, Vec2, vec2};
use glassbox_core::event::{Event, EventKind, Origin, SessionKey};
use glassbox_core::model::Model;
use serde_json::json;

use crate::demo::{self, Scene};
use crate::story::Mood;
use crate::{Host, HostInput, HostOutput, LookId, OptVal, Opts};

/// The look with a clock of its own, drawn as the app draws it.
struct Screen {
    ctx: egui::Context,
    host: Host,
    model: Model,
    session: SessionKey,
    opts: Opts,
    size: Vec2,
    hud: bool,
    /// The session's second.
    t: f64,
}

/// A line of text on screen: what it says, its letters' size, where it is, where it may be seen.
type Said = (String, f32, Rect, Rect);

impl Screen {
    fn new(size: Vec2, hud: bool, opts: &[(&str, &str)]) -> Screen {
        let ctx = egui::Context::default();
        let mut defs = egui::FontDefinitions::default();
        crate::kit::text::add_fonts(&mut defs, super::FACES);
        ctx.set_fonts(defs);
        let mut all = Opts::default();
        for (k, v) in opts {
            all.0.insert((*k).into(), OptVal::Text((*v).into()));
        }
        Screen {
            ctx,
            host: Host::new(LookId::Flaps),
            model: Model::new(5_000),
            session: SessionKey::new("s"),
            opts: all,
            size,
            hud,
            t: 0.0,
        }
    }

    fn event(&mut self, ts_ms: u64, from: Origin, kind: EventKind) {
        let e = Event::new(ts_ms, from, self.session.clone(), kind);
        self.model.push(e);
    }

    /// A command that starts at `ts_ms` and goes on.
    fn command(&mut self, ts_ms: u64) {
        self.event(
            ts_ms,
            Origin::ClaudeCode,
            EventKind::ToolStart {
                id: "a".into(),
                tool: "Bash".into(),
                summary: "cargo build".into(),
                input: json!({"command": "cargo build"}),
            },
        );
    }

    fn frame(&mut self) -> (HostOutput, Vec<Said>) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.t),
            max_texture_side: Some(8192),
            ..Default::default()
        };
        let mut out = None;
        let (host, model, session, opts) = (&mut self.host, &self.model, &self.session, &self.opts);
        let (now_ms, time, hud) = (demo::ms(self.t), self.t, self.hud);
        let mut full = self.ctx.run_ui(raw, |ui| {
            let input = HostInput {
                live: model,
                shown: model,
                session,
                opts,
                now_ms,
                time,
                replay: None,
                reduce_motion: false,
                gpu: None,
                opacity: 1.0,
                hud,
            };
            out = host.ui(ui, ui.max_rect(), &input);
        });
        full.textures_delta.clear();
        let mut said = Vec::new();
        for s in &full.shapes {
            if let egui::Shape::Text(t) = &s.shape
                && let Some(first) = t.galley.job.sections.first()
            {
                let place = t.galley.rect.translate(t.pos.to_vec2());
                let text = t.galley.job.text.clone();
                said.push((text, first.format.font_id.size, place, s.clip_rect));
            }
        }
        (out.unwrap_or_default(), said)
    }

    /// Goes on to second `end`, drawing only when the look asks for it. Returns how often it drew.
    fn until(&mut self, end: f64) -> usize {
        let mut n = 0;
        while self.t < end {
            let next = self.frame().0.next;
            n += 1;
            let wait = next.map_or(f64::INFINITY, |(d, _)| d.as_secs_f64().max(1.0 / 60.0));
            self.t = (self.t + wait).min(end);
        }
        n
    }
}

#[test]
fn a_long_step_and_a_chat_without_an_end_come_to_rest() {
    for (size, hud) in [(vec2(1280.0, 760.0), false), (vec2(460.0, 150.0), true)] {
        for motion in ["calm", "full"] {
            let mut s = Screen::new(size, hud, &[("motion", motion)]);
            s.event(
                demo::ms(1.0),
                Origin::ClaudeCode,
                EventKind::UserPrompt {
                    text: "Build it".into(),
                },
            );
            s.command(demo::ms(2.0));
            s.t = 2.0;
            s.until(6.0);
            s.opts.0.insert("times".into(), OptVal::Text("took".into()));
            let what = format!("hud={hud} {motion}");
            // The hand glides when the dial takes a longer turn, three times in this minute.
            let n = s.until(62.0);
            if motion == "calm" {
                assert!(n <= 200, "{what}: {n} frames in the first minute");
            }
            // Calm: a clock that ticks. Full: the host lets a look live at 20 frames a second while
            // the agent works, and a flap of the clock turns every second.
            let n = s.until(112.0);
            println!("{what}: {n} frames in 50 seconds of work");
            assert!(
                n <= if motion == "calm" { 52 } else { 50 * 30 },
                "{what}: {n}"
            );
            // Nothing was heard for long: only the clock.
            s.t = 700.0;
            s.until(710.0);
            assert!(s.host.story().unwrap().quiet, "{what}");
            let n = s.until(770.0);
            println!("{what}: {n} frames in a quiet minute");
            assert!(n <= 62, "{what}: {n} frames in a quiet minute");
        }

        // It thinks and says nothing: quiet, but the time still counts, one frame a second.
        let mut s = Screen::new(size, hud, &[]);
        s.event(
            demo::ms(1.0),
            Origin::ClaudeCode,
            EventKind::UserPrompt {
                text: "Build it".into(),
            },
        );
        s.t = 118.0;
        s.until(120.0);
        assert!(s.host.story().unwrap().quiet, "hud={hud}");
        let n = s.until(170.0);
        assert!((40..=52).contains(&n), "hud={hud}: {n} frames while quiet");

        // A chat over MCP never says that it ended.
        let mut s = Screen::new(size, hud, &[]);
        let tool = "mcp__glassbox__scene_apply";
        s.event(
            demo::ms(1.0),
            Origin::McpClient,
            EventKind::ToolStart {
                id: "a".into(),
                tool: tool.into(),
                summary: "3 ops".into(),
                input: json!({}),
            },
        );
        s.event(
            demo::ms(2.0),
            Origin::McpClient,
            EventKind::ToolEnd {
                id: "a".into(),
                tool: tool.into(),
                ok: true,
                output_preview: "ok".into(),
                duration_ms: None,
                detail: None,
            },
        );
        s.t = 2.0;
        s.until(60.0);
        assert_eq!(s.host.story().unwrap().mood, Mood::Done);
        let n = s.until(120.0);
        assert!(n <= 1, "hud={hud}: {n} frames in a minute after the end");
        assert!(s.frame().0.next.is_none(), "hud={hud}");
    }
}

#[test]
fn an_event_from_a_wrong_clock_draws_as_fast_as_any() {
    // Microseconds taken for milliseconds, and the end of time.
    for at in [1_790_000_000_000_000, i64::MAX as u64, u64::MAX] {
        // This comes first: without a bound the drawing would fill the memory.
        let t = super::dial::turn(at);
        assert!(super::dial::lines(t) <= 80, "{at}: {t:?}");
        for (size, hud) in [(vec2(1280.0, 760.0), false), (vec2(520.0, 300.0), true)] {
            let mut s = Screen::new(size, hud, &[]);
            s.event(
                demo::ms(1.0),
                Origin::ClaudeCode,
                EventKind::UserPrompt {
                    text: "Build it".into(),
                },
            );
            s.command(at);
            s.t = 2.0;
            s.until(3.0);
        }
    }
}

/// The usual task at second `t`, with the text of size `text`, standing still.
fn harbor(size: Vec2, hud: bool, text: &str, t: f64) -> Vec<Said> {
    let mut s = Screen::new(size, hud, &[("motion", "still"), ("text", text)]);
    s.model = demo::model_at(&Scene::Harbor.events(), t);
    s.session = Scene::Harbor.session();
    s.t = t;
    s.frame();
    let mut said = s.frame().1;
    // The station's name on the wall: a train passes before it.
    said.retain(|s| s.0 != "harbor-web");
    said
}

#[test]
fn the_text_size_changes_labels_trains_and_code() {
    let at = |text| harbor(vec2(1280.0, 800.0), false, text, 20.0);
    let (small, normal, large) = (at("small"), at("normal"), at("large"));
    let size = |all: &[Said], t: &str| {
        let found = all.iter().find(|s| s.0.trim_start().starts_with(t));
        found.unwrap_or_else(|| panic!("no {t:?} in {all:?}")).1
    };
    for t in [
        "Claude",
        "Add dark mode",
        "Files",
        "Status",
        "seconds",
        "15",
        "src/theme.ts",
        "export function apply",
        "Writing toggle.test.tsx",
        "Tests",
        "Update the settings guide",
        "looks up",
    ] {
        let (s, n, l) = (size(&small, t), size(&normal, t), size(&large, t));
        assert!(s <= n * 0.95 && l >= n * 1.08, "{t:?}: {s} {n} {l}");
    }
}

#[test]
fn text_of_any_size_stays_in_its_place() {
    let full = [
        (560.0, 340.0),
        (640.0, 420.0),
        (760.0, 900.0),
        (1024.0, 600.0),
        (1280.0, 800.0),
        (1440.0, 900.0),
        (2560.0, 1400.0),
    ];
    let hud = [
        (300.0, 56.0),
        (380.0, 64.0),
        (460.0, 110.0),
        (460.0, 150.0),
        (380.0, 260.0),
        (520.0, 300.0),
    ];
    let all = full.map(|s| (s, false)).into_iter();
    for ((w, h), hud) in all.chain(hud.map(|s| (s, true))) {
        let window = Rect::from_min_size(Pos2::ZERO, vec2(w, h)).expand(0.5);
        for text in ["small", "normal", "large"] {
            for t in [4.0, 20.0, 32.0, 45.0, 62.0] {
                let said = harbor(vec2(w, h), hud, text, t);
                // The box of a line has some air above and below its letters.
                let ink = |s: &Said| s.2.shrink2(vec2(1.0, s.2.height() * 0.2));
                for (i, a) in said.iter().enumerate() {
                    let what = format!("{w}x{h} hud={hud} {text} at {t}: {a:?}");
                    assert!(window.contains_rect(a.2.intersect(a.3)), "{what}");
                    for b in &said[..i] {
                        // Pressed letters are drawn twice, and dimmed ones below the lit ones.
                        let meets = ink(a).intersect(a.3).intersect(ink(b)).is_positive();
                        assert!(a.0 == b.0 || !meets, "{what} over {b:?}");
                    }
                }
            }
        }
    }
}
