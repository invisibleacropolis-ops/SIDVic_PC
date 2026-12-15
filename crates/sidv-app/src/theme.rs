//! The 16-bit pixel-art widget kit: chiseled metallic panels with `////` hazard
//! headers, octagonal pixel rotary dials with 11-dot LED rings, vertical pixel
//! ADSR faders with dotted tracks & metallic caps, RECON-style horizontal dotted
//! sliders, Bayer-dithered CRT plots, and MIDI Learn / Modulation hooks.

use std::f32::consts::PI;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};

use crate::pixel::{self, Palette, Sprite};

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Default accent constants (also used where no `egui::Context` is available).
pub const OSC: [Color32; 3] = [rgb(255, 132, 82), rgb(88, 240, 152), rgb(82, 229, 255)];
pub const FILTER: Color32 = rgb(200, 124, 255);
pub const ENVELOPE: Color32 = rgb(255, 208, 76);
pub const LFO: [Color32; 4] = [rgb(255, 224, 76), rgb(76, 240, 224), rgb(255, 102, 184), rgb(156, 240, 82)];
pub const CHIP_6581: Color32 = rgb(255, 156, 66);
pub const CHIP_8580: Color32 = rgb(82, 196, 255);
pub const PLAY: Color32 = rgb(88, 240, 152);
pub const GLOBAL: Color32 = rgb(82, 229, 255);
pub const TONE: Color32 = rgb(82, 229, 255);
pub const RESONANCE: Color32 = rgb(255, 102, 184);
pub const POWER: Color32 = rgb(255, 82, 102);
pub const TIME: Color32 = rgb(255, 208, 76);
pub const OUTPUT: Color32 = rgb(88, 240, 152);
pub const FANTASY: Color32 = rgb(240, 102, 255);
pub const ENV: [Color32; 4] = [rgb(255, 132, 82), rgb(82, 229, 255), rgb(255, 102, 184), rgb(88, 240, 152)];
pub const PATCH: [Color32; 8] = [
    rgb(255, 132, 82),
    rgb(88, 240, 152),
    rgb(82, 229, 255),
    rgb(255, 208, 76),
    rgb(240, 102, 255),
    rgb(76, 240, 224),
    rgb(200, 124, 255),
    rgb(156, 240, 82),
];

pub const PANEL_FILL: Color32 = rgb(14, 22, 31);
pub const CARD_FILL: Color32 = rgb(10, 16, 23);

/// `c` at `alpha` (0..1) over dark.
pub fn dim(c: Color32, k: f32) -> Color32 {
    pixel::dim_col(c, k)
}

/// Compact 16-bit pixel rotary knob footprint (`40×38` virtual px).
pub const KNOB: Vec2 = Vec2::new(40.0, 38.0);
/// Vertical pixel ADSR fader footprint (`19×84` virtual px).
pub const FADER: Vec2 = Vec2::new(19.0, 84.0);
/// Compact vertical pixel Filter-Env fader footprint (`19×76` virtual px).
pub const MINI_FADER: Vec2 = Vec2::new(19.0, 76.0);

fn pal(ui: &egui::Ui) -> Palette {
    pixel::palette(ui.ctx())
}

/// A 16-bit pixel rotary dial for `value` in `min..=max` with an 11-dot LED ring,
/// octagonal chiseled metallic cap, and crisp `4×5` bitmap label & readout.
#[allow(clippy::too_many_arguments)]
pub fn knob(ui: &mut egui::Ui, label: &str, value: &mut i32, min: i32, max: i32, default: i32, readout: impl Fn(i32) -> String, accent: Color32) -> egui::Response {
    knob_sized(ui, KNOB, label, value, min, max, default, readout, accent)
}

#[allow(clippy::too_many_arguments)]
pub fn knob_sized(ui: &mut egui::Ui, size: Vec2, label: &str, value: &mut i32, min: i32, max: i32, default: i32, readout: impl Fn(i32) -> String, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let old = *value;
    let live = !crate::modview::target_active(ui.ctx());
    let span = (max - min).max(1) as f32;
    if live && resp.dragged() {
        let fine = ui.input(|i| i.modifiers.shift);
        let per_px = span / if fine { 700.0 } else { 100.0 };
        let delta = -resp.drag_delta().y * per_px.max(if fine { 0.04 } else { 0.25 });
        let whole = ui.memory_mut(|m| {
            let a: &mut f32 = m.data.get_temp_mut_or_default(resp.id);
            *a += delta;
            let w = a.trunc();
            *a -= w;
            w
        });
        *value = (*value + whole as i32).clamp(min, max);
    }
    if live && resp.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll.signum() as i32).clamp(min, max);
        }
    }
    if live && resp.double_clicked() {
        *value = default.clamp(min, max);
    }
    let text = readout(*value);
    let p = pal(ui);
    let painter = ui.painter_at(rect.expand(2.0));
    let cx = rect.center().x.round();
    let cy = (rect.top() + 12.0).round();
    let t = ((*value - min) as f32 / span).clamp(0.0, 1.0);
    let hot = resp.hovered() || resp.dragged();

    // 11-step pixel LED ring (bipolar when range crosses 0).
    let steps = 11usize;
    let zero_t = if min < 0 && max > 0 { -min as f32 / span } else { 0.0 };
    let (lo, hi) = if t < zero_t { (t, zero_t) } else { (zero_t, t) };
    let a0 = PI * 0.75;
    for k in 0..steps {
        let f = k as f32 / (steps - 1) as f32;
        let ang = a0 + f * PI * 1.5;
        let dx = (cx + ang.cos() * 10.0).round();
        let dy = (cy + ang.sin() * 10.0).round();
        let on = if min < 0 && max > 0 {
            f >= lo - 0.04 && f <= hi + 0.04 && (*value != 0 || k == 5)
        } else {
            f <= t + 0.04 && (*value > min || k == 0)
        };
        pixel::px_rect(&painter, dx - 1.0, dy - 1.0, 2.0, 2.0, if on { accent } else { p.bevel_mid });
    }

    // Stepped 15×15 pixel octagonal metallic dial cap.
    let fill = if hot { p.btn_hover } else { p.btn_bg };
    let hi_col = if hot { accent } else { p.btn_hi };
    pixel::px_rect(&painter, cx - 6.0, cy - 7.0, 13.0, 15.0, p.bevel_outer);
    pixel::px_rect(&painter, cx - 7.0, cy - 6.0, 15.0, 13.0, p.bevel_outer);
    pixel::px_rect(&painter, cx - 5.0, cy - 6.0, 11.0, 13.0, fill);
    pixel::px_rect(&painter, cx - 6.0, cy - 5.0, 13.0, 11.0, fill);
    pixel::px_rect(&painter, cx - 5.0, cy - 6.0, 10.0, 1.0, hi_col);
    pixel::px_rect(&painter, cx - 6.0, cy - 5.0, 1.0, 9.0, hi_col);
    pixel::px_rect(&painter, cx - 4.0, cy + 6.0, 9.0, 1.0, p.bevel_lo);
    pixel::px_rect(&painter, cx + 6.0, cy - 4.0, 1.0, 9.0, p.bevel_lo);
    pixel::px_rect(&painter, cx - 1.0, cy - 1.0, 3.0, 3.0, p.bevel_mid);

    // Pixel pointer line.
    let ang = a0 + t * PI * 1.5;
    for r in 1..=5 {
        let px = (cx + ang.cos() * r as f32).round();
        let py = (cy + ang.sin() * r as f32).round();
        pixel::px_rect(&painter, px, py, 2.0, 2.0, p.tx_hi);
    }

    // Crisp 4×5 bitmap label + readout.
    pixel::draw_text_center(&painter, cx, cy + 12.0, label, p.tx_main, 4, true);
    pixel::draw_text_center(&painter, cx, cy + 19.0, &text, accent, 4, true);

    if hot {
        pixel::set_hover_msg(ui.ctx(), format!("{label}: {text} · DRAG=EDIT SHIFT=FINE R-CLICK=MIDI"));
    }
    let mut r = resp.on_hover_text(format!("{label}: {text}\nDrag up/down (Shift = fine), wheel = step, double-click = reset, right-click = MIDI Learn"));
    if *value != old {
        r.mark_changed();
    }
    r
}

/// A u8 pixel rotary knob (`0..=max`).
pub fn knob_u8(ui: &mut egui::Ui, label: &str, value: &mut u8, max: u8, default: u8, accent: Color32) -> egui::Response {
    let mut v = i32::from(*value);
    let r = knob(ui, label, &mut v, 0, i32::from(max), i32::from(default), |v| v.to_string(), accent);
    *value = v as u8;
    r
}

/// A vertical 16-bit pixel fader (for ADSR / Filter Env) with dotted ticks,
/// segmented phosphor fill, and a chiseled 11×6 metallic thumb cap.
#[allow(clippy::too_many_arguments)]
pub fn fader(ui: &mut egui::Ui, size: Vec2, label: &str, value: &mut i32, min: i32, max: i32, default: i32, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let old = *value;
    let live = !crate::modview::target_active(ui.ctx());
    let span = (max - min).max(1) as f32;
    let track_top = (rect.top() + 8.0).round();
    let track_h = (rect.height() - 18.0).max(20.0).round();

    if live && (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        if resp.dragged() && ui.input(|i| i.modifiers.shift) {
            let delta = -resp.drag_delta().y * (span / 500.0).max(0.05);
            let whole = ui.memory_mut(|m| {
                let a: &mut f32 = m.data.get_temp_mut_or_default(resp.id);
                *a += delta;
                let w = a.trunc();
                *a -= w;
                w
            });
            *value = (*value + whole as i32).clamp(min, max);
        } else {
            let norm = (1.0 - (pos.y - (track_top + 3.0)) / (track_h - 6.0).max(1.0)).clamp(0.0, 1.0);
            *value = (min as f32 + norm * span).round() as i32;
        }
    }
    if live && resp.hovered() {
        let scroll = ui.input(|i| i.raw_scroll_delta.y);
        if scroll != 0.0 {
            *value = (*value + scroll.signum() as i32).clamp(min, max);
        }
    }
    if live && resp.double_clicked() {
        *value = default.clamp(min, max);
    }

    let p = pal(ui);
    let painter = ui.painter_at(rect.expand(1.0));
    let cx = rect.center().x.round();
    let t = ((*value - min) as f32 / span).clamp(0.0, 1.0);
    let hot = resp.hovered() || resp.dragged();

    // Numeric value above.
    pixel::draw_text_center(&painter, cx, rect.top() + 1.0, &value.to_string(), accent, 4, true);

    // Recessed slot.
    pixel::px_rect(&painter, cx - 2.0, track_top, 5.0, track_h, p.bevel_outer);
    pixel::px_rect(&painter, cx - 1.0, track_top + 1.0, 3.0, track_h - 2.0, p.well_bg);

    // Dotted pixel tick marks.
    let mut ty = track_top + 2.0;
    while ty < track_top + track_h - 2.0 {
        pixel::px_rect(&painter, cx - 5.0, ty, 2.0, 1.0, p.bevel_mid);
        pixel::px_rect(&painter, cx + 4.0, ty, 2.0, 1.0, p.bevel_mid);
        ty += 4.0;
    }

    // Segmented phosphor fill from bottom.
    let fill_h = (t * (track_h - 4.0)).round();
    let mut fy = 0.0;
    while fy < fill_h {
        pixel::px_rect(&painter, cx - 1.0, track_top + track_h - 3.0 - fy, 3.0, 2.0, accent);
        fy += 3.0;
    }

    // Chiseled 11×6 metallic thumb cap.
    let thumb_y = (track_top + 2.0 + (1.0 - t) * (track_h - 10.0)).round();
    pixel::px_rect(&painter, cx - 5.0, thumb_y, 11.0, 6.0, p.bevel_outer);
    pixel::px_rect(&painter, cx - 4.0, thumb_y + 1.0, 9.0, 4.0, if hot { p.btn_hover } else { p.btn_bg });
    pixel::px_rect(&painter, cx - 4.0, thumb_y + 1.0, 9.0, 1.0, if hot { accent } else { p.bevel_spec });
    pixel::px_rect(&painter, cx - 4.0, thumb_y + 4.0, 9.0, 1.0, p.bevel_lo);
    pixel::px_rect(&painter, cx - 3.0, thumb_y + 2.0, 7.0, 1.0, accent);

    // Label below.
    pixel::draw_text_center(&painter, cx, rect.bottom() - 7.0, label, p.tx_main, 4, true);

    if hot {
        pixel::set_hover_msg(ui.ctx(), format!("{label}: {} · DRAG=EDIT SHIFT=FINE R-CLICK=MIDI", *value));
    }
    let mut r = resp.on_hover_text(format!("{label}: {}\nClick/drag (Shift = fine), wheel = step, double-click = reset, right-click = MIDI Learn", *value));
    if *value != old {
        r.mark_changed();
    }
    r
}

pub fn fader_u8(ui: &mut egui::Ui, size: Vec2, label: &str, value: &mut u8, max: u8, default: u8, accent: Color32) -> egui::Response {
    let mut v = i32::from(*value);
    let r = fader(ui, size, label, &mut v, 0, i32::from(max), i32::from(default), accent);
    *value = v as u8;
    r
}

/// RECON-style dotted horizontal pixel slider with a chiseled 5×9 metallic thumb cap.
#[allow(clippy::too_many_arguments)]
pub fn hslider_f32(ui: &mut egui::Ui, width: f32, value: &mut f32, min: f32, max: f32, default: f32, accent: Color32, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(24.0), 11.0), Sense::click_and_drag());
    let old = *value;
    let span = (max - min).max(1e-6);
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let norm = ((pos.x - (rect.left() + 2.0)) / (rect.width() - 5.0).max(1.0)).clamp(0.0, 1.0);
        *value = min + norm * span;
    }
    if resp.double_clicked() {
        *value = default.clamp(min, max);
    }
    let p = pal(ui);
    let painter = ui.painter_at(rect.expand(1.0));
    let t = ((*value - min) / span).clamp(0.0, 1.0);
    let y = (rect.top() + 1.0).round();
    let x0 = rect.left().round();
    let w = rect.width().round();
    let mut sx = 0.0;
    while sx < w {
        let on = sx / w.max(1.0) <= t;
        pixel::px_rect(&painter, x0 + sx, y + 3.0, 1.0, 2.0, if on { accent } else { p.bevel_mid });
        sx += 2.0;
    }
    let tx = (x0 + t * (w - 5.0)).round();
    let hot = resp.hovered() || resp.dragged();
    pixel::px_rect(&painter, tx, y, 5.0, 9.0, p.bevel_outer);
    pixel::px_rect(&painter, tx + 1.0, y + 1.0, 3.0, 7.0, if hot { p.btn_hover } else { p.btn_bg });
    pixel::px_rect(&painter, tx + 1.0, y + 1.0, 3.0, 1.0, if hot { accent } else { p.bevel_spec });
    pixel::px_rect(&painter, tx + 2.0, y + 2.0, 1.0, 5.0, accent);

    if hot && !tip.is_empty() {
        pixel::set_hover_msg(ui.ctx(), tip);
    }
    let mut r = if tip.is_empty() { resp } else { resp.on_hover_text(tip) };
    if (*value - old).abs() > 1e-6 {
        r.mark_changed();
    }
    r
}

/// Horizontal pixel slider for a `u8` (`0..=max`) parameter (e.g., Ctrl 1-4 macros, Filter LFO).
pub fn hslider_u8(ui: &mut egui::Ui, width: f32, value: &mut u8, max: u8, default: u8, accent: Color32, tip: &str) -> egui::Response {
    let mut f = f32::from(*value);
    let old = *value;
    let mut r = hslider_f32(ui, width, &mut f, 0.0, f32::from(max), f32::from(default), accent, tip);
    *value = f.round().clamp(0.0, f32::from(max)) as u8;
    if *value != old {
        r.mark_changed();
    }
    r
}

/// Chiseled 16-bit beveled pixel button with exact `size` and crisp bitmap text.
pub fn px_btn(ui: &mut egui::Ui, size: Vec2, label: &str, active: bool, accent: Color32, font_size: u8) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    paint_bevel_button(ui, rect, &resp, label, None, active, accent, None, font_size);
    resp
}

/// Chiseled 16-bit pixel button with custom inactive text colour.
pub fn px_btn_colored(ui: &mut egui::Ui, size: Vec2, label: &str, active: bool, accent: Color32, text_color: Color32, font_size: u8) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    paint_bevel_button(ui, rect, &resp, label, None, active, accent, Some(text_color), font_size);
    resp
}

/// Chiseled 16-bit pixel sprite button (waveforms, target crosshair, floppy disk).
pub fn px_sprite_btn(ui: &mut egui::Ui, size: Vec2, sprite: Sprite, active: bool, accent: Color32, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    paint_bevel_button(ui, rect, &resp, "", Some(sprite), active, accent, Some(accent), 4);
    if resp.hovered() && !tip.is_empty() {
        pixel::set_hover_msg(ui.ctx(), tip);
    }
    if tip.is_empty() { resp } else { resp.on_hover_text(tip) }
}

/// Chiseled 16-bit fixed-size toggle button (`changed()` on flip).
pub fn px_toggle(ui: &mut egui::Ui, size: Vec2, label: &str, on: &mut bool, accent: Color32, font_size: u8) -> egui::Response {
    let mut r = px_btn(ui, size, label, *on, accent, font_size);
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r
}

#[allow(clippy::too_many_arguments)]
fn paint_bevel_button(
    ui: &egui::Ui,
    rect: Rect,
    resp: &egui::Response,
    label: &str,
    sprite: Option<Sprite>,
    active: bool,
    accent: Color32,
    inactive_tx: Option<Color32>,
    font_size: u8,
) {
    let p = pal(ui);
    let painter = ui.painter_at(rect);
    let x = rect.min.x.round();
    let y = rect.min.y.round();
    let w = rect.width().round();
    let h = rect.height().round();
    let hot = resp.hovered();

    pixel::px_rect(&painter, x, y, w, h, p.bevel_outer);
    if active {
        pixel::px_rect(&painter, x + 1.0, y + 1.0, w - 2.0, h - 2.0, accent);
        pixel::px_rect(&painter, x + 1.0, y + 1.0, w - 2.0, 1.0, pixel::with_alpha(Color32::WHITE, 90));
        pixel::px_rect(&painter, x + 1.0, y + 1.0, 1.0, h - 2.0, pixel::with_alpha(Color32::WHITE, 70));
        pixel::px_rect(&painter, x + 1.0, y + h - 2.0, w - 2.0, 1.0, Color32::from_black_alpha(110));
        pixel::px_rect(&painter, x + w - 2.0, y + 1.0, 1.0, h - 2.0, Color32::from_black_alpha(95));
        let ink = Color32::from_rgb(6, 10, 15);
        if let Some(sp) = sprite {
            let sz = pixel::sprite_size(sp);
            pixel::draw_sprite(&painter, sp, Pos2::new(x + ((w - sz.x) * 0.5).floor(), y + ((h - sz.y) * 0.5).floor()), ink, false);
        } else if !label.is_empty() {
            let gh = if font_size <= 4 { 5.0 } else { 7.0 };
            pixel::draw_text_center(&painter, x + w * 0.5, y + ((h - gh) * 0.5).floor(), label, ink, font_size, false);
        }
    } else {
        pixel::px_rect(&painter, x + 1.0, y + 1.0, w - 2.0, h - 2.0, if hot { p.btn_hover } else { p.btn_bg });
        pixel::px_rect(&painter, x + 1.0, y + 1.0, w - 2.0, 1.0, if hot { accent } else { p.btn_hi });
        pixel::px_rect(&painter, x + 1.0, y + 1.0, 1.0, h - 2.0, if hot { accent } else { p.btn_hi });
        pixel::px_rect(&painter, x + 1.0, y + h - 2.0, w - 2.0, 1.0, p.btn_lo);
        pixel::px_rect(&painter, x + w - 2.0, y + 1.0, 1.0, h - 2.0, p.btn_lo);
        let ink = if hot { p.tx_hi } else { inactive_tx.unwrap_or(p.tx_main) };
        if let Some(sp) = sprite {
            let sz = pixel::sprite_size(sp);
            pixel::draw_sprite(&painter, sp, Pos2::new(x + ((w - sz.x) * 0.5).floor(), y + ((h - sz.y) * 0.5).floor()), ink, true);
        } else if !label.is_empty() {
            let gh = if font_size <= 4 { 5.0 } else { 7.0 };
            pixel::draw_text_center(&painter, x + w * 0.5, y + ((h - gh) * 0.5).floor(), label, ink, font_size, true);
        }
    }
}

/// Auto-sized chiseled pixel toggle button (`changed()` on click).
pub fn toggle(ui: &mut egui::Ui, label: &str, on: &mut bool, accent: Color32) -> egui::Response {
    let w = (pixel::text_width(label, 4) + 10.0).max(20.0);
    px_toggle(ui, Vec2::new(w, 14.0), label, on, accent, 4)
}

/// Auto-sized chiseled segment button; returns true when clicked.
pub fn segment(ui: &mut egui::Ui, label: &str, selected: bool, accent: Color32) -> bool {
    let w = (pixel::text_width(label, 4) + 10.0).max(16.0);
    px_btn(ui, Vec2::new(w, 14.0), label, selected, accent, 4).clicked()
}

/// A segmented choice over `options` (`changed()` when the value changed).
pub fn choice<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, options: &[(T, &str)], accent: Color32) -> egui::Response {
    let mut changed = false;
    let mut r = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for &(v, label) in options {
                if segment(ui, label, *value == v, accent) && *value != v {
                    *value = v;
                    changed = true;
                }
            }
        })
        .response;
    if changed {
        r.mark_changed();
    }
    r
}

/// Compact 1-4 LFO selector (each in its own palette colour).
pub fn lfo_pick(ui: &mut egui::Ui, value: &mut u8) -> egui::Response {
    let p = pal(ui);
    let mut changed = false;
    let mut r = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 1.0;
            for k in 0..4u8 {
                let col = p.lfo[usize::from(k)];
                if px_btn_colored(ui, Vec2::new(13.0, 12.0), &format!("{}", k + 1), *value == k, col, col, 4).clicked() && *value != k {
                    *value = k;
                    changed = true;
                }
            }
        })
        .response;
    if changed {
        r.mark_changed();
    }
    r
}

/// Full 16-bit chiseled console panel with `////` header, passing `(&mut hdr_ui, &mut body_ui)`
/// to a single closure so header and body can share mutable state cleanly.
pub fn px_panel(
    ui: &mut egui::Ui,
    size: Vec2,
    title: &str,
    accent: Color32,
    stripes: usize,
    add: impl FnOnce(&mut egui::Ui, &mut egui::Ui),
) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    pixel::draw_panel_frame(&ui.painter_at(rect), rect, Some(title), accent, stripes, p);

    // Header right strip (y + 3, height 12).
    let hdr_rect = Rect::from_min_max(Pos2::new(rect.left() + 4.0, rect.top() + 3.0), Pos2::new(rect.right() - 4.0, rect.top() + 15.0));
    let mut hdr_ui = ui.new_child(egui::UiBuilder::new().max_rect(hdr_rect).layout(egui::Layout::right_to_left(egui::Align::Center)));
    hdr_ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);

    // Body region below the 17px header bar.
    let body_rect = Rect::from_min_max(Pos2::new(rect.left() + 5.0, rect.top() + 19.0), Pos2::new(rect.right() - 5.0, rect.bottom() - 4.0));
    let mut body_ui = ui.new_child(egui::UiBuilder::new().max_rect(body_rect).layout(egui::Layout::top_down(egui::Align::Min)));
    body_ui.set_clip_rect(body_rect);
    body_ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);

    add(&mut hdr_ui, &mut body_ui);
}

/// A framed section (backwards-compatible wrapper rendering the 16-bit chiseled panel).
pub fn section(ui: &mut egui::Ui, size: Vec2, title: &str, accent: Color32, add: impl FnOnce(&mut egui::Ui)) {
    let h = if size.y > 0.0 { size.y } else { ui.available_height().max(40.0) };
    px_panel(ui, Vec2::new(size.x, h), title, accent, 4, |_, ui| add(ui));
}

/// Draw a recessed dark CRT well and lay out `add` inside it.
pub fn px_well(ui: &mut egui::Ui, size: Vec2, scanlines: bool, border: Option<Color32>, add: impl FnOnce(&mut egui::Ui)) -> Rect {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    pixel::draw_well(&ui.painter_at(rect), rect, scanlines, border, p);
    let inner = rect.shrink2(Vec2::new(3.0, 2.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
    child.set_clip_rect(inner);
    child.spacing_mut().item_spacing = Vec2::new(2.0, 2.0);
    add(&mut child);
    rect
}

/// A title with a coloured bar under it (used in modals/lists).
pub fn title_bar(ui: &mut egui::Ui, title: &str, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(40.0), 12.0), Sense::hover());
    let painter = ui.painter_at(rect);
    pixel::draw_text(&painter, rect.min + Vec2::new(0.0, 1.0), title, accent, 5, true);
    pixel::px_rect(&painter, rect.left(), rect.bottom() - 2.0, rect.width(), 1.0, dim(accent, 0.7));
}

/// A recessed card inside a panel.
pub fn card(ui: &mut egui::Ui, width: f32, accent: Color32, add: impl FnOnce(&mut egui::Ui)) {
    let p = pal(ui);
    egui::Frame::new()
        .fill(p.well_bg)
        .stroke(Stroke::new(1.0, dim(accent, 0.5)))
        .corner_radius(egui::CornerRadius::ZERO)
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            ui.set_width((width - 10.0).max(20.0));
            ui.vertical(add);
        });
}

/// Small crisp `4×5` bitmap caption.
pub fn caption(ui: &mut egui::Ui, text: &str, colour: Color32) {
    let w = pixel::text_width(text, 4).max(4.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w + 2.0, 8.0), Sense::hover());
    pixel::draw_text(ui.painter(), Pos2::new(rect.left(), rect.top() + 1.0), text, colour, 4, false);
}

/// Crisp `5×7` bitmap label.
pub fn px_label(ui: &mut egui::Ui, text: &str, colour: Color32) {
    let w = pixel::text_width(text, 5).max(4.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w + 2.0, 10.0), Sense::hover());
    pixel::draw_text(ui.painter(), Pos2::new(rect.left(), rect.top() + 1.0), text, colour, 5, true);
}

/// A square 16-bit pixel status LED.
pub fn led(ui: &mut egui::Ui, colour: Color32) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
    let painter = ui.painter();
    let x = rect.left().round();
    let y = rect.top().round();
    pixel::px_rect(painter, x, y, 7.0, 7.0, p.bevel_outer);
    pixel::px_rect(painter, x + 1.0, y + 1.0, 5.0, 5.0, colour);
    pixel::px_rect(painter, x + 1.0, y + 1.0, 2.0, 1.0, pixel::with_alpha(Color32::WHITE, 120));
}

/// Stepped 16-bit pixel CRT trace of `ys` with scanlines, grid, and Bayer
/// checkerboard dither fill towards its baseline.
pub fn trace(ui: &mut egui::Ui, size: Vec2, ys: &[f32], colour: Color32, bipolar: bool) -> Rect {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    pixel::draw_well(&painter, rect, true, Some(colour), p);

    let x0 = (rect.left() + 3.0).round();
    let y0 = (rect.top() + 3.0).round();
    let w = (rect.width() - 6.0).max(4.0).round();
    let h = (rect.height() - 6.0).max(4.0).round();

    let grid = pixel::with_alpha(Color32::WHITE, 15);
    let mut gx = x0 + 32.0;
    while gx < x0 + w {
        pixel::px_rect(&painter, gx, y0, 1.0, h, grid);
        gx += 32.0;
    }
    let base = if bipolar { (y0 + h * 0.5).round() } else { (y0 + h - 1.0).round() };
    pixel::px_rect(&painter, x0, base, w, 1.0, pixel::with_alpha(Color32::WHITE, 28));

    if ys.len() < 2 {
        return rect;
    }
    let dither = pixel::with_alpha(colour, 110);
    let step = 2.0;
    let mut sx = 0.0;
    let mut prev_y = base;
    while sx < w {
        let idx = ((sx / (w - 1.0).max(1.0)) * (ys.len() - 1) as f32).round() as usize;
        let v = ys[idx.min(ys.len() - 1)];
        let py = if bipolar {
            (base - v.clamp(-1.0, 1.0) * (h * 0.44)).round()
        } else {
            (base - v.clamp(0.0, 1.0) * (h * 0.88)).round()
        };
        // Bayer checkerboard pixel dither toward baseline.
        let top = py.min(base);
        let bot = py.max(base);
        let mut dy = top + 2.0;
        while dy < bot {
            let odd = ((dy as i32 / 2) & 1) as f32;
            pixel::px_rect(&painter, x0 + sx + odd, dy, 1.0, 1.0, dither);
            dy += 2.0;
        }
        pixel::px_rect(&painter, x0 + sx, py, step, 2.0, colour);
        if sx > 0.0 && (py - prev_y).abs() > 2.0 {
            let vt = py.min(prev_y);
            let vh = (py - prev_y).abs() + 2.0;
            pixel::px_rect(&painter, x0 + sx, vt, 2.0, vh, colour);
        }
        prev_y = py;
        sx += step;
    }
    rect
}

/// Interactive 16-bit pixel Filter Frequency Response XY CRT.
/// Dragging inside sweeps `cutoff` (X) and `resonance` (Y) live!
#[allow(clippy::too_many_arguments)]
pub fn filter_xy_crt(
    ui: &mut egui::Ui,
    size: Vec2,
    cutoff: &mut u8,
    reso: &mut u8,
    ftype: u8,
    p: Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let old = (*cutoff, *reso);
    let live = !crate::modview::target_active(ui.ctx());
    if live && (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let nx = ((pos.x - (rect.left() + 6.0)) / (rect.width() - 12.0).max(1.0)).clamp(0.0, 1.0);
        let ny = (1.0 - (pos.y - (rect.top() + 8.0)) / (rect.height() - 16.0).max(1.0)).clamp(0.0, 1.0);
        *cutoff = (nx * 127.0).round() as u8;
        *reso = (ny * 15.0).round() as u8;
    }

    let painter = ui.painter_at(rect);
    pixel::draw_well(&painter, rect, true, Some(p.filter), p);

    let x0 = (rect.left() + 2.0).round();
    let y0 = (rect.top() + 2.0).round();
    let w = (rect.width() - 4.0).max(10.0).round();
    let h = (rect.height() - 4.0).max(10.0).round();

    // Subtle pixel grid.
    let grid = pixel::with_alpha(Color32::WHITE, 15);
    let mut gx = x0 + 24.0;
    while gx < x0 + w {
        pixel::px_rect(&painter, gx, y0, 1.0, h, grid);
        gx += 24.0;
    }
    let mut gy = y0 + 16.0;
    while gy < y0 + h {
        pixel::px_rect(&painter, x0, gy, w, 1.0, grid);
        gy += 16.0;
    }

    let lp = ftype & 1 != 0;
    let bp = ftype & 2 != 0;
    let hp = ftype & 4 != 0;
    let fc = 0.12 + (f32::from(*cutoff) / 127.0) * 0.76;
    let q = 0.16 + (f32::from(*reso) / 15.0) * 0.60;
    let cut_px = (x0 + 2.0 + fc * (w - 4.0)).round();
    let mut peak_py = y0 + h - 10.0;

    let dither = pixel::with_alpha(p.filter, 130);
    let hi_glow = pixel::with_alpha(Color32::WHITE, 70);
    let mut sx = 2.0;
    while sx < w - 3.0 {
        let f = sx / (w - 4.0).max(1.0);
        let d = f - fc;
        let mut response = 0.0_f32;
        if lp {
            response += 1.0 / (1.0 + (d * 18.0).exp());
        }
        if hp {
            response += 1.0 / (1.0 + (-d * 18.0).exp());
        }
        if bp {
            response += (-(d * d) / 0.008).exp() * 0.9;
        }
        if !lp && !bp && !hp {
            response = 0.22;
        }
        let peak = (-(d * d) / 0.0022).exp() * q;
        let v = (response * 0.56 + peak).clamp(0.0, 1.0);
        let py = (y0 + h - 4.0 - v * (h - 14.0)).round();
        if ((x0 + sx) - cut_px).abs() <= 2.0 {
            peak_py = py;
        }
        let mut dy = py + 2.0;
        while dy < y0 + h - 2.0 {
            let odd = ((dy as i32 / 2) & 1) as f32;
            pixel::px_rect(&painter, x0 + sx + odd, dy, 1.0, 1.0, dither);
            dy += 2.0;
        }
        pixel::px_rect(&painter, x0 + sx, py, 2.0, 2.0, p.filter);
        pixel::px_rect(&painter, x0 + sx, py - 1.0, 2.0, 1.0, hi_glow);
        sx += 2.0;
    }

    // Glowing XY crosshair at cutoff/resonance.
    pixel::px_rect(&painter, cut_px, y0, 1.0, h, pixel::with_alpha(p.env, 70));
    pixel::px_rect(&painter, x0, peak_py, w, 1.0, pixel::with_alpha(p.env, 70));
    pixel::px_rect(&painter, cut_px - 3.0, peak_py - 3.0, 7.0, 7.0, p.env);
    pixel::px_rect(&painter, cut_px - 1.0, peak_py - 1.0, 3.0, 3.0, p.well_bg);

    pixel::draw_text(&painter, Pos2::new(x0 + 4.0, y0 + 3.0), &format!("CUT:{} RES:{}", *cutoff, *reso), p.tx_hi, 4, true);
    pixel::draw_text(&painter, Pos2::new(x0 + w - 32.0, y0 + 3.0), "XY CRT", p.env, 4, true);

    if resp.hovered() || resp.dragged() {
        pixel::set_hover_msg(ui.ctx(), format!("FILTER XY: CUTOFF {} · RESONANCE {} · DRAG X/Y", *cutoff, *reso));
    }
    let mut r = resp.on_hover_text("Drag horizontally for Cutoff, vertically for Resonance");
    if (*cutoff, *reso) != old {
        r.mark_changed();
    }
    r
}

/// A centred bipolar 16-bit pixel level meter for `v` in -1..1.
pub fn meter(ui: &mut egui::Ui, size: Vec2, v: f32, colour: Color32) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    let x = rect.min.x.round();
    let y = rect.min.y.round();
    let w = rect.width().round();
    let h = rect.height().round();
    pixel::px_rect(&painter, x, y, w, h, p.bevel_outer);
    pixel::px_rect(&painter, x + 1.0, y + 1.0, w - 2.0, h - 2.0, p.well_bg);
    let cx = (x + w * 0.5).round();
    let half = (w - 4.0) * 0.5;
    let bw = (v.clamp(-1.0, 1.0).abs() * half).round();
    if bw >= 1.0 {
        let bx = if v >= 0.0 { cx + 1.0 } else { cx - bw };
        pixel::px_rect(&painter, bx, y + 2.0, bw, (h - 4.0).max(1.0), colour);
    }
    pixel::px_rect(&painter, cx, y + 1.0, 1.0, h - 2.0, p.bevel_hi);
}

/// A small painted 16-bit icon button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Target,
    Remove,
}

pub fn icon_button(ui: &mut egui::Ui, icon: Icon, colour: Color32, hover: &str) -> egui::Response {
    let sp = match icon {
        Icon::Target => Sprite::Target,
        Icon::Remove => Sprite::Remove,
    };
    px_sprite_btn(ui, Vec2::new(16.0, 15.0), sp, false, colour, hover)
}

/// MIDI Learn on the panels: every control hands its response and parameter here,
/// which adds the right-click menu and marks bound controls.
#[derive(Default)]
pub struct Learn {
    /// The patch being edited.
    pub slot: u8,
    /// Every learned controller (all patches), and the parameter being learned.
    pub bindings: Vec<sidv_fw::os::rack::Binding>,
    pub learning: Option<sidv_fw::param::ParamId>,
    /// What the user asked for this frame.
    pub request: Option<LearnRequest>,
    /// Target mode, route brackets and live dots (`crate::modview`).
    pub mods: crate::modview::ModLayer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnRequest {
    Learn(sidv_fw::param::ParamId),
    Cancel,
    Forget(sidv_fw::param::ParamId),
}

impl Learn {
    fn binding(&self, id: sidv_fw::param::ParamId) -> Option<&sidv_fw::os::rack::Binding> {
        self.bindings.iter().find(|b| b.slot == self.slot && b.param == id)
    }

    pub fn attach(&mut self, resp: &egui::Response, id: sidv_fw::param::ParamId) {
        use sidv_fw::midi::Source;
        self.mods.register(resp, id);
        let bound = self.binding(id).copied();
        let painter = resp.ctx.layer_painter(resp.layer_id);
        let p = pixel::palette(&resp.ctx);
        if self.learning == Some(id) {
            let t = resp.ctx.input(|i| i.time) as f32;
            let on = ((t * 6.0) as i32) & 1 == 0;
            if on {
                painter.rect_stroke(resp.rect.expand(1.0), 0.0, Stroke::new(1.5, p.env), egui::StrokeKind::Outside);
            }
            resp.ctx.request_repaint();
        } else if bound.is_some() {
            pixel::px_rect(&painter, resp.rect.right() - 4.0, resp.rect.top() + 1.0, 3.0, 3.0, p.env);
        }
        let info = sidv_fw::param::info(id);
        resp.context_menu(|ui| {
            if let Some(i) = info {
                ui.label(egui::RichText::new(i.name).strong().monospace());
                let map = match i.cc {
                    Some(cc) => format!("CC {cc} · NRPN {}/{}", i.nrpn >> 7, i.nrpn & 0x7f),
                    None => format!("NRPN {}/{}", i.nrpn >> 7, i.nrpn & 0x7f),
                };
                ui.weak(map);
            }
            if let Some(b) = bound {
                let src = match b.source {
                    Source::Cc(n) => format!("CC {n}"),
                    Source::Nrpn(n) => format!("NRPN {}/{}", n >> 7, n & 0x7f),
                    Source::Rpn(n) => format!("RPN {}/{}", n >> 7, n & 0x7f),
                    Source::PitchBend => "pitch bend".into(),
                    Source::ChannelPressure => "aftertouch".into(),
                    Source::PolyPressure(n) => format!("poly pressure {n}"),
                    Source::NrpnStep(n) => format!("NRPN {}/{} steps", n >> 7, n & 0x7f),
                };
                ui.label(egui::RichText::new(format!("Learned: {src}, ch {}", b.channel + 1)).color(p.env).monospace());
            }
            ui.separator();
            if self.learning == Some(id) {
                if ui.button("Stop learning").clicked() {
                    self.request = Some(LearnRequest::Cancel);
                    ui.close_menu();
                }
            } else if ui.button("MIDI Learn (move a controller)").clicked() {
                self.request = Some(LearnRequest::Learn(id));
                ui.close_menu();
            }
            if bound.is_some() && ui.button("Forget MIDI").clicked() {
                self.request = Some(LearnRequest::Forget(id));
                ui.close_menu();
            }
        });
    }
}
