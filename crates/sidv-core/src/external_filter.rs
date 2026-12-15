// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

use super::ChipModel;
use super::config::{Board, BoardTopology};

/// Maximum mixer DC output level; to be removed if the external
/// filter is turned off: ((wave DC + voice DC)*voices + mixer DC)*volume
/// See voice.cc and filter.cc for an explanation of the values.
const MIXER_DC_6581: i32 = ((((0x800 - 0x380) + 0x800) * 0xff * 3 - 0xfff * 0xff / 18) >> 7) * 0x0f;

/// Default clock frequency (PAL C64)
const DEFAULT_CLOCK_FREQ: f64 = 985248.0;

// Physical board output stage (`Board`), component values from the C64 schematics
// (326106, 251138, 251469, 252278: R7, R38, C13; 250469: R9, R12, C77) and the RF
// modulator schematic 251025 (mid-band reduction: R26 2.2k + R27 10k || Q5 bias
// R28 47k || R29 8.2k). C18 and Q5's input impedance are omitted from this
// reduction; it is not a frequency-dependent RF modulator model (P09).
// Bootstrap/emitter capacitances and dynamic base loading are also omitted.
// These reductions require the dedicated P09 validation; no full-hardware
// accuracy claim follows from solving the declared reduced circuit correctly.
/// Emitter resistor R38 (ohms).
const BOARD_R_EMITTER: f64 = 1e3;
/// Mid-band passive RF input reduction (ohms), excluding C18/Q5 dynamics.
pub const BOARD_R_MODULATOR: f64 = 2.2e3 + 1.0 / (1.0 / 10e3 + 1.0 / 47e3 + 1.0 / 8.2e3);
/// 2SC1815-GR current gain (hFE 200-400).
const BOARD_BETA: f64 = 200.0;
/// Follower base-emitter drop (volts).
const BOARD_VBE: f64 = 0.65;
/// Thermal voltage (volts).
const BOARD_VT: f64 = 0.026;
/// 2SC1815-GR reverse saturation current (amperes) for smooth Ebers-Moll BJT.
const BOARD_IS: f64 = 1e-14;
/// On-die NMOS output source-follower output impedance (FullC64), ohms.
const DIE_R_OUT_C64: f64 = 1_000.0;
/// On-die fantasy push-pull buffer output impedance (FantasyStudio), ohms.
const DIE_R_OUT_STUDIO: f64 = 50.0;
/// Fantasy studio buffer output stage resistance driving C13, ohms.
const STUDIO_R_OUT: f64 = 50.0;
/// RF modulator coupling capacitor C18 (schematic 251025), farads.
const RF_C18_FARADS: f64 = 10e-6;
/// RF modulator total series + Q5 input load impedance (R26 2.2k + R27||R28||R29||r_pi), ohms.
const RF_Q5_LOAD_OHMS: f64 = 2.2e3 + 1.0 / (1.0 / 10e3 + 1.0 / 47e3 + 1.0 / 8.2e3 + 1.0 / 12e3);
/// Pin volts per output unit of the spline filters (which have no voltage
/// model): the stock 6581 EKV filter's scale.
pub(crate) const SPLINE_VOLTS_PER_UNIT: f64 = 9.3e-6;

/// Smooth Ebers-Moll emitter current `Ie(Vbe)` and derivative `dIe/dVbe`, A and S.
/// Exponential up to `Vbe = 0.95 V`, C1-smooth linear extension above to prevent overflow.
#[inline(always)]
fn ebers_moll_ie(vbe: f64) -> (f64, f64) {
    const KNEE: f64 = 0.95;
    if vbe <= -0.5 {
        (-BOARD_IS, 0.0)
    } else if vbe <= KNEE {
        let e = crate::math::exp(vbe / BOARD_VT);
        (BOARD_IS * (e - 1.0), (BOARD_IS / BOARD_VT) * e)
    } else {
        let e = crate::math::exp(KNEE / BOARD_VT);
        let ie_k = BOARD_IS * (e - 1.0);
        let g_k = (BOARD_IS / BOARD_VT) * e;
        (ie_k + g_k * (vbe - KNEE), g_k)
    }
}

/// Smooth soft-rail compliance for the FantasyStudio push-pull output buffer.
/// Linear to < -120 dB within +/-4 V around `center`, softly saturating near `+/-headroom`.
#[inline(always)]
fn studio_buffer_transfer(v_in: f64, center: f64, headroom: f64) -> f64 {
    let x = v_in - center;
    let limit = headroom.max(1.0);
    // Cubic-free high-order algebraic knee: linear well inside limit, smooth at rails.
    let u = x / limit;
    let u2 = u * u;
    let u4 = u2 * u2;
    center + x / crate::math::sqrt(crate::math::sqrt(1.0 + u4))
}

/// Fast exact `1 - exp(-x)` for non-negative `x`: 5-term Taylor for `x < 1e-3`
/// (error < 1.4e-21, zero `exp` calls) and `-expm1(-x)` otherwise.
#[inline]
fn one_minus_exp_neg(x: f64) -> f64 {
    if x <= 0.0 {
        0.0
    } else if x < 1e-3 {
        x * (1.0 - x * (0.5 - x * (1.0 / 6.0 - x * (1.0 / 24.0 - x * (1.0 / 120.0)))))
    } else {
        -crate::math::exp_m1(-x)
    }
}

/// The board stage's per-cycle coefficients, in output units (see `Board`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct BoardStage {
    /// Base node low-pass step, 1 - exp(-dt / (R7 C37)).
    a_lp: f64,
    /// Total load on the jack (ohms): what is plugged in || the modulator.
    r_load: f64,
    /// 1 / r_load.
    g_load: f64,
    /// 1 / (follower output resistance (re + R7 / beta) + r_load).
    g_on: f64,
    /// 1 / (1 / R38 + 1 / r_load): the emitter node with the transistor off.
    r_off: f64,
    /// Exact constant-input capacitor relaxation in each follower region.
    a_on: f64,
    a_off: f64,
    /// Coupled contribution from the base RC's exponential during this step.
    base_to_cap: f64,
    /// Idle emitter current, in output units per ohm.
    i_idle: f64,
    /// Quiescent base/emitter voltages, including the DC drop through R7.
    base_idle_volts: f64,
    emitter_idle_volts: f64,
    /// Cached time-step-independent rates (1/s) for fast live clock updates.
    mu_lp: f64,
    lambda_on: f64,
    lambda_off: f64,
    /// Active board topology & physical SI parameters for nonlinear/studio modes.
    topology: BoardTopology,
    r_eff_base: f64,
    c_lp: f64,
    c_out: f64,
    load_ohms: f64,
    modulator: bool,
    dt: f64,
    studio_headroom: f64,
}

impl BoardStage {
    fn new(board: &Board, dt: f64, pin_dc: f64, volts_per_unit: f64) -> Self {
        let parallel = |a: f64, b: f64| 1.0 / (1.0 / a + 1.0 / b);
        let r_load = if board.modulator {
            parallel(board.load_ohms, BOARD_R_MODULATOR)
        } else {
            board.load_ohms
        };
        let (r_eff_base, r_out, ie, base_idle, emitter_idle) = match board.topology {
            BoardTopology::VintageLinear => {
                let ie =
                    ((pin_dc - BOARD_VBE) / (BOARD_R_EMITTER + board.r_base / BOARD_BETA)).max(1e-6);
                let r_out = BOARD_VT / ie + board.r_base / BOARD_BETA;
                (
                    board.r_base,
                    r_out,
                    ie,
                    pin_dc - ie * board.r_base / BOARD_BETA,
                    ie * BOARD_R_EMITTER,
                )
            }
            BoardTopology::FantasyStudio => {
                let r_eff = DIE_R_OUT_STUDIO + board.r_base;
                (r_eff, STUDIO_R_OUT, 0.1, pin_dc, pin_dc)
            }
            BoardTopology::FullC64 => {
                let r_eff = DIE_R_OUT_C64 + board.r_base;
                // Solve exact DC quiescent point of Ebers-Moll BJT fed through R_die + R7.
                let mut ve = (pin_dc - BOARD_VBE).max(0.05);
                for _ in 0..32 {
                    let vb = pin_dc - (ve / BOARD_R_EMITTER) * r_eff / (BOARD_BETA + 1.0);
                    let (ie_val, g_be) = ebers_moll_ie(vb - ve);
                    let f = ie_val - ve / BOARD_R_EMITTER;
                    if f.abs() < 1e-13 {
                        break;
                    }
                    let df = -g_be * (1.0 + r_eff / (BOARD_R_EMITTER * (BOARD_BETA + 1.0)))
                        - 1.0 / BOARD_R_EMITTER;
                    ve = (ve - f / df).max(0.0);
                }
                let ie = (ve / BOARD_R_EMITTER).max(1e-6);
                let vb = pin_dc - ie * r_eff / (BOARD_BETA + 1.0);
                let r_out = BOARD_VT / ie + r_eff / (BOARD_BETA + 1.0);
                (r_eff, r_out, ie, vb, ve)
            }
        };
        let tau_lp = r_eff_base * board.c_lp;
        let mut stage = Self {
            a_lp: 0.0,
            r_load,
            g_load: 1.0 / r_load,
            g_on: 1.0 / (r_out + r_load),
            r_off: parallel(BOARD_R_EMITTER, r_load),
            a_on: 0.0,
            a_off: 0.0,
            base_to_cap: 0.0,
            i_idle: ie / volts_per_unit,
            base_idle_volts: base_idle,
            emitter_idle_volts: emitter_idle,
            mu_lp: if tau_lp > 0.0 { 1.0 / tau_lp } else { 0.0 },
            lambda_on: 1.0 / ((r_out + r_load) * board.c_out),
            lambda_off: 1.0 / ((BOARD_R_EMITTER + r_load) * board.c_out),
            topology: board.topology,
            r_eff_base,
            c_lp: board.c_lp,
            c_out: board.c_out,
            load_ohms: board.load_ohms,
            modulator: board.modulator,
            dt,
            studio_headroom: (pin_dc * 1.4).max(6.0),
        };
        stage.update_dt(dt);
        stage
    }

    #[inline]
    fn update_dt(&mut self, dt: f64) {
        self.dt = dt;
        let a_on = one_minus_exp_neg(dt * self.lambda_on);
        let a_off = one_minus_exp_neg(dt * self.lambda_off);
        let (a_lp, base_to_cap) = if self.mu_lp > 0.0 {
            let a_lp = one_minus_exp_neg(dt * self.mu_lp);
            let mu = self.mu_lp;
            let lambda = self.lambda_on;
            let b2c = if (lambda - mu).abs() < 1e-6 * lambda.max(mu) {
                lambda * dt * (1.0 - a_on)
            } else {
                lambda / (lambda - mu) * (a_on - a_lp)
            };
            (a_lp, b2c)
        } else {
            (1.0, 0.0)
        };
        self.a_lp = a_lp;
        self.a_on = a_on;
        self.a_off = a_off;
        self.base_to_cap = base_to_cap;
    }

    /// Solve exact emitter-node KCL for `FullC64` Ebers-Moll 2SC1815 follower:
    /// `Ie(v_base - v_e) - v_e / R38 - (v_e - v_c13) / R_load - mod*(v_e - v_c13 - v_c18) / R_rf = 0`.
    #[inline(always)]
    fn solve_full_c64_emitter(&self, v_base: f64, v_c13: f64, v_c18: f64, hint: f64) -> (f64, f64) {
        let g_ext = 1.0 / self.load_ohms;
        let g_rf = if self.modulator {
            1.0 / RF_Q5_LOAD_OHMS
        } else {
            0.0
        };
        let g_re = 1.0 / BOARD_R_EMITTER;
        let g_tot = g_re + g_ext + g_rf;
        let offset = g_ext * v_c13 + g_rf * (v_c13 + v_c18);
        let mut ve = hint;
        for _ in 0..8 {
            let (ie, g_be) = ebers_moll_ie(v_base - ve);
            let f = ie - g_tot * ve + offset;
            if f.abs() <= 1e-13 {
                return (ve, ie);
            }
            let df = -g_be - g_tot;
            let step = f / df;
            ve -= step;
            if step.abs() <= 1e-12 {
                let (ie2, _) = ebers_moll_ie(v_base - ve);
                return (ve, ie2);
            }
        }
        // Guaranteed bracketed fallback on extreme transients.
        let mut lo = (offset / g_tot - 0.5).min(v_base - 1.2);
        let mut hi = (v_base + 0.5).max(offset / g_tot + 0.5);
        ve = ve.clamp(lo, hi);
        for _ in 0..48 {
            let (ie, g_be) = ebers_moll_ie(v_base - ve);
            let f = ie - g_tot * ve + offset;
            if f.abs() <= 1e-13 {
                return (ve, ie);
            }
            if f > 0.0 {
                lo = ve;
            } else {
                hi = ve;
            }
            let next = ve - f / (-g_be - g_tot);
            ve = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        }
        let (ie, _) = ebers_moll_ie(v_base - ve);
        (ve, ie)
    }
}

/// What a `Board` does with a chip whose AUDIO OUT idles at `pin_dc` volts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoardResponse {
    /// -3 dB point of C13 into the load (Hz).
    pub hp_hz: f64,
    /// -3 dB point of R7/C37 (Hz); infinite with C37 removed.
    pub lp_hz: f64,
    /// Gain into the load (the follower's output resistance against it).
    pub gain: f64,
    /// Peak swing (volts) above which the follower cuts off on negative peaks.
    pub clip_volts: f64,
}

impl Board {
    /// Small-signal corners, gain and clipping point (see [`BoardResponse`]).
    pub fn response(&self, pin_dc: f64) -> BoardResponse {
        let s = BoardStage::new(self, 1e-6, pin_dc, 1.0);
        let r_out = 1.0 / s.g_on - s.r_load;
        let tau = 1.0 / s.g_on * self.c_out;
        let clip_volts = match self.topology {
            BoardTopology::FantasyStudio => s.studio_headroom,
            BoardTopology::VintageLinear | BoardTopology::FullC64 => {
                s.i_idle / (1.0 / BOARD_R_EMITTER + 1.0 / (s.r_load + r_out))
            }
        };
        BoardResponse {
            hp_hz: 1.0 / (2.0 * core::f64::consts::PI * tau),
            lp_hz: 1.0 / (2.0 * core::f64::consts::PI * s.r_eff_base * self.c_lp),
            gain: s.r_load * s.g_on,
            clip_volts,
        }
    }
}

/// The board stage's state, in output units (plus SI volts for `FullC64` RF cap `C18`).
#[derive(Clone, Copy, Debug, Default)]
struct BoardState {
    /// Follower base (C37) voltage.
    base: f64,
    /// Voltage across the output coupling cap C13.
    cap: f64,
    /// Base voltage at the idle operating point (the pin's DC level).
    idle: f64,
    /// Voltage across the load.
    out: f64,
    /// Voltage across RF modulator coupling cap C18 (SI volts, `FullC64` mode).
    c18_volts: f64,
    /// Warm-started emitter voltage (SI volts, `FullC64` mode).
    ve_hint: f64,
    /// Last emitter-node KCL residual (SI amps, `FullC64` mode).
    last_kcl_residual_amps: f64,
}

/// C64 audio output stage filter.
///
/// Component/load-based C64 board model: base RC, a reduced 2SC1815 follower,
/// and the output coupling capacitor into the jack load and RF modulator.
/// This is the sole modeled output path. Bypass remains a diagnostic operation.
#[derive(Clone, Copy)]
pub struct ExternalFilter {
    // Configuration
    enabled: bool,
    mixer_dc: i32,
    /// Output-stage component values.
    params: Board,
    /// Physical time step (kept across model/param changes).
    step: crate::analog_time::AnalogStep,
    /// Direct pin signal when diagnostic bypass is enabled.
    bypass_out: f64,
    /// Pin DC level (volts) and pin volts per output unit, for the board stage.
    pin_dc: f64,
    volts_per_unit: f64,
    board: BoardStage,
    board_state: BoardState,
}

impl ExternalFilter {
    pub(crate) fn inherit_state(&mut self, old: &Self) {
        let target_idle = self.board_state.idle;
        self.enabled = old.enabled;
        self.bypass_out = old.bypass_out;
        self.board_state = old.board_state;
        if (self.params, self.pin_dc, self.volts_per_unit)
            != (old.params, old.pin_dc, old.volts_per_unit)
        {
            let (base, cap, out) = old.voltages();
            self.board_state.idle = target_idle;
            self.board_state.base =
                self.board_state.idle + (base - self.board.base_idle_volts) / self.volts_per_unit;
            self.board_state.cap = (cap - self.board.emitter_idle_volts) / self.volts_per_unit;
            self.board_state.out = out / self.volts_per_unit;
            self.bypass_out = old.bypass_out * old.volts_per_unit / self.volts_per_unit;
        }
    }
    /// Create an external filter model for the selected SID chip.
    pub fn new(chip_model: ChipModel) -> Self {
        Self::with_params(chip_model, Board::STOCK, DEFAULT_CLOCK_FREQ)
    }

    /// Create an external filter with explicit component values and clock.
    pub fn with_params(chip_model: ChipModel, params: Board, clock_freq: f64) -> Self {
        let mut filter = Self {
            enabled: true,
            mixer_dc: Self::mixer_dc_for(chip_model),
            params,
            step: crate::analog_time::AnalogStep::from_clock_hz(clock_freq),
            bypass_out: 0.0,
            pin_dc: Self::pin_dc_for(chip_model),
            volts_per_unit: SPLINE_VOLTS_PER_UNIT,
            board: BoardStage::new(
                &params,
                crate::analog_time::AnalogStep::from_clock_hz(clock_freq).seconds(),
                Self::pin_dc_for(chip_model),
                SPLINE_VOLTS_PER_UNIT,
            ),
            board_state: BoardState::default(),
        };
        filter.set_clock_frequency(clock_freq);
        filter.reset();
        filter
    }

    const fn mixer_dc_for(chip_model: ChipModel) -> i32 {
        match chip_model {
            ChipModel::Mos6581 => MIXER_DC_6581,
            ChipModel::Mos8580 => 0,
        }
    }

    /// Stock AUDIO OUT DC level (datasheets: 6581 6 V on 12 V; 6582/8580 4.75 V on 9 V).
    pub const fn pin_dc_for(chip_model: ChipModel) -> f64 {
        match chip_model {
            ChipModel::Mos6581 => 6.0,
            ChipModel::Mos8580 => 4.75,
        }
    }

    pub(crate) const fn operating_pin_volts(&self) -> f64 {
        self.pin_dc
    }

    /// Switch chip model (mixer DC used in bypass mode); keeps state and coefficients.
    pub fn set_chip_model(&mut self, chip_model: ChipModel) {
        self.mixer_dc = Self::mixer_dc_for(chip_model);
        self.set_operating_point(Self::pin_dc_for(chip_model), self.volts_per_unit);
    }

    /// The chip's AUDIO OUT DC level (volts) and pin volts per output unit, which
    /// set where the board stage's follower cuts off.
    pub fn set_operating_point(&mut self, pin_dc: f64, volts_per_unit: f64) {
        if self.pin_dc == pin_dc && self.volts_per_unit == volts_per_unit {
            return;
        }
        // These coordinates are relative to a prepared quiescent point. A
        // changed normalization or bias is not an impulse into either capacitor.
        let (base, cap, out) = self.voltages();
        let old_scale = self.volts_per_unit;
        self.pin_dc = pin_dc;
        self.volts_per_unit = volts_per_unit;
        self.refresh_coefficients();
        self.board_state.idle *= old_scale / volts_per_unit;
        self.board_state.base =
            self.board_state.idle + (base - self.board.base_idle_volts) / volts_per_unit;
        self.board_state.cap = (cap - self.board.emitter_idle_volts) / volts_per_unit;
        self.board_state.out = out / volts_per_unit;
        self.bypass_out *= old_scale / volts_per_unit;
    }

    /// Specify which input coordinate corresponds to the physical pin bias,
    /// changing coordinates without injecting charge into the base capacitor.
    pub(crate) fn set_input_reference(&mut self, input_units: f64) {
        self.board_state.base += input_units - self.board_state.idle;
        self.board_state.idle = input_units;
    }

    /// Cold-only quiescent state for the actual current filter output. Both
    /// capacitors are precharged consistently with the declared board model.
    pub(crate) fn initialize_at_input(&mut self, input_units: f64) {
        self.board_state.base = input_units;
        self.board_state.c18_volts = 0.0;
        let base_ac = input_units - self.board_state.idle;
        match self.params.topology {
            BoardTopology::FantasyStudio => {
                let v_in = self.pin_dc + base_ac * self.volts_per_unit;
                let v_buf = studio_buffer_transfer(v_in, self.pin_dc, self.board.studio_headroom);
                self.board_state.cap = (v_buf - self.pin_dc) / self.volts_per_unit;
                self.board_state.ve_hint = v_buf;
            }
            BoardTopology::FullC64 => {
                let v_pin = (self.pin_dc + base_ac * self.volts_per_unit).max(0.1);
                let mut ve = (v_pin - BOARD_VBE).max(0.05);
                for _ in 0..32 {
                    let vb = v_pin
                        - (ve / BOARD_R_EMITTER) * self.board.r_eff_base / (BOARD_BETA + 1.0);
                    let (ie, g_be) = ebers_moll_ie(vb - ve);
                    let f = ie - ve / BOARD_R_EMITTER;
                    if f.abs() < 1e-13 {
                        break;
                    }
                    let df = -g_be
                        * (1.0 + self.board.r_eff_base / (BOARD_R_EMITTER * (BOARD_BETA + 1.0)))
                        - 1.0 / BOARD_R_EMITTER;
                    ve = (ve - f / df).max(0.0);
                }
                let vb = v_pin
                    - (ve / BOARD_R_EMITTER) * self.board.r_eff_base / (BOARD_BETA + 1.0);
                self.board_state.base = self.board_state.idle
                    + (vb - self.board.base_idle_volts) / self.volts_per_unit;
                self.board_state.cap = (ve - self.board.emitter_idle_volts) / self.volts_per_unit;
                self.board_state.ve_hint = ve;
            }
            BoardTopology::VintageLinear => {
                // A cut-off follower settles at zero emitter volts rather than
                // continuing the conducting branch below its physical operating point.
                self.board_state.cap = base_ac.max(-self.board.i_idle * BOARD_R_EMITTER);
                self.board_state.ve_hint = self.board.emitter_idle_volts;
            }
        }
        self.board_state.out = 0.0;
        self.board_state.last_kcl_residual_amps = 0.0;
    }

    /// Change components while retaining the physical voltages across C37 and
    /// C13. The jack node is algebraic and can change immediately with its load.
    pub fn set_params(&mut self, params: Board) {
        if self.params == params {
            return;
        }
        let (base_volts, cap_volts, _) = self.voltages();
        self.params = params;
        self.refresh_coefficients();
        let s = &mut self.board_state;
        s.base = s.idle + (base_volts - self.board.base_idle_volts) / self.volts_per_unit;
        s.cap = (cap_volts - self.board.emitter_idle_volts) / self.volts_per_unit;
        let ve = s.base - s.idle;
        let current = (ve - s.cap) * self.board.g_on;
        s.out = if self.board.i_idle + ve / BOARD_R_EMITTER + current < 0.0 {
            (s.cap * self.board.g_load - self.board.i_idle) * self.board.r_off - s.cap
        } else {
            current * self.board.r_load
        };
    }

    /// Enable or disable the external audio filter stage.
    pub const fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Whether the component-based output stage is enabled.
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Set the clock frequency and recalculate filter coefficients.
    ///
    /// State is preserved: changing the chip clock changes the next integration
    /// duration, not the physical capacitor voltage.
    pub fn set_clock_frequency(&mut self, frequency: f64) {
        self.set_step(crate::analog_time::AnalogStep::from_clock_hz(frequency));
    }

    #[inline]
    pub(crate) fn set_step(&mut self, step: crate::analog_time::AnalogStep) {
        if self.step == step {
            return;
        }
        self.step = step;
        self.board.update_dt(step.seconds());
    }

    fn refresh_coefficients(&mut self) {
        self.board = BoardStage::new(
            &self.params,
            self.step.seconds(),
            self.pin_dc,
            self.volts_per_unit,
        );
    }

    /// One cycle of the board stage with input `vi`.
    #[inline]
    fn clock_board(b: &BoardStage, s: &mut BoardState, vi: f64, vpu: f64, pin_dc: f64) {
        match b.topology {
            BoardTopology::VintageLinear => {
                let base_before = s.base;
                s.base += b.a_lp * (vi - s.base);
                // The emitter follows the base; the load current flows through C13.
                let ve = s.base - s.idle;
                let i = (ve - s.cap) * b.g_on;
                // The transistor only sources current: when the load would draw more than
                // R38 can sink, it cuts off and R38 and the load set the emitter.
                if b.i_idle + ve * (1.0 / BOARD_R_EMITTER) + i < 0.0 {
                    s.cap += b.a_off * (-b.i_idle * BOARD_R_EMITTER - s.cap);
                    let vn = (s.cap * b.g_load - b.i_idle) * b.r_off;
                    s.out = (vn - s.cap) * b.g_load * b.r_load;
                } else {
                    // Exact linear two-state solution over one held pin-input interval.
                    s.cap += b.a_on * (vi - s.idle - s.cap) + b.base_to_cap * (base_before - vi);
                    s.out = (ve - s.cap) * b.g_on * b.r_load;
                }
            }
            BoardTopology::FantasyStudio => {
                // Clean Class-A/push-pull studio buffer: explicit on-die driver +
                // input anti-ultrasonic RC + smooth rail compliance + AC coupling cap.
                s.base += b.a_lp * (vi - s.base);
                let v_base = pin_dc + (s.base - s.idle) * vpu;
                let v_buf = studio_buffer_transfer(v_base, pin_dc, b.studio_headroom);
                let v_buf_ac = (v_buf - pin_dc) / vpu;
                // Symmetric push-pull drive: zero half-wave cutoff into any load.
                s.cap += b.a_on * (v_buf_ac - s.cap);
                s.out = (v_buf_ac - s.cap) * b.g_on * b.r_load;
            }
            BoardTopology::FullC64 => {
                // Smooth nonlinear Ebers-Moll 2SC1815 follower with dynamic base
                // loading on R7/C37 and frequency-dependent C18/Q5 RF modulator.
                let inv_vpu = 1.0 / vpu;
                let v_pin = (pin_dc + (vi - s.idle) * vpu).max(0.1);
                let v_base0 = b.base_idle_volts + (s.base - s.idle) * vpu;
                let v_c13_0 = b.emitter_idle_volts + s.cap * vpu;
                let v_c18_0 = s.c18_volts;
                let dt = b.dt;
                let g_ext = 1.0 / b.load_ohms;
                let g_rf = if b.modulator {
                    1.0 / RF_Q5_LOAD_OHMS
                } else {
                    0.0
                };
                let inv_beta1 = 1.0 / (BOARD_BETA + 1.0);
                let inv_c13 = 1.0 / b.c_out;
                let inv_c18 = 1.0 / RF_C18_FARADS;
                let a_lp = b.a_lp;
                let a_lp_half = one_minus_exp_neg(0.5 * dt * b.mu_lp);
                let step_base = |vb: f64, ie: f64, alpha: f64| -> f64 {
                    let v_eq = v_pin - ie * inv_beta1 * b.r_eff_base;
                    if b.c_lp > 0.0 {
                        vb + alpha * (v_eq - vb)
                    } else {
                        v_eq
                    }
                };
                let (ve1, ie1) = b.solve_full_c64_emitter(v_base0, v_c13_0, v_c18_0, s.ve_hint);
                let v_jack1 = ve1 - v_c13_0;
                let i_rf1 = (v_jack1 - v_c18_0) * g_rf;
                let k1_c13 = (v_jack1 * g_ext + i_rf1) * inv_c13;
                let k1_c18 = if b.modulator { i_rf1 * inv_c18 } else { 0.0 };

                let vb_mid = step_base(v_base0, ie1, a_lp_half);
                let (ve2, ie2) = b.solve_full_c64_emitter(
                    vb_mid,
                    v_c13_0 + 0.5 * dt * k1_c13,
                    v_c18_0 + 0.5 * dt * k1_c18,
                    ve1,
                );
                let v_jack2 = ve2 - (v_c13_0 + 0.5 * dt * k1_c13);
                let i_rf2 = (v_jack2 - (v_c18_0 + 0.5 * dt * k1_c18)) * g_rf;
                let k2_c13 = (v_jack2 * g_ext + i_rf2) * inv_c13;
                let k2_c18 = if b.modulator { i_rf2 * inv_c18 } else { 0.0 };

                let vb_next = step_base(v_base0, ie2, a_lp);
                let vc13_next = v_c13_0 + dt * k2_c13;
                let vc18_next = if b.modulator {
                    v_c18_0 + dt * k2_c18
                } else {
                    0.0
                };
                let (ve_end, ie_end) =
                    b.solve_full_c64_emitter(vb_next, vc13_next, vc18_next, ve2);
                let v_jack = ve_end - vc13_next;
                let kcl_res = ie_end
                    - ve_end / BOARD_R_EMITTER
                    - v_jack * g_ext
                    - (v_jack - vc18_next) * g_rf;
                s.base = s.idle + (vb_next - b.base_idle_volts) * inv_vpu;
                s.cap = (vc13_next - b.emitter_idle_volts) * inv_vpu;
                s.c18_volts = vc18_next;
                s.ve_hint = ve_end;
                s.out = v_jack * inv_vpu;
                s.last_kcl_residual_amps = kcl_res;
            }
        }
    }

    /// Clock the filter for one cycle.
    #[inline]
    pub fn clock(&mut self, vi: i32) {
        if self.enabled {
            Self::clock_board(
                &self.board,
                &mut self.board_state,
                f64::from(vi),
                self.volts_per_unit,
                self.pin_dc,
            );
        } else {
            self.bypass_out = f64::from(vi) - f64::from(self.mixer_dc);
        }
    }

    /// Advance one prepared physical interval without signal quantization.
    pub(crate) fn clock_units(&mut self, vi: f64) {
        if self.enabled {
            Self::clock_board(
                &self.board,
                &mut self.board_state,
                vi,
                self.volts_per_unit,
                self.pin_dc,
            );
        } else {
            self.bypass_out = vi - f64::from(self.mixer_dc);
        }
    }

    /// Clock the filter for multiple cycles with constant input.
    #[inline]
    pub fn clock_delta(&mut self, delta: u32, vi: i32) {
        if self.enabled {
            for _ in 0..delta {
                Self::clock_board(
                    &self.board,
                    &mut self.board_state,
                    f64::from(vi),
                    self.volts_per_unit,
                    self.pin_dc,
                );
            }
        } else if delta > 0 {
            self.bypass_out = f64::from(vi) - f64::from(self.mixer_dc);
        }
    }

    /// Unquantized physical jack voltage (diagnostic bypass uses its calibrated
    /// equivalent input voltage and does not pretend that board state advances).
    pub fn output_volts(&self) -> f64 {
        if self.enabled {
            self.board_state.out * self.volts_per_unit
        } else {
            self.bypass_out * self.volts_per_unit
        }
    }

    /// Integer diagnostic coordinate; never used to reconstruct or mix audio.
    #[inline]
    pub fn output(&self) -> i32 {
        if self.enabled {
            self.board_state.out.clamp(i32::MIN as f64, i32::MAX as f64) as i32
        } else {
            self.bypass_out as i32
        }
    }

    /// Shift the operating point by `delta` (input units) without changing the
    /// output: pre-charges the coupling capacitor to a new DC level.
    pub fn shift_dc(&mut self, delta: i32) {
        let s = &mut self.board_state;
        let d = f64::from(delta);
        s.base += d;
        s.idle += d;
    }

    /// Base, output coupling capacitor and jack voltages (volts), including the
    /// declared quiescent bias. Diagnostic bypass does not evolve these nodes.
    pub fn voltages(&self) -> (f64, f64, f64) {
        let (b, s, v) = (&self.board, &self.board_state, self.volts_per_unit);
        (
            b.base_idle_volts + (s.base - s.idle) * v,
            b.emitter_idle_volts + s.cap * v,
            s.out * v,
        )
    }

    /// Last emitter-node KCL residual in Amps (for `FullC64` verification).
    pub const fn board_kcl_residual_amps(&self) -> f64 {
        self.board_state.last_kcl_residual_amps
    }

    /// Voltage across the RF modulator coupling capacitor `C18` (volts).
    pub const fn c18_volts(&self) -> f64 {
        self.board_state.c18_volts
    }

    /// Physical capacitor voltages `[base_c37, cap_c13, rf_c18]` for runtime snapshots.
    pub(crate) fn snapshot_volts(&self) -> [f64; 3] {
        let (base, cap, _) = self.voltages();
        [base, cap, self.board_state.c18_volts]
    }

    /// Restore physical capacitor voltages `[base_c37, cap_c13, rf_c18]` without
    /// altering component values or operating point.
    pub(crate) fn restore_volts(&mut self, volts: [f64; 3]) {
        let s = &mut self.board_state;
        s.base = s.idle + (volts[0] - self.board.base_idle_volts) / self.volts_per_unit;
        s.cap = (volts[1] - self.board.emitter_idle_volts) / self.volts_per_unit;
        s.c18_volts = volts[2];
        match self.params.topology {
            BoardTopology::VintageLinear => {
                let ve = s.base - s.idle;
                let current = (ve - s.cap) * self.board.g_on;
                s.out = if self.board.i_idle + ve / BOARD_R_EMITTER + current < 0.0 {
                    (s.cap * self.board.g_load - self.board.i_idle) * self.board.r_off - s.cap
                } else {
                    current * self.board.r_load
                };
            }
            BoardTopology::FantasyStudio => {
                let v_buf = studio_buffer_transfer(volts[0], self.pin_dc, self.board.studio_headroom);
                let v_buf_ac = (v_buf - self.pin_dc) / self.volts_per_unit;
                s.ve_hint = v_buf;
                s.out = (v_buf_ac - s.cap) * self.board.g_on * self.board.r_load;
            }
            BoardTopology::FullC64 => {
                let (ve, _) = self.board.solve_full_c64_emitter(
                    volts[0],
                    volts[1],
                    volts[2],
                    self.board.emitter_idle_volts,
                );
                s.ve_hint = ve;
                s.out = (ve - volts[1]) / self.volts_per_unit;
            }
        }
    }

    /// Reset internal filter state to zero.
    pub fn reset(&mut self) {
        self.bypass_out = 0.0;
        self.board_state = BoardState {
            ve_hint: self.board.emitter_idle_volts,
            ..BoardState::default()
        };
    }
}
