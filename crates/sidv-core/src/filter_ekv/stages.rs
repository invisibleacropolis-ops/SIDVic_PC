//! The filter's op-amp stages around the two integrators: the input summer (with
//! the resonance feedback), the output mixer and the volume amplifier, for the
//! 6581 and the 8580 (same circuit, different op-amps and resistor ratios).
//!
//! Ported from libresidfp (`FilterModelConfig.h`, `FilterModelConfig6581.cpp`,
//! `Filter.cpp`, `Filter.h`, `OpAmp.cpp`; GPL-2.0-or-later, commit c179138). Each
//! stage is an inverting op-amp amplifier whose gain is set by resistor ratios; the
//! op-amp's measured transfer curve is solved once per input voltage into lookup
//! tables over the normalized 16-bit voltage domain the integrators also use.
//! residfp-rs had replaced all of this with a linear `Vbp/Q - Vlp - Vi`, which gave
//! almost no resonance below 13 and an unstable, noise-like filter at 15.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use super::opamp::{MonotoneSpline, Point};

const EPSILON: f64 = 1e-8;

/// Start of each summer sub-table: 2-6 inputs (0-4 voices plus Vlp and resonance).
pub const SUMMER_OFFSET: [usize; 5] = summer_offsets();
/// Start of each mixer sub-table: 0-7 inputs (0-4 voices plus 0-3 filter outputs).
pub const MIXER_OFFSET: [usize; 8] = mixer_offsets();

const fn summer_offsets() -> [usize; 5] {
    let mut o = [0; 5];
    let mut i = 1;
    while i < 5 {
        o[i] = o[i - 1] + ((2 + i - 1) << 12);
        i += 1;
    }
    o
}

const fn mixer_offsets() -> [usize; 8] {
    let mut o = [0; 8];
    o[1] = 1;
    let mut i = 2;
    while i < 8 {
        o[i] = o[i - 1] + ((i - 1) << 12);
        i += 1;
    }
    o
}

/// Model of an inverting op-amp amplifier with gain `n`, solved by Newton-Raphson
/// with bisection fallback (libresidfp `OpAmp::solve`).
struct OpAmp {
    spline: MonotoneSpline,
    vddt: f64,
    vmin: f64,
    vmax: f64,
    x: f64,
}

impl OpAmp {
    fn new(voltages: &[(f64, f64)], vddt: f64, vmin: f64, vmax: f64) -> Self {
        let points: Vec<Point> = voltages.iter().map(|&(x, y)| Point { x, y }).collect();
        Self {
            spline: MonotoneSpline::new(&points),
            vddt,
            vmin,
            vmax,
            x: vmin,
        }
    }

    fn reset(&mut self) {
        self.x = self.vmin;
    }

    /// Output voltage for input `vi` at gain `n` (warm-started from the last solve).
    fn solve(&mut self, n: f64, vi: f64) -> f64 {
        let (mut ak, mut bk) = (self.vmin, self.vmax);
        let a = n + 1.0;
        let b = self.vddt;
        let b_vi = if b > vi { b - vi } else { 0.0 };
        let c = n * (b_vi * b_vi);
        for _ in 0..200 {
            let xk = self.x;
            let (vo, dvo) = self.spline.evaluate(self.x);
            let b_vx = if b > self.x { b - self.x } else { 0.0 };
            let b_vo = if b > vo { b - vo } else { 0.0 };
            let f = a * (b_vx * b_vx) - c - (b_vo * b_vo);
            let df = 2.0 * (b_vo * dvo - a * b_vx);
            self.x -= f / df;
            if (self.x - xk).abs() < EPSILON {
                return self.spline.evaluate(self.x).0;
            }
            if f < 0.0 {
                bk = xk;
            } else {
                ak = xk;
            }
            if !(self.x > ak && self.x < bk) {
                self.x = (ak + bk) * 0.5;
            }
        }
        self.spline.evaluate(self.x).0
    }
}

/// One chip's op-amp stage parameters.
pub struct StageParams<'a> {
    /// Measured op-amp transfer curve (vi, vo) in volts.
    pub voltages: &'a [(f64, f64)],
    pub vddt: f64,
    pub vmin: f64,
    pub vmax: f64,
    pub n16: f64,
    /// Mixer gain per input (6581: 8 / (6 * 1.07); 8580: 8 / 5).
    pub mixer_ratio: f64,
    /// Volume gain divisor: gain = vol / divisor (6581: 12; 8580: 16).
    pub volume_div: f64,
    /// Resonance amplifier gain per resonance value (1/Q with ideal op-amps).
    pub resonance: [f64; 16],
    /// Voice voltage swing (6581: 1.5 V; 8580: 0.24 V).
    pub voice_range: f64,
    /// Voice DC level in volts per envelope value.
    pub voice_dc: f64,
    pub voice_dc_env: f64,
    /// Extra gain of unfiltered voices into the mixer (6581: 1.07; 8580: 1).
    pub mixer_voice_gain: f32,
    /// The stock chip's `n16`: output samples stay proportional to pin volts.
    pub stock_n16: f64,
}

/// Inputs that remain unchanged during one physical chip clock.
#[derive(Clone, Copy, Default)]
pub(super) struct EndpointInput {
    pub(super) nsum: usize,
    pub(super) nmix: usize,
    pub(super) vsum: f64,
    pub(super) vmix: f64,
    pub(super) ext_filtered: bool,
}
/// A chip's summer, resonance, mixer and volume tables (about 10 MB; built once
/// per process and shared).
pub struct Stages {
    forward_curve: super::opamp::MonotoneSpline,
    vddt: f64,
    curve_min: f64,
    curve_max: f64,
    mixer_ratio: f64,
    volume_div: f64,
    res_gains: [f64; 16],
    pub summer: Box<[f64]>,
    pub mixer: Box<[f64]>,
    pub volume: Box<[f64]>,
    pub resonance: Box<[f64]>,
    voice_dc: f64,
    voice_dc_env: f64,
    voice_range: f64,
    mixer_voice_gain: f32,
    /// Output samples per normalized step relative to stock (stock n16 / n16):
    /// a supply change rescales the normalized voltage domain, not the volts.
    out_scale: f64,
    n16: f64,
    vmin: f64,
}

impl Stages {
    /// Build the tables for one chip.
    pub fn build(p: &StageParams) -> Self {
        let (vddt, vmin, vmax, n16) = (p.vddt, p.vmin, p.vmax, p.n16);
        let r_n16 = 1.0 / n16;
        let norm = |v: f64| n16 * (v - vmin);
        let mut op = OpAmp::new(p.voltages, vddt, vmin, vmax);

        let mut summer = vec![0.0; SUMMER_OFFSET[4] + (6 << 12)];
        let mut idx = 0;
        for i in 0..5 {
            let idiv = 2 + i;
            let n = idiv as f64;
            let r_idiv = 1.0 / n;
            op.reset();
            for vi in 0..(idiv << 12) {
                let vin = vmin + vi as f64 * 16.0 * r_n16 * r_idiv;
                summer[idx] = norm(op.solve(n, vin));
                idx += 1;
            }
        }

        let mut mixer = vec![0.0; MIXER_OFFSET[7] + (7 << 12)];
        let mut idx = 0;
        for i in 0..8usize {
            let idiv = if i == 0 { 1 } else { i };
            let size = if i == 0 { 1 } else { i << 12 };
            let n = i as f64 * p.mixer_ratio;
            let r_idiv = 1.0 / idiv as f64;
            op.reset();
            for vi in 0..size {
                let vin = vmin + vi as f64 * 16.0 * r_n16 * r_idiv;
                mixer[idx] = norm(op.solve(n, vin));
                idx += 1;
            }
        }

        let mut volume = vec![0.0; 16 << 12];
        for n8 in 0..16 {
            let n = n8 as f64 / p.volume_div;
            op.reset();
            for vi in 0..(1usize << 12) {
                volume[(n8 << 12) + vi] = norm(op.solve(n, vmin + vi as f64 * 16.0 * r_n16));
            }
        }

        let mut resonance = vec![0.0; 16 << 12];
        for n8 in 0..16usize {
            let n = p.resonance[n8];
            op.reset();
            for vi in 0..(1usize << 12) {
                resonance[(n8 << 12) + vi] = norm(op.solve(n, vmin + vi as f64 * 16.0 * r_n16));
            }
        }

        Self {
            vddt,
            curve_min: p.voltages[0].0,
            curve_max: p.voltages[p.voltages.len() - 1].0,
            mixer_ratio: p.mixer_ratio,
            volume_div: p.volume_div,
            res_gains: p.resonance,
            forward_curve: super::opamp::MonotoneSpline::new(
                &p.voltages
                    .iter()
                    .map(|&(x, y)| super::opamp::Point { x, y })
                    .collect::<alloc::vec::Vec<_>>(),
            ),
            summer: summer.into_boxed_slice(),
            mixer: mixer.into_boxed_slice(),
            volume: volume.into_boxed_slice(),
            resonance: resonance.into_boxed_slice(),
            voice_dc: p.voice_dc,
            voice_dc_env: p.voice_dc_env,
            voice_range: p.voice_range,
            mixer_voice_gain: p.mixer_voice_gain,
            out_scale: p.stock_n16 / n16,
            n16,
            vmin,
        }
    }

    /// Normalized filter-input voltage of a voice (`value` = wave DAC x env DAC).
    #[inline]
    pub fn voice(&self, value: f32, env: f32) -> f64 {
        let dc = self.voice_dc + self.voice_dc_env * f64::from(env);
        let v = f64::from(value) * self.voice_range + dc;
        self.n16 * (v - self.vmin)
    }

    /// Build the endpoint's held DAC/routing contributions once per SID clock.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn supply_input(
        &self,
        voices: [(f32, f32); 3],
        ext: f32,
        ext_volts: f32,
        ext_gain: f64,
        filt: u8,
        voice3_off: bool,
        ext_env: f32,
    ) -> EndpointInput {
        let ext = ext + self.ext_value(ext_volts * ext_gain as f32);
        let mut result = EndpointInput::default();
        for (i, &(v, env)) in voices.iter().enumerate() {
            if filt & (1 << i) != 0 {
                result.nsum += 1;
                result.vsum += self.voice(v, env);
            } else if !(i == 2 && voice3_off) {
                result.nmix += 1;
                result.vmix += self.mixer_voice(v, env);
            }
        }
        result.ext_filtered = filt & 8 != 0;
        if result.ext_filtered {
            result.nsum += 1;
            result.vsum += self.voice(ext, ext_env);
        } else {
            result.nmix += 1;
            result.vmix += self.mixer_voice(ext, ext_env);
        }
        result
    }
    /// Exact normalized delta for a physical EXT feedback voltage.
    pub(crate) fn ext_coordinate_delta(&self, volts: f64, mixer: bool) -> f64 {
        self.n16
            * volts
            * if mixer {
                f64::from(self.mixer_voice_gain)
            } else {
                1.0
            }
    }

    /// EXT IN as a voice value for an AC voltage `v` on the pin (the pin's AC
    /// voltage reaches the summer/mixer input node one to one).
    #[inline]
    pub fn ext_value(&self, v: f32) -> f32 {
        v / self.voice_range as f32
    }

    /// Output samples per normalized step relative to stock (1.0 at stock).
    pub fn out_scale(&self) -> f64 {
        self.out_scale
    }

    /// Volts per normalized op-amp voltage step.
    pub fn volts_per_step(&self) -> f64 {
        1.0 / self.n16
    }

    #[cold]
    fn floating_stage(&self, mean: f64, gain: f64) -> f64 {
        let input = self.vmin + mean / self.n16;
        let mut lo = -self.vddt;
        let mut hi = 2.0 * self.vddt;
        let mut x = (lo + hi) * 0.5;
        for _ in 0..64 {
            let (output, slope) = self
                .forward_curve
                .evaluate(x.clamp(self.curve_min, self.curve_max));
            let slope = if x < self.curve_min || x > self.curve_max {
                0.0
            } else {
                slope
            };
            let a = (self.vddt - x).max(0.0);
            let b = (self.vddt - output).max(0.0);
            let f = (gain + 1.0) * a * a
                - gain * crate::math::square((self.vddt - input).max(0.0))
                - b * b;
            if f.abs() < 1e-10 {
                return self.n16 * (output - self.vmin);
            }
            if f > 0.0 {
                lo = x;
            } else {
                hi = x;
            }
            let next = x - f / (-2.0 * (gain + 1.0) * a + 2.0 * b * slope);
            x = if next > lo && next < hi {
                (next).clamp(lo, hi)
            } else {
                (lo + hi) * 0.5
            };
        }
        self.n16
            * (self
                .forward_curve
                .evaluate(x.clamp(self.curve_min, self.curve_max))
                .0
                - self.vmin)
    }
    #[inline(always)]
    fn floating_lookup(&self, table: &[f64], sum: f64, branches: usize, gain: f64) -> f64 {
        let scaled = sum * 0.0625;
        if scaled >= 0.0 && scaled <= (table.len() - 1) as f64 {
            super::floating::interpolate(table, scaled)
        } else {
            self.floating_stage(sum / branches.max(1) as f64, gain)
        }
    }
    #[inline]
    pub(crate) fn summer_value(&self, voices: usize, sum: f64) -> f64 {
        let n = voices + 2;
        let start = SUMMER_OFFSET[voices];
        self.floating_lookup(&self.summer[start..start + (n << 12)], sum, n, n as f64)
    }
    #[inline]
    pub(crate) fn resonance_value(&self, res: u8, bp: f64) -> f64 {
        let start = usize::from(res) << 12;
        self.floating_lookup(
            &self.resonance[start..start + 4096],
            bp,
            1,
            self.res_gains[usize::from(res)],
        )
    }
    #[inline]
    pub(crate) fn mixer_value(&self, n: usize, sum: f64) -> f64 {
        if n == 0 {
            return self.mixer[0];
        }
        let start = MIXER_OFFSET[n];
        self.floating_lookup(
            &self.mixer[start..start + (n << 12)],
            sum,
            n,
            n as f64 * self.mixer_ratio,
        )
    }
    #[inline]
    pub(crate) fn volume_value(&self, volume: u8, input: f64) -> f64 {
        let start = usize::from(volume) << 12;
        self.floating_lookup(
            &self.volume[start..start + 4096],
            input,
            1,
            f64::from(volume) / self.volume_div,
        )
    }

    pub(crate) fn physical_probe(
        &self,
        nodes: [f64; 3],
        state: [(f64, f64, f64, u64); 2],
        requested: [f64; 2],
        applied: [f64; 2],
        dt: f64,
        out: f64,
    ) -> crate::probe::PhysicalFilterProbe {
        let volts = |n: f64| n / self.n16 + self.vmin;
        let cap = state.map(|s| s.0 / self.n16);
        crate::probe::PhysicalFilterProbe {
            nodes_volts: nodes.map(volts),
            capacitor_volts: cap,
            charge_coulombs: core::array::from_fn(|i| cap[i] * requested[i]),
            last_step_current_amps: core::array::from_fn(|i| {
                state[i].1 / self.n16 * requested[i] / dt
            }),
            opamp_constraint_residual_volts: core::array::from_fn(|i| {
                volts(state[i].2) - cap[i] - self.forward_curve.evaluate(volts(state[i].2)).0
            }),
            step_seconds: dt,
            requested_capacitance_farads: requested,
            applied_capacitance_farads: applied,
            numerical_domain_limits: state[0].3.saturating_add(state[1].3),
            volume_curve_endpoint: out <= 0.0 || out >= 65535.0,
            volts_per_coordinate: 1.0 / self.n16,
        }
    }

    pub(crate) fn volts_value(&self, n: f64) -> f64 {
        n / self.n16 + self.vmin
    }

    /// Normalized mixer-input voltage of an unfiltered voice.
    #[inline]
    pub fn mixer_voice(&self, value: f32, env: f32) -> f64 {
        self.voice(value * self.mixer_voice_gain, env)
    }
}

/// Physical resonance module state/control; all charge is in SI coordinates.
#[derive(Clone, Copy, Default)]
pub struct ResDrive {
    pub(crate) amount: f64,
    pub(crate) state: crate::feedback::ResonanceState,
}
impl ResDrive {
    pub(crate) fn inherit_gain(&mut self, old: &Self) {
        self.amount = old.amount;
    }
    pub(crate) fn inherit_state(&mut self, old: &Self) {
        self.state = old.state;
    }
    pub fn set(&mut self, amount: f64) {
        if amount.is_finite() {
            self.amount = amount.clamp(0.0, 1.0);
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.amount > 0.0
    }
    pub(crate) fn reset_state(&mut self) {
        self.state = crate::feedback::ResonanceState::default();
    }
}
/// Buffered pre-board EXT feedback; all stored charge is in SI units.
#[derive(Clone, Default)]
pub struct Feedback {
    pub(crate) amount: f64,
    pub(crate) state: crate::feedback::ExtState,
}
impl Feedback {
    pub(crate) fn inherit_gain(&mut self, old: &Self) {
        self.amount = old.amount;
    }
    pub(crate) fn inherit_state(&mut self, old: &Self) {
        self.state = old.state;
    }
    pub fn set(&mut self, amount: f64) {
        if amount.is_finite() {
            self.amount = amount.clamp(0.0, 1.0);
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.amount > 0.0
    }
    pub(crate) fn reset_state(&mut self) {
        self.state = crate::feedback::ExtState::default();
    }
}
