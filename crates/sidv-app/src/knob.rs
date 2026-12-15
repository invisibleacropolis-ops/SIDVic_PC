//! 16-bit pixel-art oscilloscopes (single and dual-channel RECON-style CRT).

use eframe::egui::{self, Color32, Pos2, Sense, Vec2};

use crate::pixel;

/// Oscilloscope of `samples` (-1..1) filling `size` in crisp pixel-art CRT style.
pub fn scope(ui: &mut egui::Ui, samples: &[f32], size: Vec2) {
    let p = pixel::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    pixel::draw_well(&painter, rect, true, Some(p.bevel_mid), p);

    let x0 = (rect.left() + 3.0).round();
    let y0 = (rect.top() + 3.0).round();
    let w = (rect.width() - 6.0).max(4.0).round();
    let h = (rect.height() - 6.0).max(4.0).round();

    let grid = pixel::with_alpha(Color32::WHITE, 14);
    let mut gx = x0 + 36.0;
    while gx < x0 + w {
        pixel::px_rect(&painter, gx, y0, 1.0, h, grid);
        gx += 36.0;
    }
    let mid = (y0 + h * 0.5).round();
    pixel::px_rect(&painter, x0, mid, w, 1.0, pixel::with_alpha(Color32::WHITE, 22));

    let shown = &samples[samples.len().saturating_sub(1024)..];
    if shown.len() < 2 {
        return;
    }
    let mut sx = 0.0;
    while sx < w {
        let idx = ((sx / (w - 1.0).max(1.0)) * (shown.len() - 1) as f32).round() as usize;
        let s = shown[idx.min(shown.len() - 1)].clamp(-1.0, 1.0);
        let py = (mid - s * (h * 0.44)).round();
        let top = py.min(mid);
        let bh = (py - mid).abs() + 1.0;
        pixel::px_rect(&painter, x0 + sx, top, 2.0, bh, p.cyan_dim);
        pixel::px_rect(&painter, x0 + sx, py, 2.0, 2.0, p.cyan);
        sx += 2.0;
    }
}

/// RECON-style wide dual-lane (`L` / `R`) pixel CRT oscilloscope for the bottom deck.
pub fn dual_scope(ui: &mut egui::Ui, samples: &[f32], size: Vec2) {
    let p = pixel::palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    pixel::draw_well(&painter, rect, true, Some(p.bevel_mid), p);

    let x0 = (rect.left() + 2.0).round();
    let y0 = (rect.top() + 2.0).round();
    let w = (rect.width() - 4.0).max(20.0).round();
    let h = (rect.height() - 4.0).max(16.0).round();

    let grid = pixel::with_alpha(Color32::WHITE, 12);
    let mut gx = x0 + 40.0;
    while gx < x0 + w - 2.0 {
        pixel::px_rect(&painter, gx, y0, 1.0, h, grid);
        gx += 40.0;
    }
    let ly0 = (y0 + h * 0.30).round();
    let ry0 = (y0 + h * 0.72).round();
    pixel::px_rect(&painter, x0, ly0, w, 1.0, pixel::with_alpha(Color32::WHITE, 18));
    pixel::px_rect(&painter, x0, ry0, w, 1.0, pixel::with_alpha(Color32::WHITE, 18));
    pixel::draw_text(&painter, Pos2::new(x0 + 3.0, ly0 - 3.0), "L", p.tx_dim, 4, false);
    pixel::draw_text(&painter, Pos2::new(x0 + 3.0, ry0 - 3.0), "R", p.tx_dim, 4, false);

    let shown = &samples[samples.len().saturating_sub(1024)..];
    if shown.len() < 4 {
        return;
    }
    let trace_x = x0 + 12.0;
    let trace_w = (w - 15.0).max(4.0);
    let amp = (h * 0.22).max(4.0);
    let mut sx = 0.0;
    while sx < trace_w {
        let i0 = ((sx / (trace_w - 1.0).max(1.0)) * (shown.len() - 2) as f32).round() as usize;
        let sl = shown[i0.min(shown.len() - 1)].clamp(-1.0, 1.0);
        let sr = shown[(i0 + 1).min(shown.len() - 1)].clamp(-1.0, 1.0);
        let pyl = (ly0 - sl * amp).round();
        let pyr = (ry0 - sr * amp).round();
        pixel::px_rect(&painter, trace_x + sx, pyl.min(ly0), 2.0, (pyl - ly0).abs() + 1.0, p.cyan_dim);
        pixel::px_rect(&painter, trace_x + sx, pyr.min(ry0), 2.0, (pyr - ry0).abs() + 1.0, p.cyan_dim);
        pixel::px_rect(&painter, trace_x + sx, pyl, 2.0, 2.0, p.cyan);
        pixel::px_rect(&painter, trace_x + sx, pyr, 2.0, 2.0, p.cyan);
        sx += 2.0;
    }
}
