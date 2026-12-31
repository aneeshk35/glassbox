//! The looks ([`glassbox_looks`]) in the app: which one is on, the fonts it needs, drawing it in
//! place of the panels (or of the HUD capsule), what its controls ask for, and its settings.
//!
//! A look costs nothing while it is off: its state, its pictures and its fonts are made when it is
//! switched on and dropped when it is switched off.

use std::time::Duration;

use egui::{Align2, CornerRadius, Rect, Role, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use glassbox_core::event::{EventKind, SessionKey};
use glassbox_core::model::Model;
use glassbox_looks::{
    Host, HostInput, HostOutput, LookAction, LookId, OptDef, OptKind, OptVal, Opts, Pace,
};

use crate::actions::UiAction;
use crate::hud::HudOut;
use crate::motion::{Class, FrameCtx};
use crate::settings::{LookHudSize, LookSetting, Settings};
use crate::settings_ui::SettingsSection;
use crate::theme::{self, icon};

/// The look in use: one state for the window and one for the HUD (each keeps its own pictures,
/// made for its size).
#[derive(Default)]
pub struct LookView {
    full: Option<Host>,
    hud: Option<Host>,
    fonts: Fonts,
    /// The looks' small pictures for the picker, while the settings are open.
    pub previews: Previews,
}

/// The fonts set on the egui context.
#[derive(Default)]
struct Fonts {
    look: Option<LookId>,
    /// The pass they were set in: egui takes them up at the start of the next one.
    set_in: Option<u64>,
}

/// What a look is drawn from.
pub struct LookCx<'a> {
    /// The chat's model as it is now.
    pub live: &'a Model,
    /// The model to show (a replay's, else `live`).
    pub shown: &'a Model,
    /// Looking back: whether the replay plays.
    pub replay: Option<bool>,
    /// The chat.
    pub session: &'a SessionKey,
    /// The look's own options.
    pub settings: &'a Settings,
    /// eframe's graphics device, for the looks in 3D.
    pub gpu: Option<&'a eframe::egui_wgpu::RenderState>,
}

impl LookView {
    /// Takes up the look the settings ask for: its fonts go on (or off) the context, and the
    /// state of any other look is dropped.
    pub fn sync(&mut self, ctx: &egui::Context, settings: &Settings, hud: bool) {
        let want = settings.look.0;
        // Only the form on screen is kept: coming back to the other makes its pictures again.
        if self
            .full
            .as_ref()
            .is_some_and(|h| hud || Some(h.id()) != want)
        {
            self.full = None;
        }
        if self
            .hud
            .as_ref()
            .is_some_and(|h| !hud || !settings.look_hud || Some(h.id()) != want)
        {
            self.hud = None;
        }
        if self.fonts.look != want {
            self.fonts.look = want;
            self.fonts.set_in = Some(ctx.cumulative_pass_nr());
            theme::apply_fonts(ctx, want.map_or(&[], LookId::faces));
            ctx.request_repaint();
        }
    }

    /// Whether a look was on in the last frame.
    pub fn is_on(&self) -> bool {
        self.fonts.look.is_some()
    }

    /// The look to draw this frame, once its fonts are there.
    pub fn ready(&self, ctx: &egui::Context) -> Option<LookId> {
        let set = self.fonts.set_in?;
        self.fonts.look.filter(|_| ctx.cumulative_pass_nr() > set)
    }

    /// Draws `look` into `rect`. False when the chat has no story yet: the panels show then.
    pub fn full_ui(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        look: LookId,
        cx: &LookCx,
        fx: &mut FrameCtx,
    ) -> bool {
        let host = self.full.get_or_insert_with(|| Host::new(look));
        run(host, ui, rect, cx, fx, false)
    }

    /// Draws `look` as the HUD into `rect`: dragging where it has no button moves the window, a
    /// double click opens the full window. `None` when the chat has no story yet.
    pub fn hud_ui(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        look: LookId,
        cx: &LookCx,
        alert: Option<&(String, egui::Color32)>,
        fx: &mut FrameCtx,
    ) -> Option<HudOut> {
        // Under the look's own buttons, which take their clicks first.
        let body = ui.interact(
            rect,
            ui.scope_id().with("look_hud_body"),
            Sense::click_and_drag(),
        );
        body.widget_info(|| egui::WidgetInfo::labeled(Role::Button, true, "Move HUD"));
        let host = self.hud.get_or_insert_with(|| Host::new(look));
        if !run(host, ui, rect, cx, fx, true) {
            return None;
        }
        let mut out = HudOut {
            drag_started: body.drag_started(),
            leave_hud: body.double_clicked(),
        };
        if let Some((text, color)) = alert {
            let p = ui.painter();
            let galley = p.layout(
                text.clone(),
                theme::caption(),
                *color,
                (rect.width() - 24.0).max(40.0),
            );
            let r = Align2::CENTER_BOTTOM.anchor_size(
                rect.center_bottom() - vec2(0.0, 4.0),
                galley.size() + vec2(14.0, 6.0),
            );
            p.rect_filled(r, CornerRadius::same(6), *theme::PANEL);
            p.galley(r.min + vec2(7.0, 3.0), galley, *color);
        }
        // The way out shows while the pointer is over the HUD.
        if ui.rect_contains_pointer(rect) {
            let size = vec2(theme::CONTROL_H + 2.0, theme::CONTROL_H);
            let r = free_place(ui, rect.shrink(4.0), size, &[]);
            ui.painter().rect_filled(
                r,
                CornerRadius::same(theme::CONTROL_ROUNDING),
                *theme::PANEL,
            );
            out.leave_hud |= ui
                .scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                    theme::icon_button(ui, icon::CORNERS_OUT, false, true, "Open full window")
                        .clicked()
                })
                .inner;
        }
        Some(out)
    }
}

/// Draws `host`, feeds the frames it wants to the app's clock and translates what it asks for.
fn run(
    host: &mut Host,
    ui: &mut Ui,
    rect: Rect,
    cx: &LookCx,
    fx: &mut FrameCtx,
    hud: bool,
) -> bool {
    let none = Opts::default();
    let opts = cx
        .settings
        .look_options
        .get(host.id().id())
        .unwrap_or(&none);
    // Looking back, the clock stands at the moment shown.
    let now_ms = match cx.replay {
        Some(_) => cx.shown.ts_span().map_or(fx.now_ms, |(_, last)| last),
        None => fx.now_ms,
    };
    let input = HostInput {
        live: cx.live,
        shown: cx.shown,
        session: cx.session,
        opts,
        now_ms,
        time: fx.time_s,
        replay: cx.replay,
        reduce_motion: fx.reduce_motion,
        gpu: cx.gpu,
        opacity: fx.opacity,
        hud,
    };
    let Some(HostOutput { actions, next }) = host.ui(ui, rect, &input) else {
        return false;
    };
    if let Some((after, pace)) = next {
        fx.clock.want_in(after, class(pace));
    }
    // Playback moves on with the frames (the panels' timeline asks for them there).
    if cx.replay == Some(true) {
        fx.clock.want_in(Duration::ZERO, Class::Afterglow);
    }
    fx.actions.extend(
        actions
            .into_iter()
            .filter_map(|a| translate(a, cx.live, cx.session, cx.replay == Some(true))),
    );
    true
}

fn class(p: Pace) -> Class {
    match p {
        Pace::Full => Class::Arrival,
        Pace::Calm => Class::Flow,
        Pace::Slow => Class::Indicator,
        Pace::Tick => Class::Ticker,
    }
}

/// The chat of a tool call, the event it ended with (or, while it runs, started with), and the
/// chat's newest event: looking back to the call shows the step with its result.
pub fn moment_of_tool(model: &Model, id: &str) -> Option<(SessionKey, u64, u64)> {
    let call = model.tool(id)?;
    let at = call.ended_ms.unwrap_or(call.started_ms);
    let mut own = model
        .events()
        .iter()
        .rev()
        .filter(|e| e.session == call.session);
    let last = own.clone().next()?.seq;
    // Its own event, else (that one is no longer kept) the last one of its time.
    let seq = own
        .clone()
        .find(|e| match &e.kind {
            EventKind::ToolEnd { id: of, .. } | EventKind::ToolStart { id: of, .. } => of == id,
            _ => false,
        })
        .or_else(|| own.find(|e| e.ts_ms <= at))?
        .seq;
    Some((call.session.clone(), seq, last))
}

/// Where buttons of `size` over a look go: the first place along the edges of `area`, from the
/// top right corner, where they cover none of the look's own controls. The places in `best` (how
/// far along the room left to the right and down) come first.
pub(crate) fn free_place(ui: &Ui, area: Rect, size: egui::Vec2, best: &[egui::Vec2]) -> Rect {
    let most = area.area() / 2.0;
    let taken: Vec<Rect> = ui.ctx().viewport(|v| {
        v.this_pass
            .widgets
            .get_layer(ui.layer_id())
            .filter(|w| w.enabled && w.sense.interactive())
            .map(|w| w.interact_rect.intersect(area))
            .filter(|r| r.is_positive() && r.area() < most)
            .collect()
    });
    let (min, max) = (area.min, area.max - size);
    let at = |x: f32, y: f32| Rect::from_min_size(pos2(x, y), size);
    let mut places: Vec<Rect> = best
        .iter()
        .map(|p| min + *p * (area.size() - size))
        .map(|p| at(p.x, p.y))
        .collect();
    places.extend([at(max.x, min.y), at(max.x, max.y), at(min.x, min.y)]);
    let mut x = max.x;
    while x > min.x {
        places.extend([at(x, min.y), at(x, max.y)]);
        x -= 8.0;
    }
    let first = places[0];
    places
        .into_iter()
        .find(|p| !taken.iter().any(|t| t.intersects(*p)))
        .unwrap_or(first)
}

/// Where a picture from Blender covers least of `look`, the best first, as for [`free_place`]
/// (none: a corner). What a look says now stays readable: its headline, the step under way.
pub fn picture_places(look: LookId) -> &'static [egui::Vec2] {
    // The foot of the recorder's screen: its headline is at the top, its worker to the left.
    const DECK: &[egui::Vec2] = &[vec2(0.64, 0.34), vec2(0.5, 0.34), vec2(0.15, 0.34)];
    // The foot of the notice, whose words start at the top.
    const TOWN: &[egui::Vec2] = &[vec2(0.97, 0.6)];
    // The open map between the request and the line.
    const METRO: &[egui::Vec2] = &[vec2(0.02, 0.42)];
    // In the water, under the banner.
    const TANK: &[egui::Vec2] = &[vec2(0.02, 0.2)];
    // The foot of the notice.
    const FLAPS: &[egui::Vec2] = &[vec2(0.98, 0.86)];
    // The foot of the sheet, unless steps are listed there.
    const WINDOW: &[egui::Vec2] = &[vec2(0.98, 0.76)];
    // The foot of the sheet, off the headline.
    const POSTER: &[egui::Vec2] = &[vec2(0.6, 1.0)];
    // The empty paper under the music.
    const SCORE: &[egui::Vec2] = &[vec2(0.42, 1.0), vec2(0.46, 1.0), vec2(0.5, 1.0)];
    match look {
        LookId::Deck => DECK,
        LookId::Town => TOWN,
        LookId::Metro => METRO,
        LookId::Tank => TANK,
        LookId::Flaps => FLAPS,
        LookId::Window => WINDOW,
        LookId::Poster => POSTER,
        LookId::Score => SCORE,
    }
}

/// How long the corner buttons stay after the pointer last moved.
const CORNER_FOR: Duration = Duration::from_millis(2500);

/// The way out of a full-screen look, and to its options: buttons in the top right corner while
/// the pointer moves.
pub fn corner_buttons(
    ui: &mut Ui,
    full: Rect,
    moved_at: &mut Option<std::time::Instant>,
    now: std::time::Instant,
    fx: &mut FrameCtx,
) {
    if ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
        *moved_at = Some(now);
    }
    let size = vec2(2.0 * theme::CONTROL_H + 16.0, theme::CONTROL_H + 8.0);
    let r = free_place(ui, full.shrink(10.0), size, &[]);
    let over = ui.rect_contains_pointer(r);
    match *moved_at {
        _ if over => {}
        Some(t) if now.duration_since(t) < CORNER_FOR => {
            fx.clock.want(t + CORNER_FOR, Class::Indicator);
        }
        _ => return,
    }
    ui.painter().rect_filled(
        r,
        CornerRadius::same(theme::CONTROL_ROUNDING + 2),
        *theme::PANEL,
    );
    let row = egui::UiBuilder::new()
        .max_rect(r.shrink(4.0))
        .layout(egui::Layout::right_to_left(egui::Align::Center));
    ui.scope_builder(row, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if theme::icon_button(ui, icon::CORNERS_IN, false, true, "Leave full screen").clicked() {
            fx.actions.push(UiAction::ToggleFullscreen);
        }
        if theme::icon_button(ui, icon::GEAR_SIX, false, true, "Settings").clicked() {
            fx.actions
                .push(UiAction::OpenSettingsAt(SettingsSection::Appearance));
        }
    });
}

/// What a look asks for, as the app's own action.
fn translate(a: LookAction, live: &Model, session: &SessionKey, playing: bool) -> Option<UiAction> {
    Some(match a {
        LookAction::Seek(ms) => {
            // Only this chat's events: before its first one there is nothing of it to show.
            let mut own = live.events().iter().filter(|e| e.session == *session);
            let last = own.clone().next_back()?.seq;
            let seq = own
                .clone()
                .rev()
                .find(|e| e.ts_ms <= ms)
                .or_else(|| own.next())?
                .seq;
            if seq >= last {
                UiAction::GoLive
            } else {
                UiAction::ReplayFrom(seq)
            }
        }
        LookAction::GoLive => UiAction::GoLive,
        LookAction::Play(on) if on == playing => return None,
        LookAction::Play(_) => UiAction::TogglePlay,
        LookAction::OpenChat => UiAction::JumpToChat(session.clone()),
        LookAction::Copy(text) => UiAction::CopyText(text),
    })
}

/// The HUD's size while it wears a look.
pub fn hud_size(size: LookHudSize) -> egui::Vec2 {
    match size {
        LookHudSize::Line => vec2(460.0, 60.0),
        LookHudSize::Normal => vec2(460.0, 150.0),
        LookHudSize::Large => vec2(520.0, 300.0),
    }
}

/// Whether a view this large draws the look's full form (a smaller one keeps the panels, made
/// for any size).
pub fn fits(rect: Rect) -> bool {
    rect.width() >= 560.0 && rect.height() >= 340.0
}

// ---------------------------------------------------------------------------------------------
// Settings

/// A picture of each look for the picker, 300 x 188 pixels, embedded and turned into textures
/// only while the picker shows.
#[derive(Default)]
pub struct Previews(Vec<(LookId, egui::TextureHandle)>);

impl Previews {
    /// Lets the pictures go (the settings closed).
    pub fn clear(&mut self) {
        self.0.clear();
    }

    fn get(&mut self, ctx: &egui::Context, look: LookId) -> Option<egui::TextureId> {
        if let Some((_, t)) = self.0.iter().find(|(l, _)| *l == look) {
            return Some(t.id());
        }
        let image = decode(picture(look))?;
        let t = ctx.load_texture(
            format!("look-preview-{}", look.id()),
            image,
            egui::TextureOptions::LINEAR,
        );
        let id = t.id();
        self.0.push((look, t));
        Some(id)
    }
}

fn picture(look: LookId) -> &'static [u8] {
    match look {
        LookId::Deck => include_bytes!("../assets/looks/deck.png"),
        LookId::Town => include_bytes!("../assets/looks/town.png"),
        LookId::Metro => include_bytes!("../assets/looks/metro.png"),
        LookId::Tank => include_bytes!("../assets/looks/tank.png"),
        LookId::Flaps => include_bytes!("../assets/looks/flaps.png"),
        LookId::Window => include_bytes!("../assets/looks/window.png"),
        LookId::Poster => include_bytes!("../assets/looks/poster.png"),
        LookId::Score => include_bytes!("../assets/looks/score.png"),
    }
}

/// An embedded RGB or RGBA picture.
fn decode(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let size = [info.width as usize, info.height as usize];
    let px = buf.get(..info.buffer_size())?;
    match info.color_type {
        png::ColorType::Rgb => Some(egui::ColorImage::from_rgb(size, px)),
        png::ColorType::Rgba => Some(egui::ColorImage::from_rgba_unmultiplied(size, px)),
        _ => None,
    }
}

/// The look picker: a card per look, then the chosen one's options. Returns whether something
/// changed.
pub fn settings_ui(ui: &mut Ui, settings: &mut Settings, previews: &mut Previews) -> bool {
    let mut changed = false;
    let gap = 8.0;
    let cols = 3_u8;
    let w = ((ui.available_width() - gap * f32::from(cols - 1)) / f32::from(cols)).floor();
    let size = vec2(w, (w * 0.625).round() + 24.0);
    let all: Vec<LookSetting> = LookSetting::all().collect();
    let mut cards = Vec::with_capacity(all.len());
    for row in all.chunks(usize::from(cols)) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for l in row {
                let resp = card(ui, size, *l, *l == settings.look, previews);
                cards.push(resp.id);
                if resp.clicked() && *l != settings.look {
                    settings.look = *l;
                    changed = true;
                }
            }
        });
        ui.add_space(gap - ui.spacing().item_spacing.y);
    }
    arrows_in_grid(ui, &cards, usize::from(cols));
    let Some(look) = settings.look.0 else {
        ui.label(small(
            "Panels list everything a chat does. Pick a picture to see it as a scene instead.",
        ));
        return changed;
    };
    ui.add_space(2.0);
    ui.label(small(look.about()));
    ui.add_space(4.0);
    changed |= options_ui(ui, look, settings);
    ui.add_space(4.0);
    changed |= ui
        .checkbox(
            &mut settings.look_hud,
            "Use this look for the small overlay too",
        )
        .changed();
    ui.add_enabled_ui(settings.look_hud, |ui| {
        egui::ComboBox::from_label("Overlay size")
            .selected_text(settings.look_hud_size.label())
            .show_ui(ui, |ui| {
                for s in LookHudSize::ALL {
                    changed |= ui
                        .selectable_value(&mut settings.look_hud_size, s, s.label())
                        .changed();
                }
            });
    });
    changed
}

/// Every option of `look`: its own, then the ones all looks share.
fn options_ui(ui: &mut Ui, look: LookId, settings: &mut Settings) -> bool {
    let defs = look.options();
    let mut opts = settings
        .look_options
        .get(look.id())
        .cloned()
        .unwrap_or_default();
    let before = opts.clone();
    ui.push_id(("look_options", look.id()), |ui| {
        for d in defs.iter().chain(glassbox_looks::options::COMMON) {
            option_ui(ui, look, d, &mut opts);
        }
        if ui
            .add_enabled(
                !opts.0.is_empty(),
                egui::Button::new("Reset this look").small(),
            )
            .on_hover_text("Every option of this look back to how it came")
            .clicked()
        {
            opts = Opts::default();
        }
    });
    if opts == before {
        return false;
    }
    if opts.0.is_empty() {
        settings.look_options.remove(look.id());
    } else {
        settings.look_options.insert(look.id().to_owned(), opts);
    }
    true
}

/// The arrow keys go from card to card while one has the focus, and stay among them.
fn arrows_in_grid(ui: &Ui, cards: &[egui::Id], cols: usize) {
    let Some(at) = ui
        .memory(egui::Memory::focused)
        .and_then(|id| cards.iter().position(|c| *c == id))
    else {
        return;
    };
    let keep = egui::EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..egui::EventFilter::default()
    };
    ui.memory_mut(|m| m.set_focus_lock_filter(cards[at], keep));
    let to = ui.input(|i| {
        let mut to = at;
        if i.key_pressed(egui::Key::ArrowLeft) {
            to = to.saturating_sub(1);
        }
        if i.key_pressed(egui::Key::ArrowRight) {
            to += 1;
        }
        if i.key_pressed(egui::Key::ArrowUp) && to >= cols {
            to -= cols;
        }
        if i.key_pressed(egui::Key::ArrowDown) && to + cols < cards.len() {
            to += cols;
        }
        to.min(cards.len() - 1)
    });
    if to != at {
        ui.memory_mut(|m| m.request_focus(cards[to]));
    }
}

/// One option: the control its kind calls for, its help on hover.
fn option_ui(ui: &mut Ui, look: LookId, d: &OptDef, opts: &mut Opts) {
    let defs = look.options();
    match d.kind {
        OptKind::Choice(items) => {
            let now = opts.choice(defs, d.key);
            let mut pick = now;
            let name = items
                .iter()
                .find(|(id, _)| *id == now)
                .map_or("", |(_, l)| l);
            egui::ComboBox::from_label(d.label)
                .selected_text(name)
                .show_ui(ui, |ui| {
                    for (id, label) in items {
                        ui.selectable_value(&mut pick, *id, *label);
                    }
                })
                .response
                .on_hover_text(d.help);
            if pick != now {
                opts.set(defs, d.key, OptVal::Text(pick.to_owned()));
            }
        }
        OptKind::Toggle(_) => {
            let mut on = opts.on(defs, d.key);
            if ui
                .checkbox(&mut on, d.label)
                .on_hover_text(d.help)
                .changed()
            {
                opts.set(defs, d.key, OptVal::Bool(on));
            }
        }
        OptKind::Range {
            min,
            max,
            step,
            unit,
            ..
        } => {
            let mut v = f64::from(opts.num(defs, d.key));
            if ui
                .add(
                    egui::Slider::new(&mut v, min..=max)
                        .step_by(step)
                        .suffix(unit)
                        .text(d.label),
                )
                .on_hover_text(d.help)
                .changed()
            {
                opts.set(defs, d.key, OptVal::Num(v));
            }
        }
        OptKind::Colour => {
            ui.horizontal(|ui| {
                let own = !opts.0.contains_key(d.key);
                let drawn = look.own_colour(opts, d.key).unwrap_or(*theme::ACCENT);
                let c = opts.colour(d.key, drawn);
                let mut rgb = [c.r(), c.g(), c.b()];
                let picked = ui.color_edit_button_srgb(&mut rgb);
                picked.widget_info(|| egui::WidgetInfo::labeled(Role::ColorWell, true, d.label));
                if picked.changed() {
                    let c = egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    let text = glassbox_looks::options::colour_text(c);
                    opts.set(defs, d.key, OptVal::Text(text));
                }
                ui.label(d.label).on_hover_text(d.help);
                if own {
                    ui.label(small("the look's own"));
                } else if ui.small_button("Default").clicked() {
                    opts.0.remove(d.key);
                }
            });
        }
    }
}

fn small(text: &str) -> egui::RichText {
    egui::RichText::new(text)
        .size(theme::FONT_SMALL)
        .color(theme::DIM)
}

/// One card of the picker: the look's picture over its name.
fn card(
    ui: &mut Ui,
    size: egui::Vec2,
    look: LookSetting,
    on: bool,
    previews: &mut Previews,
) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(Role::RadioButton, true, on, look.label()));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let p = ui.painter();
    let radius = CornerRadius::same(8);
    p.rect_filled(r, radius, *theme::SURFACE_2);
    let pic = Rect::from_min_max(r.min, pos2(r.max.x, r.max.y - 24.0));
    let top = CornerRadius {
        nw: 8,
        ne: 8,
        sw: 0,
        se: 0,
    };
    match look.0 {
        Some(l) => {
            if let Some(t) = previews.get(ui.ctx(), l) {
                egui::Image::new((t, pic.size()))
                    .corner_radius(top)
                    .paint_at(ui, pic);
            }
        }
        None => panels_picture(p, pic, top),
    }
    let line = if on {
        Stroke::new(2.0, *theme::ACCENT)
    } else if resp.hovered() {
        Stroke::new(1.0, *theme::DIM)
    } else {
        Stroke::new(1.0, *theme::BORDER)
    };
    p.rect_stroke(r, radius, line, StrokeKind::Inside);
    if resp.has_focus() {
        // Around the card, so it shows on the look in use too.
        let ring = Stroke::new(2.0, *theme::TEXT);
        let radius = CornerRadius::same(10);
        p.rect_stroke(r.expand(3.0), radius, ring, StrokeKind::Inside);
    }
    p.text(
        pos2(r.center().x, r.max.y - 12.0),
        Align2::CENTER_CENTER,
        look.label(),
        theme::small(),
        if on { *theme::TEXT } else { *theme::DIM },
    );
    match look.0 {
        Some(l) => resp.on_hover_text(l.about()),
        None => resp.on_hover_text("The feed, the code and the terminal side by side"),
    }
}

/// The panels in small, in the theme's own colours.
fn panels_picture(p: &egui::Painter, r: Rect, radius: CornerRadius) {
    p.rect_filled(r, radius, *theme::BG);
    let r = r.shrink(6.0);
    let col = |a: f32, b: f32, y0: f32, y1: f32| {
        Rect::from_min_max(
            pos2(r.min.x + r.width() * a, r.min.y + r.height() * y0),
            pos2(r.min.x + r.width() * b, r.min.y + r.height() * y1),
        )
    };
    for (c, lines, tint) in [
        (col(0.0, 0.30, 0.0, 1.0), 6_u8, *theme::ACCENT),
        (col(0.33, 0.70, 0.0, 1.0), 6, *theme::INFO),
        (col(0.73, 1.0, 0.0, 0.48), 3, *theme::OK),
        (col(0.73, 1.0, 0.53, 1.0), 3, *theme::DIM),
    ] {
        p.rect_filled(c, CornerRadius::same(3), *theme::PANEL);
        for i in 0..lines {
            let y = c.min.y + 7.0 + f32::from(i) * (c.height() - 8.0) / f32::from(lines);
            let w = c.width() * (0.45 + 0.35 * f32::from((i * 5 + 2) % 4) / 3.0);
            let color = if i == 0 { tint } else { *theme::BORDER_STRONG };
            p.line_segment(
                [pos2(c.min.x + 5.0, y), pos2(c.min.x + 5.0 + w, y)],
                Stroke::new(2.0, color),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use glassbox_looks::options::{COMMON, OptDef, OptKind};

    use super::*;

    fn table(out: &mut String, defs: &[OptDef]) {
        out.push_str("| Key | Values | Meaning |\n|---|---|---|\n");
        for d in defs {
            let values = match d.kind {
                OptKind::Choice(items) => items
                    .iter()
                    .enumerate()
                    .map(|(i, (id, _))| match i {
                        0 => format!("`\"{id}\"` (default)"),
                        _ => format!("`\"{id}\"`"),
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                OptKind::Toggle(on) => format!("`{on}` (default), `{}`", !on),
                OptKind::Range {
                    min, max, default, ..
                } => format!("`{min}` to `{max}`, default `{default}`"),
                OptKind::Colour => "a colour as `\"#rrggbb\"`; default: the look's own".to_owned(),
            };
            let _ = writeln!(
                out,
                "| `{}` | {values} | **{}.** {} |",
                d.key, d.label, d.help
            );
        }
    }

    /// docs/CONFIG.md lists every option of every look. After a change, run this test with
    /// `GLASSBOX_WRITE_DOCS=1` to write the tables again.
    #[test]
    fn the_docs_list_every_look_option() {
        let mut want = String::from("\n**Every look:**\n\n");
        table(&mut want, COMMON);
        for l in LookId::ALL {
            let _ = write!(want, "\n**{}** (`[looks.{}]`):\n\n", l.label(), l.id());
            table(&mut want, l.options());
        }
        want.push('\n');
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/CONFIG.md");
        let doc = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
        let (head, rest) = doc.split_once("<!-- looks:").unwrap();
        let (note, rest) = rest.split_once("-->\n").unwrap();
        let (is, tail) = rest.split_once("<!-- /looks -->").unwrap();
        if is == want {
            return;
        }
        if std::env::var_os("GLASSBOX_WRITE_DOCS").is_some() {
            let new = format!("{head}<!-- looks:{note}-->\n{want}<!-- /looks -->{tail}");
            std::fs::write(path, new).unwrap();
            return;
        }
        panic!("docs/CONFIG.md is out of date: run this test with GLASSBOX_WRITE_DOCS=1");
    }
}
