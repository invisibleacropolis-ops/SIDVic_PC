//! True 16-bit pixel-art rendering primitives and variable color-scheme engine.
//!
//! Provides:
//! - [`LookConfig`] + [`Palette`]: 3 built-in presets (`RECON-64 STEEL`,
//!   `C64 KERNAL`, `BREADBIN PHOSPHOR`) plus live continuous sliders for
//!   chassis hue/saturation/brightness, accent hue/vibrance, CRT scanlines,
//!   diagonal hatch depth, and integer pixel scale (`AUTO` / `2X` / `1.5X` / `1X`).
//! - Crisp nearest-neighbor bitmap pixel font atlases (`5×7` and `4×5`) with
//!   zero anti-aliasing and hard 1px drop shadows.
//! - Pixel-art sprites (waveforms, floppy disk, target crosshair, C64 rainbow
//!   badge, DIP-28 `MOS 6581` / `8580` IC graphic), 7-segment LCD digits, and
//!   diagonal metallic hatch tiling.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, ColorImage, Pos2, Rect, Stroke, TextureHandle, TextureOptions, Vec2};
use serde::{Deserialize, Serialize};

/// Integer-friendly UI zoom mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelScale {
    /// Picks 2.0× on 1080p+ displays when there is room for 960×500 logical px,
    /// otherwise scales cleanly so the console never clips.
    Auto,
    X2,
    X15,
    X1,
}

impl PixelScale {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::X2 => "2X",
            Self::X15 => "1.5X",
            Self::X1 => "1X",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::X2,
            Self::X2 => Self::X15,
            Self::X15 => Self::X1,
            Self::X1 => Self::Auto,
        }
    }
}

/// Built-in 16-bit pixel console color presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookPreset {
    Recon,
    C64Kernal,
    Breadbin,
}

impl LookPreset {
    pub const ALL: [Self; 3] = [Self::Recon, Self::C64Kernal, Self::Breadbin];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Recon => "RECON-64",
            Self::C64Kernal => "C64 KERNAL",
            Self::Breadbin => "BREADBIN",
        }
    }
}

/// Variable 16-bit color scheme settings controlled by sliders in `[LOOK]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LookConfig {
    /// Chassis hue in degrees (`0..=360`). 210 = steel, 244 = C64 cobalt, 28 = breadbin.
    pub chassis_hue: f32,
    /// Chassis saturation (`0.0..=1.0`).
    pub chassis_sat: f32,
    /// Chassis brightness shift (`-0.25..=0.25`).
    pub chassis_bright: f32,
    /// Global phosphor accent hue offset in degrees (`-180..=180`).
    pub accent_shift: f32,
    /// Accent saturation / vibrance multiplier (`0.4..=1.3`).
    pub accent_vibrance: f32,
    /// CRT scanline depth (`0.0..=1.0`).
    pub scanlines: f32,
    /// Panel diagonal metallic hatch visibility (`0.0..=1.0`).
    pub hatch: f32,
    /// Integer pixel scaling mode.
    pub scale: PixelScale,
}

impl Default for LookConfig {
    fn default() -> Self {
        Self::from_preset(LookPreset::Recon)
    }
}

impl LookConfig {
    pub const fn from_preset(preset: LookPreset) -> Self {
        match preset {
            LookPreset::Recon => Self {
                chassis_hue: 210.0,
                chassis_sat: 0.42,
                chassis_bright: 0.0,
                accent_shift: 0.0,
                accent_vibrance: 1.0,
                scanlines: 0.55,
                hatch: 0.65,
                scale: PixelScale::Auto,
            },
            LookPreset::C64Kernal => Self {
                chassis_hue: 244.0,
                chassis_sat: 0.62,
                chassis_bright: 0.06,
                accent_shift: 6.0,
                accent_vibrance: 0.92,
                scanlines: 0.50,
                hatch: 0.55,
                scale: PixelScale::Auto,
            },
            LookPreset::Breadbin => Self {
                chassis_hue: 28.0,
                chassis_sat: 0.24,
                chassis_bright: 0.02,
                accent_shift: -14.0,
                accent_vibrance: 0.95,
                scanlines: 0.65,
                hatch: 0.70,
                scale: PixelScale::Auto,
            },
        }
    }

    pub fn from_env_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "recon" | "steel" => Some(Self::from_preset(LookPreset::Recon)),
            "c64" | "kernal" => Some(Self::from_preset(LookPreset::C64Kernal)),
            "bread" | "breadbin" => Some(Self::from_preset(LookPreset::Breadbin)),
            _ => None,
        }
    }

    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("SIDV_LOOK_FILE") {
            return PathBuf::from(p);
        }
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        base.join("SIDVicious").join("look.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path()).unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let mut cfg: Self = serde_json::from_slice(&bytes).ok()?;
        cfg.clamp();
        Some(cfg)
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, text);
        }
    }

    pub fn clamp(&mut self) {
        self.chassis_hue = self.chassis_hue.rem_euclid(360.0);
        self.chassis_sat = self.chassis_sat.clamp(0.0, 1.0);
        self.chassis_bright = self.chassis_bright.clamp(-0.25, 0.25);
        self.accent_shift = self.accent_shift.clamp(-180.0, 180.0);
        self.accent_vibrance = self.accent_vibrance.clamp(0.4, 1.3);
        self.scanlines = self.scanlines.clamp(0.0, 1.0);
        self.hatch = self.hatch.clamp(0.0, 1.0);
    }

    pub fn palette(&self) -> Palette {
        let h = self.chassis_hue.rem_euclid(360.0);
        let s = self.chassis_sat.clamp(0.0, 1.0);
        let b = self.chassis_bright.clamp(-0.25, 0.25);
        let sh = self.accent_shift;
        let vib = self.accent_vibrance.clamp(0.4, 1.3);
        let hatch = self.hatch.clamp(0.0, 1.0);
        let scan = self.scanlines.clamp(0.0, 1.0);

        // Chassis tones derived smoothly from (h, s, b).
        let ch = |sat_k: f32, val: f32| hsv(h, (s * sat_k).clamp(0.0, 0.95), (val + b * 0.45).clamp(0.02, 0.95));
        // Well has a subtle phosphor-green tint when warm breadbin hue is chosen.
        let well_h = if (10.0..=60.0).contains(&h) { 142.0 } else { h };
        let well_s = if (10.0..=60.0).contains(&h) { (s * 1.4).clamp(0.15, 0.45) } else { (s * 0.95).clamp(0.0, 0.9) };

        let ac = |base_h: f32, base_s: f32, base_v: f32| {
            hsv((base_h + sh).rem_euclid(360.0), (base_s * vib).clamp(0.15, 1.0), base_v.clamp(0.4, 1.0))
        };

        let cyan = ac(190.0, 0.68, 1.00);
        let mint = ac(145.0, 0.63, 0.94);

        Palette {
            bg_outer: ch(1.05, 0.06),
            panel_bg: ch(1.00, 0.12),
            panel_hatch: ch(1.00, 0.12 + 0.055 * hatch),
            hdr_bg: ch(1.00, 0.19),
            hdr_plaque: ch(0.95, 0.27),
            well_bg: hsv(well_h, well_s, (0.065 + b * 0.25).clamp(0.02, 0.24)),
            well_scan: hsv(well_h, well_s, (0.065 + b * 0.25 + 0.045 * scan).clamp(0.03, 0.30)),
            bevel_outer: hsv(h, (s * 0.8).clamp(0.0, 0.8), 0.03),
            bevel_hi: ch(0.75, 0.54),
            bevel_spec: ch(0.45, 0.78),
            bevel_mid: ch(0.90, 0.28),
            bevel_lo: ch(1.05, 0.08),
            btn_bg: ch(0.95, 0.24),
            btn_hi: ch(0.78, 0.46),
            btn_lo: ch(1.05, 0.10),
            btn_hover: ch(0.90, 0.33),
            tx_hi: hsv(h, (s * 0.14).clamp(0.0, 0.15), 0.98),
            tx_main: hsv(h, (s * 0.45).clamp(0.0, 0.32), 0.80),
            tx_dim: hsv(h, (s * 0.55).clamp(0.0, 0.42), 0.52),
            cyan,
            cyan_dim: dim_col(cyan, 0.36),
            mint,
            mint_dim: dim_col(mint, 0.34),
            osc: [
                ac(17.0, 0.68, 1.00),
                mint,
                cyan,
            ],
            filter: ac(276.0, 0.52, 1.00),
            env: ac(44.0, 0.70, 1.00),
            lfo: [
                ac(50.0, 0.70, 1.00),
                ac(174.0, 0.68, 0.94),
                ac(328.0, 0.60, 1.00),
                ac(94.0, 0.66, 0.94),
            ],
            chip_6581: ac(29.0, 0.74, 1.00),
            chip_8580: ac(200.0, 0.68, 1.00),
            fantasy: ac(292.0, 0.60, 1.00),
            err: ac(353.0, 0.68, 1.00),
            term: ac(140.0, 0.62, 0.95),
            key_w: hsv(h, (s * 0.20).clamp(0.0, 0.18), 0.87),
            key_w_sh: hsv(h, (s * 0.32).clamp(0.0, 0.26), 0.64),
            key_b: ch(0.95, 0.12),
            scanlines: scan,
            hatch,
        }
    }
}

/// Complete resolved 16-bit console palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub bg_outer: Color32,
    pub panel_bg: Color32,
    pub panel_hatch: Color32,
    pub hdr_bg: Color32,
    pub hdr_plaque: Color32,
    pub well_bg: Color32,
    pub well_scan: Color32,
    pub bevel_outer: Color32,
    pub bevel_hi: Color32,
    pub bevel_spec: Color32,
    pub bevel_mid: Color32,
    pub bevel_lo: Color32,
    pub btn_bg: Color32,
    pub btn_hi: Color32,
    pub btn_lo: Color32,
    pub btn_hover: Color32,
    pub tx_hi: Color32,
    pub tx_main: Color32,
    pub tx_dim: Color32,
    pub cyan: Color32,
    pub cyan_dim: Color32,
    pub mint: Color32,
    pub mint_dim: Color32,
    pub osc: [Color32; 3],
    pub filter: Color32,
    pub env: Color32,
    pub lfo: [Color32; 4],
    pub chip_6581: Color32,
    pub chip_8580: Color32,
    pub fantasy: Color32,
    pub err: Color32,
    pub term: Color32,
    pub key_w: Color32,
    pub key_w_sh: Color32,
    pub key_b: Color32,
    pub scanlines: f32,
    pub hatch: f32,
}

impl Default for Palette {
    fn default() -> Self {
        LookConfig::default().palette()
    }
}

pub fn hsv(h_deg: f32, s: f32, v: f32) -> Color32 {
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r1, g1, b1) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    Color32::from_rgb(
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

pub fn dim_col(c: Color32, k: f32) -> Color32 {
    Color32::from_rgb(
        (f32::from(c.r()) * k) as u8,
        (f32::from(c.g()) * k) as u8,
        (f32::from(c.b()) * k) as u8,
    )
}

pub fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

// ---- Context-stored live Palette, Hover status & GPU Texture Atlases ----

fn pal_id() -> egui::Id {
    egui::Id::new("sidv_px_palette")
}

fn hover_id() -> egui::Id {
    egui::Id::new("sidv_px_hover_msg")
}

fn assets_id() -> egui::Id {
    egui::Id::new("sidv_px_assets")
}

/// Publish the current frame's resolved palette and reset the per-frame hover message.
pub fn begin_frame(ctx: &egui::Context, look: &LookConfig) -> Palette {
    let pal = look.palette();
    ctx.data_mut(|d| {
        d.insert_temp(pal_id(), pal);
        d.insert_temp(hover_id(), String::new());
    });
    ensure_assets(ctx, pal);
    apply_egui_visuals(ctx, pal);
    pal
}

/// Current frame's active palette (falls back to default if called outside UI).
pub fn palette(ctx: &egui::Context) -> Palette {
    ctx.data(|d| d.get_temp(pal_id()).unwrap_or_default())
}

/// Publish a live status hint to the bottom-right green phosphor `MSG>` console.
pub fn set_hover_msg(ctx: &egui::Context, msg: impl Into<String>) {
    let s = msg.into();
    ctx.data_mut(|d| d.insert_temp(hover_id(), s));
}

/// Read the current frame's `MSG>` hover message (empty if nothing hovered).
pub fn hover_msg(ctx: &egui::Context) -> String {
    ctx.data(|d| d.get_temp(hover_id()).unwrap_or_default())
}

/// Apply crisp zero-radius 16-bit styling to native egui chrome (popups, menus, TextEdits).
pub fn apply_egui_visuals(ctx: &egui::Context, p: Palette) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(4.0, 3.0);
    style.spacing.button_padding = Vec2::new(4.0, 1.0);
    style.spacing.window_margin = egui::Margin::same(4);
    style.spacing.interact_size.y = 14.0;
    style.override_font_id = Some(egui::FontId::monospace(10.0));
    style.visuals = egui::Visuals::dark();
    let v = &mut style.visuals;
    v.panel_fill = p.bg_outer;
    v.window_fill = p.panel_bg;
    v.window_stroke = Stroke::new(1.0, p.bevel_hi);
    v.window_corner_radius = egui::CornerRadius::ZERO;
    v.window_shadow = egui::epaint::Shadow {
        offset: [3, 3],
        blur: 0,
        spread: 0,
        color: Color32::from_black_alpha(180),
    };
    v.menu_corner_radius = egui::CornerRadius::ZERO;
    v.popup_shadow = v.window_shadow;
    v.extreme_bg_color = p.well_bg;
    v.faint_bg_color = p.hdr_bg;
    v.override_text_color = Some(p.tx_hi);
    v.selection.bg_fill = p.cyan_dim;
    v.selection.stroke = Stroke::new(1.0, p.cyan);

    let set_w = |w: &mut egui::style::WidgetVisuals, bg: Color32, fg: Color32, stroke: Color32| {
        w.bg_fill = bg;
        w.weak_bg_fill = bg;
        w.bg_stroke = Stroke::new(1.0, stroke);
        w.fg_stroke = Stroke::new(1.0, fg);
        w.corner_radius = egui::CornerRadius::ZERO;
        w.expansion = 0.0;
    };
    set_w(&mut v.widgets.noninteractive, p.panel_bg, p.tx_main, p.bevel_mid);
    set_w(&mut v.widgets.inactive, p.btn_bg, p.tx_main, p.btn_hi);
    set_w(&mut v.widgets.hovered, p.btn_hover, p.tx_hi, p.cyan);
    set_w(&mut v.widgets.active, p.cyan, p.bevel_outer, p.tx_hi);
    set_w(&mut v.widgets.open, p.hdr_plaque, p.tx_hi, p.cyan);

    ctx.set_style(style);
}

// ---- Nearest-neighbor GPU Bitmap Font Atlas & Hatch Tile ----

#[derive(Clone)]
struct PixelAssets {
    font5: TextureHandle,
    font4: TextureHandle,
    hatch: TextureHandle,
    hatch_colors: (Color32, Color32),
}

const FONT5_CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 .,:;-+/\\*%()[]><=#&?!$_|·▶▾■★⌖×Ω◀";
const FONT4_CHARS: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 .:-+/%&><()·×#▶▾Ω*$=[★⌖]◀";

fn ensure_assets(ctx: &egui::Context, p: Palette) {
    let existing: Option<PixelAssets> = ctx.data(|d| d.get_temp(assets_id()));
    let need_init = existing.is_none();
    let need_hatch = existing.as_ref().is_none_or(|a| a.hatch_colors != (p.panel_bg, p.panel_hatch));
    if !need_init && !need_hatch {
        return;
    }
    let hatch_img = build_hatch_image(p.panel_bg, p.panel_hatch);
    let hatch = ctx.load_texture("sidv_px_hatch", hatch_img, TextureOptions::NEAREST_REPEAT);
    let assets = if let Some(mut old) = existing {
        old.hatch = hatch;
        old.hatch_colors = (p.panel_bg, p.panel_hatch);
        old
    } else {
        let f5 = ctx.load_texture("sidv_px_font5", build_font5_atlas(), TextureOptions::NEAREST);
        let f4 = ctx.load_texture("sidv_px_font4", build_font4_atlas(), TextureOptions::NEAREST);
        PixelAssets { font5: f5, font4: f4, hatch, hatch_colors: (p.panel_bg, p.panel_hatch) }
    };
    ctx.data_mut(|d| d.insert_temp(assets_id(), assets));
}

fn build_hatch_image(bg: Color32, fg: Color32) -> ColorImage {
    let mut pixels = vec![bg; 16];
    for i in 0..4 {
        pixels[i * 4 + i] = fg;
    }
    ColorImage { size: [4, 4], pixels }
}

fn glyph5(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b01000],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        ';' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b01000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        '*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '>' => [0b10000, 0b01000, 0b00100, 0b00010, 0b00100, 0b01000, 0b10000],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '#' => [0b01010, 0b01010, 0b11111, 0b01010, 0b11111, 0b01010, 0b01010],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '$' => [0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '·' => [0b00000, 0b00000, 0b00000, 0b00100, 0b00000, 0b00000, 0b00000],
        '▶' => [0b10000, 0b11000, 0b11100, 0b11110, 0b11100, 0b11000, 0b10000],
        '◀' => [0b00001, 0b00011, 0b00111, 0b01111, 0b00111, 0b00011, 0b00001],
        '▾' => [0b00000, 0b00000, 0b11111, 0b01110, 0b00100, 0b00000, 0b00000],
        '■' => [0b00000, 0b01110, 0b01110, 0b01110, 0b01110, 0b01110, 0b00000],
        '★' => [0b00100, 0b00100, 0b11111, 0b01110, 0b01110, 0b10101, 0b10001],
        '⌖' => [0b00100, 0b01110, 0b10101, 0b11011, 0b10101, 0b01110, 0b00100],
        '×' => [0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b00000],
        'Ω' => [0b01110, 0b10001, 0b10001, 0b10001, 0b01010, 0b01010, 0b11011],
        _ => [0; 7],
    }
}

fn glyph4(ch: char) -> [u8; 5] {
    match ch {
        'A' => [0b0110, 0b1001, 0b1111, 0b1001, 0b1001],
        'B' => [0b1110, 0b1001, 0b1110, 0b1001, 0b1110],
        'C' => [0b0111, 0b1000, 0b1000, 0b1000, 0b0111],
        'D' => [0b1110, 0b1001, 0b1001, 0b1001, 0b1110],
        'E' => [0b1111, 0b1000, 0b1110, 0b1000, 0b1111],
        'F' => [0b1111, 0b1000, 0b1110, 0b1000, 0b1000],
        'G' => [0b0111, 0b1000, 0b1011, 0b1001, 0b0111],
        'H' => [0b1001, 0b1001, 0b1111, 0b1001, 0b1001],
        'I' => [0b1110, 0b0100, 0b0100, 0b0100, 0b1110],
        'J' => [0b0011, 0b0001, 0b0001, 0b1001, 0b0110],
        'K' => [0b1001, 0b1010, 0b1100, 0b1010, 0b1001],
        'L' => [0b1000, 0b1000, 0b1000, 0b1000, 0b1111],
        'M' => [0b1001, 0b1111, 0b1001, 0b1001, 0b1001],
        'N' => [0b1001, 0b1101, 0b1011, 0b1001, 0b1001],
        'O' => [0b0110, 0b1001, 0b1001, 0b1001, 0b0110],
        'P' => [0b1110, 0b1001, 0b1110, 0b1000, 0b1000],
        'Q' => [0b0110, 0b1001, 0b1001, 0b1010, 0b0101],
        'R' => [0b1110, 0b1001, 0b1110, 0b1010, 0b1001],
        'S' => [0b0111, 0b1000, 0b0110, 0b0001, 0b1110],
        'T' => [0b1110, 0b0100, 0b0100, 0b0100, 0b0100],
        'U' => [0b1001, 0b1001, 0b1001, 0b1001, 0b0110],
        'V' => [0b1001, 0b1001, 0b1001, 0b0110, 0b0110],
        'W' => [0b1001, 0b1001, 0b1001, 0b1111, 0b1001],
        'X' => [0b1001, 0b0110, 0b0110, 0b0110, 0b1001],
        'Y' => [0b1001, 0b1001, 0b0110, 0b0100, 0b0100],
        'Z' => [0b1111, 0b0010, 0b0100, 0b1000, 0b1111],
        '0' => [0b0110, 0b1011, 0b1101, 0b1001, 0b0110],
        '1' => [0b0100, 0b1100, 0b0100, 0b0100, 0b1110],
        '2' => [0b1110, 0b0001, 0b0110, 0b1000, 0b1111],
        '3' => [0b1110, 0b0001, 0b0110, 0b0001, 0b1110],
        '4' => [0b1001, 0b1001, 0b1111, 0b0001, 0b0001],
        '5' => [0b1111, 0b1000, 0b1110, 0b0001, 0b1110],
        '6' => [0b0111, 0b1000, 0b1110, 0b1001, 0b0110],
        '7' => [0b1111, 0b0001, 0b0010, 0b0100, 0b0100],
        '8' => [0b0110, 0b1001, 0b0110, 0b1001, 0b0110],
        '9' => [0b0110, 0b1001, 0b0111, 0b0001, 0b1110],
        '.' => [0b0000, 0b0000, 0b0000, 0b0000, 0b0100],
        ':' => [0b0000, 0b0100, 0b0000, 0b0100, 0b0000],
        '-' => [0b0000, 0b0000, 0b1110, 0b0000, 0b0000],
        '+' => [0b0000, 0b0100, 0b1110, 0b0100, 0b0000],
        '/' => [0b0001, 0b0010, 0b0100, 0b1000, 0b0000],
        '%' => [0b1001, 0b0010, 0b0100, 0b1001, 0b0000],
        '&' => [0b0100, 0b1010, 0b0100, 0b1010, 0b0101],
        '>' => [0b1000, 0b0100, 0b0010, 0b0100, 0b1000],
        '<' => [0b0010, 0b0100, 0b1000, 0b0100, 0b0010],
        '(' => [0b0010, 0b0100, 0b0100, 0b0100, 0b0010],
        ')' => [0b0100, 0b0010, 0b0010, 0b0010, 0b0100],
        '·' => [0b0000, 0b0000, 0b0100, 0b0000, 0b0000],
        '×' => [0b0000, 0b1010, 0b0100, 0b1010, 0b0000],
        '#' => [0b0101, 0b1111, 0b0101, 0b1111, 0b0101],
        '▶' => [0b1000, 0b1100, 0b1110, 0b1100, 0b1000],
        '◀' => [0b0010, 0b0110, 0b1110, 0b0110, 0b0010],
        '▾' => [0b0000, 0b1111, 0b0110, 0b0000, 0b0000],
        'Ω' => [0b0110, 0b1001, 0b1001, 0b0110, 0b1001],
        '*' => [0b1010, 0b0100, 0b1110, 0b0100, 0b1010],
        '$' => [0b0111, 0b1000, 0b0110, 0b0001, 0b1110],
        '=' => [0b0000, 0b1111, 0b0000, 0b1111, 0b0000],
        '[' => [0b1100, 0b1000, 0b1000, 0b1000, 0b1100],
        ']' => [0b0110, 0b0010, 0b0010, 0b0010, 0b0110],
        '★' => [0b0100, 0b1110, 0b0100, 0b1010, 0b0000],
        '⌖' => [0b0100, 0b1110, 0b1010, 0b1110, 0b0100],
        _ => [0; 5],
    }
}

fn build_font5_atlas() -> ColorImage {
    let count = FONT5_CHARS.chars().count();
    let w = count * 6;
    let h = 8;
    let mut pixels = vec![Color32::TRANSPARENT; w * h];
    for (idx, ch) in FONT5_CHARS.chars().enumerate() {
        let g = glyph5(ch);
        for (r, &bits) in g.iter().enumerate() {
            for c in 0..5 {
                if (bits >> (4 - c)) & 1 != 0 {
                    pixels[r * w + idx * 6 + c] = Color32::WHITE;
                }
            }
        }
    }
    ColorImage { size: [w, h], pixels }
}

fn build_font4_atlas() -> ColorImage {
    let count = FONT4_CHARS.chars().count();
    let w = count * 5;
    let h = 6;
    let mut pixels = vec![Color32::TRANSPARENT; w * h];
    for (idx, ch) in FONT4_CHARS.chars().enumerate() {
        let g = glyph4(ch);
        for (r, &bits) in g.iter().enumerate() {
            for c in 0..4 {
                if (bits >> (3 - c)) & 1 != 0 {
                    pixels[r * w + idx * 5 + c] = Color32::WHITE;
                }
            }
        }
    }
    ColorImage { size: [w, h], pixels }
}

fn char_index(table: &str, ch: char) -> usize {
    let up = ch.to_ascii_uppercase();
    table.chars().position(|c| c == up).unwrap_or_else(|| table.chars().position(|c| c == ' ').unwrap_or(0))
}

/// Width in virtual pixels of `text` rendered in bitmap font `size` (`4` or `5`).
pub fn text_width(text: &str, size: u8) -> f32 {
    let n = text.chars().count();
    if n == 0 {
        return 0.0;
    }
    let adv = if size <= 4 { 5.0 } else { 6.0 };
    n as f32 * adv - 1.0
}

/// Draw crisp zero-anti-aliased bitmap pixel text at integer coordinates `pos`.
pub fn draw_text(painter: &egui::Painter, pos: Pos2, text: &str, color: Color32, size: u8, shadow: bool) {
    let Some(assets) = painter.ctx().data(|d| d.get_temp::<PixelAssets>(assets_id())) else {
        return;
    };
    let small = size <= 4;
    let (tex, table, cell_w, cell_h) = if small {
        (&assets.font4, FONT4_CHARS, 5.0_f32, 6.0_f32)
    } else {
        (&assets.font5, FONT5_CHARS, 6.0_f32, 8.0_f32)
    };
    let count = table.chars().count() as f32;
    let x0 = pos.x.round();
    let y0 = pos.y.round();

    let emit_pass = |dx: f32, dy: f32, col: Color32| {
        let mut mesh = egui::Mesh::with_texture(tex.id());
        let mut cx = x0 + dx;
        for ch in text.chars() {
            if ch != ' ' {
                let idx = char_index(table, ch) as f32;
                let u0 = idx / count;
                let u1 = (idx + 1.0) / count;
                let rect = Rect::from_min_size(Pos2::new(cx, y0 + dy), Vec2::new(cell_w, cell_h));
                let uv = Rect::from_min_max(Pos2::new(u0, 0.0), Pos2::new(u1, 1.0));
                mesh.add_rect_with_uv(rect, uv, col);
            }
            cx += cell_w;
        }
        if !mesh.is_empty() {
            painter.add(egui::Shape::mesh(mesh));
        }
    };

    if shadow {
        emit_pass(1.0, 1.0, Color32::from_rgb(4, 7, 10));
    }
    emit_pass(0.0, 0.0, color);
}

/// Draw bitmap pixel text horizontally centered on `cx`, top at `y`.
pub fn draw_text_center(painter: &egui::Painter, cx: f32, y: f32, text: &str, color: Color32, size: u8, shadow: bool) {
    let w = text_width(text, size);
    draw_text(painter, Pos2::new((cx - w * 0.5).round(), y.round()), text, color, size, shadow);
}

/// Fill `rect` with the baked diagonal 4×4 pixel hatch tile.
pub fn fill_hatch(painter: &egui::Painter, rect: Rect) {
    let Some(assets) = painter.ctx().data(|d| d.get_temp::<PixelAssets>(assets_id())) else {
        painter.rect_filled(rect, 0.0, palette(painter.ctx()).panel_bg);
        return;
    };
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(rect.width() / 4.0, rect.height() / 4.0));
    let mut mesh = egui::Mesh::with_texture(assets.hatch.id());
    mesh.add_rect_with_uv(rect, uv, Color32::WHITE);
    painter.add(egui::Shape::mesh(mesh));
}

/// Crisp integer rectangle helper.
pub fn px_rect(painter: &egui::Painter, x: f32, y: f32, w: f32, h: f32, color: Color32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = Rect::from_min_size(Pos2::new(x.round(), y.round()), Vec2::new(w.round(), h.round()));
    painter.rect_filled(r, 0.0, color);
}

/// Draw a chiseled 16-bit metallic panel frame with diagonal hatch interior,
/// embossed title plaque, and glowing `////` hazard stripes.
pub fn draw_panel_frame(painter: &egui::Painter, rect: Rect, title: Option<&str>, accent: Color32, stripes: usize, p: Palette) {
    let x = rect.min.x.round();
    let y = rect.min.y.round();
    let w = rect.width().round();
    let h = rect.height().round();

    // Outer 1px black pixel seam + 3D metallic bevel.
    px_rect(painter, x, y, w, h, p.bevel_outer);
    px_rect(painter, x + 1.0, y + 1.0, w - 2.0, 1.0, p.bevel_hi);
    px_rect(painter, x + 1.0, y + 1.0, 1.0, h - 2.0, p.bevel_hi);
    px_rect(painter, x + 1.0, y + h - 2.0, w - 2.0, 1.0, p.bevel_lo);
    px_rect(painter, x + w - 2.0, y + 1.0, 1.0, h - 2.0, p.bevel_lo);
    px_rect(painter, x + 1.0, y + 1.0, 2.0, 1.0, p.bevel_spec);
    px_rect(painter, x + 1.0, y + 1.0, 1.0, 2.0, p.bevel_spec);

    fill_hatch(painter, Rect::from_min_size(Pos2::new(x + 2.0, y + 2.0), Vec2::new((w - 4.0).max(0.0), (h - 4.0).max(0.0))));

    if let Some(title) = title {
        let hh = 14.0;
        px_rect(painter, x + 2.0, y + 2.0, w - 4.0, hh, p.hdr_bg);
        px_rect(painter, x + 2.0, y + 2.0 + hh, w - 4.0, 1.0, p.bevel_outer);
        px_rect(painter, x + 2.0, y + 3.0 + hh, w - 4.0, 1.0, p.bevel_mid);

        let tw = (text_width(title, 5) + 10.0).min((w - 16.0).max(20.0));
        px_rect(painter, x + 4.0, y + 3.0, tw, 12.0, p.hdr_plaque);
        px_rect(painter, x + 4.0, y + 3.0, tw, 1.0, p.bevel_hi);
        px_rect(painter, x + 4.0, y + 3.0, 1.0, 12.0, p.bevel_hi);
        px_rect(painter, x + 4.0, y + 14.0, tw, 1.0, p.bevel_lo);
        px_rect(painter, x + 4.0, y + 3.0, 2.0, 12.0, accent);
        draw_text(painter, Pos2::new(x + 9.0, y + 6.0), title, p.tx_hi, 5, true);

        // Angled phosphor `////` hash stripes.
        let hx = x + 6.0 + tw;
        for s in 0..stripes {
            let sx = hx + s as f32 * 6.0;
            if sx + 6.0 > x + w - 30.0 {
                break;
            }
            for r in 0..6 {
                px_rect(painter, sx + (5 - r) as f32, y + 6.0 + r as f32, 2.0, 1.0, accent);
            }
        }
    }

    // Bottom corner pixel rivets.
    px_rect(painter, x + 3.0, y + h - 4.0, 1.0, 1.0, p.bevel_hi);
    px_rect(painter, x + w - 4.0, y + h - 4.0, 1.0, 1.0, p.bevel_hi);
}

/// Draw a recessed dark CRT well with optional horizontal pixel scanlines.
pub fn draw_well(painter: &egui::Painter, rect: Rect, scanlines: bool, border: Option<Color32>, p: Palette) {
    let x = rect.min.x.round();
    let y = rect.min.y.round();
    let w = rect.width().round();
    let h = rect.height().round();

    px_rect(painter, x, y, w, h, border.unwrap_or(p.bevel_outer));
    px_rect(painter, x + 1.0, y + 1.0, w - 2.0, 1.0, p.bevel_lo);
    px_rect(painter, x + 1.0, y + 1.0, 1.0, h - 2.0, p.bevel_lo);
    px_rect(painter, x + 1.0, y + h - 1.0, w - 1.0, 1.0, p.bevel_mid);
    px_rect(painter, x + w - 1.0, y + 1.0, 1.0, h - 1.0, p.bevel_mid);
    px_rect(painter, x + 1.0, y + 1.0, (w - 2.0).max(0.0), (h - 2.0).max(0.0), p.well_bg);

    if scanlines && p.scanlines > 0.02 {
        let mut sy = y + 2.0;
        while sy < y + h - 2.0 {
            px_rect(painter, x + 1.0, sy, (w - 2.0).max(0.0), 1.0, p.well_scan);
            sy += 2.0;
        }
    }
}

/// Pixel-art UI & waveform sprites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sprite {
    Tri,
    Saw,
    Pulse,
    Mix,
    Noise,
    Disk,
    Target,
    Remove,
}

pub fn draw_sprite(painter: &egui::Painter, sprite: Sprite, pos: Pos2, color: Color32, shadow: bool) {
    let rows: &[&str] = match sprite {
        Sprite::Tri => &["000010000", "000101000", "001000100", "010000010", "100000001"],
        Sprite::Saw => &["000000010", "000001110", "000110010", "011000010", "100000010"],
        Sprite::Pulse => &["011110000", "010010000", "010010000", "010010000", "010011110"],
        Sprite::Mix => &["011100010", "010101110", "010110010", "010000010", "100000010"],
        Sprite::Noise => &["001001000", "100010010", "010100101", "000010000", "010001010"],
        Sprite::Disk => &["11111110", "10111101", "10111101", "10000001", "10111101", "10100101", "10100101", "11111111"],
        Sprite::Target => &["0001000", "0011100", "0101010", "1110111", "0101010", "0011100", "0001000"],
        Sprite::Remove => &["1000001", "0100010", "0010100", "0001000", "0010100", "0100010", "1000001"],
    };
    let x0 = pos.x.round();
    let y0 = pos.y.round();
    if shadow {
        let sh = Color32::from_rgb(4, 7, 10);
        for (r, row) in rows.iter().enumerate() {
            for (c, b) in row.bytes().enumerate() {
                if b == b'1' {
                    px_rect(painter, x0 + c as f32 + 1.0, y0 + r as f32 + 1.0, 1.0, 1.0, sh);
                }
            }
        }
    }
    for (r, row) in rows.iter().enumerate() {
        for (c, b) in row.bytes().enumerate() {
            if b == b'1' {
                px_rect(painter, x0 + c as f32, y0 + r as f32, 1.0, 1.0, color);
            }
        }
    }
}

pub const fn sprite_size(sprite: Sprite) -> Vec2 {
    match sprite {
        Sprite::Tri | Sprite::Saw | Sprite::Pulse | Sprite::Mix | Sprite::Noise => Vec2::new(9.0, 5.0),
        Sprite::Disk => Vec2::new(8.0, 8.0),
        Sprite::Target | Sprite::Remove => Vec2::new(7.0, 7.0),
    }
}

/// Commodore 5-stripe rainbow pixel badge (12×14 px).
pub fn draw_c64_badge(painter: &egui::Painter, pos: Pos2, p: Palette) {
    let x = pos.x.round();
    let y = pos.y.round();
    px_rect(painter, x, y, 12.0, 14.0, p.bevel_outer);
    const BANDS: [Color32; 5] = [
        Color32::from_rgb(238, 72, 72),
        Color32::from_rgb(245, 152, 54),
        Color32::from_rgb(248, 220, 72),
        Color32::from_rgb(88, 216, 104),
        Color32::from_rgb(76, 162, 248),
    ];
    for (i, c) in BANDS.iter().enumerate() {
        px_rect(painter, x + 1.0, y + 1.0 + i as f32 * 2.0, 10.0, 2.0, *c);
    }
    px_rect(painter, x + 1.0, y + 11.0, 10.0, 2.0, p.bevel_mid);
}

/// Pixel-art DIP-28 `MOS 6581` / `8580` IC graphic (54×28 px).
pub fn draw_sid_chip(painter: &egui::Painter, pos: Pos2, is_6581: bool, fantasy: bool, p: Palette) {
    let x = pos.x.round();
    let y = pos.y.round();
    px_rect(painter, x, y, 54.0, 28.0, p.bevel_outer);
    px_rect(painter, x + 1.0, y + 1.0, 52.0, 26.0, Color32::from_rgb(12, 28, 22));
    px_rect(painter, x + 3.0, y + 3.0, 48.0, 1.0, Color32::from_rgb(26, 59, 46));
    px_rect(painter, x + 3.0, y + 24.0, 48.0, 1.0, Color32::from_rgb(26, 59, 46));
    let pin = Color32::from_rgb(184, 204, 216);
    for i in 0..12 {
        let px = x + 6.0 + (i * 3 + i / 4) as f32;
        px_rect(painter, px, y + 3.0, 2.0, 3.0, pin);
        px_rect(painter, px, y + 22.0, 2.0, 3.0, pin);
    }
    px_rect(painter, x + 4.0, y + 6.0, 46.0, 16.0, Color32::from_rgb(5, 7, 9));
    px_rect(painter, x + 5.0, y + 7.0, 44.0, 14.0, Color32::from_rgb(27, 29, 34));
    px_rect(painter, x + 5.0, y + 7.0, 44.0, 1.0, Color32::from_rgb(59, 64, 74));
    px_rect(painter, x + 5.0, y + 20.0, 44.0, 1.0, Color32::from_rgb(14, 16, 20));
    px_rect(painter, x + 5.0, y + 12.0, 3.0, 4.0, Color32::from_rgb(12, 13, 16));
    px_rect(painter, x + 8.0, y + 12.0, 1.0, 4.0, Color32::from_rgb(54, 59, 69));

    let col = if fantasy {
        p.fantasy
    } else if is_6581 {
        p.chip_6581
    } else {
        p.chip_8580
    };
    draw_text(painter, Pos2::new(x + 11.0, y + 9.0), if is_6581 { "MOS 6581" } else { "MOS 8580" }, col, 4, false);
    draw_text(painter, Pos2::new(x + 11.0, y + 15.0), if fantasy { "FNT-CLN" } else if is_6581 { "R4 · 84" } else { "R5 · 87" }, p.tx_dim, 4, false);
}

/// 7-segment pixel LCD readout (`120.0`, `01.1`, etc.; 13px tall).
pub fn draw_7seg(painter: &egui::Painter, pos: Pos2, text: &str, on_col: Color32, off_col: Color32) {
    let mut cx = pos.x.round();
    let y = pos.y.round();
    for ch in text.chars() {
        if ch == '.' || ch == ':' {
            if ch == ':' {
                px_rect(painter, cx + 1.0, y + 3.0, 2.0, 2.0, on_col);
                px_rect(painter, cx + 1.0, y + 8.0, 2.0, 2.0, on_col);
            } else {
                px_rect(painter, cx + 1.0, y + 11.0, 2.0, 2.0, on_col);
            }
            cx += 5.0;
            continue;
        }
        let m: u8 = match ch {
            '0' => 0b111_1110,
            '1' => 0b011_0000,
            '2' => 0b110_1101,
            '3' => 0b111_1001,
            '4' => 0b011_0011,
            '5' => 0b101_1011,
            '6' => 0b101_1111,
            '7' => 0b111_0000,
            '8' => 0b111_1111,
            '9' => 0b111_1011,
            '-' => 0b000_0001,
            _ => 0,
        };
        let seg = |bit: u8, rx: f32, ry: f32, rw: f32, rh: f32| {
            px_rect(painter, cx + rx, y + ry, rw, rh, if m & bit != 0 { on_col } else { off_col });
        };
        seg(0b100_0000, 1.0, 0.0, 5.0, 2.0);
        seg(0b010_0000, 6.0, 1.0, 2.0, 5.0);
        seg(0b001_0000, 6.0, 7.0, 2.0, 5.0);
        seg(0b000_1000, 1.0, 11.0, 5.0, 2.0);
        seg(0b000_0100, 0.0, 7.0, 2.0, 5.0);
        seg(0b000_0010, 0.0, 1.0, 2.0, 5.0);
        seg(0b000_0001, 1.0, 6.0, 5.0, 2.0);
        cx += 10.0;
    }
}
