//! Draws a look to PNG files, with no window: how looks are worked on and checked.
//!
//! ```text
//! cargo run -p glassbox-looks --example render -- deck full out/deck --t 4,20,32,45,62
//!   --scene harbor|long|messy|fresh|tiny|failed|quiet|asks   which made-up session (harbor)
//!   --size 1440x900   --scale 1            points, and pixels per point
//!   --opt key=value                        an option of the look (repeat)
//!   --lead 3                               seconds played (30 fps) before each picture
//!   --back 20                              look back to second 20 while the session is at --t
//!   --click x,y       --drag x0,y0:x1,y1   after the picture: press there, print what it asks for,
//!                                          and draw once more to <out>-after.png
//!   --gl                                   draw with OpenGL, GlassBox's default on Windows
//!   --film 12                              12 pictures over the lead, on one sheet (motion check)
//!   --cold                                 do not wait for the baked pictures: what shows first
//!   --rest                                 after the last picture: check that it stops drawing
//! ```
//! Prints, per picture, the time drawing took on the CPU and how much was drawn.

use std::sync::Arc;
use std::time::Instant;

use eframe::egui_wgpu::{self, wgpu};
use egui::{Pos2, pos2, vec2};
use egui_kittest::Harness;
use glassbox_core::event::{Event, SessionKey};
use glassbox_core::model::Model;
use glassbox_looks::demo::{self, Scene};
use glassbox_looks::{Host, HostInput, LookAction, LookId, OptVal, Opts};

struct App {
    host: Host,
    events: Vec<Event>,
    fed: f64,
    model: Model,
    back: Option<(f64, Model)>,
    session: SessionKey,
    opts: Opts,
    hud: bool,
    /// The session's second at the last frame, and how much a frame adds.
    t: f64,
    dt: f64,
    gpu: Option<egui_wgpu::RenderState>,
    actions: Vec<LookAction>,
    cpu: Vec<f32>,
    next: Option<(std::time::Duration, glassbox_looks::Pace)>,
}

impl App {
    fn go(&mut self, t: f64) {
        demo::feed(&mut self.model, &self.events, self.fed, t);
        self.fed = self.fed.max(t);
        self.t = t;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let t = self.t + self.dt;
        self.go(t);
        let started = Instant::now();
        let (shown, now, replay) = match &self.back {
            Some((at, m)) => (m, *at, Some(false)),
            None => (&self.model, self.t, None),
        };
        let rect = ui.max_rect();
        ui.painter()
            .rect_filled(rect, 0.0, egui::Color32::from_rgb(12, 12, 14));
        let out = self.host.ui(
            ui,
            rect,
            &HostInput {
                live: &self.model,
                shown,
                session: &self.session,
                opts: &self.opts,
                now_ms: demo::ms(now),
                time: ui.input(|i| i.time),
                replay,
                reduce_motion: false,
                gpu: self.gpu.as_ref(),
                opacity: 1.0,
                hud: self.hud,
            },
        );
        self.cpu.push(started.elapsed().as_secs_f32() * 1000.0);
        self.next = None;
        if let Some(out) = out {
            self.actions.extend(out.actions);
            self.next = out.next;
        }
    }
}

type H = Harness<'static, App>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |n: &str| args.iter().any(|a| a == n);
    let all = |n: &str| -> Vec<String> {
        args.windows(2)
            .filter(|w| w[0] == n)
            .map(|w| w[1].clone())
            .collect()
    };
    let one = |n: &str| all(n).pop();
    let (Some(look), Some(form), Some(out)) = (
        args.first().and_then(|a| LookId::parse(a)),
        args.get(1),
        args.get(2),
    ) else {
        eprintln!("render <look> <full|hud> <out> [options]: see examples/render.rs");
        std::process::exit(2);
    };
    let hud = form == "hud";
    let scene = one("--scene")
        .and_then(|s| Scene::parse(&s))
        .unwrap_or(Scene::Harbor);
    let size = one("--size").map_or(
        if hud {
            vec2(460.0, 150.0)
        } else {
            vec2(1440.0, 900.0)
        },
        |s| {
            let (w, h) = s.split_once('x').expect("--size WxH");
            vec2(w.parse().unwrap(), h.parse().unwrap())
        },
    );
    let scale: f32 = one("--scale").map_or(1.0, |s| s.parse().unwrap());
    let lead: f64 = one("--lead").map_or(3.0, |s| s.parse().unwrap());
    let times: Vec<f64> = one("--t")
        .unwrap_or("20".into())
        .split(',')
        .map(|s| s.parse().unwrap())
        .collect();
    let film: usize = one("--film").map_or(0, |s| s.parse().unwrap());
    let mut opts = Opts::default();
    for o in all("--opt") {
        let (k, v) = o.split_once('=').expect("--opt key=value");
        let v = match v {
            "true" => OptVal::Bool(true),
            "false" => OptVal::Bool(false),
            v => v
                .parse()
                .map_or_else(|_| OptVal::Text(v.to_owned()), OptVal::Num),
        };
        opts.0.insert(k.to_owned(), v);
    }
    let known = opts.sanitized(look.options());
    if known != opts {
        eprintln!(
            "warning: an option is unknown or has a wrong value (ignored); known: {:?}",
            look.options()
                .iter()
                .map(|d| (d.key, d.kind))
                .collect::<Vec<_>>()
        );
    }
    glassbox_looks::kit::art::draw_at_once(!flag("--cold"));

    let events = scene.events();
    let session = scene.session();
    let back = one("--back").map(|b| {
        let b: f64 = b.parse().unwrap();
        (b, demo::model_at(&events, b))
    });
    let mut setup = egui_kittest::wgpu::default_wgpu_setup();
    if let egui_wgpu::WgpuSetup::CreateNew(c) = &mut setup {
        let gl = flag("--gl");
        c.instance_descriptor.backends = if gl {
            wgpu::Backends::GL
        } else {
            wgpu::Backends::DX12 | wgpu::Backends::VULKAN | wgpu::Backends::METAL
        };
        c.native_adapter_selector = Some(Arc::new(|adapters, _| {
            let mut a: Vec<_> = adapters.iter().collect();
            a.sort_by_key(|a| match a.get_info().device_type {
                wgpu::DeviceType::DiscreteGpu => 0,
                wgpu::DeviceType::IntegratedGpu => 1,
                wgpu::DeviceType::Cpu => 3,
                _ => 2,
            });
            a.first()
                .map(|a| (*a).clone())
                .ok_or_else(|| "no graphics adapter".to_owned())
        }));
    }
    let mut h: H = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(scale)
        .with_step_dt(1.0 / 30.0)
        .with_max_steps(100_000)
        .allow_missing_glyphs()
        .wgpu_setup(setup)
        .build_eframe(move |cc| {
            let mut defs = egui::FontDefinitions::default();
            glassbox_looks::kit::text::add_fonts(&mut defs, look.faces());
            cc.egui_ctx.set_fonts(defs);
            // Letters the bundled fonts lack come from the system, as in the app.
            cc.egui_ctx.add_font_provider(Arc::new(
                egui_system_font_provider::SystemFontProvider::new(),
            ));
            let mut model = Model::new(50_000);
            let first = (times_first(&all_times()) - lead).max(-0.5);
            demo::feed(&mut model, &events, f64::NEG_INFINITY, first);
            App {
                host: Host::new(look),
                events,
                fed: first,
                model,
                back,
                session,
                opts,
                hud,
                t: first,
                dt: 0.0,
                gpu: cc.wgpu_render_state.clone(),
                actions: Vec::new(),
                cpu: Vec::new(),
                next: None,
            }
        });
    if let Some(g) = &h.state().gpu {
        let i = g.adapter.get_info();
        eprintln!("drawing with {} ({:?})", i.name, i.backend);
    }
    for t in &times {
        let from = (t - lead).max(-0.5);
        if from > h.state().t {
            h.state_mut().go(from);
        }
        h.state_mut().dt = 1.0 / 30.0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = ((t - h.state().t).max(0.0) * 30.0).round() as usize;
        h.state_mut().cpu.clear();
        let mut frames = Vec::new();
        for i in 0..n {
            h.step();
            if film > 0 && i % (n / film).max(1) == 0 && frames.len() < film {
                frames.push(h.render().expect("render"));
            }
        }
        h.state_mut().dt = 0.0;
        h.step();
        let name = format!("{out}-{t}.png");
        save(&name, &h.render().expect("render"));
        if !frames.is_empty() {
            sheet(&format!("{out}-{t}-film.png"), &frames);
        }
        let clipped = h.output().shapes.clone();
        let ppp = h.ctx.pixels_per_point();
        let prims = h.ctx.tessellate(clipped, ppp);
        let verts: usize = prims
            .iter()
            .map(|p| match &p.primitive {
                egui::epaint::Primitive::Mesh(m) => m.vertices.len(),
                _ => 0,
            })
            .sum();
        let mut c = h.state().cpu.clone();
        c.sort_by(f32::total_cmp);
        let at = |q: f32| {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let i = ((c.len().max(1) - 1) as f32 * q) as usize;
            c.get(i).copied().unwrap_or(0.0)
        };
        eprintln!(
            "{name}: ui {:.1} ms typical, {:.1} ms worst; {} draws, {verts} points; next frame: {:?}",
            at(0.5),
            at(1.0),
            prims.len(),
            h.state().next,
        );
    }
    let press = |h: &mut H, points: &[Pos2]| {
        h.state_mut().actions.clear();
        h.event(egui::Event::PointerMoved(points[0]));
        h.step();
        h.event(button(points[0], true));
        h.step();
        for p in &points[1..] {
            for i in 1..=6 {
                #[allow(clippy::cast_precision_loss)]
                let q = points[0] + (*p - points[0]) * (i as f32 / 6.0);
                h.event(egui::Event::PointerMoved(q));
                h.step();
            }
        }
        h.event(button(*points.last().unwrap(), false));
        h.step();
        h.step();
        println!("asks for: {:?}", h.state().actions);
    };
    let point = |s: &str| -> Pos2 {
        let (x, y) = s.split_once(',').expect("x,y");
        pos2(x.parse().unwrap(), y.parse().unwrap())
    };
    let mut pressed = false;
    for c in all("--click") {
        press(&mut h, &[point(&c)]);
        pressed = true;
    }
    for d in all("--drag") {
        let (a, b) = d.split_once(':').expect("x0,y0:x1,y1");
        press(&mut h, &[point(a), point(b)]);
        pressed = true;
    }
    if pressed {
        for _ in 0..30 {
            h.step();
        }
        save(&format!("{out}-after.png"), &h.render().expect("render"));
    }
    if flag("--rest") {
        // The session stays where it is while time goes on: after everything has settled nothing
        // may move or ask for frames (a clock may tick once a second while the agent works).
        for _ in 0..600 {
            h.step();
        }
        let a = h.render().expect("render");
        let next = h.state().next;
        for _ in 0..45 {
            h.step();
        }
        let b = h.render().expect("render");
        println!(
            "at rest: next frame {next:?}; the picture {}",
            if a.as_raw() == b.as_raw() {
                "stands still"
            } else {
                "STILL MOVES"
            }
        );
    }
}

fn all_times() -> Vec<f64> {
    let args: Vec<String> = std::env::args().collect();
    args.windows(2)
        .find(|w| w[0] == "--t")
        .map_or("20".to_owned(), |w| w[1].clone())
        .split(',')
        .map(|s| s.parse().unwrap())
        .collect()
}

fn times_first(t: &[f64]) -> f64 {
    t.first().copied().unwrap_or(20.0)
}

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn save(name: &str, img: &image::RgbaImage) {
    write(name, img.width(), img.height(), img.as_raw());
}

fn write(name: &str, w: u32, h: u32, data: &[u8]) {
    if let Some(d) = std::path::Path::new(name).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let f = std::fs::File::create(name).expect("create the picture file");
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), w, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(data).unwrap();
}

/// Every frame at a third of its size, four across.
fn sheet(name: &str, frames: &[image::RgbaImage]) {
    let (w, h) = (frames[0].width() / 3, frames[0].height() / 3);
    #[allow(clippy::cast_possible_truncation)]
    let rows = (frames.len() as u32).div_ceil(4);
    let mut out = vec![0u8; (w * 4 * h * rows * 4) as usize];
    for (i, f) in frames.iter().enumerate() {
        #[allow(clippy::cast_possible_truncation)]
        let (cx, cy) = (i as u32 % 4 * w, i as u32 / 4 * h);
        for y in 0..h {
            for x in 0..w {
                let p = f.get_pixel(x * 3 + 1, y * 3 + 1).0;
                let at = (((cy + y) * w * 4 + cx + x) * 4) as usize;
                out[at..at + 4].copy_from_slice(&p);
            }
        }
    }
    write(name, w * 4, h * rows, &out);
}
