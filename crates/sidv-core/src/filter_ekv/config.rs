// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

//! FilterModelConfig for 6581 EKV filter emulation.
//!
//! Contains lookup tables and physical constants for the physics-based MOS
//! transistor model. Tables are generated at runtime from measured op-amp
//! voltage data.
//!
//! # Sharing
//!
//! Table generation takes a few milliseconds (~3 ms measured in release). `Filter6581Ekv` holds its config in an `Arc`, so
//! cloning a filter (or a `Sid`) shares the tables; a clone that changes its range
//! gets its own copy (copy-on-write).

use alloc::boxed::Box;

use super::opamp::{MonotoneSpline, Point};
use crate::circuit::{Circuit6581, scaled_curve};
use crate::dac::build_dac_table;

/// Number of bits in the filter cutoff frequency DAC.
const DAC_BITS: usize = 11;

/// Boltzmann constant (J/K).
const K_BOLTZMANN: f64 = 1.380649e-23;

/// Electron charge (C).
const Q_ELECTRON: f64 = 1.602176634e-19;

/// Operating temperature (Celsius).
const TEMPERATURE: f64 = 27.0;

/// Thermal voltage: Ut = kT/q at 27C ~ 26mV
const UT: f64 = K_BOLTZMANN * (TEMPERATURE + 273.15) / Q_ELECTRON;

/// SID 6581 op-amp voltage transfer function.
///
/// Measured on CAP1B/CAP1A on a chip marked MOS 6581R4AR 0687 14.
/// All measured chips have op-amps with output voltages (and thus input
/// voltages) within the range of 0.81V - 10.31V.
use crate::physical_data::OPAMP_6581 as OPAMP_VOLTAGE;

/// Configuration and lookup tables for 6581 EKV filter model.
///
/// About 1 MiB of floating current/reverse-curve tables plus the cutoff DAC.
#[derive(Clone)]
pub struct FilterModelConfig {
    /// VCR current term lookup table (65536 x f64 = 512KB before uCox scaling).
    /// Stored as f64 and multiplied by uCox at runtime for filter range adjustment.
    vcr_n_ids_term: Box<[f64]>,

    /// Reverse op-amp transfer function (65536 x f64).
    opamp_rev: Box<[f64]>,
    vddt_volts: f64,
    threshold_volts: f64,
    vmin_volts: f64,

    /// Filter cutoff frequency DAC voltage lookup (2048 x f64).
    f0_dac: Box<[f64]>,
    /// Normalized 11-bit cutoff DAC code in `0.0..=1.0`, independent of `Vdd`.
    f0_dac_norm: Box<[f64]>,
    /// Compact cubic Hermite `(y, h * y')` table for `softplus(x)^2` on `[-16, 24]`
    /// (step `h = 1/32`, error `< 5e-10`, zero `exp`/`ln_1p` in the hot loop).
    softplus_sq_hermite: Box<[(f64, f64)]>,

    /// Voltage coordinate scale: norm * UINT16_MAX; state itself is floating.
    n16: f64,
    /// Precomputed 1.0 / n16 for hot-loop multiplication.
    inv_n16: f64,

    /// Transconductance coefficient (adjustable for filter range).
    u_cox: f64,

    /// W/L ratio for the cutoff transistor (including equation fallback).
    wl_vcr: f64,

    /// Fixed reference capacitance used only to normalize current-table units.
    c_table: f64,
    /// Precomputed hot-loop current scaling factors (before step `mult`).
    snake_base: f64,
    vcr_base: f64,
}

/// Floating current scaling for a physical capacitor and elapsed interval.
/// No capacitance floor, integer current saturation or fractional-bit shifts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StepPlan {
    pub substeps: u32,
    /// Current multiplier for each substep.
    pub mult: f64,
}

impl StepPlan {
    /// One step, no extra bits, currents as tabulated.
    pub const UNITY: Self = Self {
        substeps: 1,
        mult: 1.0,
    };

    /// Stock-mobility planner used by the physical scaling checks. Production
    /// also accounts for geometry, mobility and supply through solver::rate_6581.
    #[cfg(test)]
    pub fn new(c_table: f64, c_eff: f64) -> Self {
        // Per-cycle charge relative to the tables, and the largest per-step share
        // that keeps one explicit step stable.
        let substeps = (crate::math::ceil(470e-12 / (2.0 * c_eff)) as u32).max(1);

        Self::with_substeps(c_table, c_eff, substeps)
    }

    pub(crate) fn with_substeps(c_table: f64, c_eff: f64, substeps: u32) -> Self {
        let f = c_table / c_eff;
        let k = f / f64::from(substeps);
        if k == 1.0 && substeps == 1 {
            return Self::UNITY;
        }
        Self { substeps, mult: k }
    }
}

/// The stock circuit, for the knobs defined relative to it.
const STOCK: Circuit6581 = Circuit6581::STOCK;

impl FilterModelConfig {
    /// Stock circuit, stock range and bias.
    pub fn new() -> Self {
        Self::build(&Circuit6581::default(), 0.5, 0.5)
    }

    /// Tables for `circuit`, with the chip-variation knobs: `range` (0..=1, 0.5 =
    /// stock) scales uCox, `bias` (0..=1, 0.5 = stock) shifts the cutoff DAC zero.
    pub fn build(circuit: &Circuit6581, range: f64, bias: f64) -> Self {
        let bias = bias.clamp(0.0, 1.0);
        let vth = circuit.vth;
        let vddt = circuit.vdd - vth;
        // Tables integrate one 1 us cycle per step; a bent clock changes the step,
        // which is the same as scaling the capacitance (the cutoff stays in Hz).
        let c = Circuit6581::STOCK.cap;
        let s = circuit.vdd_scale();
        let curve = scaled_curve(&OPAMP_VOLTAGE, s);

        // Voltage range from op-amp data
        let vmin = curve[0].0;
        let vmax = vddt.max(curve[0].1);
        let denorm = vmax - vmin;
        let norm = 1.0 / denorm;
        let n16 = norm * (u16::MAX as f64);

        let ucox_scale = circuit.ucox / STOCK.ucox;
        let dac_zero_offset = circuit.dac_zero - STOCK.dac_zero;
        // At the stock range keep the circuit's exact uCox (bit-identical stock tables).
        let u_cox = if (range - 0.5).abs() < 1e-12 {
            circuit.ucox
        } else {
            Self::u_cox_for(range) * ucox_scale
        };

        let (f0_dac, f0_dac_norm) = build_f0_dac_tables(
            n16,
            vmin,
            (Self::dac_zero_for(bias) + dac_zero_offset) * s,
            circuit.dac_scale * s,
            &circuit.cutoff_dac,
        );

        Self {
            vcr_n_ids_term: build_vcr_n_ids_term_table(n16, norm, c, circuit.wl_vcr),
            opamp_rev: opamp_rev_table(&curve, n16, vmin),
            vddt_volts: vddt,
            threshold_volts: vth,
            vmin_volts: vmin,
            f0_dac,
            f0_dac_norm,
            softplus_sq_hermite: build_softplus_sq_hermite(),
            n16,
            inv_n16: 1.0 / n16,
            u_cox,
            wl_vcr: circuit.wl_vcr,
            c_table: c,
            snake_base: u_cox * 0.5 * circuit.wl_snake * 1e-6 / c * n16 * 16384.0,
            vcr_base: u_cox * 16384.0 * 65535.0 / 32767.0,
        }
    }

    /// DAC zero voltage for a 0..=1 bias setting (0.5 = libresidfp's stock 7.15 V).
    pub(crate) fn dac_zero_for(bias: f64) -> f64 {
        6.65 + 3.0 * bias.clamp(0.0, 1.0) - 1.0
    }

    /// uCox for a 0..=1 range setting. Piecewise linear so that 0.5 is exactly the
    /// stock 20e-6 (upstream's (1 + 39a)e-6 put 0.5 at 20.5e-6).
    fn u_cox_for(adjustment: f64) -> f64 {
        let adjustment = adjustment.clamp(0.0, 1.0);
        if adjustment <= 0.5 {
            1e-6 + 19e-6 * (adjustment / 0.5)
        } else {
            20e-6 + 20e-6 * ((adjustment - 0.5) / 0.5)
        }
    }

    /// The process transconductance the VCR current term is scaled by.
    pub const fn u_cox(&self) -> f64 {
        self.u_cox
    }

    /// Looks up VCR current term, scaled by current uCox (libresidfp's lookup; the
    /// integrators use [`Self::vcr_ids_scaled`]).
    #[cfg(test)]
    pub fn get_vcr_n_ids_term(&self, i: usize) -> u16 {
        to_u16(self.vcr_n_ids_term[i] * self.u_cox)
    }

    #[inline(always)]
    pub(crate) fn capacitor_node(&self, w: f64) -> f64 {
        super::floating::reverse_node(&self.opamp_rev, w)
    }

    #[inline]
    pub(crate) fn vw_half_sq(&self, vw: f64) -> f64 {
        let control = vw * self.inv_n16 + self.vmin_volts;
        0.5 * crate::math::square(self.vddt_volts - control)
    }

    #[inline]
    pub(crate) fn snake_scale(&self, mult: f64) -> f64 {
        self.snake_base * mult
    }

    #[inline]
    pub(crate) fn vcr_scale(&self, mult: f64) -> f64 {
        self.vcr_base * mult
    }

    #[inline(always)]
    pub(crate) fn current_increment_fast(
        &self,
        vx: f64,
        vi: f64,
        vw_half_sq: f64,
        snake_k: f64,
        vcr_k: f64,
    ) -> f64 {
        let n = self.n16;
        let inv_n = self.inv_n16;
        let node = vx * inv_n + self.vmin_volts;
        let input = vi * inv_n + self.vmin_volts;
        let top = self.vddt_volts;
        let top_node = (top - node).max(0.0);
        let top_input = (top - input).max(0.0);
        let snake = snake_k * (top_node * top_node - top_input * top_input);
        let top_minus_in = top - input;
        let gate_minus_vth =
            top - crate::math::sqrt(vw_half_sq + 0.5 * top_minus_in * top_minus_in)
                - self.threshold_volts;
        let p_node = (gate_minus_vth - node) * n + 32768.0;
        let p_input = (gate_minus_vth - input) * n + 32768.0;
        let t_node = if (0.0..65535.0).contains(&p_node) {
            let i = p_node as usize;
            let base = self.vcr_n_ids_term[i];
            base + (p_node - i as f64) * (self.vcr_n_ids_term[i + 1] - base)
        } else {
            self.vcr_fallback(gate_minus_vth - node)
        };
        let t_input = if (0.0..65535.0).contains(&p_input) {
            let i = p_input as usize;
            let base = self.vcr_n_ids_term[i];
            base + (p_input - i as f64) * (self.vcr_n_ids_term[i + 1] - base)
        } else {
            self.vcr_fallback(gate_minus_vth - input)
        };
        snake + (t_node - t_input) * vcr_k
    }

    #[cold]
    fn vcr_fallback(&self, potential: f64) -> f64 {
        let x = potential / (2.0 * UT);
        let log = if x > 30.0 {
            x + crate::math::ln_1p(crate::math::exp(-x))
        } else {
            crate::math::ln_1p(crate::math::exp(x))
        };
        let n_is =
            self.n16 / 65535.0 * 32767.0 * 1e-6 / self.c_table * 2.0 * UT * UT * self.wl_vcr;
        n_is * log * log
    }

    #[inline]
    pub(crate) fn current_increment(&self, vx: f64, vi: f64, vw: f64, mult: f64) -> f64 {
        self.current_increment_fast(
            vx,
            vi,
            self.vw_half_sq(vw),
            self.snake_scale(mult),
            self.vcr_scale(mult),
        )
    }

    /// Looks up filter cutoff frequency DAC output.
    #[inline]
    pub fn get_f0_dac(&self, i: usize) -> f64 {
        self.f0_dac[i]
    }

    /// Looks up normalized 11-bit cutoff DAC value in `0.0..=1.0`.
    #[inline]
    pub(crate) fn get_f0_dac_norm(&self, i: usize) -> f64 {
        self.f0_dac_norm[i]
    }

    /// Fast L1-resident evaluation of `ln(1 + exp(x))^2` via cubic Hermite
    /// interpolation on `[-16, 24]` (`< 5e-10` error, zero `exp`/`ln_1p` calls).
    #[inline(always)]
    fn softplus_sq(&self, x: f64) -> f64 {
        if x <= -16.0 {
            return 0.0;
        }
        if x >= 24.0 {
            return x * x;
        }
        let u = (x + 16.0) * 32.0;
        let i = u as usize;
        let t = u - i as f64;
        let (y0, m0) = self.softplus_sq_hermite[i];
        let (y1, m1) = self.softplus_sq_hermite[i + 1];
        let dy = y1 - y0;
        let c2 = 3.0 * dy - 2.0 * m0 - m1;
        let c3 = m0 + m1 - 2.0 * dy;
        y0 + t * (m0 + t * (c2 + t * c3))
    }

    /// Exact SI-unit 6581 integrator current (snake + EKV VCR) in Amps for
    /// continuous supply `vddt = vdd - vth` without relying on Vdd-baked LUTs.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ekv_6581_current_amps(
        &self,
        vddt: f64,
        vth: f64,
        u_cox: f64,
        wl_snake: f64,
        wl_vcr: f64,
        vw_half_sq: f64,
        vx: f64,
        vi: f64,
    ) -> f64 {
        let top_x = (vddt - vx).max(0.0);
        let top_i = (vddt - vi).max(0.0);
        let i_snake = 0.5 * u_cox * wl_snake * (top_x * top_x - top_i * top_i);
        let top_minus_in = vddt - vi;
        let gate_minus_vth =
            vddt - crate::math::sqrt(vw_half_sq + 0.5 * top_minus_in * top_minus_in) - vth;
        const INV_2UT: f64 = 1.0 / (2.0 * UT);
        let is_vcr = 2.0 * u_cox * wl_vcr * UT * UT;
        let i_vcr = is_vcr
            * (self.softplus_sq((gate_minus_vth - vx) * INV_2UT)
                - self.softplus_sq((gate_minus_vth - vi) * INV_2UT));
        i_snake + i_vcr
    }

    /// Returns voltage coordinate scale factor.
    #[inline]
    #[allow(dead_code)]
    pub const fn get_n16(&self) -> f64 {
        self.n16
    }

    /// The capacitance the tables are built for.
    pub const fn c_table(&self) -> f64 {
        self.c_table
    }
}

impl Default for FilterModelConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Build the op-amp summer/resonance/mixer/volume tables for a 6581 circuit (same
/// voltage domain as [`FilterModelConfig`]).
/// The op-amp voltage domain of `circuit`: (vmin, vmax, n16).
fn voltage_domain(circuit: &Circuit6581) -> (f64, f64, f64) {
    let vddt = circuit.vdd - circuit.vth;
    let s = circuit.vdd_scale();
    let (vmin, top) = (OPAMP_VOLTAGE[0].0 * s, OPAMP_VOLTAGE[0].1 * s);
    let vmax = vddt.max(top);
    (vmin, vmax, (1.0 / (vmax - vmin)) * (u16::MAX as f64))
}

pub(super) fn build_stages(circuit: &Circuit6581) -> super::stages::Stages {
    let vddt = circuit.vdd - circuit.vth;
    let s = circuit.vdd_scale();
    let curve = scaled_curve(&OPAMP_VOLTAGE, s);
    let vmin = curve[0].0;
    let vmax = vddt.max(curve[0].1);
    let n16 = (1.0 / (vmax - vmin)) * (u16::MAX as f64);
    let stock_n16 = voltage_domain(&STOCK).2;
    super::stages::Stages::build(&super::stages::StageParams {
        voltages: &curve,
        vddt,
        vmin,
        vmax,
        n16,
        mixer_ratio: circuit.mixer_ratio,
        volume_div: circuit.volume_div,
        resonance: circuit.resonance,
        voice_range: circuit.voice_range * s,
        voice_dc: circuit.voice_dc * s,
        voice_dc_env: circuit.voice_dc_env * s,
        mixer_voice_gain: circuit.mixer_tr_ratio as f32,
        stock_n16,
    })
}

/// Converts f64 to u16 with rounding.
#[cfg(test)]
fn to_u16(x: f64) -> u16 {
    // Historical integer lookup comparison only; never used by the solver.
    (x + 0.5).clamp(0.0, 65535.0) as u16
}

/// Reverse op-amp table for any measured op-amp curve.
pub(super) fn opamp_rev_table(voltages: &[(f64, f64)], n16: f64, vmin: f64) -> Box<[f64]> {
    // Scale op-amp voltage data for spline
    let scaled: alloc::vec::Vec<Point> = voltages
        .iter()
        .map(|&(vi, vo)| Point {
            // x = scaled capacitor voltage: (vi - vo) / 2, shifted to positive range
            x: n16 * (vi - vo) / 2.0 + 32768.0,
            // y = normalized op-amp input voltage
            y: n16 * (vi - vmin),
        })
        .collect();

    let spline = MonotoneSpline::new(&scaled);
    let forward_points: alloc::vec::Vec<Point> =
        voltages.iter().map(|&(x, y)| Point { x, y }).collect();
    let forward = MonotoneSpline::new(&forward_points);

    // Use Vec::collect for direct heap allocation (avoids stack overflow)
    let table: alloc::vec::Vec<f64> = (0..65536)
        .map(|x| {
            let w = 2.0 * (f64::from(x) - 32768.0) / n16;
            let first = voltages[0];
            let last = voltages[voltages.len() - 1];
            if w <= first.0 - first.1 {
                n16 * (w + first.1 - vmin)
            } else if w >= last.0 - last.1 {
                n16 * (w + last.1 - vmin)
            } else {
                // Interpolating inverse samples is not the inverse of the
                // measured forward spline. Enforce Vcap = Vin - F(Vin)
                // during preparation; runtime retains a compact lookup.
                let mut lo = first.0;
                let mut hi = last.0;
                let mut input = spline.evaluate(f64::from(x)).0 / n16 + vmin;
                for _ in 0..40 {
                    let (output, slope) = forward.evaluate(input);
                    let residual = input - output - w;
                    if residual.abs() < 1e-12 {
                        break;
                    }
                    if residual > 0.0 {
                        hi = input;
                    } else {
                        lo = input;
                    }
                    let next = input - residual / (1.0 - slope);
                    input = if next > lo && next < hi {
                        next
                    } else {
                        (lo + hi) * 0.5
                    };
                }
                n16 * (input - vmin)
            }
        })
        .collect();

    table.into_boxed_slice()
}

/// Builds the VCR current term lookup table (without uCox scaling).
///
/// Based on EKV model:
///   Ids = Is * (if - ir)
///   Is = (2 * Ut^2) * W/L
///   if = ln^2(1 + exp((k*(Vg - Vt) - Vs) / (2*Ut)))
///   ir = ln^2(1 + exp((k*(Vg - Vt) - Vd) / (2*Ut)))
fn build_vcr_n_ids_term_table(n16: f64, norm: f64, c: f64, wl_vcr: f64) -> Box<[f64]> {
    // Moderate inversion characteristic current (without uCox)
    let is = 2.0 * UT * UT * wl_vcr;

    // Normalized current at the shared table reference duration (1 us).
    let n15 = norm * (i16::MAX as f64);
    let n_is = n15 * crate::analog_time::AnalogStep::TABLE_REFERENCE.seconds() / c * is;

    let r_n16_2ut = 1.0 / (n16 * 2.0 * UT);

    // Use Vec::collect for direct heap allocation (avoids stack overflow)
    let table: alloc::vec::Vec<f64> = (0i32..65536)
        .map(|i| {
            // kVgt_Vx = k*(Vg - Vt) - Vx, offset by INT16_MIN
            let k_vgt_vx = i + i16::MIN as i32;
            let log_term = crate::math::ln_1p(crate::math::exp(k_vgt_vx as f64 * r_n16_2ut));
            // Scaled by m * 2^15 (before uCox multiplication)
            n_is * log_term * log_term
        })
        .collect();

    table.into_boxed_slice()
}

/// Builds the filter cutoff frequency DAC lookup table and its Vdd-independent
/// normalized `0..=1` counterpart.
fn build_f0_dac_tables(
    n16: f64,
    vmin: f64,
    dac_zero: f64,
    dac_scale: f64,
    dac_params: &crate::config::DacParams,
) -> (Box<[f64]>, Box<[f64]>) {
    // Use the configured R-2R DAC model for the 11-bit cutoff ladder.
    let dac_bits = build_dac_table(DAC_BITS, dac_params);

    let norm: alloc::vec::Vec<f64> = (0..(1 << DAC_BITS))
        .map(|i| f64::from(dac_bits[i]))
        .collect();
    let table: alloc::vec::Vec<f64> = norm
        .iter()
        .map(|&fcd| {
            let voltage = dac_zero + fcd * dac_scale;
            n16 * (voltage - vmin)
        })
        .collect();

    (table.into_boxed_slice(), norm.into_boxed_slice())
}

/// Build the 1281-knot `(y, h * y')` cubic Hermite table for `ln(1 + exp(x))^2`
/// on `x in [-16, 24]` with exact binary step `h = 1/32`.
fn build_softplus_sq_hermite() -> Box<[(f64, f64)]> {
    const H: f64 = 1.0 / 32.0;
    const KNOTS: usize = 40 * 32 + 1;
    let table: alloc::vec::Vec<(f64, f64)> = (0..KNOTS)
        .map(|i| {
            let x = -16.0 + i as f64 * H;
            let (s, sig) = if x > 0.0 {
                let em = crate::math::exp(-x);
                (x + crate::math::ln_1p(em), 1.0 / (1.0 + em))
            } else {
                let ep = crate::math::exp(x);
                (crate::math::ln_1p(ep), ep / (1.0 + ep))
            };
            (s * s, H * 2.0 * s * sig)
        })
        .collect();
    table.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_creates_tables() {
        let config = FilterModelConfig::new();

        // Verify table sizes are populated

        assert_eq!(config.vcr_n_ids_term.len(), 65536);
        assert_eq!(config.opamp_rev.len(), 65536);
        assert_eq!(config.f0_dac.len(), 2048);
    }

    #[test]
    fn opamp_rev_is_monotone() {
        let config = FilterModelConfig::new();

        // Op-amp reverse function should be roughly monotone increasing
        // (may have small deviations at edges)
        let mut increasing_count = 0;
        for i in 1000..64000 {
            if config.opamp_rev[i] >= config.opamp_rev[i - 1] {
                increasing_count += 1;
            }
        }
        // Allow some tolerance for edge effects
        assert!(
            increasing_count > 60000,
            "Op-amp should be mostly monotone: {}/63000",
            increasing_count
        );
    }

    #[test]
    fn filter_range_adjusts_u_cox() {
        let stock = Circuit6581::STOCK;
        let initial_coeff = FilterModelConfig::new().u_cox;
        assert!(FilterModelConfig::build(&stock, 1.0, 0.5).u_cox > initial_coeff);
        assert!(FilterModelConfig::build(&stock, 0.0, 0.5).u_cox < initial_coeff);
    }

    #[test]
    fn actual_current_path_including_equation_fallback_preserves_geometry() {
        for wl_vcr in [4.5, 9.0, 18.0] {
            let circuit = Circuit6581 {
                wl_vcr,
                ..Circuit6581::STOCK
            };
            let c = FilterModelConfig::build(&circuit, 0.5, 0.5);
            for (node, input, control) in [(4.0, 1.0, 6.0), (-6.0, -5.0, 10.0), (4.0, 10.0, 7.0)] {
                let top = circuit.vdd - circuit.vth;
                let gate = top
                    - ((crate::math::square(top - control) + crate::math::square(top - input))
                        * 0.5)
                        .sqrt();
                let term = |voltage: f64| {
                    let x = voltage / (2.0 * UT);
                    let softplus = x.max(0.0) + (-x.abs()).exp().ln_1p();
                    2.0 * UT * UT * wl_vcr * softplus * softplus
                };
                let expected = circuit.ucox
                    * (term(gate - circuit.vth - node) - term(gate - circuit.vth - input))
                    + circuit.ucox
                        * 0.5
                        * circuit.wl_snake
                        * (crate::math::square((top - node).max(0.0))
                            - crate::math::square((top - input).max(0.0)));
                let coordinate = |volts| c.n16 * (volts - c.vmin_volts);
                let actual = c.current_increment(
                    coordinate(node),
                    coordinate(input),
                    coordinate(control),
                    1.0,
                ) / (16384.0 * c.n16)
                    * c.c_table
                    / 1e-6;
                assert!(
                    (actual - expected).abs() < 1e-10 + expected.abs() * 1e-5,
                    "W/L={wl_vcr} at {node}/{input}/{control}: {actual} A vs {expected} A"
                );
            }
        }
    }

    /// Charge per chip cycle at clock `bend`: the current factor x the step plan
    /// (steps x multiplier / extra fractional bits).
    fn per_cycle(c: &FilterModelConfig, cap: f64, bend: f64) -> f64 {
        let p = StepPlan::new(c.c_table, cap * bend);
        c.u_cox / c.c_table * p.mult * f64::from(p.substeps)
    }

    /// Halving the integrator capacitors doubles the current factor (the cutoff).
    #[test]
    fn smaller_caps_raise_the_current_factor() {
        let stock = per_cycle(&FilterModelConfig::new(), 470e-12, 1.0);
        assert_eq!(StepPlan::new(470e-12, 470e-12), StepPlan::UNITY);
        let with_cap = |cap: f64| {
            per_cycle(
                &FilterModelConfig::build(
                    &Circuit6581 {
                        cap,
                        ..Circuit6581::STOCK
                    },
                    0.5,
                    0.5,
                ),
                cap,
                1.0,
            )
        };
        let half = with_cap(235e-12);
        assert!((half / stock - 2.0).abs() < 1e-9, "{half} vs {stock}");
        // A clock bent to 2x halves the per-cycle step: same factor as doubling C.
        let fast = per_cycle(&FilterModelConfig::new(), 470e-12, 2.0);
        assert!((fast / stock - 0.5).abs() < 1e-9, "{fast} vs {stock}");
        // Far outside the tables' range the per-cycle charge still scales as 1/C.
        for cap in [10e-12, 47e-12, 22e-9, 100e-9] {
            // Floating current scaling remains exact outside the former floor.
            let f = with_cap(cap);
            assert!(
                (f / stock - 470e-12 / cap).abs() < 1e-6 * 470e-12 / cap,
                "{cap}: {f} vs {stock}"
            );
        }
    }

    /// Time conversion at the real current-table boundary, with an independent
    /// I/C-per-second target, without the old capacitance/current ceilings.
    #[test]
    fn current_tables_deliver_physical_charge_per_second() {
        let c = FilterModelConfig::new();
        let cap = Circuit6581::STOCK.cap;
        let expected = c.u_cox / c.c_table / 1e-6;
        for bus in [985248.0, 1022727.0] {
            for ratio in [0.125, 0.5, 1.0, 2.0, 8.0] {
                let dt = crate::analog_time::AnalogStep::from_clock_hz(bus * ratio);
                let plan = StepPlan::new(c.c_table, dt.effective_capacitance(cap));
                let actual =
                    c.u_cox / c.c_table * plan.mult * f64::from(plan.substeps) / dt.seconds();
                assert!((actual / expected - 1.0).abs() < 1e-12, "{bus} * {ratio}");
            }
        }
    }

    // =========================================================================
    // C++ libresidfp comparison tests
    // Reference values from FilterModelConfig6581 with curve=0.5
    // =========================================================================

    /// Asserts value is within tolerance of expected.
    macro_rules! assert_close_u16 {
        ($actual:expr, $expected:expr, $tol:expr, $msg:expr) => {{
            let diff = ($actual as i32 - $expected as i32).unsigned_abs();
            assert!(
                diff <= $tol,
                "{}: expected {}, got {} (diff: {})",
                $msg,
                $expected,
                $actual,
                diff
            );
        }};
    }

    #[test]
    fn compare_cpp_opamp_rev_table() {
        let config = FilterModelConfig::new();

        // C++ reference values from FilterModelConfig6581::getOpampRev(i)
        // Rail extension retains capacitor voltage rather than clipping its state.

        assert_close_u16!(config.opamp_rev[10000], 14384, 10, "opamp_rev[10000]");
        assert_close_u16!(config.opamp_rev[32768], 24299, 10, "opamp_rev[32768]");
        assert_close_u16!(config.opamp_rev[50000], 36472, 10, "opamp_rev[50000]");
        for w in [-100000.0, 100000.0] {
            let node = config.capacitor_node(w);
            let output = node - w;
            let rail = if w < 0.0 {
                OPAMP_VOLTAGE[0].1
            } else {
                OPAMP_VOLTAGE[OPAMP_VOLTAGE.len() - 1].1
            };
            assert!((output / config.n16 + config.vmin_volts - rail).abs() < 1e-10);
        }
    }

    #[test]
    fn compare_cpp_vcr_n_ids_term_table() {
        let config = FilterModelConfig::new();

        // C++ reference values from FilterModelConfig6581::getVcr_n_Ids_term(i)
        assert_close_u16!(config.get_vcr_n_ids_term(0), 0, 1, "vcr_n_ids_term[0]");
        assert_close_u16!(
            config.get_vcr_n_ids_term(1000),
            0,
            1,
            "vcr_n_ids_term[1000]"
        );
        assert_close_u16!(
            config.get_vcr_n_ids_term(10000),
            0,
            1,
            "vcr_n_ids_term[10000]"
        );
        assert_close_u16!(
            config.get_vcr_n_ids_term(32768),
            1,
            1,
            "vcr_n_ids_term[32768]"
        );
        assert_close_u16!(
            config.get_vcr_n_ids_term(50000),
            4364,
            50,
            "vcr_n_ids_term[50000]"
        );
        assert_close_u16!(
            config.get_vcr_n_ids_term(65535),
            15780,
            100,
            "vcr_n_ids_term[65535]"
        );
    }

    #[test]
    fn compare_cpp_f0_dac_table() {
        let config = FilterModelConfig::new();

        // C++ reference values from FilterModelConfig6581::getDAC(0.5)
        assert_close_u16!(config.f0_dac[0], 41430, 10, "f0_dac[0]");
        assert_close_u16!(config.f0_dac[256], 43620, 10, "f0_dac[256]");
        assert_close_u16!(config.f0_dac[512], 45676, 10, "f0_dac[512]");
        assert_close_u16!(config.f0_dac[1024], 49664, 10, "f0_dac[1024]");
        assert_close_u16!(config.f0_dac[2047], 58434, 10, "f0_dac[2047]");
    }
}
