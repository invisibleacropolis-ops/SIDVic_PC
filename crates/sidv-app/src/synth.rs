//! The synth: a live rack of SIDs, each driven by the SIDVicious OS firmware
//! (`sidv_fw::os`), rendered in a 16-bit pixel-art console layout (Layout C)
//! tailored to fit 1080p at exact 2× integer pixel scaling.

use std::collections::HashSet;

use eframe::egui::{self, Color32, Pos2, Rect, Sense, Vec2};
use sidv_c64::VideoStandard;
use sidv_core::circuit::{Circuit, WaveMixer};
use sidv_core::{AdsrMode, Board, BusLeakage, ChipConfig, ChipModel, FilterModel, OpAmpMode};
use sidv_fw::midi::{Event, Source};
use sidv_fw::os::Patch;
use sidv_fw::os::curves;
use sidv_fw::os::patch::{CtrlDest, CtrlSource, LfoShape, Wave};
use sidv_fw::os::rack::{Layout, MAX_PATCHES, Slot};
use sidv_fw::os::sync::{DIVISIONS, Division, SyncMode};
use sidv_fw::param::ParamId;

use crate::engine::{EngineCommand, MAX_RACK, Rack, Snapshot};
use crate::pixel::{self, Palette, Sprite};
use crate::theme::{
    self, caption, fader_u8, hslider_f32, hslider_u8, knob, knob_u8, lfo_pick, px_btn,
    px_btn_colored, px_label, px_panel, px_sprite_btn, px_toggle, px_well,
};

/// Chip model choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelChoice {
    Ekv6581,
    Spline6581,
    M8580,
    Spline8580,
}

impl ModelChoice {
    pub(crate) const ALL: [ModelChoice; 4] = [ModelChoice::Ekv6581, ModelChoice::Spline6581, ModelChoice::M8580, ModelChoice::Spline8580];

    pub(crate) fn label(self) -> &'static str {
        match self {
            ModelChoice::Ekv6581 => "6581 (EKV filter)",
            ModelChoice::Spline6581 => "6581 (spline filter)",
            ModelChoice::M8580 => "8580",
            ModelChoice::Spline8580 => "8580 (old residfp filter)",
        }
    }

    /// Whether the filter bias setting applies (6581 EKV only).
    pub(crate) fn has_bias(self) -> bool {
        self == ModelChoice::Ekv6581
    }

    pub(crate) fn is_6581(self) -> bool {
        matches!(self, ModelChoice::Ekv6581 | ModelChoice::Spline6581)
    }

    /// The physical filter model (circuit mods apply).
    pub(crate) fn is_physical(self) -> bool {
        matches!(self, ModelChoice::Ekv6581 | ModelChoice::M8580)
    }

    fn from_parts(is_6581: bool, physical: bool) -> Self {
        match (is_6581, physical) {
            (true, true) => ModelChoice::Ekv6581,
            (true, false) => ModelChoice::Spline6581,
            (false, true) => ModelChoice::M8580,
            (false, false) => ModelChoice::Spline8580,
        }
    }
}

/// The colour of a chip model.
pub fn chip_colour(m: ModelChoice) -> Color32 {
    if m.is_6581() { theme::CHIP_6581 } else { theme::CHIP_8580 }
}

pub fn chip_colour_pal(m: ModelChoice, p: Palette) -> Color32 {
    if m.is_6581() { p.chip_6581 } else { p.chip_8580 }
}

/// One chip of the rack: model, its filter's chip-variation settings and its mods.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChipSlot {
    pub model: ModelChoice,
    /// Filter curve 0 (dark) .. 1 (bright); on the 6581 EKV the transistor gain (uCox).
    pub curve: f64,
    /// 6581 EKV cutoff DAC bias 0 .. 1 (0.5 stock).
    pub bias: f64,
    /// Component values of the physical filter (mods).
    pub circuit: Circuit,
    /// The component/load-based board output stage.
    pub board: sidv_core::Board,
    /// Waveform/envelope DAC ladders; `None`: the model's measured ladder.
    pub dac: Option<sidv_core::DacParams>,
    /// Independent envelope ladder; None selects the die's stock ladder.
    pub env_dac: Option<sidv_core::DacParams>,
    /// UI convenience only; the physical model always has two capacitors.
    pub link_caps: bool,
    /// Recorded generation recipe, with all resulting values also persisted.
    pub variation: sidv_core::variation::ComponentVariation,
    /// Stereo console pan `-1.0` (L) .. `0.0` (C) .. `+1.0` (R).
    pub pan: f64,
    /// Stereo console channel trim gain `0.0..=2.0` (1.0 = unity).
    pub gain: f64,
}

impl Default for ChipSlot {
    fn default() -> Self {
        Self {
            model: ModelChoice::Ekv6581,
            curve: 0.5,
            bias: 0.5,
            circuit: Circuit::default(),
            board: sidv_core::Board::STOCK,
            dac: None,
            env_dac: None,
            link_caps: true,
            variation: Default::default(),
            pan: 0.0,
            gain: 1.0,
        }
    }
}

impl ChipSlot {
    pub(crate) fn config(self) -> ChipConfig {
        let mut c = ChipConfig::new(self.chip_model());
        if !self.model.is_physical() {
            c.filter_model = FilterModel::Spline;
        }
        c.filter_curve = self.curve;
        c.filter_bias = self.bias;
        c.circuit = self.circuit;
        c.ext_filter = self.board;
        if let Some(dac) = self.dac {
            c.dac = dac;
        }
        if let Some(dac) = self.env_dac {
            c.env_dac = dac;
        }
        c
    }

    pub(crate) fn generate_variation(&mut self) -> Result<(), &'static str> {
        let cfg = self.config().with_stock_variation(self.variation)?;
        self.circuit = cfg.circuit;
        self.dac = Some(cfg.dac);
        self.env_dac = Some(cfg.env_dac);
        self.link_caps = false;
        Ok(())
    }

    /// True when the chip is configured in the Fantasy Clean modern circuit preset.
    pub fn is_fantasy_clean(&self) -> bool {
        self.circuit.adsr_mode == AdsrMode::Fantasy
            && self.circuit.bus_leakage == BusLeakage::ZeroDrift
            && self.circuit.dac_balanced
            && self.circuit.opamp_mode == OpAmpMode::Fantasy
    }

    /// Toggle the one-click Fantasy Clean modern studio circuit preset.
    pub fn set_fantasy_clean(&mut self, on: bool) {
        if on {
            self.circuit.adsr_mode = AdsrMode::Fantasy;
            self.circuit.bus_leakage = BusLeakage::ZeroDrift;
            self.circuit.dac_balanced = true;
            self.circuit.opamp_mode = OpAmpMode::Fantasy;
            self.circuit.mos6581.cutoff_dac = sidv_core::DacParams { r2r_ratio: 2.0, leakage: 0.0, terminated: true };
            self.board = Board::FANTASY_STUDIO;
        } else {
            self.circuit.adsr_mode = AdsrMode::Vintage;
            self.circuit.bus_leakage = BusLeakage::VintageCycles;
            self.circuit.dac_balanced = false;
            self.circuit.opamp_mode = OpAmpMode::Vintage;
            self.circuit.mos6581.cutoff_dac = sidv_core::DacParams::for_model(ChipModel::Mos6581);
            self.board = Board::STOCK;
        }
    }

    /// The model as a [`ChipModel`].
    pub(crate) fn chip_model(&self) -> ChipModel {
        if self.model.is_6581() { ChipModel::Mos6581 } else { ChipModel::Mos8580 }
    }

    /// (stock cap, cap, stock supply, supply) of the chip's model.
    fn cap_vdd(&self) -> (f64, f64, f64, f64) {
        use sidv_core::circuit::{Circuit6581, Circuit8580};
        let c = &self.circuit;
        if self.model.is_6581() {
            (Circuit6581::STOCK.cap, c.mos6581.cap, Circuit6581::STOCK.vdd, c.mos6581.vdd)
        } else {
            (Circuit8580::STOCK.cap, c.mos8580.cap, Circuit8580::STOCK.vdd, c.mos8580.vdd)
        }
    }

    /// The chip knobs in registry units (what modulation and MIDI move).
    pub fn knobs(&self) -> sidv_fw::param::ChipKnobs {
        let (stock_cap, cap, stock_vdd, vdd) = self.cap_vdd();
        sidv_fw::param::ChipKnobs {
            range: (10.0 * (stock_cap / cap).log2()).round() as i16,
            res_boost: (self.circuit.res_drive * 100.0).round() as i16,
            feedback: (self.circuit.ext_feedback * 100.0).round() as i16,
            wave_stack: self.circuit.wave_mixer == WaveMixer::Summed,
            voltage: ((vdd - stock_vdd) * 10.0).round() as i16,
            crush: self.dac.map_or(0, |d| (d.r2r_ratio * 100.0).round() as i16),
            clock: (12.0 * self.circuit.clock_bend.log2()).round() as i16,
        }
    }

    /// Set the circuit from chip knobs (registry units).
    pub fn set_knobs(&mut self, k: sidv_fw::param::ChipKnobs) {
        let (stock_cap, _, stock_vdd, _) = self.cap_vdd();
        let cap = stock_cap / 2f64.powf(f64::from(k.range) / 10.0);
        let vdd = stock_vdd + f64::from(k.voltage) / 10.0;
        if self.model.is_6581() {
            self.circuit.mos6581.cap2 *= cap / self.circuit.mos6581.cap;
            (self.circuit.mos6581.cap, self.circuit.mos6581.vdd) = (cap, vdd);
        } else {
            self.circuit.mos8580.cap2 *= cap / self.circuit.mos8580.cap;
            (self.circuit.mos8580.cap, self.circuit.mos8580.vdd) = (cap, vdd);
        }
        self.circuit.res_drive = f64::from(k.res_boost) / 100.0;
        self.circuit.ext_feedback = f64::from(k.feedback) / 100.0;
        self.circuit.wave_mixer = if k.wave_stack { WaveMixer::Summed } else { WaveMixer::Stock };
        let model = self.chip_model();
        self.dac = (k.crush >= 100).then(|| sidv_core::DacParams { r2r_ratio: f64::from(k.crush) / 100.0, ..sidv_core::DacParams::for_model(model) });
        if k.clock != (12.0 * self.circuit.clock_bend.log2()).round() as i16 {
            self.circuit.clock_bend = 2f64.powf(f64::from(k.clock) / 12.0);
        }
    }
}

/// 6581 filter capacitor (C10/C11) values found on real boards and mods.
pub(crate) const CAPS_6581: [(&str, f64); 3] = [("2200 pF (early boards)", 2200e-12), ("470 pF (stock)", 470e-12), ("330 pF (Galway mod)", 330e-12)];

/// 6581 EKV chip settings fitted to recordings of real chips (SOASC), see
/// tools/residfp-oracle: (name, curve, bias).
pub(crate) const PRESETS_6581: [(&str, f64, f64); 3] = [("Stock", 0.5, 0.5), ("Real R3", 0.75, 0.5), ("Real R4", 0.5, 0.2)];

/// Keyboard layout: two tracker-style rows, `Z`.. = base octave, `Q`.. = one up.
pub(crate) const KEYS: [(egui::Key, u8); 29] = {
    use egui::Key::*;
    [
        (Z, 0),
        (S, 1),
        (X, 2),
        (D, 3),
        (C, 4),
        (V, 5),
        (G, 6),
        (B, 7),
        (H, 8),
        (N, 9),
        (J, 10),
        (M, 11),
        (Comma, 12),
        (Q, 12),
        (Num2, 13),
        (W, 14),
        (Num3, 15),
        (E, 16),
        (R, 17),
        (Num5, 18),
        (T, 19),
        (Num6, 20),
        (Y, 21),
        (Num7, 22),
        (U, 23),
        (I, 24),
        (Num9, 25),
        (O, 26),
        (Num0, 27),
    ]
};

/// A sound to start from: pulse with PWM and a saw a fifth up, through a low-pass
/// opened by the filter envelope.
pub fn init_patch() -> Patch {
    let mut p = Patch::default();
    p.osc[0].wave = Wave::Pulse;
    p.osc[0].pwm_start = 40;
    p.osc[0].pwm_lfo = 0;
    p.osc[0].pwm_depth = 40;
    p.osc[1].wave = Wave::Saw;
    p.osc[1].transpose = 7;
    p.osc[1].detune = 6;
    p.osc[2].on = false;
    for o in &mut p.osc {
        (o.attack, o.decay, o.sustain, o.release) = (1, 8, 10, 7);
    }
    p.filter.cutoff = 36;
    p.filter.resonance = 9;
    p.filter.env_depth = 60;
    (p.filter.env_attack, p.filter.env_decay, p.filter.env_sustain, p.filter.env_release) = (4, 40, 30, 40);
    p.lfo[0].speed = 30;
    p.lfo[0].depth = 127;
    p
}

/// Center lower-bay view on the Synth page (defaults to live Mod Matrix).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModTab {
    #[default]
    Matrix,
    Envs,
}

/// State of every synth page.
pub struct Synth {
    /// Rejected rack construction; the current running rack is retained.
    pub configuration_error: Option<String>,
    pub chips: Vec<ChipSlot>,
    /// The sound of each patch slot (always `MAX_PATCHES`).
    pub patches: Vec<Patch>,
    /// Which chips and MIDI channel each patch has.
    pub layout: Layout,
    /// Each slot's patch name, where it was last saved (folder, or None: never), and
    /// the patch as saved (for the changed mark).
    pub names: Vec<String>,
    homes: Vec<Option<String>>,
    saved: Vec<Patch>,
    /// What the engine was last sent.
    sent: Vec<Patch>,
    sent_layout: Layout,
    pub video: VideoStandard,
    /// The patch the panels edit and the computer keyboard plays.
    pub slot: usize,
    /// The chip the Chip / Mods panel edits (one of the patch's chips).
    pub selected: usize,
    pub octave: u8,
    /// LFO shown in the LFO panel (0-3).
    pub lfo_page: usize,
    /// Mod envelope shown in the Envelopes panel (0-3).
    pub env_page: usize,
    /// Sub-tab per oscillator (`false` = PWM & VIB, `true` = ARP & TBL).
    pub osc_sub: [bool; 3],
    /// Center modulation panel mode (`Matrix` or `Envs`).
    pub mod_tab: ModTab,
    /// Whether the LFO `ADD / LACE / CTRL` submenu popover is open.
    pub lfo_mix_open: bool,
    /// The Tables page's cursor and state.
    pub tracker: crate::tables::Tracker,
    held: HashSet<egui::Key>,
    /// Note currently held on the clickable pixel piano keybed.
    mouse_note: Option<u8>,
    /// Notes held by keyboard or mouse keybed.
    sounding: Vec<u8>,
    pub mod_wheel: f32,
    pub pitch_bend: f32,
    /// MIDI Learn on the panels.
    pub learn: theme::Learn,
    /// Latest supply coverage requested; no per-edit threads or result channel.
    vdd_jobs: Vec<Option<sidv_core::VddPreparationKey>>,
}

/// What the patch bar asks of the app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchBarAction {
    None,
    Save,
    SaveAs,
    Browse,
}

/// What a page asks the app to do.
pub enum Action {
    None,
    /// (Re)build the rack and start it.
    StartRack(Box<Rack>),
    /// Show the Tables page at oscillator n.
    ShowTables(usize),
    /// Show the deep engineering Chip Lab page.
    ShowChipLab,
}

impl Default for Synth {
    fn default() -> Self {
        Self {
            configuration_error: None,
            chips: vec![ChipSlot::default()],
            patches: vec![init_patch(); MAX_PATCHES],
            layout: Layout::default(),
            names: vec!["INIT".to_string(); MAX_PATCHES],
            homes: vec![None; MAX_PATCHES],
            saved: vec![init_patch(); MAX_PATCHES],
            sent: vec![init_patch(); MAX_PATCHES],
            sent_layout: Layout::default(),
            video: VideoStandard::Pal,
            slot: 0,
            selected: 0,
            octave: 3,
            lfo_page: 0,
            env_page: 0,
            osc_sub: [false; 3],
            mod_tab: ModTab::Matrix,
            lfo_mix_open: false,
            tracker: crate::tables::Tracker::default(),
            held: HashSet::new(),
            mouse_note: None,
            sounding: Vec::new(),
            mod_wheel: 0.0,
            pitch_bend: 0.0,
            learn: theme::Learn::default(),
            vdd_jobs: vec![None; MAX_RACK],
        }
    }
}

impl Synth {
    pub(crate) fn clock(&self) -> u32 {
        self.video.clock_hz()
    }

    pub fn active_voices_count(&self) -> usize {
        self.sounding.len()
    }

    /// Resize the rack to `n` chips (1..=MAX_RACK); new chips copy the last chip's
    /// circuit and sound. Takes effect on the next rack build.
    pub fn set_chip_count(&mut self, n: usize) {
        let n = n.clamp(1, MAX_RACK);
        let before = self.chips.len();
        self.chips.resize(n, self.chips.last().copied().unwrap_or_default());
        for c in before..n {
            if !self.layout.slots.iter().any(|s| s.enabled && s.chips & (1 << c) != 0) {
                self.layout.slots[0].chips |= 1 << c;
            }
        }
        self.selected = self.selected.min(n - 1);
    }

    /// The patch has changed since it was saved (or loaded).
    pub fn dirty(&self, slot: usize) -> bool {
        self.patches[slot] != self.saved[slot]
    }

    /// The name with a `*` when changed.
    pub fn title(&self, slot: usize) -> String {
        format!("{}{}", self.names[slot], if self.dirty(slot) { "*" } else { "" })
    }

    /// Where the patch lives on the drive: (folder, name), once saved or loaded.
    pub fn home(&self, slot: usize) -> Option<(String, String)> {
        self.homes[slot].clone().map(|f| (f, self.names[slot].clone()))
    }

    /// The slot's patch is now what `folder`/`name` holds.
    pub fn mark_saved(&mut self, slot: usize, folder: &str, name: &str) {
        self.names[slot] = name.to_string();
        self.homes[slot] = Some(folder.to_string());
        self.saved[slot] = self.patches[slot];
    }

    /// The rack chips patch `slot` plays on.
    pub fn slot_chips(&self, slot: usize) -> Vec<usize> {
        let s = self.layout.slots[slot];
        (0..self.chips.len()).filter(|c| s.enabled && s.chips & (1 << c) != 0).collect()
    }

    /// Give chip `chip` to patch `slot` (taking it from any other), or take it back.
    pub fn toggle_chip(&mut self, slot: usize, chip: usize) {
        let bit = 1u8 << chip;
        if self.layout.slots[slot].chips & bit != 0 {
            self.layout.slots[slot].chips &= !bit;
            if slot != 0 {
                self.layout.slots[0].chips |= bit;
            }
        } else {
            for s in &mut self.layout.slots {
                s.chips &= !bit;
            }
            self.layout.slots[slot].chips |= bit;
        }
    }

    /// A new patch on the next free slot (and channel), selected.
    pub fn add_slot(&mut self) {
        if let Some(i) = self.layout.slots.iter().position(|s| !s.enabled) {
            let used: Vec<u8> = self.layout.slots.iter().filter(|s| s.enabled).map(|s| s.channel).collect();
            let channel = (0..16).find(|c| !used.contains(c)).unwrap_or(0);
            self.layout.slots[i] = Slot { enabled: true, channel, chips: 0 };
            self.slot = i;
        }
    }

    /// Remove patch `slot` (not the first); its chips go back to the first patch.
    pub fn remove_slot(&mut self, slot: usize) {
        if slot == 0 {
            return;
        }
        let chips = self.layout.slots[slot].chips;
        self.layout.slots[slot] = Slot { enabled: false, channel: slot as u8, chips: 0 };
        self.layout.slots[0].chips |= chips;
        self.slot = 0;
    }

    /// The MIDI channel the computer keyboard plays.
    pub fn channel(&self) -> u8 {
        self.layout.slots[self.slot].channel.min(15)
    }

    pub fn build_rack(&mut self, rate: u32) -> Rack {
        self.try_build_rack(rate).expect("invalid synth rack configuration")
    }

    /// Admit imported circuit data before resource construction.
    pub fn try_build_rack(&mut self, rate: u32) -> Result<Rack, sidv_core::ConfigError> {
        let configs = self
            .chips
            .iter()
            .map(|slot| {
                let mut c = slot.config();
                c.sample_freq = rate;
                c
            })
            .collect();
        let rack = Rack::try_new(self.video, configs)?;
        self.configuration_error = None;
        self.sounding.clear();
        self.held.clear();
        self.mouse_note = None;
        self.sent = self.patches.clone();
        self.sent_layout = self.layout;
        Ok(rack.with_os(&self.patches, self.layout))
    }

    pub(crate) fn build_action(&mut self, rate: u32) -> Action {
        match self.try_build_rack(rate) {
            Ok(rack) => Action::StartRack(Box::new(rack)),
            Err(error) => {
                self.configuration_error = Some(error.to_string());
                Action::None
            }
        }
    }

    /// Parameters MIDI changed in the engine: into the panels (and not sent back).
    pub fn apply_changes(&mut self, changes: &[(u8, sidv_fw::param::ParamId, i16)]) {
        for &(slot, id, v) in changes {
            let s = usize::from(slot);
            if s >= self.patches.len() {
                continue;
            }
            if sidv_fw::param::is_chip(id) {
                for c in self.slot_chips(s) {
                    let old = self.chips[c];
                    if sidv_fw::param::chip_get(&old.knobs(), id) == v {
                        continue;
                    }
                    let mut slot = old;
                    let mut k = slot.knobs();
                    sidv_fw::param::chip_set(&mut k, id, v);
                    slot.set_knobs(k);
                    let edited = &mut self.chips[c];
                    match id.0 {
                        288 => {
                            edited.circuit.mos6581.cap = slot.circuit.mos6581.cap;
                            edited.circuit.mos6581.cap2 = slot.circuit.mos6581.cap2;
                            edited.circuit.mos8580.cap = slot.circuit.mos8580.cap;
                            edited.circuit.mos8580.cap2 = slot.circuit.mos8580.cap2;
                        }
                        289 => edited.circuit.res_drive = slot.circuit.res_drive,
                        290 => edited.circuit.ext_feedback = slot.circuit.ext_feedback,
                        291 => edited.circuit.wave_mixer = slot.circuit.wave_mixer,
                        292 => {
                            edited.circuit.mos6581.vdd = slot.circuit.mos6581.vdd;
                            edited.circuit.mos8580.vdd = slot.circuit.mos8580.vdd;
                        }
                        293 => edited.dac = slot.dac,
                        294 => edited.circuit.clock_bend = slot.circuit.clock_bend,
                        _ => {}
                    }
                }
            } else {
                sidv_fw::param::set(&mut self.patches[s], id, v);
                sidv_fw::param::set(&mut self.sent[s], id, v);
            }
        }
    }

    /// Keep supply steps ready for every chip a route modulates the Voltage of.
    pub fn poll_vdd_steps(&mut self, emit: &mut impl FnMut(EngineCommand)) {
        const VOLTAGE: ParamId = ParamId(292);
        for s in 0..MAX_PATCHES {
            let chips = self.slot_chips(s);
            if !sidv_fw::os::modulation::destination_assigned(&self.patches[s], VOLTAGE)
                && !chips.iter().any(|&c| self.vdd_jobs[c].is_some())
            {
                continue;
            }
            for c in chips {
                let mut cfg = self.chips[c].config();
                cfg.clock_freq = self.clock();
                let Some(key) = sidv_core::VddPreparationKey::from_config(&cfg) else {
                    continue;
                };
                if self.vdd_jobs[c] == Some(key) {
                    continue;
                }
                if sidv_core::CheckedConfig::new(cfg).is_err() {
                    continue;
                }
                self.vdd_jobs[c] = Some(key);
                emit(EngineCommand::PrepareSupply { chip: c as u8, config: Box::new(cfg) });
            }
        }
    }

    /// A controller on the played patch's channel.
    fn controller(&self, source: Source, value: u32, emit: &mut impl FnMut(EngineCommand)) {
        emit(EngineCommand::Event(Event::Control { ch: self.channel(), source, value }));
    }

    /// Send every chip's sound (after a rack was (re)started).
    pub fn resend_all(&mut self, mut emit: impl FnMut(EngineCommand)) {
        emit(EngineCommand::SetLayout(Box::new(self.layout)));
        self.sent_layout = self.layout;
        for (i, p) in self.patches.iter().enumerate() {
            emit(EngineCommand::SetSlotPatch { slot: i as u8, patch: Box::new(*p) });
        }
        self.sent = self.patches.clone();
        for (c, slot) in self.chips.iter().enumerate() {
            emit(EngineCommand::ChipKnobs { chip: c as u8, knobs: slot.knobs() });
            emit(EngineCommand::SetChannelStrip {
                sid: c as u8,
                strip: sidv_core::ChannelStrip { pan: slot.pan, gain: slot.gain, mute: false },
            });
            if self.vdd_jobs[c].is_some() {
                emit(EngineCommand::PrepareSupply { chip: c as u8, config: Box::new(slot.config()) });
            }
        }
    }

    /// Send the sounds that changed since the last call.
    pub fn commit_patches(&mut self, mut emit: impl FnMut(EngineCommand)) {
        if self.layout != self.sent_layout {
            self.layout.validate();
            self.sent_layout = self.layout;
            emit(EngineCommand::SetLayout(Box::new(self.layout)));
        }
        for i in 0..self.patches.len() {
            if self.patches[i] != self.sent[i] {
                self.sent[i] = self.patches[i];
                emit(EngineCommand::SetSlotPatch { slot: i as u8, patch: Box::new(self.patches[i]) });
            }
        }
    }

    /// Apply chip `i`'s edited circuit (`slot`, was `old`).
    pub(crate) fn commit_chip(&mut self, i: usize, old: ChipSlot, slot: ChipSlot, settled: bool, released: bool, emit: &mut impl FnMut(EngineCommand)) {
        if let Err(error) = sidv_core::CheckedConfig::new(slot.config()) {
            self.configuration_error = Some(error.to_string());
            return;
        }
        self.configuration_error = None;
        self.chips[i] = slot;
        if slot.circuit.clock_bend != old.circuit.clock_bend {
            emit(EngineCommand::SetClock { sid: i as u8, bend: slot.circuit.clock_bend });
        }
        if slot.pan != old.pan || slot.gain != old.gain {
            emit(EngineCommand::SetChannelStrip {
                sid: i as u8,
                strip: sidv_core::ChannelStrip { pan: slot.pan, gain: slot.gain, mute: false },
            });
        }
        let unclocked = |c: &ChipSlot| ChipSlot {
            circuit: Circuit { clock_bend: 1.0, ..c.circuit },
            pan: 0.0,
            gain: 1.0,
            ..*c
        };
        if (unclocked(&slot) != unclocked(&old) && settled) || released {
            let config = slot.config();
            emit(EngineCommand::Configure { sid: i as u8, config: Box::new(config) });
            emit(EngineCommand::ChipKnobs { chip: i as u8, knobs: slot.knobs() });
        }
    }

    // ---- notes

    fn note_on(&mut self, note: u8, emit: &mut impl FnMut(EngineCommand)) {
        self.sounding.retain(|&n| n != note);
        self.sounding.push(note);
        emit(EngineCommand::Event(Event::NoteOn { ch: self.channel(), note, vel: 100 }));
    }

    fn note_off(&mut self, note: u8, emit: &mut impl FnMut(EngineCommand)) {
        if let Some(i) = self.sounding.iter().position(|&n| n == note) {
            self.sounding.remove(i);
            emit(EngineCommand::Event(Event::NoteOff { ch: self.channel(), note }));
        }
    }

    /// Release every sounding note (e.g. when the window loses focus).
    pub fn all_notes_off(&mut self, mut emit: impl FnMut(EngineCommand)) {
        emit(EngineCommand::AllNotesOff);
        self.sounding.clear();
        self.held.clear();
        self.mouse_note = None;
    }

    /// Computer-keyboard play.
    pub fn handle_keys(&mut self, ctx: &egui::Context, skip: &[egui::Key], mut emit: impl FnMut(EngineCommand)) {
        if ctx.wants_keyboard_input() {
            return;
        }
        if !ctx.input(|i| i.focused) && !self.held.is_empty() {
            self.all_notes_off(&mut emit);
            return;
        }
        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            let egui::Event::Key { key, pressed, repeat: false, modifiers, .. } = ev else {
                continue;
            };
            if modifiers.ctrl || modifiers.command || skip.contains(&key) {
                continue;
            }
            let Some(&(_, offset)) = KEYS.iter().find(|(k, _)| *k == key) else {
                continue;
            };
            let note = (12 * (u32::from(self.octave) + 1) + u32::from(offset)).min(127) as u8;
            if pressed && self.held.insert(key) {
                self.note_on(note, &mut emit);
            } else if !pressed && self.held.remove(&key) {
                self.note_off(note, &mut emit);
            }
        }
    }

    pub(crate) fn sounding_text(&self) -> String {
        if self.sounding.is_empty() {
            return "---".into();
        }
        self.sounding.iter().map(|&n| note_name(n)).collect::<Vec<_>>().join(" ")
    }

    /// The modulation layer's frame: routes, edited chip's knobs, and engine live values.
    pub fn begin_mods(&mut self, ctx: &egui::Context, snap: &Snapshot) {
        let first = self.slot_chips(self.slot).first().copied();
        let chip = self.chips.get(self.selected).map(|c| c.knobs()).unwrap_or_default();
        let offsets = snap.chip_mods.get(self.selected).copied();
        self.learn.mods.begin_frame(ctx, &self.patches[self.slot], first.and_then(|c| snap.effective.get(c)), chip, offsets);
    }

    /// The Matrix slots of the edited patch that are in use.
    pub fn matrix_in_use(&self) -> Vec<usize> {
        self.patches[self.slot].matrix.iter().enumerate().filter(|(_, m)| m.in_use()).map(|(k, _)| k).collect()
    }

    /// Send what the panels' MIDI Learn menus asked for.
    pub fn commit_learn(&mut self, emit: &mut impl FnMut(EngineCommand)) {
        let slot = self.slot as u8;
        match self.learn.request.take() {
            Some(theme::LearnRequest::Learn(param)) => emit(EngineCommand::Learn { slot, param: Some(param) }),
            Some(theme::LearnRequest::Cancel) => emit(EngineCommand::Learn { slot, param: None }),
            Some(theme::LearnRequest::Forget(param)) => {
                let kept: Vec<_> = self.learn.bindings.iter().filter(|b| !(b.slot == slot && b.param == param)).copied().collect();
                emit(EngineCommand::SetBindings(Box::new(kept)));
            }
            None => {}
        }
    }

    // ---- Compact Single-Row 16-Bit Patch & Chip Strip ----

    pub fn patch_bar(&mut self, ui: &mut egui::Ui) -> PatchBarAction {
        let p = pixel::palette(ui.ctx());
        let mut action = PatchBarAction::None;
        let full_w = ui.available_width();
        let (strip_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, 20.0), Sense::hover());
        let painter = ui.painter_at(strip_rect);
        pixel::px_rect(&painter, strip_rect.left(), strip_rect.top(), strip_rect.width(), strip_rect.height(), p.panel_bg);
        pixel::px_rect(&painter, strip_rect.left(), strip_rect.bottom() - 1.0, strip_rect.width(), 1.0, p.bevel_outer);

        let inner = strip_rect.shrink2(Vec2::new(4.0, 2.0));
        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)));
        bar_ui.spacing_mut().item_spacing = Vec2::new(3.0, 0.0);

        caption(&mut bar_ui, "PATCH", p.tx_dim);
        let patch_cols = [p.osc[0], p.osc[1], p.osc[2], p.env, p.fantasy, p.lfo[1], p.filter, p.lfo[3]];
        for s in 0..MAX_PATCHES {
            let slot = self.layout.slots[s];
            if !slot.enabled {
                continue;
            }
            let n = self.slot_chips(s).len();
            let ch = if slot.channel >= 16 { "OM".to_string() } else { format!("C{}", slot.channel + 1) };
            let title = self.title(s);
            let short: String = title.chars().take(10).collect();
            let label = format!("{} {} {ch}·{n}S", s + 1, short);
            let w = (pixel::text_width(&label, 4) + 10.0).max(58.0);
            let col = patch_cols[s % patch_cols.len()];
            if px_btn_colored(&mut bar_ui, Vec2::new(w, 14.0), &label, s == self.slot, col, col, 4).clicked() {
                self.slot = s;
            }
        }
        if self.layout.slots.iter().any(|s| !s.enabled)
            && px_btn(&mut bar_ui, Vec2::new(18.0, 14.0), "+", false, p.tx_hi, 4)
                .on_hover_text("Add new patch slot on next MIDI channel")
                .clicked()
        {
            self.add_slot();
        }
        if self.slot != 0
            && px_btn_colored(&mut bar_ui, Vec2::new(24.0, 14.0), "DEL", false, p.err, p.err, 4)
                .on_hover_text("Remove this patch slot (returns chips to Patch 1)")
                .clicked()
        {
            self.remove_slot(self.slot);
        }

        // Channel + Layer/Poly3
        let s = self.slot;
        caption(&mut bar_ui, "CH", p.tx_dim);
        let ch = &mut self.layout.slots[s].channel;
        let text = |c: u8| if c >= 16 { "OMNI".to_string() } else { format!("{}", c + 1) };
        egui::ComboBox::from_id_salt("patch channel").width(34.0).height(140.0).selected_text(text(*ch)).show_ui(&mut bar_ui, |ui| {
            for c in 0..=16u8 {
                ui.selectable_value(ch, c, text(c));
            }
        });

        caption(&mut bar_ui, "VOX", p.tx_dim);
        let poly = &mut self.patches[s].poly;
        let mut poly_changed = false;
        let r_lay = px_btn(&mut bar_ui, Vec2::new(36.0, 14.0), "LAYER", !*poly, p.mint, 4).on_hover_text("Layered: 1 voice (3 oscillators) per chip");
        if r_lay.clicked() && *poly {
            *poly = false;
            poly_changed = true;
        }
        let r_pol = px_btn(&mut bar_ui, Vec2::new(36.0, 14.0), "POLY3", *poly, p.mint, 4).on_hover_text("Poly 3: 3 polyphonic voices per chip (uses OSC 1)");
        if r_pol.clicked() && !*poly {
            *poly = true;
            poly_changed = true;
        }
        let _ = poly_changed;
        self.learn.attach(&r_pol, play_id(0));

        // SID chips ownership & quick select
        caption(&mut bar_ui, "CHIPS", p.tx_dim);
        for c in 0..self.chips.len() {
            let owner = self.layout.slots.iter().position(|sl| sl.enabled && sl.chips & (1 << c) != 0);
            let mine = owner == Some(s);
            let col = chip_colour_pal(self.chips[c].model, p);
            let model_tag = if self.chips[c].model.is_6581() { "65" } else { "85" };
            let label = match owner {
                Some(o) if o != s => format!("S{}:{model_tag}·P{}", c + 1, o + 1),
                _ => format!("S{}:{model_tag}", c + 1),
            };
            let w = (pixel::text_width(&label, 4) + 8.0).max(36.0);
            let resp = px_btn_colored(&mut bar_ui, Vec2::new(w, 14.0), &label, mine, col, col, 4)
                .on_hover_text("Click to assign/unassign chip to current patch · Right-click to edit this chip");
            if c == self.selected {
                pixel::px_rect(bar_ui.painter(), resp.rect.left(), resp.rect.bottom() - 1.0, resp.rect.width(), 2.0, p.tx_hi);
            }
            if resp.clicked() {
                self.toggle_chip(s, c);
                if self.slot_chips(s).contains(&c) {
                    self.selected = c;
                }
            }
            if resp.secondary_clicked() {
                self.selected = c;
            }
        }

        // Right-aligned Save / Save As / Library
        bar_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let lib_r = px_btn_colored(ui, Vec2::new(56.0, 14.0), "  LIB", false, p.env, p.env, 4).on_hover_text("Browse 1541 Patch Drive Library");
            pixel::draw_sprite(ui.painter(), Sprite::Disk, Pos2::new(lib_r.rect.left() + 4.0, lib_r.rect.top() + 3.0), p.env, false);
            if lib_r.clicked() {
                action = PatchBarAction::Browse;
            }
            if px_btn(ui, Vec2::new(46.0, 14.0), "SAVE AS", false, p.tx_main, 4).clicked() {
                action = PatchBarAction::SaveAs;
            }
            let save_lbl = if self.home(self.slot).is_some() { "SAVE" } else { "SAVE…" };
            if px_btn_colored(ui, Vec2::new(38.0, 14.0), save_lbl, false, p.mint, p.mint, 4).on_hover_text("Save this patch (with its chips) to the drive").clicked() {
                action = PatchBarAction::Save;
            }
        });

        action
    }

    // ---- [RACK] Submenu Popover (Live status, Chip count, PAL/NTSC & Stereo Console Mixer!) ----

    pub fn rack_popover(&mut self, ui: &mut egui::Ui, rate: u32, running: Option<(usize, VideoStandard)>, emit: &mut impl FnMut(EngineCommand)) -> Action {
        let p = pixel::palette(ui.ctx());
        let mut action = Action::None;
        let w = ui.available_width();
        let wanted = (self.chips.len(), self.video);

        px_well(ui, Vec2::new(w, 28.0), false, None, |ui| {
            ui.horizontal(|ui| {
                match running {
                    Some(r) if r == wanted => {
                        theme::led(ui, p.mint);
                        px_label(ui, "LIVE RACK", p.mint);
                        if px_btn(ui, Vec2::new(52.0, 15.0), "RESTART", false, p.tx_hi, 4).clicked() {
                            action = self.build_action(rate);
                        }
                    }
                    Some(_) => {
                        theme::led(ui, p.env);
                        px_label(ui, "CHANGED", p.env);
                        if px_btn(ui, Vec2::new(48.0, 15.0), "APPLY", true, p.env, 4).clicked() {
                            action = self.build_action(rate);
                        }
                    }
                    None => {
                        theme::led(ui, p.tx_dim);
                        px_label(ui, "STOPPED", p.tx_dim);
                        if px_btn(ui, Vec2::new(52.0, 15.0), "▶ START", true, p.mint, 4).clicked() {
                            action = self.build_action(rate);
                        }
                    }
                }
                ui.add_space(6.0);
                caption(ui, "SIDS", p.tx_dim);
                let mut n = self.chips.len();
                if px_btn(ui, Vec2::new(14.0, 15.0), "-", false, p.tx_hi, 4).clicked() && n > 1 {
                    self.set_chip_count(n - 1);
                }
                if ui.add(egui::DragValue::new(&mut n).range(1..=MAX_RACK)).changed() {
                    self.set_chip_count(n);
                }
                if px_btn(ui, Vec2::new(14.0, 15.0), "+", false, p.tx_hi, 4).clicked() && n < MAX_RACK {
                    self.set_chip_count(n + 1);
                }
                ui.add_space(4.0);
                let pal = self.video == VideoStandard::Pal;
                if px_btn(ui, Vec2::new(32.0, 15.0), "PAL", pal, p.cyan, 4).clicked() {
                    self.video = VideoStandard::Pal;
                }
                if px_btn(ui, Vec2::new(36.0, 15.0), "NTSC", !pal, p.cyan, 4).clicked() {
                    self.video = VideoStandard::Ntsc;
                }
            });
        });

        // Active Stereo Summing Console per SID
        let list_h = (self.chips.len() as f32 * 22.0 + 18.0).clamp(44.0, 170.0);
        px_well(ui, Vec2::new(w, list_h), true, None, |ui| {
            caption(ui, "ACTIVE STEREO CONSOLE (±15V VIRTUAL EARTH)", p.tx_dim);
            egui::ScrollArea::vertical().id_salt("rack_mixer_scroll").max_height(list_h - 14.0).show(ui, |ui| {
                for i in 0..self.chips.len() {
                    let old = self.chips[i];
                    let mut s = old;
                    let col = chip_colour_pal(s.model, p);
                    let m_str = if s.model.is_6581() { "6581" } else { "8580" };
                    let owner = self.layout.slots.iter().position(|sl| sl.enabled && sl.chips & (1 << i) != 0);
                    ui.horizontal(|ui| {
                        if px_btn_colored(ui, Vec2::new(60.0, 15.0), &format!("S{}:{m_str}", i + 1), i == self.selected, col, col, 4).clicked() {
                            self.selected = i;
                            if let Some(slot_idx) = owner {
                                self.slot = slot_idx;
                            }
                        }
                        caption(ui, &owner.map_or("--".to_string(), |o| format!("P{}", o + 1)), p.tx_dim);
                        caption(ui, "PAN", p.tx_dim);
                        let mut pan = s.pan as f32;
                        if hslider_f32(ui, 82.0, &mut pan, -1.0, 1.0, 0.0, col, "Stereo pan (-1 L .. 0 C .. +1 R)").changed() {
                            s.pan = f64::from(pan);
                        }
                        caption(ui, &format!("{:+.1}", s.pan), p.tx_main);
                        caption(ui, "TRM", p.tx_dim);
                        let mut gain = s.gain as f32;
                        if hslider_f32(ui, 62.0, &mut gain, 0.0, 2.0, 1.0, p.mint, "Channel trim gain (0..2x)").changed() {
                            s.gain = f64::from(gain);
                        }
                        caption(ui, &format!("{:.1}×", s.gain), p.mint);
                    });
                    if s != old {
                        self.commit_chip(i, old, s, true, false, emit);
                    }
                }
            });
        });

        ui.horizontal(|ui| {
            if px_btn_colored(ui, Vec2::new(124.0, 16.0), "OPEN CIRCUIT LAB ▶", false, p.chip_6581, p.chip_6581, 4).clicked() {
                action = Action::ShowChipLab;
            }
        });
        action
    }

    // ---- Layout C Main Synth Console ----

    pub fn dashboard(&mut self, ui: &mut egui::Ui, _rate: u32, snap: &Snapshot, mut emit: impl FnMut(EngineCommand)) -> Action {
        let p = pixel::palette(ui.ctx());
        if let Some(error) = &self.configuration_error {
            pixel::set_hover_msg(ui.ctx(), format!("ERR: {error}"));
        }
        for (c, state) in snap.configuration.iter().enumerate().take(self.chips.len()) {
            if state.status != crate::engine::ConfigurationStatus::Applied {
                pixel::set_hover_msg(ui.ctx(), format!("SID {}: {:?} · PREPARING CIRCUIT TABLES", c + 1, state.status));
            }
        }
        let mut action = Action::None;
        self.learn.slot = self.slot as u8;
        self.learn.bindings.clone_from(&snap.bindings);
        self.learn.learning = snap.learning.filter(|(s, _)| usize::from(*s) == self.slot).map(|(_, p)| p);
        self.begin_mods(ui.ctx(), snap);

        let chips = self.slot_chips(self.slot);
        if !chips.is_empty() && !chips.contains(&self.selected) {
            self.selected = chips[0];
        }
        let first_chip = chips.first().copied();

        let avail = ui.available_size();
        let gap = 3.0;
        let upper_h = ((avail.y - gap) * 0.54).clamp(222.0, 250.0).floor();
        let lower_h = (avail.y - upper_h - gap).max(176.0).floor();

        let filter_w = (avail.x * 0.236).clamp(218.0, 248.0).floor();
        let sid_w = (avail.x * 0.160).clamp(146.0, 174.0).floor();
        let osc_total_w = (avail.x - filter_w - sid_w - 2.0 * gap).max(520.0).floor();
        let osc_w = ((osc_total_w - 2.0 * gap) / 3.0).floor();

        ui.spacing_mut().item_spacing = Vec2::splat(gap);

        // UPPER BAND: 3 Vertical-Fader OSCs | Filter XY | SID Chip & Mods
        ui.horizontal_top(|ui| {
            for i in 0..3 {
                if let Some(a) = self.osc_card(ui, i, Vec2::new(osc_w, upper_h), p) {
                    action = a;
                }
            }
            self.filter_card(ui, Vec2::new(filter_w, upper_h), p);
            if let Some(a) = self.sid_card(ui, Vec2::new(sid_w, upper_h), p, &mut emit) {
                action = a;
            }
        });

        // LOWER BAND: LFO Engine | Live Mod Matrix & Mod Envs | Play, Macros & Pixel Keybed
        let lfo_w = (avail.x * 0.330).clamp(306.0, 344.0).floor();
        let play_w = (avail.x * 0.244).clamp(226.0, 258.0).floor();
        let mx_w = (avail.x - lfo_w - play_w - 2.0 * gap).max(360.0).floor();

        ui.horizontal_top(|ui| {
            self.lfo_card(ui, Vec2::new(lfo_w, lower_h), first_chip.and_then(|c| snap.lfo_levels.get(c).copied()), snap.beat.tempo, p);
            self.mod_center_card(ui, Vec2::new(mx_w, lower_h), p);
            self.play_card(ui, Vec2::new(play_w, lower_h), p, &mut emit);
        });

        // LFO ADD/LACE/CTRL floating submenu popover
        if self.lfo_mix_open {
            self.lfo_mix_popover(ui.ctx(), p);
        }

        self.commit_patches(&mut emit);
        self.commit_learn(&mut emit);
        action
    }

    // ---- OSC Card (Vertical Pixel ADSR Faders + Pitch + [PWM & VIB | ARP & TBL]) ----

    fn osc_card(&mut self, ui: &mut egui::Ui, i: usize, size: Vec2, p: Palette) -> Option<Action> {
        let mut action = None;
        let accent = p.osc[i];
        let poly = self.patches[self.slot].poly;
        let used = !poly || i == 0;
        let rows = self.patches[self.slot].tables[i].used_rows();
        let sub_tbl = self.osc_sub[i];
        let id = |k: u16| osc_id(i, k);

        let (patch, lr, osc_sub) = (&mut self.patches[self.slot], &mut self.learn, &mut self.osc_sub[i]);
        let o = &mut patch.osc[i];

        px_panel(ui, size, &format!("OSC {}", i + 1), accent, 3, |hdr, ui| {
            hdr.add_enabled_ui(used, |ui| {
                lr.attach(&px_toggle(ui, Vec2::new(14.0, 12.0), "G", &mut o.gate, accent, 4).on_hover_text("Gate hold"), id(4));
                lr.attach(&px_toggle(ui, Vec2::new(14.0, 12.0), "R", &mut o.ring, accent, 4).on_hover_text("Ring modulation"), id(3));
                lr.attach(&px_toggle(ui, Vec2::new(14.0, 12.0), "S", &mut o.sync, accent, 4).on_hover_text("Hard sync"), id(2));
                lr.attach(&px_toggle(ui, Vec2::new(22.0, 12.0), "ON", &mut o.on, accent, 4).on_hover_text("Voice enable"), id(0));
            });
            ui.add_enabled_ui(used, |ui| {
                    let iw = ui.available_width();
                    // 1. Waveform sprite buttons
                    let bw = ((iw - 8.0) / 5.0).floor().max(26.0);
                    let wave_resp = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (w, sp, tip) in [
                                (Wave::Triangle, Sprite::Tri, "TRIANGLE WAVEFORM"),
                                (Wave::Saw, Sprite::Saw, "SAWTOOTH WAVEFORM"),
                                (Wave::Pulse, Sprite::Pulse, "PULSE WAVEFORM (PWM)"),
                                (Wave::Mixed, Sprite::Mix, "COMBINED WAVEFORMS"),
                                (Wave::Noise, Sprite::Noise, "23-BIT LFSR NOISE"),
                            ] {
                                if px_sprite_btn(ui, Vec2::new(bw, 15.0), sp, o.wave == w, accent, tip).clicked() {
                                    o.wave = w;
                                }
                            }
                        })
                        .response;
                    lr.attach(&wave_resp, id(1));

                    // 2. Middle Block: Vertical Pixel ADSR Faders (left) + 2×2 Pitch Knobs (right)
                    let mid_h = (ui.available_height() - 102.0).clamp(84.0, 96.0).floor();
                    let adsr_w = 82.0;
                    let pitch_w = (iw - adsr_w - 3.0).max(84.0);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        px_well(ui, Vec2::new(adsr_w, mid_h), true, None, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 1.0;
                                let fh = (mid_h - 4.0).max(74.0);
                                let fsz = Vec2::new(18.0, fh);
                                lr.attach(&fader_u8(ui, fsz, "A", &mut o.attack, 15, 1, p.env), id(5));
                                lr.attach(&fader_u8(ui, fsz, "D", &mut o.decay, 15, 8, p.env), id(6));
                                lr.attach(&fader_u8(ui, fsz, "S", &mut o.sustain, 15, 10, p.env), id(7));
                                lr.attach(&fader_u8(ui, fsz, "R", &mut o.release, 15, 7, p.env), id(8));
                            });
                        });

                        px_well(ui, Vec2::new(pitch_w, mid_h), false, None, |ui| {
                            let pad_x = ((pitch_w - 86.0) * 0.5).max(0.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = ((mid_h - 80.0) * 0.5).clamp(1.0, 6.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(pad_x);
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    let mut t = i32::from(o.transpose);
                                    let r = knob(ui, "TRNS", &mut t, -24, 24, 0, |v| format!("{v:+}"), accent);
                                    o.transpose = t as i8;
                                    lr.attach(&r, id(9));
                                    let mut d = i32::from(o.detune);
                                    let r = knob(ui, "DET", &mut d, -64, 63, 0, |v| format!("{v:+}"), accent);
                                    o.detune = d as i8;
                                    lr.attach(&r, id(10));
                                });
                                ui.horizontal(|ui| {
                                    ui.add_space(pad_x);
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    lr.attach(&knob_u8(ui, "GLID", &mut o.portamento, 127, 0, accent), id(11));
                                    lr.attach(&knob_u8(ui, "BEND", &mut o.bend_range, 24, 2, accent), id(12));
                                });
                            });
                        });
                    });

                    // 3. Lower Sub-Tab Strip: [PWM & VIB] vs [ARP & TBL(n)]
                    let tab_w = ((iw - 2.0) * 0.5).floor();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if px_btn(ui, Vec2::new(tab_w, 13.0), "PWM & VIB", !sub_tbl, accent, 4).clicked() {
                            *osc_sub = false;
                        }
                        if px_btn(ui, Vec2::new(tab_w, 13.0), &format!("ARP & TBL({rows})"), sub_tbl, p.env, 4).clicked() {
                            *osc_sub = true;
                        }
                    });

                    let low_h = ui.available_height().max(76.0);
                    px_well(ui, Vec2::new(iw, low_h), false, None, |ui| {
                        let pad_k = ((iw - 170.0) * 0.5).max(0.0);
                        if !*osc_sub {
                            ui.horizontal(|ui| {
                                ui.add_space(pad_k);
                                ui.spacing_mut().item_spacing.x = 2.0;
                                lr.attach(&knob_u8(ui, "WDTH", &mut o.pwm_start, 127, 64, accent), id(16));
                                lr.attach(&knob_u8(ui, "SWP", &mut o.pwm_add, 127, 0, accent), id(17));
                                lr.attach(&knob_u8(ui, "PWM", &mut o.pwm_depth, 127, 0, p.lfo[usize::from(o.pwm_lfo)]), id(18));
                                lr.attach(&knob_u8(ui, "VIB", &mut o.vibrato_depth, 127, 0, p.lfo[usize::from(o.vibrato_lfo)]), id(21));
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                caption(ui, "PWM", p.tx_dim);
                                lr.attach(&lfo_pick(ui, &mut o.pwm_lfo), id(19));
                                lr.attach(&px_toggle(ui, Vec2::new(22.0, 12.0), "RST", &mut o.pwm_sync, accent, 4).on_hover_text("Restart PWM LFO on note-on"), id(20));
                                caption(ui, "WHL", p.tx_dim);
                                let whl_w = (ui.available_width() - 2.0).max(26.0);
                                let r = hslider_u8(ui, whl_w, &mut o.vibrato_wheel, 127, 0, p.lfo[usize::from(o.vibrato_lfo)], "Mod wheel vibrato depth");
                                lr.attach(&r, id(22));
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                caption(ui, "VIB", p.tx_dim);
                                lr.attach(&lfo_pick(ui, &mut o.vibrato_lfo), id(23));
                                let btn_w = (ui.available_width() - 2.0).max(58.0);
                                if px_btn_colored(ui, Vec2::new(btn_w, 12.0), &format!("EDIT TBL ({rows}) ▶"), false, accent, accent, 4).clicked() {
                                    action = Some(Action::ShowTables(i));
                                }
                            });
                        } else {
                            ui.horizontal(|ui| {
                                ui.add_space(pad_k);
                                ui.spacing_mut().item_spacing.x = 2.0;
                                let mut k = i32::from(o.track);
                                let readout = |v: i32| if v == 0 { "KEY".to_string() } else { note_name(v as u8 + 12) };
                                let r = knob(ui, "NOTE", &mut k, 0, 99, 0, readout, accent);
                                o.track = k as u8;
                                lr.attach(&r, id(13));
                                lr.attach(&knob_u8(ui, "ARP", &mut o.arp_speed, 127, 0, accent), id(14));
                                lr.attach(&knob_u8(ui, "DLY", &mut o.delay, 127, 0, accent), id(15));
                                if o.table_sync == SyncMode::Off {
                                    lr.attach(&knob_u8(ui, "SPD", &mut o.table_speed, 127, 0, p.env), id(24));
                                } else {
                                    lr.attach(&division_knob(ui, "DIV", &mut o.table_division, Division::SIXTEENTH, p.env), id(26));
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                caption(ui, "SYNC", p.tx_dim);
                                lr.attach(&sync_choice_compact(ui, &mut o.table_sync, p.env), id(25));
                            });
                            let btn_w = (ui.available_width() - 2.0).max(90.0);
                            if px_btn_colored(ui, Vec2::new(btn_w, 13.0), &format!("OPEN OSC {} TRACKER ({rows} ROWS) ▶", i + 1), false, accent, accent, 4).clicked() {
                                action = Some(Action::ShowTables(i));
                            }
                        }
                    });
                });
            },
        );
        action
    }

    // ---- Analog Filter Card (Interactive Filter XY CRT + Vertical Filter Env Faders + Filter LFO) ----

    fn filter_card(&mut self, ui: &mut egui::Ui, size: Vec2, p: Palette) {
        let hz = f32::from(self.patches[self.slot].speed);
        let (f, lr) = (&mut self.patches[self.slot].filter, &mut self.learn);

        px_panel(ui, size, "FILTER", p.filter, 4, |hdr, ui| {
            for k in (0..3).rev() {
                lr.attach(&px_toggle(hdr, Vec2::new(16.0, 12.0), &format!("{}", k + 1), &mut f.route[k], p.osc[k], 4), filter_id(6 + k as u16));
            }
            caption(hdr, "IN", p.tx_dim);
            let iw = ui.available_width();
                let env_h = 92.0;
                let ctrl_h = 39.0;
                let xy_h = (ui.available_height() - env_h - ctrl_h - 8.0).clamp(48.0, 68.0).floor();

                // 1. Interactive Pixel Filter Frequency Response XY CRT!
                theme::filter_xy_crt(ui, Vec2::new(iw, xy_h), &mut f.cutoff, &mut f.resonance, f.ftype, p);

                // 2. Cutoff / Reso Knobs + LP/BP/HP/WRAP 2×2 Switches
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    lr.attach(&knob_u8(ui, "CUTOFF", &mut f.cutoff, 127, 64, p.filter), filter_id(0));
                    lr.attach(&knob_u8(ui, "RESO", &mut f.resonance, 15, 8, p.filter), filter_id(1));
                    let mbw = ((iw - 92.0) * 0.5).floor().max(44.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (k, bit, name) in [(0u16, 1u8, "LP 12DB"), (1, 2, "BP 6DB")] {
                                let mut on = f.ftype & bit != 0;
                                let r = px_toggle(ui, Vec2::new(mbw, 16.0), name, &mut on, p.filter, 4);
                                if r.changed() {
                                    f.ftype ^= bit;
                                }
                                lr.attach(&r, filter_id(2 + k));
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let mut hp_on = f.ftype & 4 != 0;
                            let r = px_toggle(ui, Vec2::new(mbw, 16.0), "HP 12DB", &mut hp_on, p.filter, 4);
                            if r.changed() {
                                f.ftype ^= 4;
                            }
                            lr.attach(&r, filter_id(4));
                            lr.attach(&px_toggle(ui, Vec2::new(mbw, 16.0), "WRAP", &mut f.wrap, p.filter, 4), filter_id(5));
                        });
                    });
                });

                // 3. Bottom: Filter Env 5 Vertical Faders (left) + Mini Env CRT & Filter LFO (right)
                let rem_h = ui.available_height().max(86.0);
                let fenv_w = 104.0;
                let right_w = (iw - fenv_w - 3.0).max(94.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    px_well(ui, Vec2::new(fenv_w, rem_h), true, None, |ui| {
                        ui.horizontal(|ui| {
                            caption(ui, "FLT ENV", p.env);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                lr.attach(&px_toggle(ui, Vec2::new(26.0, 11.0), "INV", &mut f.env_invert, p.env, 4), filter_id(14));
                            });
                        });
                        let fh = (rem_h - 17.0).max(66.0);
                        let fsz = Vec2::new(18.0, fh);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 1.0;
                            lr.attach(&fader_u8(ui, fsz, "DP", &mut f.env_depth, 127, 0, p.env), filter_id(9));
                            lr.attach(&fader_u8(ui, fsz, "A", &mut f.env_attack, 127, 0, p.env), filter_id(10));
                            lr.attach(&fader_u8(ui, fsz, "D", &mut f.env_decay, 127, 40, p.env), filter_id(11));
                            lr.attach(&fader_u8(ui, fsz, "S", &mut f.env_sustain, 127, 64, p.env), filter_id(12));
                            lr.attach(&fader_u8(ui, fsz, "R", &mut f.env_release, 127, 40, p.env), filter_id(13));
                        });
                    });

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        let (a, d, r) = (
                            curves::filter_env_updates(f.env_attack),
                            curves::filter_env_updates(f.env_decay),
                            curves::filter_env_updates(f.env_release),
                        );
                        let sign = if f.env_invert { -1.0 } else { 1.0 };
                        let ys = env_shape(a, d, f32::from(f.env_sustain) / 127.0, r).map(|y| sign * y * f32::from(f.env_depth) / 127.0);
                        let tr_h = (rem_h - 54.0).clamp(32.0, 44.0).floor();
                        let tr = theme::trace(ui, Vec2::new(right_w, tr_h), &ys, p.env, true);
                        pixel::draw_text(
                            ui.painter(),
                            Pos2::new(tr.left() + 4.0, tr.bottom() - 8.0),
                            &format!("{}/{}", time(a, hz), time(d, hz)),
                            p.tx_dim,
                            4,
                            false,
                        );

                        let lc = p.lfo[usize::from(f.lfo)];
                        let lfo_h = (rem_h - tr_h - 3.0).max(48.0);
                        px_well(ui, Vec2::new(right_w, lfo_h), false, None, |ui| {
                            ui.horizontal(|ui| {
                                caption(ui, "FLT LFO", lc);
                                ui.add_space(4.0);
                                lr.attach(&lfo_pick(ui, &mut f.lfo), filter_id(15));
                            });
                            ui.horizontal(|ui| {
                                caption(ui, "DEP", p.tx_dim);
                                let sw = (right_w - 30.0).max(40.0);
                                lr.attach(&hslider_u8(ui, sw, &mut f.lfo_depth, 127, 0, lc, "Filter LFO depth"), filter_id(16));
                            });
                            ui.horizontal(|ui| {
                                caption(ui, "WHL", p.tx_dim);
                                let sw = (right_w - 30.0).max(40.0);
                                lr.attach(&hslider_u8(ui, sw, &mut f.lfo_wheel, 127, 0, lc, "Filter LFO mod wheel depth"), filter_id(17));
                            });
                        });
                    });
                });
            },
        );
    }

    // ---- SID Chip & Mods Card (Pixel DIP-28 IC + Fixed-Height Inline Mod Trimmers!) ----

    fn sid_card(&mut self, ui: &mut egui::Ui, size: Vec2, p: Palette, emit: &mut impl FnMut(EngineCommand)) -> Option<Action> {
        let mut action = None;
        let i = self.selected;
        let old = self.chips[i];
        let mut s = old;
        let (mut settled, mut released) = (true, false);
        let chip_col = chip_colour_pal(s.model, p);
        let chip_count = self.chips.len();
        let mut next_selected = i;

        px_panel(ui, size, &format!("SID {}", i + 1), chip_col, 2, |hdr, ui| {
            if px_btn_colored(hdr, Vec2::new(38.0, 12.0), "LAB ▶", false, chip_col, chip_col, 4)
                .on_hover_text("Open deep engineering Circuit Lab")
                .clicked()
            {
                action = Some(Action::ShowChipLab);
            }
            if chip_count > 1 {
                if px_btn(hdr, Vec2::new(12.0, 12.0), "▶", false, p.tx_main, 4).clicked() {
                    next_selected = (i + 1) % chip_count;
                }
                if px_btn(hdr, Vec2::new(12.0, 12.0), "◀", false, p.tx_main, 4).clicked() {
                    next_selected = (i + chip_count - 1) % chip_count;
                }
            }
            let iw = ui.available_width();
            let mut is6581 = s.model.is_6581();
            let mut physical = s.model.is_physical();
            let mut fclean = s.is_fantasy_clean();

            // 1. Pixel DIP-28 MOS 6581/8580 IC + Model + Fantasy Clean Preset
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let (ic_rect, _) = ui.allocate_exact_size(Vec2::new(54.0, 28.0), Sense::hover());
                pixel::draw_sid_chip(&ui.painter_at(ic_rect), ic_rect.min, is6581, fclean, p);

                    let rw = (iw - 57.0).max(60.0);
                    let hw = ((rw - 2.0) * 0.5).floor();
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            if px_btn_colored(ui, Vec2::new(hw, 13.0), "6581", is6581, p.chip_6581, p.chip_6581, 4).clicked() {
                                is6581 = true;
                            }
                            if px_btn_colored(ui, Vec2::new(hw, 13.0), "8580", !is6581, p.chip_8580, p.chip_8580, 4).clicked() {
                                is6581 = false;
                            }
                        });
                        if px_toggle(ui, Vec2::new(rw, 13.0), "★ FANTASY", &mut fclean, p.fantasy, 4)
                            .on_hover_text("One-click Fantasy Clean: clean ADSR, zero-drift bus, analytic op-amp, studio buffer")
                            .changed()
                        {
                            s.set_fantasy_clean(fclean);
                        }
                    });
                });

                // 2. Engine & 6581 R3/R4 preset strip
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if px_btn(ui, Vec2::new(26.0, 12.0), "PHY", physical, p.tx_hi, 4).clicked() {
                        physical = true;
                    }
                    if px_btn(ui, Vec2::new(26.0, 12.0), "CLS", !physical, p.tx_hi, 4).clicked() {
                        physical = false;
                    }
                    if is6581 && physical {
                        for &(short, c, b) in &[("STK", 0.5, 0.5), ("R3", 0.75, 0.5), ("R4", 0.5, 0.2)] {
                            let on = (s.curve, s.bias) == (c, b) && !fclean;
                            if px_btn(ui, Vec2::new(24.0, 12.0), short, on, p.chip_6581, 4).clicked() {
                                (s.curve, s.bias) = (c, b);
                            }
                        }
                    }
                });
                s.model = ModelChoice::from_parts(is6581, physical);

                // 3. 7 Fixed-Height Inline Pixel Mod Trimmers (NEVER jump vertically!)
                let stock_cap = if is6581 { 470e-12 } else { 22e-9 };
                let vdd_stock = if is6581 {
                    sidv_core::circuit::Circuit6581::STOCK.vdd
                } else {
                    sidv_core::circuit::Circuit8580::STOCK.vdd
                };
                let model = s.chip_model();

                // Row 1: Filter Cap Range
                {
                    let cap = if is6581 { &mut s.circuit.mos6581.cap } else { &mut s.circuit.mos8580.cap };
                    let mut on = *cap != stock_cap;
                    let mut oct = (stock_cap / *cap).log2() as f32;
                    let norm = ((oct + 3.0) / 7.0).clamp(0.0, 1.0);
                    let val_txt = if on { format!("{oct:+.1}") } else { "STK".into() };
                    let (toggled, new_norm, drag, stop) = mod_trimmer_row(ui, iw, "RNG", on, norm, &val_txt, p.osc[2], physical, "Filter capacitor range (-3..+4 octaves)", p);
                    settled &= !drag;
                    released |= stop;
                    if toggled {
                        on = !on;
                        let v = if on { stock_cap * 330.0 / 470.0 } else { stock_cap };
                        if is6581 {
                            s.circuit.mos6581.cap2 *= v / s.circuit.mos6581.cap;
                            s.circuit.mos6581.cap = v;
                        } else {
                            s.circuit.mos8580.cap2 *= v / s.circuit.mos8580.cap;
                            s.circuit.mos8580.cap = v;
                        }
                    } else if let Some(n) = new_norm {
                        oct = -3.0 + n * 7.0;
                        let v = stock_cap / 2f64.powf(f64::from(oct));
                        if is6581 {
                            s.circuit.mos6581.cap2 *= v / s.circuit.mos6581.cap;
                            s.circuit.mos6581.cap = v;
                        } else {
                            s.circuit.mos8580.cap2 *= v / s.circuit.mos8580.cap;
                            s.circuit.mos8580.cap = v;
                        }
                    }
                }
                // Row 2: Bit Crush (DAC 2R/R)
                {
                    let on = s.dac.is_some();
                    let ratio = s.dac.map_or(2.0, |d| d.r2r_ratio) as f32;
                    let norm = ((ratio - 1.0) / 3.0).clamp(0.0, 1.0);
                    let val_txt = if on { format!("{ratio:.2}") } else { "STK".into() };
                    let (toggled, new_norm, drag, stop) = mod_trimmer_row(ui, iw, "CRSH", on, norm, &val_txt, p.osc[2], physical, "Waveform DAC R-2R ratio (1.0..4.0)", p);
                    settled &= !drag;
                    released |= stop;
                    if toggled {
                        s.dac = (!on).then(|| sidv_core::DacParams { r2r_ratio: 1.4, ..sidv_core::DacParams::for_model(model) });
                    } else if let Some(n) = new_norm {
                        let r = 1.0 + f64::from(n) * 3.0;
                        s.dac = Some(sidv_core::DacParams { r2r_ratio: r, ..s.dac.unwrap_or_else(|| sidv_core::DacParams::for_model(model)) });
                    }
                }
                // Row 3: Wave Stack
                {
                    let stacked = s.circuit.wave_mixer == WaveMixer::Summed;
                    let val_txt = if stacked { "SUM" } else { "AND" };
                    let (toggled, new_norm, _, _) = mod_trimmer_row(ui, iw, "STCK", stacked, if stacked { 1.0 } else { 0.0 }, val_txt, p.osc[2], physical, "Wave mixer: stock AND vs summed DACs", p);
                    if toggled || new_norm.is_some() {
                        s.circuit.wave_mixer = if stacked { WaveMixer::Stock } else { WaveMixer::Summed };
                    }
                }
                // Row 4: Resonance Boost
                {
                    let on = s.circuit.res_drive > 0.0;
                    let norm = (s.circuit.res_drive as f32).clamp(0.0, 1.0);
                    let val_txt = if on { format!("{norm:.2}") } else { "STK".into() };
                    let (toggled, new_norm, drag, stop) = mod_trimmer_row(ui, iw, "RES+", on, norm, &val_txt, p.lfo[2], physical, "Resonance boost / self-oscillation", p);
                    settled &= !drag;
                    released |= stop;
                    if toggled {
                        s.circuit.res_drive = if on { 0.0 } else { 0.25 };
                    } else if let Some(n) = new_norm {
                        s.circuit.res_drive = f64::from(n.clamp(0.01, 1.0));
                    }
                }
                // Row 5: EXT Feedback
                {
                    let on = s.circuit.ext_feedback > 0.0;
                    let norm = (s.circuit.ext_feedback as f32).clamp(0.0, 1.0);
                    let val_txt = if on { format!("{norm:.2}") } else { "STK".into() };
                    let (toggled, new_norm, drag, stop) = mod_trimmer_row(ui, iw, "FDBK", on, norm, &val_txt, p.lfo[2], physical, "Audio out -> EXT IN feedback pot", p);
                    settled &= !drag;
                    released |= stop;
                    if toggled {
                        s.circuit.ext_feedback = if on { 0.0 } else { 0.5 };
                    } else if let Some(n) = new_norm {
                        s.circuit.ext_feedback = f64::from(n.clamp(0.01, 1.0));
                    }
                }
                // Row 6: Supply Voltage Vdd
                {
                    let (vdd, vmin, vmax) = if is6581 {
                        (&mut s.circuit.mos6581.vdd, 3.0_f32, 30.0_f32)
                    } else {
                        (&mut s.circuit.mos8580.vdd, 2.5_f32, 24.0_f32)
                    };
                    let on = (*vdd - vdd_stock).abs() > 1e-6;
                    let norm = ((*vdd as f32 - vmin) / (vmax - vmin)).clamp(0.0, 1.0);
                    let val_txt = if on { format!("{:.1}V", *vdd) } else { "STK".into() };
                    let (toggled, new_norm, drag, stop) = mod_trimmer_row(ui, iw, "VDD", on, norm, &val_txt, p.err, physical, "Analog supply pin 28 voltage", p);
                    settled &= !drag;
                    released |= stop;
                    if toggled {
                        *vdd = if on { vdd_stock } else { vdd_stock * 0.9 };
                    } else if let Some(n) = new_norm {
                        *vdd = f64::from(vmin + n * (vmax - vmin));
                    }
                }
                // Row 7: SID Clock Bend (live pot)
                {
                    let on = (s.circuit.clock_bend - 1.0).abs() > 1e-4;
                    let norm = ((s.circuit.clock_bend.log2() as f32 + 4.0) / 7.0).clamp(0.0, 1.0);
                    let val_txt = if on { format!("{:.2}×", s.circuit.clock_bend) } else { "1.0×".into() };
                    let (toggled, new_norm, _, _) = mod_trimmer_row(ui, iw, "CLK", on, norm, &val_txt, p.env, true, "SID phi2 clock bend (live pot)", p);
                    if toggled {
                        s.circuit.clock_bend = if on { 1.0 } else { 0.5 };
                    } else if let Some(n) = new_norm {
                        s.circuit.clock_bend = 2f64.powf(f64::from(-4.0 + n * 7.0)).clamp(0.01, 8.0);
                    }
                }

                // 4. Output Jack Load + Base LP
                let lbw = ((iw - 8.0) / 5.0).floor().max(22.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (name, ohms) in [("32", 32.0), ("600", 600.0), ("10K", 10e3), ("47K", 47e3)] {
                        if px_btn(ui, Vec2::new(lbw, 12.0), name, s.board.load_ohms == ohms, p.mint, 4).clicked() {
                            s.board.load_ohms = ohms;
                        }
                    }
                    let mut lp = s.board.c_lp > 0.0;
                    if px_toggle(ui, Vec2::new(lbw, 12.0), "LP", &mut lp, p.mint, 4).on_hover_text("16 kHz C37 output low-pass cap").changed() {
                        s.board.c_lp = if lp { Board::STOCK.c_lp } else { 0.0 };
                    }
                });

                // 5. Compact Pan/Trim readout + All Stock reset
                ui.horizontal(|ui| {
                    let pan_s = if s.pan.abs() < 0.05 { "C".to_string() } else { format!("{:+.1}", s.pan) };
                    caption(ui, &format!("P:{pan_s} {:.1}×", s.gain), p.tx_dim);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let stock = ChipSlot { model: s.model, ..ChipSlot::default() };
                        let modded = (s.circuit, s.board, s.dac) != (stock.circuit, stock.board, stock.dac);
                        if px_btn_colored(ui, Vec2::new(36.0, 12.0), "STOCK", false, p.tx_hi, if modded { p.env } else { p.tx_dim }, 4)
                            .on_hover_text("Reset all circuit mods on this SID to stock")
                            .clicked()
                        {
                            (s.circuit, s.board, s.dac) = (stock.circuit, stock.board, stock.dac);
                        }
                    });
                });
            },
        );

        self.commit_chip(i, old, s, settled, released, emit);
        self.selected = next_selected;
        action
    }

    // ---- LFO Engine Card (Left Lower Bay) ----

    fn lfo_card(&mut self, ui: &mut egui::Ui, size: Vec2, levels: Option<[f32; 4]>, tempo: f32, p: Palette) {
        let in_use = self.matrix_in_use();
        let k = self.lfo_page;
        let accent = p.lfo[k];
        let id = |n: u16| lfo_id(k, n);
        let mut lfo_page = self.lfo_page;
        let mut lfo_mix_open = self.lfo_mix_open;
        let (patch, lr) = (&mut self.patches[self.slot], &mut self.learn);
        let hz = f32::from(patch.speed);
        let users = lfo_users(patch, k);
        let l = &mut patch.lfo[k];

        px_panel(ui, size, "LFO ENGINE", accent, 4, |hdr, ui| {
            for idx in (0..4).rev() {
                let col = p.lfo[idx];
                if px_btn_colored(hdr, Vec2::new(31.0, 12.0), &format!("LFO{}", idx + 1), lfo_page == idx, col, col, 4).clicked() {
                    lfo_page = idx;
                }
            }
            let iw = ui.available_width();
                // 1. Shape & MIDI Sync row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let r = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (sh, lbl) in [
                                (LfoShape::Triangle, "TRI"),
                                (LfoShape::Saw, "SAW"),
                                (LfoShape::Ramp, "RMP"),
                                (LfoShape::Pulse, "SQR"),
                                (LfoShape::Random, "RND"),
                                (LfoShape::Flat, "FLT"),
                            ] {
                                if px_btn(ui, Vec2::new(29.0, 13.0), lbl, l.shape == sh, accent, 4).clicked() {
                                    l.shape = sh;
                                }
                            }
                        })
                        .response;
                    lr.attach(&r, id(0));
                    ui.add_space(4.0);
                    lr.attach(&sync_choice_compact(ui, &mut l.sync, p.env), id(16));
                });

                // 2. 4 Pixel Dials + 2×2 Flag toggles
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    if l.sync == SyncMode::Off {
                        let mut sp = i32::from(l.speed);
                        let r = knob(ui, "SPD", &mut sp, 0, 127, 20, |v| hertz_short(hz / curves::lfo_cycle_updates(v as f32)), accent);
                        l.speed = sp as u8;
                        lr.attach(&r, id(1));
                    } else {
                        lr.attach(&division_knob(ui, "CYC", &mut l.division, Division::QUARTER, p.env), id(17));
                    }
                    lr.attach(&knob_u8(ui, "DEP", &mut l.depth, 127, 64, accent), id(2));
                    lr.attach(&knob_u8(ui, "S&H", &mut l.sample_hold, 127, 0, accent), id(3));
                    lr.attach(&knob_u8(ui, "FADE", &mut l.fade_in, 127, 0, accent), id(4));

                    let fw = ((iw - 178.0) * 0.5).floor().max(42.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            lr.attach(&px_toggle(ui, Vec2::new(fw, 16.0), ">0", &mut l.above_zero, accent, 4), id(5));
                            lr.attach(&px_toggle(ui, Vec2::new(fw, 16.0), "INV", &mut l.invert, accent, 4), id(6));
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            lr.attach(&px_toggle(ui, Vec2::new(fw, 16.0), "KEY", &mut l.sync_note_on, accent, 4), id(7));
                            lr.attach(&px_toggle(ui, Vec2::new(fw, 16.0), "OFF", &mut l.sync_note_off, accent, 4), id(8));
                        });
                    });
                });

                // 3. Destination + Target + Amount + [ADD/LACE/CTRL] Popover trigger
                px_well(ui, Vec2::new(iw, 19.0), false, None, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        caption(ui, "DST", p.tx_dim);
                        lr.attach(&crate::modview::dest_picker(ui, ("lfo dest", k), &mut l.dest, &in_use), id(18));
                        if px_sprite_btn(ui, Vec2::new(16.0, 14.0), Sprite::Target, false, accent, "Target: click a knob & drag up/down").clicked() {
                            lr.mods.start(crate::modview::TargetFor::Lfo(k as u8), accent, 0.0, 2.0, l.amount, format!("LFO {}", k + 1));
                        }
                        if l.dest.is_some() {
                            let mut a = i32::from(l.amount);
                            let r = ui.add(egui::DragValue::new(&mut a).range(-127..=127).speed(1.0).suffix("%"));
                            l.amount = a as i8;
                            lr.attach(&r, id(18));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if px_btn_colored(ui, Vec2::new(72.0, 14.0), "ADD/LACE ▾", lfo_mix_open, p.env, p.env, 4)
                                .on_hover_text("LFO Add, Lace & Controller routing submenu")
                                .clicked()
                            {
                                lfo_mix_open = !lfo_mix_open;
                            }
                        });
                    });
                });

                // 4. Stepped Pixel CRT LFO Scope
                let cycle = if l.sync == SyncMode::Off {
                    curves::lfo_cycle_updates(f32::from(l.speed))
                } else {
                    (l.division.beats() as f32 / tempo.max(0.1)) * hz
                };
                let ys = lfo_shape(l, cycle);
                let trace_h = (ui.available_height() - 22.0).clamp(38.0, 82.0).floor();
                let tr = theme::trace(ui, Vec2::new(iw, trace_h), &ys, accent, true);
                let rate_txt = if l.sync == SyncMode::Off {
                    format!("2 CYC · {} · S&H {}", hertz(hz / cycle), l.sample_hold)
                } else {
                    format!("{} @ {:.0} BPM", l.division.name(), tempo * 60.0)
                };
                pixel::draw_text(ui.painter(), Pos2::new(tr.left() + 4.0, tr.top() + 3.0), &rate_txt, accent, 4, true);
                let mods_str = if users.is_empty() {
                    "MODS: NONE YET".to_string()
                } else {
                    format!("MODS: {}", users.join(" · "))
                };
                pixel::draw_text(ui.painter(), Pos2::new(tr.left() + 4.0, tr.bottom() - 8.0), &mods_str, p.tx_dim, 4, false);

                // 5. Always-visible Live 4-LFO Bipolar Pixel Meters
                px_well(ui, Vec2::new(iw, 18.0), false, None, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        caption(ui, "LIVE", p.tx_dim);
                        let mw = ((iw - 86.0) / 4.0).floor().max(26.0);
                        for j in 0..4 {
                            caption(ui, &format!("L{}", j + 1), p.lfo[j]);
                            theme::meter(ui, Vec2::new(mw, 10.0), levels.map_or(0.0, |v| v[j]), p.lfo[j]);
                        }
                    });
                });
            },
        );
        self.lfo_page = lfo_page;
        self.lfo_mix_open = lfo_mix_open;
    }

    /// Floating 16-bit popover for LFO Add, Lace & Control Source→Dest.
    fn lfo_mix_popover(&mut self, ctx: &egui::Context, p: Palette) {
        let k = self.lfo_page;
        let accent = p.lfo[k];
        let id = |n: u16| lfo_id(k, n);
        let mut open = self.lfo_mix_open;
        let screen = ctx.screen_rect();
        let pos = Pos2::new((screen.left() + 140.0).min(screen.right() - 330.0), (screen.bottom() - 186.0).max(screen.top() + 30.0));
        egui::Window::new(format!("LFO {} · ADD / LACE / CONTROL", k + 1))
            .open(&mut open)
            .default_pos(pos)
            .resizable(false)
            .collapsible(false)
            .fixed_size(Vec2::new(320.0, 128.0))
            .show(ctx, |ui| {
                let (patch, lr) = (&mut self.patches[self.slot], &mut self.learn);
                let l = &mut patch.lfo[k];
                ui.horizontal(|ui| {
                    let add_c = p.lfo[usize::from(l.add)];
                    lr.attach(&knob_u8(ui, "ADD", &mut l.add_depth, 127, 0, add_c), id(10));
                    ui.vertical(|ui| {
                        caption(ui, "ADD LFO", p.tx_dim);
                        lr.attach(&lfo_pick(ui, &mut l.add), id(9));
                    });
                    ui.add_space(10.0);
                    let lace_c = if l.lace_with == 0 { p.tx_dim } else { p.lfo[usize::from(l.lace_with - 1)] };
                    lr.attach(&knob_u8(ui, "LACE", &mut l.lace, 127, 0, lace_c), id(11));
                    ui.vertical(|ui| {
                        caption(ui, "LACE WITH", p.tx_dim);
                        let r = ui
                            .horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 1.0;
                                if px_btn(ui, Vec2::new(13.0, 12.0), "0", l.lace_with == 0, p.tx_dim, 4).clicked() {
                                    l.lace_with = 0;
                                }
                                for j in 0..4u8 {
                                    let col = p.lfo[usize::from(j)];
                                    if px_btn_colored(ui, Vec2::new(13.0, 12.0), &format!("{}", j + 1), l.lace_with == j + 1, col, col, 4).clicked() {
                                        l.lace_with = j + 1;
                                    }
                                }
                            })
                            .response;
                        lr.attach(&r, id(12));
                    });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    caption(ui, "CTRL", p.tx_dim);
                    let sources = [
                        (CtrlSource::ModWheel, "Mod wheel"),
                        (CtrlSource::PitchBend, "Pitch bend"),
                        (CtrlSource::Velocity, "Velocity"),
                        (CtrlSource::Aftertouch, "Aftertouch"),
                        (CtrlSource::Cc(0), "Ctrl 1"),
                        (CtrlSource::Cc(1), "Ctrl 2"),
                        (CtrlSource::Cc(2), "Ctrl 3"),
                        (CtrlSource::Cc(3), "Ctrl 4"),
                        (CtrlSource::Lfo(0), "LFO 1"),
                        (CtrlSource::Lfo(1), "LFO 2"),
                        (CtrlSource::Lfo(2), "LFO 3"),
                        (CtrlSource::Lfo(3), "LFO 4"),
                    ];
                    let name = sources.iter().find(|s| s.0 == l.ctrl_source).map_or("?", |s| s.1);
                    let r = egui::ComboBox::from_id_salt("ctrl_src").width(82.0).selected_text(name).show_ui(ui, |ui| {
                        for (s, n) in sources {
                            ui.selectable_value(&mut l.ctrl_source, s, n);
                        }
                    });
                    lr.attach(&r.response, id(13));
                    let r = ui
                        .horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            for (d, lbl) in [
                                (CtrlDest::None, "OFF"),
                                (CtrlDest::Depth, "DEP"),
                                (CtrlDest::Speed, "SPD"),
                                (CtrlDest::SampleHold, "S&H"),
                                (CtrlDest::Lace, "LAC"),
                            ] {
                                if px_btn(ui, Vec2::new(26.0, 14.0), lbl, l.ctrl_dest == d, accent, 4).clicked() {
                                    l.ctrl_dest = d;
                                }
                            }
                        })
                        .response;
                    lr.attach(&r, id(14));
                });
                if l.ctrl_dest != CtrlDest::None {
                    ui.horizontal(|ui| {
                        caption(ui, "TO", p.tx_dim);
                        lr.attach(&hslider_u8(ui, 160.0, &mut l.ctrl_value, 127, 0, accent, "Controller target value"), id(15));
                        caption(ui, &l.ctrl_value.to_string(), accent);
                    });
                }
            });
        self.lfo_mix_open = open;
    }

    // ---- Center Lower Bay: Always-On Live Mod Matrix + Mod Envs 1-4 ----

    fn mod_center_card(&mut self, ui: &mut egui::Ui, size: Vec2, p: Palette) {
        let in_use = self.matrix_in_use();
        let is_mx = self.mod_tab == ModTab::Matrix;
        let mut tab = self.mod_tab;
        let mut env_page = self.env_page;
        let title = if is_mx { "MOD MATRIX" } else { "MOD ENVS" };
        let accent = if is_mx { p.cyan } else { p.env };

        px_panel(ui, size, title, accent, 4, |hdr, ui| {
            if px_btn(hdr, Vec2::new(72.0, 12.0), "MOD ENVS 1-4", !is_mx, p.env, 4).clicked() {
                tab = ModTab::Envs;
            }
            if px_btn(hdr, Vec2::new(78.0, 12.0), &format!("MATRIX ({}/64)", in_use.len()), is_mx, p.cyan, 4).clicked() {
                tab = ModTab::Matrix;
            }
            let iw = ui.available_width();
            if is_mx {
                self.matrix_body(ui, iw, &in_use, p);
            } else {
                self.env_body(ui, iw, &in_use, &mut env_page, p);
            }
        });
        self.mod_tab = tab;
        self.env_page = env_page;
    }

    fn matrix_body(&mut self, ui: &mut egui::Ui, iw: f32, in_use: &[usize], p: Palette) {
        use crate::modview::{self, TargetFor};
        use sidv_fw::os::modulation::{MATRIX_SLOTS, MatrixSlot};

        let (patch, lr) = (&mut self.patches[self.slot], &mut self.learn);
        // 1. Direct routes ticker
        px_well(ui, Vec2::new(iw, 15.0), false, None, |ui| {
            ui.horizontal(|ui| {
                caption(ui, "DIRECT:", p.tx_dim);
                let mut any = false;
                for (k, d) in patch.env.iter().map(|e| e.dest).enumerate() {
                    if let Some(d) = d {
                        any = true;
                        caption(ui, &format!("E{}▶{}", k + 1, short_dest(d)), p.env);
                    }
                }
                for (k, d) in patch.lfo.iter().map(|l| l.dest).enumerate() {
                    if let Some(d) = d {
                        any = true;
                        caption(ui, &format!("L{}▶{}", k + 1, short_dest(d)), p.lfo[k]);
                    }
                }
                if !any {
                    caption(ui, "NONE · CLICK TARGET (⌖) TO ROUTE", p.tx_dim);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    caption(ui, ">=2KHZ SUB-TICK", p.mint);
                });
            });
        });

        // 2. Scrollable Matrix rows inside recessed scanline well
        let (mut delete, mut target) = (None, None);
        let list_h = (ui.available_height() - 20.0).max(70.0);
        px_well(ui, Vec2::new(iw, list_h), true, None, |ui| {
            egui::ScrollArea::vertical().id_salt("synth_matrix_rows").max_height(list_h - 4.0).auto_shrink([false, false]).show(ui, |ui| {
                if in_use.is_empty() {
                    caption(ui, "NO SLOTS YET: CLICK + ADD MOD SLOT, PICK SOURCE, THEN TARGET (⌖) A KNOB", p.tx_dim);
                }
                for &k in in_use {
                    let m = &mut patch.matrix[k];
                    let colour = m.source.map_or(p.tx_dim, modview::source_colour);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        px_toggle(ui, Vec2::new(18.0, 15.0), &format!("{}", k + 1), &mut m.on, colour, 4);
                        ui.allocate_ui_with_layout(Vec2::new(66.0, 16.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            modview::source_picker(ui, ("smx src", k), &mut m.source, None);
                        });
                        ui.allocate_ui_with_layout(Vec2::new(52.0, 16.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            modview::source_picker(ui, ("smx via", k), &mut m.via, Some("---"));
                        });
                        // Interactive bipolar amount bar + numeric readout
                        let mut a = i32::from(m.amount);
                        let r_amt = bipolar_drag_bar(ui, 44.0, &mut a, -127, 127, 0, colour, "Modulation amount (-127..+127)");
                        m.amount = a as i8;
                        lr.attach(&r_amt, sidv_fw::param::matrix_id(k, false));
                        caption(ui, &format!("{:+3}", m.amount), colour);

                        let mut b = i32::from(m.bias);
                        let r_bias = ui
                            .add(egui::DragValue::new(&mut b).range(-64..=64).speed(1.0).prefix("B:"))
                            .on_hover_text("Range bias: 0 = centred, + = above knob, - = below");
                        m.bias = b as i8;
                        lr.attach(&r_bias, sidv_fw::param::matrix_id(k, true));

                        caption(ui, "▶", p.tx_dim);
                        let dest_w = (ui.available_width() - 38.0).max(76.0);
                        ui.allocate_ui_with_layout(Vec2::new(dest_w, 16.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            modview::dest_picker(ui, ("smx dest", k), &mut m.dest, in_use);
                        });
                        if px_sprite_btn(ui, Vec2::new(16.0, 15.0), Sprite::Target, false, colour, "Target: click a knob & drag for range").clicked() {
                            target = Some(k);
                        }
                        if px_sprite_btn(ui, Vec2::new(15.0, 15.0), Sprite::Remove, false, p.err, "Remove slot").clicked() {
                            delete = Some(k);
                        }
                    });
                }
            });
        });

        // 3. Footer
        ui.horizontal(|ui| {
            if ui.add_enabled_ui(in_use.len() < MATRIX_SLOTS, |ui| px_btn_colored(ui, Vec2::new(84.0, 15.0), "+ ADD MOD SLOT", false, p.mint, p.mint, 4)).inner.clicked() {
                modview::add_slot(patch);
            }
            caption(ui, "CLICK TARGET (⌖) THEN DRAG ANY KNOB OR FADER", p.tx_dim);
        });

        if let Some(k) = delete {
            patch.matrix[k] = MatrixSlot::EMPTY;
        }
        if let Some(k) = target {
            let m = patch.matrix[k];
            let colour = m.source.map_or(p.cyan, modview::source_colour);
            lr.mods.start(TargetFor::Matrix(k as u8), colour, f32::from(m.bias) / 64.0, 1.0, m.amount, format!("Slot {}", k + 1));
        }
    }

    fn env_body(&mut self, ui: &mut egui::Ui, iw: f32, in_use: &[usize], env_page: &mut usize, p: Palette) {
        let k = *env_page;
        let ecols = [p.osc[0], p.osc[2], p.lfo[2], p.osc[1]];
        let accent = ecols[k];
        let id = |n: u16| ParamId(304 + k as u16 * 16 + n);
        let (patch, lr) = (&mut self.patches[self.slot], &mut self.learn);
        let hz = f32::from(patch.speed);
        let e = &mut patch.env[k];

        ui.horizontal(|ui| {
            for (idx, &col) in ecols.iter().enumerate() {
                if px_btn_colored(ui, Vec2::new(48.0, 13.0), &format!("ENV {}", idx + 1), *env_page == idx, col, col, 4).clicked() {
                    *env_page = idx;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                lr.attach(&px_toggle(ui, Vec2::new(48.0, 13.0), "INVERT", &mut e.invert, accent, 4), id(5));
            });
        });

        ui.horizontal(|ui| {
            let pad = ((iw - 220.0) * 0.5).max(0.0);
            ui.add_space(pad);
            ui.spacing_mut().item_spacing.x = 5.0;
            lr.attach(&knob_u8(ui, "DEPTH", &mut e.depth, 127, 0, accent), id(0));
            lr.attach(&knob_u8(ui, "ATK", &mut e.attack, 127, 0, accent), id(1));
            lr.attach(&knob_u8(ui, "DEC", &mut e.decay, 127, 40, accent), id(2));
            lr.attach(&knob_u8(ui, "SUS", &mut e.sustain, 127, 64, accent), id(3));
            lr.attach(&knob_u8(ui, "REL", &mut e.release, 127, 40, accent), id(4));
        });

        px_well(ui, Vec2::new(iw, 18.0), false, None, |ui| {
            ui.horizontal(|ui| {
                caption(ui, "DESTINATION:", p.tx_dim);
                crate::modview::dest_picker(ui, ("env dest", k), &mut e.dest, in_use);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if px_btn_colored(ui, Vec2::new(66.0, 13.0), "⌖ TARGET", false, accent, accent, 4).clicked() {
                        let amount = e.depth.min(127) as i8 * if e.invert { -1 } else { 1 };
                        lr.mods.start(crate::modview::TargetFor::Env(k as u8), accent, 1.0, 1.0, amount, format!("Env {}", k + 1));
                    }
                });
            });
        });

        let (a, d, r) = (curves::filter_env_updates(e.attack), curves::filter_env_updates(e.decay), curves::filter_env_updates(e.release));
        let sign = if e.invert { -1.0 } else { 1.0 };
        let ys = env_shape(a, d, f32::from(e.sustain) / 127.0, r).map(|y| sign * y * f32::from(e.depth) / 127.0);
        let tr_h = ui.available_height().max(48.0);
        let tr = theme::trace(ui, Vec2::new(iw, tr_h), &ys, accent, true);
        pixel::draw_text(
            ui.painter(),
            Pos2::new(tr.left() + 4.0, tr.bottom() - 8.0),
            &format!("ATK {} · DEC {} · REL {}", time(a, hz), time(d, hz), time(r, hz)),
            p.tx_dim,
            4,
            false,
        );
    }

    // ---- Play, Macros & Playable 2-Octave 16-Bit Pixel Keybed (Right Lower Bay) ----

    fn play_card(&mut self, ui: &mut egui::Ui, size: Vec2, p: Palette, emit: &mut impl FnMut(EngineCommand)) {
        let mut mouse_trigger: Option<Option<u8>> = None;
        let mut wheel_send: Option<f32> = None;
        let mut bend_send: Option<f32> = None;
        let sounding_snapshot = self.sounding.clone();
        let sounding_str = self.sounding_text();
        let mut octave = self.octave;
        let mut wheel = self.mod_wheel;
        let mut bend = self.pitch_bend;
        let cur_mouse = self.mouse_note;

        let (patch, lr) = (&mut self.patches[self.slot], &mut self.learn);
        px_panel(ui, size, "PLAY & CTRL", p.mint, 2, |hdr, ui| {
            lr.attach(&px_toggle(hdr, Vec2::new(30.0, 12.0), "RET", &mut patch.reinit, p.mint, 4).on_hover_text("Retrigger envelopes"), play_id(2));
            lr.attach(&px_toggle(hdr, Vec2::new(30.0, 12.0), "LEG", &mut patch.legato, p.mint, 4).on_hover_text("Legato mode"), play_id(1));
            let iw = ui.available_width();
                let cw = ((iw - 3.0) * 0.5).floor();
                // 1. 2×2 Assignable Macro Pixel Sliders (CTRL 1-4)
                for row in 0..2 {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for col in 0..2 {
                            let n = row * 2 + col;
                            px_well(ui, Vec2::new(cw, 26.0), false, None, |ui| {
                                ui.spacing_mut().item_spacing.y = 1.0;
                                ui.horizontal(|ui| {
                                    caption(ui, &format!("CTRL {}", n + 1), p.fantasy);
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        caption(ui, &patch.ctrl[n].to_string(), p.tx_hi);
                                    });
                                });
                                let r = hslider_u8(ui, cw - 8.0, &mut patch.ctrl[n], 127, 0, p.fantasy, "Assignable macro controller (right-click = MIDI Learn)");
                                lr.attach(&r, play_id(5 + n as u16));
                            });
                        }
                    });
                }

                // 2. Engine rate, Hard cut, Mod Wheel & Pitch Bend
                px_well(ui, Vec2::new(iw, 34.0), false, None, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.horizontal(|ui| {
                        caption(ui, "UPD", p.tx_dim);
                        let mut sp = i32::from(patch.speed);
                        let r = ui.add(egui::DragValue::new(&mut sp).range(50..=200).suffix(" Hz"));
                        patch.speed = sp as u8;
                        lr.attach(&r, play_id(3));
                        caption(ui, "HCUT", p.tx_dim);
                        let mut hc = i32::from(patch.hcut);
                        let r = ui.add(egui::DragValue::new(&mut hc).range(0..=15));
                        patch.hcut = hc as u8;
                        lr.attach(&r, play_id(4));
                        caption(ui, &format!("{:.0}MS", f32::from(patch.hcut) / f32::from(patch.speed) * 1000.0), p.tx_dim);
                    });
                    ui.horizontal(|ui| {
                        let hw = ((iw - 48.0) * 0.5).floor().max(40.0);
                        caption(ui, "MOD", p.tx_dim);
                        if hslider_f32(ui, hw, &mut wheel, 0.0, 1.0, 0.0, p.env, "Mod wheel (CC 1)").changed() {
                            wheel_send = Some(wheel);
                        }
                        caption(ui, "BND", p.tx_dim);
                        let r = hslider_f32(ui, hw, &mut bend, -1.0, 1.0, 0.0, p.mint, "Pitch bend (spring return)");
                        if r.changed() {
                            bend_send = Some(bend);
                        }
                        if r.drag_stopped() {
                            bend = 0.0;
                            bend_send = Some(0.0);
                        }
                    });
                });

                // 3. Octave & Sounding Readout
                ui.horizontal(|ui| {
                    caption(ui, "OCT", p.tx_dim);
                    if px_btn(ui, Vec2::new(13.0, 12.0), "-", false, p.tx_hi, 4).clicked() {
                        octave = octave.saturating_sub(1);
                    }
                    caption(ui, &octave.to_string(), p.tx_hi);
                    if px_btn(ui, Vec2::new(13.0, 12.0), "+", false, p.tx_hi, 4).clicked() {
                        octave = (octave + 1).min(7);
                    }
                    caption(ui, &format!("PLAY: {sounding_str}"), p.mint);
                });

                // 4. Playable 2-Octave 16-Bit Pixel Keybed!
                let kh = ui.available_height().clamp(44.0, 74.0).floor();
                mouse_trigger = draw_pixel_keybed(ui, Vec2::new(iw, kh), octave, &sounding_snapshot, cur_mouse, p);
            },
        );

        self.octave = octave;
        self.mod_wheel = wheel;
        self.pitch_bend = bend;
        if let Some(w) = wheel_send {
            self.controller(Source::Cc(1), (w * 4_294_967_295.0) as u32, emit);
        }
        if let Some(b) = bend_send {
            let v = if b == 0.0 { 0x8000_0000 } else { ((b + 1.0) * 0.5 * 4_294_967_295.0) as u32 };
            self.controller(Source::PitchBend, v, emit);
        }
        if let Some(next_note) = mouse_trigger
            && next_note != self.mouse_note
        {
            if let Some(old_n) = self.mouse_note.take() {
                self.note_off(old_n, emit);
            }
            if let Some(new_n) = next_note {
                self.mouse_note = Some(new_n);
                self.note_on(new_n, emit);
            }
        }
    }
}

/// Fixed-height inline 16-bit pixel trimmer row for Chip Mods:
/// returns `(toggle_clicked, dragged_or_clicked_norm_0_to_1, is_dragged, drag_stopped)`.
#[allow(clippy::too_many_arguments)]
fn mod_trimmer_row(
    ui: &mut egui::Ui,
    width: f32,
    label: &str,
    on: bool,
    norm: f32,
    readout: &str,
    accent: Color32,
    enabled: bool,
    tip: &str,
    p: Palette,
) -> (bool, Option<f32>, bool, bool) {
    let mut toggled = false;
    let mut new_norm = None;
    let mut dragged = false;
    let mut stopped = false;

    ui.add_enabled_ui(enabled, |ui| {
        let (row_rect, _) = ui.allocate_exact_size(Vec2::new(width, 15.0), Sense::hover());
        let painter = ui.painter_at(row_rect);
        pixel::draw_well(&painter, row_rect, false, if on { Some(accent) } else { None }, p);

        // Toggle button on left
        let btn_rect = Rect::from_min_size(Pos2::new(row_rect.left() + 1.0, row_rect.top() + 1.0), Vec2::new(30.0, 13.0));
        let btn_resp = ui.interact(btn_rect, ui.id().with(("mod_tog", label)), Sense::click());
        let hot_b = btn_resp.hovered();
        if on {
            pixel::px_rect(&painter, btn_rect.left(), btn_rect.top(), btn_rect.width(), btn_rect.height(), accent);
            pixel::draw_text_center(&painter, btn_rect.center().x, btn_rect.top() + 4.0, label, Color32::from_rgb(6, 10, 15), 4, false);
        } else {
            pixel::px_rect(&painter, btn_rect.left(), btn_rect.top(), btn_rect.width(), btn_rect.height(), if hot_b { p.btn_hover } else { p.btn_bg });
            pixel::px_rect(&painter, btn_rect.left(), btn_rect.top(), btn_rect.width(), 1.0, if hot_b { accent } else { p.btn_hi });
            pixel::draw_text_center(&painter, btn_rect.center().x, btn_rect.top() + 4.0, label, if hot_b { p.tx_hi } else { p.tx_main }, 4, true);
        }
        if btn_resp.clicked() {
            toggled = true;
        }
        if hot_b {
            pixel::set_hover_msg(ui.ctx(), tip);
        }
        btn_resp.on_hover_text(tip);

        // Segmented pixel bar in middle (clickable & draggable!)
        let bar_x = (row_rect.left() + 34.0).round();
        let bar_w = (row_rect.width() - 68.0).max(36.0).round();
        let bar_rect = Rect::from_min_size(Pos2::new(bar_x, row_rect.top() + 2.0), Vec2::new(bar_w, 11.0));
        let bar_resp = ui.interact(bar_rect, ui.id().with(("mod_bar", label)), Sense::click_and_drag());
        if (bar_resp.dragged() || bar_resp.clicked())
            && let Some(pos) = bar_resp.interact_pointer_pos()
        {
            new_norm = Some(((pos.x - bar_rect.left()) / bar_rect.width().max(1.0)).clamp(0.0, 1.0));
        }
        dragged = bar_resp.dragged();
        stopped = bar_resp.drag_stopped();
        let segs = 10usize;
        let seg_step = (bar_w / segs as f32).floor().max(3.0);
        let seg_w = (seg_step - 1.0).max(2.0);
        for k in 0..segs {
            let lit = on && ((k as f32 + 0.5) / segs as f32) <= norm.max(0.05);
            pixel::px_rect(&painter, bar_x + k as f32 * seg_step, row_rect.top() + 4.0, seg_w, 7.0, if lit { accent } else { p.bevel_mid });
        }
        if bar_resp.hovered() || dragged {
            pixel::set_hover_msg(ui.ctx(), format!("{tip} ({readout})"));
        }
        bar_resp.on_hover_text(tip);

        // Crisp value readout on right
        pixel::draw_text(&painter, Pos2::new(row_rect.right() - 30.0, row_rect.top() + 5.0), readout, if on { accent } else { p.tx_dim }, 4, false);
    });
    (toggled, new_norm, dragged, stopped)
}

/// Interactive bipolar pixel amount bar for Mod Matrix rows.
#[allow(clippy::too_many_arguments)]
fn bipolar_drag_bar(ui: &mut egui::Ui, width: f32, value: &mut i32, min: i32, max: i32, default: i32, accent: Color32, tip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 13.0), Sense::click_and_drag());
    let old = *value;
    let span = (max - min).max(1) as f32;
    if (resp.dragged() || resp.clicked())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let norm = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        *value = (min as f32 + norm * span).round() as i32;
    }
    if resp.double_clicked() {
        *value = default;
    }
    let p = pixel::palette(ui.ctx());
    let painter = ui.painter_at(rect);
    let x = rect.left().round();
    let y = rect.top().round();
    let w = rect.width().round();
    let h = rect.height().round();
    pixel::px_rect(&painter, x, y, w, h, p.bevel_outer);
    pixel::px_rect(&painter, x + 1.0, y + 1.0, w - 2.0, h - 2.0, p.well_bg);
    let cx = (x + w * 0.5).round();
    let norm = (*value as f32 / max.abs().max(1) as f32).clamp(-1.0, 1.0);
    let bw = (norm.abs() * (w * 0.5 - 2.0)).round();
    if bw >= 1.0 {
        let bx = if norm >= 0.0 { cx + 1.0 } else { cx - bw };
        pixel::px_rect(&painter, bx, y + 2.0, bw, h - 4.0, accent);
    }
    pixel::px_rect(&painter, cx, y + 1.0, 1.0, h - 2.0, p.bevel_hi);
    let mut r = resp.on_hover_text(tip);
    if *value != old {
        r.mark_changed();
    }
    r
}

/// Interactive 2-octave 16-bit beveled pixel piano keybed.
/// Returns `Some(note_opt)` when pointer state changes.
fn draw_pixel_keybed(ui: &mut egui::Ui, size: Vec2, octave: u8, sounding: &[u8], current_mouse: Option<u8>, p: Palette) -> Option<Option<u8>> {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    pixel::draw_well(&painter, rect, false, Some(p.bevel_mid), p);

    let base_midi = 12u8.saturating_mul(octave + 1);
    const WHITE_OFFS: [u8; 14] = [0, 2, 4, 5, 7, 9, 11, 12, 14, 16, 17, 19, 21, 23];
    const BLACK_AFTER: [(usize, u8); 10] = [(0, 1), (1, 3), (3, 6), (4, 8), (5, 10), (7, 13), (8, 15), (10, 18), (11, 20), (12, 22)];

    let inner = rect.shrink2(Vec2::new(3.0, 3.0));
    let wk_w = (inner.width() / 14.0).floor().max(10.0);
    let start_x = (inner.left() + (inner.width() - wk_w * 14.0) * 0.5).round();
    let wk_h = inner.height().round();
    let bk_w = (wk_w * 0.62).floor().max(6.0);
    let bk_h = (wk_h * 0.56).floor().max(22.0);

    // Draw white keys
    for (k, &off) in WHITE_OFFS.iter().enumerate() {
        let note = base_midi.saturating_add(off).min(127);
        let held = sounding.contains(&note);
        let x0 = start_x + k as f32 * wk_w;
        pixel::px_rect(&painter, x0, inner.top(), wk_w - 1.0, wk_h, if held { p.cyan } else { p.key_w });
        pixel::px_rect(&painter, x0, inner.bottom() - 4.0, wk_w - 1.0, 4.0, if held { p.cyan_dim } else { p.key_w_sh });
        pixel::px_rect(&painter, x0, inner.top(), 1.0, wk_h, pixel::with_alpha(Color32::WHITE, 80));
        if k % 7 == 0 {
            let oct_n = i32::from(octave) + (k as i32 / 7);
            pixel::draw_text(&painter, Pos2::new(x0 + 2.0, inner.bottom() - 12.0), &format!("C{oct_n}"), Color32::from_rgb(20, 30, 42), 4, false);
        }
    }

    // Draw black sharps
    let mut black_rects = Vec::with_capacity(10);
    for &(after, off) in &BLACK_AFTER {
        let note = base_midi.saturating_add(off).min(127);
        let held = sounding.contains(&note);
        let bx = (start_x + (after + 1) as f32 * wk_w - bk_w * 0.5 - 0.5).round();
        let br = Rect::from_min_size(Pos2::new(bx, inner.top()), Vec2::new(bk_w, bk_h));
        black_rects.push((br, note));
        pixel::px_rect(&painter, bx, inner.top(), bk_w, bk_h, p.bevel_outer);
        pixel::px_rect(&painter, bx + 1.0, inner.top(), bk_w - 2.0, bk_h - 2.0, if held { p.osc[0] } else { p.key_b });
        pixel::px_rect(&painter, bx + 2.0, inner.top() + 1.0, 1.0, bk_h - 5.0, pixel::with_alpha(Color32::WHITE, 36));
    }

    // Hit test mouse presses (black keys first, then white keys)
    if (resp.is_pointer_button_down_on() || resp.dragged())
        && let Some(pos) = resp.interact_pointer_pos()
    {
        for &(br, note) in &black_rects {
            if br.contains(pos) {
                pixel::set_hover_msg(ui.ctx(), format!("PLAYING {}", note_name(note)));
                return Some(Some(note));
            }
        }
        let idx = ((pos.x - start_x) / wk_w).floor() as i32;
        if (0..14).contains(&idx) {
            let note = base_midi.saturating_add(WHITE_OFFS[idx as usize]).min(127);
            pixel::set_hover_msg(ui.ctx(), format!("PLAYING {}", note_name(note)));
            return Some(Some(note));
        }
    } else if current_mouse.is_some() {
        return Some(None);
    }
    None
}

fn short_dest(id: ParamId) -> String {
    sidv_fw::param::info(id).map_or_else(|| "?".into(), |i| i.name.chars().take(8).collect())
}

fn osc_id(i: usize, k: u16) -> ParamId {
    ParamId(i as u16 * 32 + k)
}

fn filter_id(k: u16) -> ParamId {
    ParamId(96 + k)
}

fn lfo_id(n: usize, k: u16) -> ParamId {
    ParamId(128 + n as u16 * 32 + k)
}

fn play_id(k: u16) -> ParamId {
    ParamId(256 + k)
}

/// A registry group's name in menus.
pub(crate) fn section_name(g: sidv_fw::param::Group) -> String {
    use sidv_fw::param::Group;
    match g {
        Group::Osc(n) => format!("OSC {}", n + 1),
        Group::Filter => "Filter".into(),
        Group::Lfo(n) => format!("LFO {}", n + 1),
        Group::Play => "Play".into(),
        Group::Chip => "Chip".into(),
        Group::Env(n) => format!("Env {}", n + 1),
        Group::Matrix => "Matrix".to_string(),
    }
}

/// MIDI sync: off, free-running (the tempo) or start/stop (the song position).
pub(crate) fn sync_choice(ui: &mut egui::Ui, mode: &mut SyncMode) -> egui::Response {
    let p = pixel::palette(ui.ctx());
    sync_choice_compact(ui, mode, p.env)
}

fn sync_choice_compact(ui: &mut egui::Ui, mode: &mut SyncMode, accent: Color32) -> egui::Response {
    let mut changed = false;
    let mut r = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (v, lbl) in [(SyncMode::Off, "OFF"), (SyncMode::Free, "FRE"), (SyncMode::Transport, "CLK")] {
                if px_btn(ui, Vec2::new(28.0, 13.0), lbl, *mode == v, accent, 4).clicked() && *mode != v {
                    *mode = v;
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

/// A note value knob (drag up = shorter).
pub(crate) fn division_knob(ui: &mut egui::Ui, label: &str, d: &mut Division, default: Division, accent: Color32) -> egui::Response {
    let mut v = i32::from(d.0);
    let r = knob(ui, label, &mut v, 0, DIVISIONS.len() as i32 - 1, i32::from(default.0), |v| DIVISIONS[v as usize].0.to_string(), accent);
    d.0 = v as u8;
    r
}

fn env_shape(a: f32, d: f32, s: f32, r: f32) -> [f32; 160] {
    let hold = 0.25 * (a + d + r);
    let total = a + d + hold + r;
    std::array::from_fn(|i| {
        let t = total * i as f32 / 159.0;
        if t < a {
            t / a
        } else if t < a + d {
            1.0 - (1.0 - s) * (t - a) / d
        } else if t < a + d + hold {
            s
        } else {
            s * (1.0 - (t - a - d - hold) / r).max(0.0)
        }
    })
}

fn lfo_shape(l: &sidv_fw::os::patch::Lfo, cycle: f32) -> [f32; 200] {
    let hold = f32::from(l.sample_hold);
    std::array::from_fn(|i| {
        let mut pos = 2.0 * cycle * i as f32 / 199.0;
        if hold >= 1.0 {
            pos = (pos / hold).floor() * hold;
        }
        let u = (pos / cycle).fract();
        let mut v = match l.shape {
            LfoShape::Triangle => 1.0 - 4.0 * (u - 0.5).abs(),
            LfoShape::Saw => 2.0 * u - 1.0,
            LfoShape::Ramp => 1.0 - 2.0 * u,
            LfoShape::Pulse => if u < 0.5 { 1.0 } else { -1.0 },
            LfoShape::Random => [0.6, -0.3, 0.9, -0.8][(pos / cycle) as usize % 4],
            LfoShape::Flat => 1.0,
        };
        if l.above_zero {
            v = v.abs();
        }
        if l.invert {
            v = -v;
        }
        v * f32::from(l.depth) / 127.0
    })
}

fn time(updates: f32, hz: f32) -> String {
    let ms = updates / hz * 1000.0;
    if ms < 1000.0 { format!("{ms:.0}MS") } else { format!("{:.1}S", ms / 1000.0) }
}

fn hertz(f: f32) -> String {
    if f < 10.0 { format!("{f:.2} HZ") } else { format!("{f:.0} HZ") }
}

fn hertz_short(f: f32) -> String {
    if f < 10.0 { format!("{f:.2}") } else { format!("{f:.0}HZ") }
}

/// What LFO `k` modulates in `p`, for the overview.
fn lfo_users(p: &Patch, k: usize) -> Vec<String> {
    let k8 = k as u8;
    let mut out = Vec::new();
    for (i, o) in p.osc.iter().enumerate() {
        if o.vibrato_lfo == k8 && (o.vibrato_depth > 0 || o.vibrato_wheel > 0) {
            out.push(format!("vibrato {}", i + 1));
        }
        if o.pwm_lfo == k8 && o.pwm_depth > 0 {
            out.push(format!("PWM {}", i + 1));
        }
    }
    if p.filter.lfo == k8 && (p.filter.lfo_depth > 0 || p.filter.lfo_wheel > 0) {
        out.push("filter".into());
    }
    for r in sidv_fw::os::modulation::assigned_routes(p) {
        let source = sidv_fw::os::modulation::ModSource::Lfo(k8);
        if let Some(i) = sidv_fw::param::info(r.dest) {
            if r.source == source {
                out.push(format!("{} {}", section_name(i.group), i.name));
            }
            if r.via == Some(source) {
                out.push(format!("{} {} (via)", section_name(i.group), i.name));
            }
        }
    }
    for (j, l) in p.lfo.iter().enumerate() {
        if j == k {
            continue;
        }
        if l.add == k8 && l.add_depth > 0 {
            out.push(format!("LFO {} (add)", j + 1));
        }
        if l.lace > 0 && l.lace_with == k8 + 1 {
            out.push(format!("LFO {} (lace)", j + 1));
        }
        if l.ctrl_dest != CtrlDest::None && l.ctrl_source == CtrlSource::Lfo(k8) {
            out.push(format!("LFO {} (control)", j + 1));
        }
    }
    out
}

/// Note name, C-4 style (MIDI 60 = C-4).
pub fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = ["C-", "C#", "D-", "D#", "E-", "F-", "F#", "G-", "G#", "A-", "A#", "B-"];
    format!("{}{}", NAMES[usize::from(n % 12)], i32::from(n / 12) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfo_overview_reports_fixed_matrix_and_via_assignments() {
        use sidv_fw::os::modulation::{MatrixSlot, ModSource};
        let mut p = Patch::default();
        p.lfo[0].dest = Some(ParamId(292));
        p.matrix[0] = MatrixSlot { source: Some(ModSource::Lfo(0)), dest: Some(ParamId(96)), ..MatrixSlot::EMPTY };
        p.matrix[1] = MatrixSlot { source: Some(ModSource::Ctrl(0)), via: Some(ModSource::Lfo(0)), dest: Some(ParamId(97)), ..MatrixSlot::EMPTY };
        p.matrix[2] = MatrixSlot { on: false, source: Some(ModSource::Lfo(0)), dest: Some(ParamId(98)), ..MatrixSlot::EMPTY };
        let users = lfo_users(&p, 0);
        assert_eq!(users, ["Chip Voltage", "Filter Cutoff", "Filter Resonance (via)"]);
    }

    #[test]
    fn chip_slot_carries_its_circuit() {
        let mut slot = ChipSlot::default();
        slot.circuit.mos6581.cap = 330e-12;
        assert_eq!(slot.config().circuit.mos6581.cap, 330e-12);
        assert_eq!(ChipSlot::default().config().circuit, Circuit::default());
    }

    #[test]
    fn chip_knobs_follow_the_circuit() {
        use sidv_core::circuit::{Circuit6581, WaveMixer};
        let mut slot = ChipSlot::default();
        slot.circuit.mos6581.cap = Circuit6581::STOCK.cap / 2.0;
        slot.circuit.res_drive = 0.25;
        slot.circuit.ext_feedback = 0.5;
        slot.circuit.wave_mixer = WaveMixer::Summed;
        slot.circuit.mos6581.vdd = Circuit6581::STOCK.vdd - 1.0;
        slot.dac = Some(sidv_core::DacParams { r2r_ratio: 1.4, ..sidv_core::DacParams::for_model(sidv_core::ChipModel::Mos6581) });
        let k = slot.knobs();
        assert_eq!(k, sidv_fw::param::ChipKnobs { range: 10, res_boost: 25, feedback: 50, wave_stack: true, voltage: -10, crush: 140, clock: 0 });
        let mut other = ChipSlot::default();
        other.set_knobs(k);
        assert_eq!(other.knobs(), k);
        assert_eq!(ChipSlot::default().knobs(), sidv_fw::param::ChipKnobs::default());
    }

    #[test]
    fn clock_knob_keeps_an_exact_saved_base_until_edited() {
        let mut chip = ChipSlot::default();
        chip.circuit.clock_bend = 1.73;
        let mut knobs = chip.knobs();
        chip.set_knobs(knobs);
        assert_eq!(chip.circuit.clock_bend, 1.73);
        assert_eq!(chip.config().circuit.clock_bend, 1.73);
        knobs.clock = 12;
        chip.set_knobs(knobs);
        assert_eq!(chip.circuit.clock_bend, 2.0);
    }

    #[test]
    fn backend_clock_control_updates_the_saved_chip_slot() {
        let mut synth = Synth::default();
        synth.apply_changes(&[(0, ParamId(294), 12)]);
        assert_eq!(synth.chips[0].circuit.clock_bend, 2.0);
        assert_eq!(synth.chips[0].knobs().clock, 12);
    }

    #[test]
    fn keys_play_the_selected_patch() {
        let mut s = Synth::default();
        s.set_chip_count(3);
        s.layout.slots[1] = Slot { enabled: true, channel: 4, chips: 0 };
        s.slot = 1;
        let mut cmds = Vec::new();
        s.note_on(60, &mut |c| cmds.push(c));
        s.note_off(60, &mut |c| cmds.push(c));
        assert!(matches!(cmds[0], EngineCommand::Event(Event::NoteOn { ch: 4, note: 60, .. })));
        assert!(matches!(cmds[1], EngineCommand::Event(Event::NoteOff { ch: 4, note: 60 })));
    }

    #[test]
    fn slot_chips_follow_the_layout() {
        let mut s = Synth::default();
        s.set_chip_count(4);
        assert_eq!(s.slot_chips(0), [0, 1, 2, 3]);
        s.add_slot();
        assert_eq!(s.slot, 1);
        s.toggle_chip(1, 2);
        assert_eq!(s.slot_chips(0), [0, 1, 3]);
        assert_eq!(s.slot_chips(1), [2]);
        assert_eq!(s.layout.slots[1].channel, 1, "a new patch takes the next channel");
        let mut sent = Vec::new();
        s.commit_patches(|c| sent.push(c));
        assert!(sent.iter().any(|c| matches!(c, EngineCommand::SetLayout(_))), "the layout change is sent");
        s.remove_slot(1);
        assert_eq!(s.slot_chips(0), [0, 1, 2, 3], "its chips go back to the first patch");
    }

    #[test]
    fn applying_changes_updates_the_patch() {
        let mut s = Synth::default();
        s.set_chip_count(2);
        let cutoff = sidv_fw::param::ParamId(96);
        s.apply_changes(&[(1, cutoff, 100)]);
        assert_eq!(s.patches[1].filter.cutoff, 100);
        let mut sent = Vec::new();
        s.commit_patches(|c| sent.push(c));
        assert!(sent.is_empty(), "a MIDI change is not sent back to the engine");
    }

    #[test]
    fn only_changed_patches_are_sent() {
        let mut s = Synth::default();
        let mut sent = 0;
        s.commit_patches(|_| sent += 1);
        assert_eq!(sent, 0);
        s.patches[0].filter.cutoff = 99;
        s.commit_patches(|_| sent += 1);
        s.commit_patches(|_| sent += 1);
        assert_eq!(sent, 1);
    }

    #[test]
    fn names_mark_changes() {
        let mut s = Synth::default();
        assert_eq!(s.title(0), "INIT");
        assert!(!s.dirty(0));
        s.patches[0].filter.cutoff = 3;
        assert!(s.dirty(0));
        assert_eq!(s.title(0), "INIT*");
        s.mark_saved(0, "", "BASS ONE");
        assert!(!s.dirty(0));
        assert_eq!(s.title(0), "BASS ONE");
        assert_eq!(s.home(0), Some(("".to_string(), "BASS ONE".to_string())));
    }

    #[test]
    fn note_names() {
        assert_eq!(note_name(60), "C-4");
        assert_eq!(note_name(57), "A-3");
    }
}
