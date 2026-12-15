//! The modulation layer: one table of categories and colours for sources and
//! destinations, the categorised pickers, and target mode with the range arcs and the
//! live dot drawn on every knob bound to a parameter.
//!
//! Nothing here knows the panels: every parameter-bound control reports itself through
//! `theme::Learn::attach` -> `ModLayer::register`, so any knob on any page takes part
//! in target mode and shows its modulation. To extend: a new source needs a category
//! colour here (`source_category`); a new registry group a destination category
//! (`dest_category`); a new kind of route a case in `ModLayer::begin_frame` and in
//! `apply`.

use std::collections::HashMap;

use eframe::egui::{self, Color32, Rect, RichText, Sense, Stroke, Vec2};
use sidv_fw::os::modulation::{ModSource, SourceCategory};
use sidv_fw::os::patch::Patch;
use sidv_fw::param::{self, ChipKnobs, Group, Kind, ParamId};

use crate::theme;

/// A heading in the pickers, and the colour its entries and arcs are drawn in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Category {
    pub name: &'static str,
    pub colour: Color32,
}

const fn cat(name: &'static str, colour: Color32) -> Category {
    Category { name, colour }
}

pub fn source_category(c: SourceCategory) -> Category {
    match c {
        SourceCategory::Lfo => cat("LFOs", theme::LFO[0]),
        SourceCategory::Envelope => cat("Envelopes", theme::ENVELOPE),
        SourceCategory::Performance => cat("Performance", theme::PLAY),
        SourceCategory::Controller => cat("Controllers", theme::GLOBAL),
        SourceCategory::Random => cat("Random", theme::FANTASY),
        SourceCategory::Chip => cat("Chip readback", theme::CHIP_6581),
    }
}

/// A source's own colour: LFOs and envelopes as their panels, the rest by category.
pub fn source_colour(s: ModSource) -> Color32 {
    match s {
        ModSource::Lfo(n) => theme::LFO[usize::from(n & 3)],
        ModSource::Env(n) => theme::ENV[usize::from(n & 3)],
        ModSource::FilterEnv => theme::FILTER,
        _ => source_category(s.category()).colour,
    }
}

const OSC_NAMES: [&str; 3] = ["OSC 1", "OSC 2", "OSC 3"];
const LFO_NAMES: [&str; 4] = ["LFO 1", "LFO 2", "LFO 3", "LFO 4"];
const ENV_NAMES: [&str; 4] = ["Env 1", "Env 2", "Env 3", "Env 4"];

/// Where a destination is listed: its panel (chip knobs by their Chip / Mods row).
pub fn dest_category(id: ParamId) -> Category {
    let Some(i) = param::info(id) else { return cat("Unknown", Color32::GRAY) };
    match i.group {
        Group::Osc(n) => cat(OSC_NAMES[usize::from(n % 3)], theme::OSC[usize::from(n % 3)]),
        Group::Filter => cat("Filter", theme::FILTER),
        Group::Lfo(n) => cat(LFO_NAMES[usize::from(n & 3)], theme::LFO[usize::from(n & 3)]),
        Group::Play => cat("Play", theme::PLAY),
        Group::Chip => match id.0 - 288 {
            1 | 2 => cat("Resonance", theme::RESONANCE),
            4 => cat("Power", theme::POWER),
            _ => cat("Tone", theme::TONE),
        },
        Group::Env(n) => cat(ENV_NAMES[usize::from(n & 3)], theme::ENV[usize::from(n & 3)]),
        Group::Matrix => cat("Matrix", theme::GLOBAL),
    }
}

/// "Filter · Cutoff", "Slot 3 · Amount".
pub fn dest_name(id: ParamId) -> String {
    match (param::matrix_slot(id), param::info(id)) {
        (Some((k, bias)), _) => format!("Slot {} · {}", k + 1, if bias { "Bias" } else { "Amount" }),
        (None, Some(i)) => format!("{} · {}", dest_category(id).name, i.name),
        _ => "?".into(),
    }
}

/// The range a route moves a knob over, in the knob's units: `a` the width as a
/// fraction of the span (negative inverts), `b` the bias -1..1 (0 centred on the base,
/// 1 only above it, -1 only below). Sorted and clamped to `min..=max`.
pub fn route_range(base: f32, min: f32, max: f32, a: f32, b: f32) -> (f32, f32) {
    let span = max - min;
    let x = base + a * span * (0.0 - (1.0 - b) / 2.0);
    let y = base + a * span * (1.0 - (1.0 - b) / 2.0);
    (x.min(y).clamp(min, max), x.max(y).clamp(min, max))
}

// ---- The pickers ----

struct Item<T> {
    value: T,
    /// In the list (under its category), and on the button (whole).
    label: String,
    full: String,
    category: Category,
    colour: Color32,
}

/// A categorised picker: a filter field, then the entries under coloured category
/// headings with separator lines between them.
fn picker<T: Copy + PartialEq>(ui: &mut egui::Ui, salt: impl std::hash::Hash, items: &[Item<T>], value: &mut Option<T>, none: Option<&str>, width: f32) -> egui::Response {
    let before = *value;
    let current = value.and_then(|v| items.iter().find(|i| i.value == v));
    let text = match current {
        Some(i) => RichText::new(&i.full).color(i.colour),
        None => RichText::new(none.unwrap_or("— choose —")).color(Color32::GRAY),
    };
    let mut r = ui
        .push_id(salt, |ui| {
            let id = ui.id().with("filter");
            ui.menu_button(text, |ui| {
                if list(ui, id, items, value, none, width) {
                    ui.close_menu();
                }
            })
            .response
        })
        .inner;
    if *value != before {
        r.mark_changed();
    }
    r
}

/// The picker's contents: the filter field and the categorised entries. True when an
/// entry was chosen.
fn list<T: Copy + PartialEq>(ui: &mut egui::Ui, id: egui::Id, items: &[Item<T>], value: &mut Option<T>, none: Option<&str>, width: f32) -> bool {
    let mut chosen = false;
    ui.set_min_width(width);
    let mut filter: String = ui.data_mut(|d| d.get_temp(id).unwrap_or_default());
    ui.add(egui::TextEdit::singleline(&mut filter).hint_text("filter").desired_width(width));
    ui.data_mut(|d| d.insert_temp(id, filter.clone()));
    let f = filter.to_lowercase();
    if let Some(n) = none
        && ui.selectable_label(value.is_none(), RichText::new(n).color(Color32::GRAY)).clicked()
    {
        *value = None;
        chosen = true;
    }
    egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
        let mut last: Option<&str> = None;
        for it in items.iter().filter(|i| f.is_empty() || i.label.to_lowercase().contains(&f) || i.category.name.to_lowercase().contains(&f)) {
            if last != Some(it.category.name) {
                if last.is_some() {
                    ui.separator();
                }
                ui.label(RichText::new(it.category.name).color(it.category.colour).strong().size(11.5));
                last = Some(it.category.name);
            }
            let on = *value == Some(it.value);
            if ui.selectable_label(on, RichText::new(format!("   {}", it.label)).color(it.colour)).clicked() {
                *value = Some(it.value);
                chosen = true;
            }
        }
    });
    chosen
}

/// The source and destination lists open side by side (layout verification:
/// `SIDV_PICKER`).
pub fn picker_preview(ctx: &egui::Context, in_use: &[usize]) {
    let mut s = Some(ModSource::Lfo(1));
    let mut d = Some(ParamId(96));
    egui::Window::new("Source").fixed_pos(egui::pos2(560.0, 180.0)).show(ctx, |ui| {
        list(ui, egui::Id::new("preview s"), &source_items(), &mut s, Some("— none —"), 180.0);
    });
    egui::Window::new("Destination").fixed_pos(egui::pos2(800.0, 180.0)).show(ctx, |ui| {
        list(ui, egui::Id::new("preview d"), &dest_items(in_use), &mut d, Some("— none —"), 220.0);
    });
}

fn source_items() -> Vec<Item<ModSource>> {
    sorted(ModSource::ALL.iter().map(|&s| Item { value: s, label: s.name().to_string(), full: s.name().to_string(), category: source_category(s.category()), colour: source_colour(s) }).collect())
}

fn dest_items(matrix_in_use: &[usize]) -> Vec<Item<ParamId>> {
    sorted(
        param::destinations()
            .filter(|i| param::matrix_slot(i.id).is_none_or(|(k, _)| matrix_in_use.contains(&k)))
            .map(|i| {
                let category = dest_category(i.id);
                Item { value: i.id, label: if param::is_matrix(i.id) { dest_name(i.id) } else { i.name.to_string() }, full: dest_name(i.id), category, colour: category.colour }
            })
            .collect(),
    )
}

/// The first free Matrix slot, started as LFO 1 with no destination yet.
pub fn add_slot(p: &mut Patch) -> Option<usize> {
    let k = p.matrix.iter().position(|m| !m.in_use())?;
    p.matrix[k] = sidv_fw::os::modulation::MatrixSlot { source: Some(ModSource::Lfo(0)), ..sidv_fw::os::modulation::MatrixSlot::EMPTY };
    Some(k)
}

/// Pick a modulation source (`none`: the label for no source, e.g. Via's).
pub fn source_picker(ui: &mut egui::Ui, salt: impl std::hash::Hash, value: &mut Option<ModSource>, none: Option<&str>) -> egui::Response {
    picker(ui, salt, &source_items(), value, none, 180.0)
}

/// Pick a destination: every parameter, the Matrix only for `matrix_in_use` slots.
pub fn dest_picker(ui: &mut egui::Ui, salt: impl std::hash::Hash, value: &mut Option<ParamId>, matrix_in_use: &[usize]) -> egui::Response {
    let mut r = picker(ui, salt, &dest_items(matrix_in_use), value, Some("— none —"), 220.0);
    if let Some(id) = *value {
        r = r.on_hover_text(dest_name(id));
    }
    r
}

/// Entries grouped by category, in first-appearance order of the categories.
fn sorted<T>(items: Vec<Item<T>>) -> Vec<Item<T>> {
    let mut order: Vec<&'static str> = Vec::new();
    for i in &items {
        if !order.contains(&i.category.name) {
            order.push(i.category.name);
        }
    }
    let mut items = items;
    items.sort_by_key(|i| order.iter().position(|n| *n == i.category.name));
    items
}

// ---- Target mode, arcs, the live dot ----

/// What a target-mode click assigns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetFor {
    Env(u8),
    Lfo(u8),
    Matrix(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetOutcome {
    Assign { to: TargetFor, dest: ParamId, amount: i8 },
    Cancel,
}

/// Put a target-mode result into the patch.
pub fn apply(o: TargetOutcome, p: &mut Patch) {
    let TargetOutcome::Assign { to, dest, amount } = o else { return };
    match to {
        TargetFor::Matrix(k) => {
            let m = &mut p.matrix[usize::from(k) % p.matrix.len()];
            m.dest = Some(dest);
            m.amount = amount.max(-127);
        }
        TargetFor::Env(k) => {
            let e = &mut p.env[usize::from(k & 3)];
            e.dest = Some(dest);
            e.depth = amount.unsigned_abs().min(127);
            e.invert = amount < 0;
        }
        TargetFor::Lfo(k) => {
            let l = &mut p.lfo[usize::from(k & 3)];
            l.dest = Some(dest);
            l.amount = amount.max(-127);
        }
    }
}

/// One route's arc on a knob.
#[derive(Clone, Copy, Debug)]
struct Arc {
    colour: Color32,
    lo: f32,
    hi: f32,
}

/// The active target: what it assigns, its colour, how its range is placed (bias
/// -1..1), and the amount it starts from.
#[derive(Clone, Debug)]
struct Target {
    to: TargetFor,
    colour: Color32,
    bias: f32,
    /// The drawn width per unit of amount (LFO routes swing both ways: 2).
    scale: f32,
    amount: i8,
    label: String,
}

#[derive(Default)]
pub struct ModLayer {
    target: Option<Target>,
    /// Target-mode drag: the knob and the amount so far.
    drag: Option<(ParamId, f32)>,
    arcs: HashMap<ParamId, Vec<Arc>>,
    live: HashMap<ParamId, f32>,
    /// Every assignable knob or vertical fader drawn this frame: `(id, rect, is_fader)`.
    knobs: Vec<(ParamId, Rect, bool)>,
    /// The frame's edited patch and chip knobs (the bases ranges are drawn around).
    patch: Patch,
    chip: ChipKnobs,
}

fn target_flag() -> egui::Id {
    egui::Id::new("sidv target mode")
}

/// Target mode is on: knobs ignore value drags.
pub fn target_active(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp(target_flag()).unwrap_or(false))
}

impl ModLayer {
    pub fn targeting(&self) -> Option<TargetFor> {
        self.target.as_ref().map(|t| t.to)
    }

    /// Enter target mode for `to`: drawn in `colour`, its range placed by `bias`
    /// (-1..1) and `scale` wide per unit of amount, starting from `amount`.
    pub fn start(&mut self, to: TargetFor, colour: Color32, bias: f32, scale: f32, amount: i8, label: impl Into<String>) {
        self.target = Some(Target { to, colour, bias, scale, amount, label: label.into() });
        self.drag = None;
    }

    pub fn cancel(&mut self) {
        self.target = None;
        self.drag = None;
    }

    /// Before the panels: the routes of the edited `patch` (and the chip knobs of its
    /// edited chip), and the live values from the engine's effective patch.
    pub fn begin_frame(&mut self, ctx: &egui::Context, patch: &Patch, effective: Option<&Patch>, chip: ChipKnobs, chip_offsets: Option<[f32; 7]>) {
        ctx.data_mut(|d| d.insert_temp(target_flag(), self.target.is_some()));
        self.knobs.clear();
        self.arcs.clear();
        self.live.clear();
        self.patch = *patch;
        self.chip = chip;
        let base = |id: ParamId| f32::from(if param::is_chip(id) { param::chip_get(&chip, id) } else { param::get(patch, id) });
        let mut add = |id: ParamId, colour: Color32, a: f32, b: f32| {
            let Some(i) = param::info(id) else { return };
            let (lo, hi) = route_range(base(id), f32::from(i.min), f32::from(i.max), a, b);
            self.arcs.entry(id).or_default().push(Arc { colour, lo, hi });
        };
        use sidv_fw::os::modulation::{RouteOrigin, assigned_routes};
        for r in assigned_routes(patch) {
            let a = f32::from(r.amount) / 127.0;
            match r.origin {
                RouteOrigin::Env(k) => add(r.dest, theme::ENV[usize::from(k)], a, 1.0),
                RouteOrigin::Lfo(k) => add(r.dest, theme::LFO[usize::from(k)], 2.0 * a, 0.0),
                RouteOrigin::Matrix(_) => add(r.dest, source_colour(r.source), a, f32::from(r.bias) / 64.0),
            }
        }
        for &id in self.arcs.keys() {
            let v = if param::is_chip(id) {
                chip_offsets.map(|o| base(id) + o[usize::from(id.0 - 288)])
            } else {
                effective.map(|e| f32::from(param::get(e, id)))
            };
            if let Some(v) = v {
                self.live.insert(id, v);
            }
        }
    }

    /// A control bound to `id` was drawn: remember rotary knobs and vertical faders
    /// for target mode, and draw the routes' pixel brackets and live dot around it.
    pub fn register(&mut self, resp: &egui::Response, id: ParamId) {
        let Some(info) = param::info(id) else { return };
        if info.kind != Kind::Knob {
            return;
        }
        let sz = resp.rect.size();
        let is_knob = (sz.x - theme::KNOB.x).abs() < 1.5 && (sz.y - theme::KNOB.y).abs() < 1.5;
        let is_fader = (sz.x - theme::FADER.x).abs() < 1.5 && sz.y >= 60.0;
        if !is_knob && !is_fader {
            return;
        }
        self.knobs.push((id, resp.rect, is_fader));
        let arcs = self.arcs.get(&id).cloned().unwrap_or_default();
        if arcs.is_empty() {
            return;
        }
        let p = resp.ctx.layer_painter(resp.layer_id);
        let span = (f32::from(info.max) - f32::from(info.min)).max(1.0);
        let tf = |v: f32| ((v - f32::from(info.min)) / span).clamp(0.0, 1.0);
        if is_fader {
            let top = resp.rect.top() + 9.0;
            let h = (resp.rect.height() - 20.0).max(16.0);
            for (n, a) in arcs.iter().enumerate() {
                let y_hi = top + (1.0 - tf(a.hi)) * h;
                let y_lo = top + (1.0 - tf(a.lo)) * h;
                let x = resp.rect.right() - 2.0 - n as f32 * 2.0;
                crate::pixel::px_rect(&p, x, y_hi, 2.0, (y_lo - y_hi).max(2.0), a.colour);
            }
            if let Some(&v) = self.live.get(&id) {
                let ly = top + (1.0 - tf(v)) * h;
                crate::pixel::px_rect(&p, resp.rect.center().x - 2.0, ly - 1.0, 4.0, 2.0, Color32::WHITE);
            }
        } else {
            let (c, t) = knob_geometry(resp.rect, f32::from(info.min), f32::from(info.max));
            // Pixel corner target brackets for modulated dials.
            if let Some(first) = arcs.first() {
                crate::pixel::px_rect(&p, c.x - 13.0, c.y - 11.0, 3.0, 1.0, first.colour);
                crate::pixel::px_rect(&p, c.x - 13.0, c.y - 11.0, 1.0, 3.0, first.colour);
                crate::pixel::px_rect(&p, c.x + 11.0, c.y - 11.0, 3.0, 1.0, first.colour);
                crate::pixel::px_rect(&p, c.x + 13.0, c.y - 11.0, 1.0, 3.0, first.colour);
            }
            for (n, a) in arcs.iter().enumerate() {
                arc(&p, c, 12.5 + 2.0 * n as f32, t(a.lo), t(a.hi), Stroke::new(1.5, a.colour));
            }
            if let Some(&v) = self.live.get(&id) {
                let ang = ANGLE0 + t(v) * SWEEP;
                let pt = c + Vec2::angled(ang) * 10.0;
                crate::pixel::px_rect(&p, pt.x - 1.0, pt.y - 1.0, 2.0, 2.0, Color32::WHITE);
            }
        }
    }

    /// After the panels: target mode's dimmed overlay, the lit knobs/faders, the
    /// 16-bit pixel banner, and the click + drag that assigns.
    pub fn overlay(&mut self, ctx: &egui::Context) -> Option<TargetOutcome> {
        let t = self.target.clone()?;
        let screen = ctx.screen_rect();
        let mut outcome = None;
        egui::Area::new(egui::Id::new("sidv target overlay")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let resp = ui.allocate_rect(screen, Sense::click_and_drag());
            let p = ui.painter();
            let pal = crate::pixel::palette(ctx);
            p.rect_filled(screen, 0.0, Color32::from_black_alpha(165));
            let pointer = ctx.pointer_hover_pos();
            for &(id, rect, is_fader) in &self.knobs {
                let Some(info) = param::info(id) else { continue };
                let (c, tf) = knob_geometry(rect, f32::from(info.min), f32::from(info.max));
                let hot = pointer.is_some_and(|q| rect.contains(q)) || self.drag.is_some_and(|(d, _)| d == id);
                let col = if hot { t.colour } else { theme::dim(t.colour, 0.75) };
                if is_fader {
                    p.rect_stroke(rect.expand(1.0), 0.0, Stroke::new(if hot { 2.0 } else { 1.0 }, col), egui::StrokeKind::Outside);
                } else {
                    let b = Rect::from_center_size(c, Vec2::splat(26.0));
                    p.rect_stroke(b, 0.0, Stroke::new(if hot { 2.0 } else { 1.0 }, col), egui::StrokeKind::Outside);
                }
                if hot {
                    let name = dest_name(id);
                    let w = crate::pixel::text_width(&name, 4) + 6.0;
                    let lr = Rect::from_center_size(rect.center_bottom() + Vec2::new(0.0, 8.0), Vec2::new(w, 10.0));
                    p.rect_filled(lr, 0.0, pal.bevel_outer);
                    crate::pixel::draw_text_center(p, lr.center().x, lr.top() + 2.0, &name, Color32::WHITE, 4, true);
                }
                if let Some((_, amount)) = self.drag.filter(|(d, _)| *d == id) {
                    let (lo, hi) = route_range(self.drag_base(id), f32::from(info.min), f32::from(info.max), t.scale * amount / 127.0, t.bias);
                    if is_fader {
                        let top = rect.top() + 9.0;
                        let fh = (rect.height() - 20.0).max(16.0);
                        let y_hi = top + (1.0 - tf(hi)) * fh;
                        let y_lo = top + (1.0 - tf(lo)) * fh;
                        crate::pixel::px_rect(p, rect.left() - 3.0, y_hi, 3.0, (y_lo - y_hi).max(2.0), t.colour);
                    } else {
                        arc(p, c, 13.0, tf(lo), tf(hi), Stroke::new(2.0, t.colour));
                    }
                    crate::pixel::draw_text_center(p, rect.center().x, rect.top() - 9.0, &format!("{:+}", amount.round() as i32), t.colour, 5, true);
                }
            }
            let banner = format!("TARGET {}: CLICK A KNOB OR FADER & DRAG UP/DOWN · ESC OR R-CLICK CANCELS", t.label);
            let bw = crate::pixel::text_width(&banner, 5) + 20.0;
            let r = Rect::from_center_size(egui::pos2(screen.center().x, screen.top() + 34.0), Vec2::new(bw, 18.0));
            crate::pixel::draw_well(p, r, false, Some(t.colour), pal);
            crate::pixel::draw_text_center(p, r.center().x, r.top() + 5.0, &banner, pal.tx_hi, 5, true);
            let under = |q: egui::Pos2| self.knobs.iter().find(|(_, r, _)| r.contains(q)).map(|(id, _, _)| *id);
            if (resp.drag_started_by(egui::PointerButton::Primary) || resp.clicked())
                && let Some(id) = resp.interact_pointer_pos().and_then(under)
            {
                self.drag = Some((id, f32::from(t.amount)));
            }
            if resp.dragged_by(egui::PointerButton::Primary)
                && let Some((_, a)) = &mut self.drag
            {
                *a = (*a - resp.drag_delta().y * 127.0 / 100.0).clamp(-127.0, 127.0);
            }
            if (resp.drag_stopped() || resp.clicked())
                && let Some((dest, a)) = self.drag
            {
                outcome = Some(TargetOutcome::Assign { to: t.to, dest, amount: a.round() as i8 });
            }
            if resp.secondary_clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                outcome = Some(TargetOutcome::Cancel);
            }
        });
        if outcome.is_some() {
            self.cancel();
        }
        ctx.request_repaint();
        outcome
    }

    /// A knob's base value (the patch as edited, chip knobs from the chip).
    fn drag_base(&self, id: ParamId) -> f32 {
        f32::from(if param::is_chip(id) { param::chip_get(&self.chip, id) } else { param::get(&self.patch, id) })
    }
}

/// A knob's dial centre and its value -> 0..1 position.
fn knob_geometry(rect: Rect, min: f32, max: f32) -> (egui::Pos2, impl Fn(f32) -> f32) {
    let c = rect.center_top() + Vec2::new(0.0, 12.0);
    let span = (max - min).max(1.0);
    (c, move |v: f32| ((v - min) / span).clamp(0.0, 1.0))
}

const ANGLE0: f32 = std::f32::consts::PI * 0.75;
const SWEEP: f32 = std::f32::consts::PI * 1.5;

fn arc(p: &egui::Painter, c: egui::Pos2, r: f32, from: f32, to: f32, stroke: Stroke) {
    let n = 24;
    let pts: Vec<egui::Pos2> = (0..=n).map(|k| c + Vec2::angled(ANGLE0 + (from + (to - from) * k as f32 / n as f32) * SWEEP) * r).collect();
    p.add(egui::Shape::line(pts, stroke));
}

#[cfg(test)]
mod tests {
    use super::*;
    use sidv_fw::os::modulation::{MatrixSlot, ModSource};
    use sidv_fw::os::patch::Patch;
    use sidv_fw::param::{self, ParamId};

    #[test]
    fn indicators_follow_assignments_even_when_slot_amount_starts_at_zero() {
        use sidv_fw::os::modulation::{assigned_routes, destination_assigned};
        let mut p = Patch::default();
        p.ctrl[0] = 127;
        p.ctrl[1] = 127;
        p.env[0].dest = Some(ParamId(96)); // assigned zero-depth envelope
        p.matrix[0] = MatrixSlot { source: Some(ModSource::Ctrl(0)),
            dest: Some(ParamId(292)), bias: 64, ..MatrixSlot::EMPTY };
        p.matrix[1] = MatrixSlot { source: Some(ModSource::Ctrl(1)),
            dest: Some(param::matrix_id(0, false)), amount: 127, bias: 64, ..MatrixSlot::EMPTY };
        p.matrix[2] = MatrixSlot { on: false, source: Some(ModSource::Lfo(0)),
            dest: Some(ParamId(97)), ..MatrixSlot::EMPTY };
        p.matrix[3] = MatrixSlot { source: Some(ModSource::Env(4)),
            dest: Some(ParamId(98)), ..MatrixSlot::EMPTY };
        let mut engine = sidv_fw::os::Engine::new(p, 100.0, 985248.0);
        engine.tick(&mut [sidv_fw::RegWrite::default(); 25]);
        let mut layer = ModLayer::default();
        let ctx = egui::Context::default();
        let _frame = ctx.run(Default::default(), |ctx| {
            layer.begin_frame(ctx, &p, Some(engine.effective()), ChipKnobs::default(),
                Some(engine.chip_mod().offsets));
        });
        assert_eq!(layer.arcs.len(), 3);
        for route in assigned_routes(&p) {
            assert!(layer.arcs.contains_key(&route.dest));
            assert!(layer.live.contains_key(&route.dest));
        }
        assert!(!layer.arcs.contains_key(&ParamId(97)));
        assert!(!layer.arcs.contains_key(&ParamId(98)));
        assert_eq!(layer.live[&ParamId(292)], 120.0, "zero-base-amount route is opened by another slot");
        assert!(destination_assigned(&p, ParamId(292)));
    }

    #[test]
    fn route_range_follows_bias() {
        // Base 64 on 0..127, half the span wide.
        assert_eq!(route_range(64.0, 0.0, 127.0, 0.5, 0.0), (32.25, 95.75), "centred");
        assert_eq!(route_range(64.0, 0.0, 127.0, 0.5, 1.0), (64.0, 127.0), "only above (clamped)");
        assert_eq!(route_range(64.0, 0.0, 127.0, 0.5, -1.0), (0.5, 64.0), "only below");
        assert_eq!(route_range(64.0, 0.0, 127.0, -0.5, 1.0), (0.5, 64.0), "negative amount inverts");
        assert_eq!(route_range(120.0, 0.0, 127.0, 1.0, 1.0), (120.0, 127.0), "clamped at the top");
    }

    #[test]
    fn categories_cover_every_source_and_dest() {
        for s in ModSource::ALL {
            assert!(!source_category(s.category()).name.is_empty());
            assert_ne!(source_colour(s), egui::Color32::TRANSPARENT);
        }
        for i in param::all() {
            assert!(!dest_category(i.id).name.is_empty(), "{:?}", i.id);
        }
        assert_eq!(dest_name(param::matrix_id(2, true)), "Slot 3 · Bias");
        assert_eq!(dest_name(ParamId(96)), "Filter · Cutoff");
    }

    #[test]
    fn cancel_keeps_slot() {
        let mut p = Patch::default();
        p.matrix[2] = MatrixSlot { source: Some(ModSource::Lfo(0)), amount: 40, dest: Some(ParamId(96)), ..MatrixSlot::EMPTY };
        let before = p;
        apply(TargetOutcome::Cancel, &mut p);
        assert_eq!(p, before);
    }

    #[test]
    fn add_slot_takes_first_free() {
        let mut p = Patch::default();
        assert_eq!(add_slot(&mut p), Some(0));
        assert_eq!(p.matrix[0].source, Some(ModSource::Lfo(0)));
        p.matrix[1] = MatrixSlot { dest: Some(ParamId(96)), ..MatrixSlot::EMPTY };
        assert_eq!(add_slot(&mut p), Some(2));
        p.matrix[1] = MatrixSlot::EMPTY;
        assert_eq!(add_slot(&mut p), Some(1), "a deleted slot is reused");
        for _ in 0..61 {
            assert!(add_slot(&mut p).is_some());
        }
        assert_eq!(add_slot(&mut p), None, "64 in use");
    }

    #[test]
    fn apply_outcome_assigns() {
        let mut p = Patch::default();
        apply(TargetOutcome::Assign { to: TargetFor::Matrix(2), dest: ParamId(96), amount: -50 }, &mut p);
        assert_eq!((p.matrix[2].dest, p.matrix[2].amount), (Some(ParamId(96)), -50));
        apply(TargetOutcome::Assign { to: TargetFor::Env(1), dest: ParamId(97), amount: -70 }, &mut p);
        assert_eq!((p.env[1].dest, p.env[1].depth, p.env[1].invert), (Some(ParamId(97)), 70, true));
        apply(TargetOutcome::Assign { to: TargetFor::Lfo(0), dest: ParamId(16), amount: 33 }, &mut p);
        assert_eq!((p.lfo[0].dest, p.lfo[0].amount), (Some(ParamId(16)), 33));
    }
}
