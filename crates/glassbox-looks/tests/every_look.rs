//! What every look must do, whatever it looks like: draw any session at any size without a graphics
//! device and without a panic, stop asking for frames at rest, offer to open the chat when the
//! agent needs the user, and have sensible options.
//!
//! No window opens and nothing is rendered; the pictures are checked with `examples/render.rs`.

use egui::{Vec2, vec2};
use egui_kittest::Harness;
use glassbox_core::event::{Event, SessionKey};
use glassbox_core::model::Model;
use glassbox_looks::demo::{self, Scene};
use glassbox_looks::options::{self, COMMON, OptKind};
use glassbox_looks::{Host, HostInput, HostOutput, LookAction, LookId, OptVal, Opts};

struct App {
    host: Host,
    events: Vec<Event>,
    model: Model,
    fed: f64,
    back: Option<(f64, Model)>,
    session: SessionKey,
    opts: Opts,
    hud: bool,
    t: f64,
    dt: f64,
    out: HostOutput,
    frames: usize,
}

type H = Harness<'static, App>;

fn harness(look: LookId, scene: Scene, hud: bool, size: Vec2, from: f64, opts: Opts) -> H {
    let events = scene.events();
    let app = App {
        host: Host::new(look),
        model: demo::model_at(&events, from),
        events,
        fed: from,
        back: None,
        session: scene.session(),
        opts,
        hud,
        t: from,
        dt: 1.0 / 30.0,
        out: HostOutput::default(),
        frames: 0,
    };
    Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 30.0)
        .with_max_steps(1_000_000)
        .allow_missing_glyphs()
        .with_context_setup(move |ctx| {
            let mut defs = egui::FontDefinitions::default();
            glassbox_looks::kit::text::add_fonts(&mut defs, look.faces());
            ctx.set_fonts(defs);
        })
        .build_ui_state(
            |ui, a: &mut App| {
                a.t += a.dt;
                demo::feed(&mut a.model, &a.events, a.fed, a.t);
                a.fed = a.fed.max(a.t);
                let (shown, now, replay) = match &a.back {
                    Some((at, m)) => (m, *at, Some(false)),
                    None => (&a.model, a.t, None),
                };
                a.frames += 1;
                a.out = a
                    .host
                    .ui(
                        ui,
                        ui.max_rect(),
                        &HostInput {
                            live: &a.model,
                            shown,
                            session: &a.session,
                            opts: &a.opts,
                            now_ms: demo::ms(now),
                            time: ui.input(|i| i.time),
                            replay,
                            reduce_motion: false,
                            gpu: None,
                            opacity: 1.0,
                            hud: a.hud,
                        },
                    )
                    .unwrap_or_default();
            },
            app,
        )
}

fn looks() -> impl Iterator<Item = LookId> {
    LookId::ALL.into_iter().filter(|l| l.built())
}

/// Runs `f` for every look at once, one thread each.
fn each(f: impl Fn(LookId) + Sync) {
    std::thread::scope(|s| {
        for l in looks() {
            let f = &f;
            s.spawn(move || f(l));
        }
    });
}

#[test]
fn options_are_well_formed() {
    for l in looks() {
        let mut keys = std::collections::HashSet::new();
        assert!(l.options().len() >= 3, "{l:?} needs options of its own");
        for d in l.options().iter().chain(COMMON) {
            assert!(keys.insert(d.key), "{l:?}: {} twice", d.key);
            assert!(
                !d.label.is_empty() && !d.help.is_empty(),
                "{l:?}: {}",
                d.key
            );
            assert!(
                d.key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{}",
                d.key
            );
            assert!(
                options::valid(d.kind, &options::default_of(d.kind)),
                "{l:?}: {}",
                d.key
            );
            if let OptKind::Choice(items) = d.kind {
                assert!(items.len() >= 2, "{l:?}: {}", d.key);
            }
        }
    }
}

#[test]
fn any_session_draws_at_any_size() {
    const FULL: [(f32, f32); 7] = [
        (1440.0, 900.0),
        (640.0, 420.0),
        (900.0, 1100.0),
        (2560.0, 900.0),
        (1024.0, 600.0),
        (3840.0, 2100.0),
        (700.0, 900.0),
    ];
    const HUD: [(f32, f32); 5] = [
        (460.0, 150.0),
        (380.0, 64.0),
        (300.0, 56.0),
        (380.0, 260.0),
        (520.0, 300.0),
    ];
    each(|l| {
        for scene in Scene::ALL {
            let times: &[f64] = match scene {
                Scene::Harbor => &[-0.5, 4.0, 10.0, 20.0, 32.0, 35.0, 45.0, 62.0],
                Scene::Long => &[30.0, 150.0, 500.0, 5_000.0],
                Scene::Messy => &[1.0, 5.0, 13.0, 18.0, 30.0, 41.0],
                Scene::Fresh => &[1.0],
                Scene::Tiny => &[1.0, 5.0],
                Scene::Failed => &[15.0, 22.0],
                Scene::Quiet => &[5.0, 100.0],
                Scene::Asks => &[8.0],
            };
            for (i, t) in times.iter().enumerate() {
                for (hud, sizes) in [(false, &FULL[..]), (true, &HUD[..])] {
                    // Every size is met, not every pair.
                    for (k, (w, h)) in sizes.iter().enumerate() {
                        if scene != Scene::Harbor && (i + k) % 3 != 0 {
                            continue;
                        }
                        let mut h = harness(l, scene, hud, vec2(*w, *h), t - 0.2, Opts::default());
                        for _ in 0..8 {
                            h.step();
                        }
                    }
                }
            }
        }
    });
}

#[test]
fn every_option_value_draws() {
    each(|l| {
        for d in l.options().iter().chain(COMMON) {
            let values: Vec<OptVal> = match d.kind {
                OptKind::Choice(items) => items
                    .iter()
                    .map(|(id, _)| OptVal::Text((*id).into()))
                    .collect(),
                OptKind::Toggle(_) => vec![OptVal::Bool(true), OptVal::Bool(false)],
                OptKind::Range { min, max, .. } => vec![OptVal::Num(min), OptVal::Num(max)],
                OptKind::Colour => vec![OptVal::Text("#22aa88".into())],
            };
            for v in values {
                for hud in [false, true] {
                    let mut o = Opts::default();
                    o.0.insert(d.key.into(), v.clone());
                    let size = if hud {
                        vec2(460.0, 150.0)
                    } else {
                        vec2(1280.0, 760.0)
                    };
                    let mut h = harness(l, Scene::Harbor, hud, size, 19.8, o);
                    for _ in 0..6 {
                        h.step();
                    }
                }
            }
        }
    });
}

#[test]
fn nothing_is_drawn_at_rest() {
    each(|l| {
        for (scene, t, hud) in [
            (Scene::Harbor, 58.5, false),
            (Scene::Harbor, 58.5, true),
            (Scene::Fresh, 1.0, false),
            (Scene::Messy, 40.5, false),
        ] {
            let size = if hud {
                vec2(460.0, 150.0)
            } else {
                vec2(1280.0, 760.0)
            };
            let mut h = harness(l, scene, hud, size, t, Opts::default());
            // Half a minute is plenty for anything to settle.
            for _ in 0..900 {
                h.step();
            }
            assert!(
                h.state().out.next.is_none(),
                "{l:?} {scene:?} hud={hud} still wants {:?}",
                h.state().out.next
            );
        }
        // Waiting for the user: the call for attention ends, only the clock ticks.
        let mut h = harness(
            l,
            Scene::Harbor,
            false,
            vec2(1280.0, 760.0),
            42.5,
            Opts::default(),
        );
        h.state_mut().dt = 0.0;
        for _ in 0..900 {
            h.step();
        }
        let next = h.state().out.next.map(|(_, p)| p);
        assert!(
            next.is_none_or(|p| p == glassbox_looks::Pace::Tick),
            "{l:?} waiting still wants {next:?}"
        );
        // Nothing heard for a while: nothing sways.
        let mut h = harness(
            l,
            Scene::Quiet,
            false,
            vec2(1280.0, 760.0),
            110.0,
            Opts::default(),
        );
        h.state_mut().dt = 0.0;
        for _ in 0..900 {
            h.step();
        }
        assert!(h.state().host.story().unwrap().quiet);
        let next = h.state().out.next.map(|(_, p)| p);
        assert!(
            next.is_none_or(|p| p == glassbox_looks::Pace::Tick),
            "{l:?} quiet still wants {next:?}"
        );
        // Still: nothing but the clock, even while the agent works.
        let mut o = Opts::default();
        o.0.insert("motion".into(), OptVal::Text("still".into()));
        let mut h = harness(l, Scene::Harbor, false, vec2(1280.0, 760.0), 20.0, o);
        h.state_mut().dt = 0.0;
        for _ in 0..60 {
            h.step();
        }
        let next = h.state().out.next.map(|(_, p)| p);
        assert!(
            next.is_none_or(|p| p >= glassbox_looks::Pace::Slow),
            "{l:?} set to Still wants {next:?}"
        );
    });
}

#[test]
fn needs_you_offers_to_open_the_chat() {
    each(|l| {
        for (hud, size) in [
            (false, vec2(1280.0, 760.0)),
            (true, vec2(460.0, 150.0)),
            (true, vec2(460.0, 64.0)),
        ] {
            let mut h = harness(l, Scene::Harbor, hud, size, 44.0, Opts::default());
            h.state_mut().dt = 0.0;
            for _ in 0..60 {
                h.step();
            }
            use egui_kittest::kittest::Queryable;
            h.get_all_by_label("Open chat")
                .next()
                .unwrap_or_else(|| panic!("{l:?} hud={hud}: no Open chat"))
                .click();
            let mut asked = false;
            for _ in 0..4 {
                h.step();
                asked |= h.state().out.actions.contains(&LookAction::OpenChat);
            }
            assert!(asked, "{l:?} hud={hud}: the button does nothing");
        }
    });
}

#[test]
fn looking_back_draws_and_the_timeline_can_be_dragged() {
    each(|l| {
        let mut h = harness(
            l,
            Scene::Harbor,
            false,
            vec2(1280.0, 760.0),
            62.0,
            Opts::default(),
        );
        let events = Scene::Harbor.events();
        h.state_mut().dt = 0.0;
        for t in [0.5, 12.3, 35.0, 45.0, 57.5] {
            h.state_mut().back = Some((t, demo::model_at(&events, t)));
            for _ in 0..3 {
                h.step();
            }
        }
        use egui_kittest::kittest::Queryable;
        assert!(
            h.query_all_by_label("Timeline").next().is_some(),
            "{l:?}: no draggable thing labelled Timeline"
        );
        assert!(
            h.query_all_by_label("Back to now").next().is_some(),
            "{l:?}: no way back to now while looking back"
        );
    });
}
