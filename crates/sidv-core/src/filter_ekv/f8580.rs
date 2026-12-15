//! The 8580 filter, ported from libresidfp (`FilterModelConfig8580.cpp`,
//! `Integrator8580.{h,cpp}`, `Filter8580.cpp`; GPL-2.0-or-later).
//!
//! Same two-integrator biquad as the 6581, built from real op-amps: the op-amp
//! curve was measured on a CSG 8580R5, the integrators use a MOSFET "resistor"
//! whose W/L is switched by the cutoff register, and the resonance amplifier's
//! gain comes from the resistor ladder measured on the die, giving
//! 1/Q = 2^((4 - res) / 8) (Q 0.7 .. 2.6). Checked against recordings of a real
//! 8580R5 (tools/residfp-oracle), where it beat the residfp-rs 8580 filter.

use alloc::boxed::Box;
use alloc::sync::Arc;

use super::cache::Cache;
use super::config::opamp_rev_table;
use super::stages::{Feedback, ResDrive, StageParams, Stages};
use crate::analog_time::AnalogStep;
use crate::circuit::{Circuit8580, bits, scaled_curve};
use crate::filter::FilterBehavior;

/// Op-amp voltage transfer function measured on CAP1B/CAP1A of a CSG 8580R5 1690 25.
use crate::physical_data::OPAMP_8580 as OPAMP_VOLTAGE;

/// The 8580's shared tables for one circuit: voltage normalization, reverse
/// op-amp function and op-amp stages.
pub struct Tables8580 {
    vmin: f64,
    n16: f64,
    opamp_rev: Box<[f64]>,
    stages: Stages,
}

impl Tables8580 {
    fn build(c: &Circuit8580) -> Self {
        let vddt = c.vdd - c.vth;
        let s = c.vdd_scale();
        let curve = scaled_curve(&OPAMP_VOLTAGE, s);
        let vmin = curve[0].0;
        let vmax = if vddt > curve[0].1 { vddt } else { curve[0].1 };
        let denorm = vmax - vmin;
        let n16 = (1.0 / denorm) * 65535.0;
        Self {
            vmin,
            n16,
            opamp_rev: opamp_rev_table(&curve, n16, vmin),
            stages: Stages::build(&StageParams {
                voltages: &curve,
                vddt,
                vmin,
                vmax,
                n16,
                mixer_ratio: c.mixer_ratio,
                volume_div: c.volume_div,
                resonance: c.resonance_gains(),
                voice_range: c.voice_range * s,
                voice_dc: c.vref * s,
                voice_dc_env: 0.0,
                mixer_voice_gain: 1.0,
                stock_n16: Self::stock_n16(),
            }),
        }
    }

    /// The stock chip's normalized voltage scale.
    fn stock_n16() -> f64 {
        let c = Circuit8580::STOCK;
        let vddt = c.vdd - c.vth;
        let vmax = if vddt > OPAMP_VOLTAGE[0].1 {
            vddt
        } else {
            OPAMP_VOLTAGE[0].1
        };
        (1.0 / (vmax - OPAMP_VOLTAGE[0].0)) * 65535.0
    }
}

/// Pin volts to output samples (see `FilterBehavior::output`): libresidfp's 5/2
/// (27.5 in our units) for its 0.24 V voice range, rescaled to our 0.474 V, and
/// +1.05 dB so the 8580/6581 loudness ratio matches SOASC recordings of a real
/// 8580R5 and 6581R4 (Delta, Sanxion: both were 1.0-1.1 dB too quiet).
const OUTPUT_SCALE: f32 = 27.5 * (0.24 / 0.474) * 1.128;

static TABLES: Cache<Tables8580> = Cache::new(4);

/// Tables for `circuit` (cached; independent of the cutoff and curve).
pub(crate) fn tables_8580(c: &Circuit8580) -> Arc<Tables8580> {
    let mut key = bits(&[
        c.vdd,
        c.vth,
        c.vref,
        c.voice_range,
        c.mixer_ratio,
        c.volume_div,
    ]);
    key.extend(bits(&c.resonance_gains()));
    key.insert(0, 8580);
    TABLES.get(key, || Tables8580::build(c))
}

/// One 8580 integrator: op-amp with a MOSFET "resistor" Rfc whose gate voltage
/// is set by a switched-capacitor divider (the filter curve).
#[derive(Clone)]
struct Integrator8580 {
    vx: f64,
    vc: f64,
    last_delta: f64,
    n_vgt: f64,
    n_dac: f64,
}
impl Integrator8580 {
    fn capacitor_volts(&self, t: &Tables8580) -> f64 {
        self.vc / (16384.0 * t.n16)
    }
    fn restore_voltage(&mut self, t: &Tables8580, v: f64) -> f64 {
        self.vc = v * t.n16 * 16384.0;
        self.last_delta = 0.0;
        self.vx = super::floating::reverse_node(&t.opamp_rev, self.vc / 16384.0);
        self.output_at(t, self.vc)
    }
    fn inherit_state(&mut self, old: &Self) {
        self.vx = old.vx;
        self.vc = old.vc;
        self.last_delta = old.last_delta;
    }
    fn set_v(&mut self, t: &Tables8580, c: &Circuit8580, v: f64) {
        self.n_vgt = t.n16 * (c.vref * c.vdd_scale() * v - c.vth - t.vmin);
    }
    fn set_fc(&mut self, t: &Tables8580, c: &Circuit8580, wl: f64, step: AnalogStep, range: f64) {
        self.n_dac = c.ucox * 0.5 * wl * step.seconds() * 16384.0 / (c.cap * range * t.n16);
    }
    #[inline(always)]
    fn node_and_output(&self, t: &Tables8580, vc: f64) -> (f64, f64) {
        let w = vc * (1.0 / 16384.0);
        let vx = super::floating::reverse_node(&t.opamp_rev, w);
        (vx, vx - w)
    }
    #[inline(always)]
    fn output_at(&self, t: &Tables8580, vc: f64) -> f64 {
        let w = vc * (1.0 / 16384.0);
        super::floating::reverse_node(&t.opamp_rev, w) - w
    }
    #[inline(always)]
    fn delta_with_vx(&self, vx: f64, vi: f64) -> f64 {
        let a = (self.n_vgt - vx).max(0.0);
        let b = (self.n_vgt - vi).max(0.0);
        self.n_dac * (a * a - b * b)
    }
    #[inline(always)]
    fn commit(&mut self, t: &Tables8580, vc: f64) {
        self.last_delta = vc - self.vc;
        self.vc = vc;
        self.vx = super::floating::reverse_node(&t.opamp_rev, vc * (1.0 / 16384.0));
    }
}
/// libresidfp's 8580 filter.
#[derive(Clone)]
pub struct Filter8580 {
    tables: Arc<Tables8580>,
    circuit: Circuit8580,
    supply_blend: Option<crate::live::SupplyBlend>,
    hp: Integrator8580,
    bp: Integrator8580,
    vhp: f64,
    vbp: f64,
    vlp: f64,
    out: f64,
    enabled: bool,
    fc: u16,
    filt: u8,
    res: u8,
    voice3_off: bool,
    hp_bp_lp: u8,
    vol: u8,
    curve: f64,
    /// Feedback mod (AUDIO OUT -> EXT IN).
    feedback: Feedback,
    /// Fantasy resonance drive.
    res_drive: ResDrive,
    /// AC voltage applied to the EXT IN pin (on top of its bias).
    ext_volts: f32,
    /// Physical duration of a chip cycle.
    step: AnalogStep,
    last_step_seconds: f64,
    /// Live filter range: the integration capacitance x this (2^-octaves).
    range_scale: f64,
    substeps: u32,
    cached_wl: f64,
    cached_rate: f64,
    coupled_linear: super::floating::CoupledLinear,
    opamp_mode: crate::supply_device::OpAmpMode,
    fantasy_opamp: crate::supply_device::FantasyOpAmp,
    fantasy_vc: [f64; 2],
    fantasy_last_dv: [f64; 2],
    fantasy_nodes: [f64; 3],
    fantasy_out: f64,
    fantasy_hints: [f64; 6],
    fantasy_vgt: f64,
    fantasy_res_gains: [f64; 16],
    last_supply_amps: f64,
}

const FANTASY_UNITS_PER_VOLT: f64 = 6553.6;

impl Default for Filter8580 {
    fn default() -> Self {
        Self::new()
    }
}

impl Filter8580 {
    pub(crate) fn ext_feedback_probe(&self) -> crate::feedback::ExtProbe {
        let out_v = if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_out
        } else {
            self.tables.stages.volts_value(self.out)
        };
        crate::feedback::ext_probe(self.feedback.state, out_v, self.feedback.amount)
    }
    pub(crate) fn resonance_probe(&self) -> crate::feedback::ResonanceProbe {
        let cap_v = if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_vc[0]
        } else {
            self.hp.vc / (16384.0 * self.tables.n16)
        };
        crate::feedback::probe(
            self.res_drive.state,
            cap_v,
            self.res_drive.amount,
            crate::feedback::INJECTION_8580_OHMS,
        )
    }
    pub(crate) fn supply_current_amps(&self) -> f64 {
        self.last_supply_amps
    }
    /// Snapshot physical analog capacitor voltages: `(integrators, res_drive, ext_feedback)`.
    pub(crate) fn snapshot_analog(&self) -> ([f64; 2], [f64; 2], [f64; 2]) {
        let caps = if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_vc
        } else {
            [
                self.hp.capacitor_volts(&self.tables),
                self.bp.capacitor_volts(&self.tables),
            ]
        };
        (
            caps,
            [
                self.res_drive.state.coupling_volts,
                self.res_drive.state.output_volts,
            ],
            [
                self.feedback.state.buffer_volts,
                self.feedback.state.coupling_volts,
            ],
        )
    }
    /// Restore exact physical analog capacitor voltages from a runtime snapshot.
    pub(crate) fn restore_analog(&mut self, cap_v: [f64; 2], res_v: [f64; 2], fb_v: [f64; 2]) {
        let q = [
            cap_v[0] * self.circuit.cap * self.range_scale,
            cap_v[1] * self.circuit.cap2 * self.range_scale,
        ];
        self.restore_charges(q);
        self.res_drive.state = crate::feedback::ResonanceState {
            coupling_volts: res_v[0],
            output_volts: res_v[1],
        };
        self.feedback.state = crate::feedback::ExtState {
            buffer_volts: fb_v[0],
            coupling_volts: fb_v[1],
        };
    }
    pub(crate) fn set_opamp_mode(&mut self, mode: crate::supply_device::OpAmpMode) {
        if self.opamp_mode != mode {
            let q = self.charges();
            self.opamp_mode = mode;
            self.fantasy_opamp = crate::supply_device::FantasyOpAmp::for_8580(
                self.circuit.vdd,
                self.circuit.vth,
                self.circuit.vref,
            );
            self.fantasy_res_gains = self.circuit.resonance_gains();
            self.update_curve();
            self.restore_charges(q);
            self.update_cutoff();
        }
    }
    /// Continuously update analog `Vdd` in `OpAmpMode::Fantasy` without table
    /// builds, conserving integrator capacitor charge `Q = C * Vc`.
    pub(crate) fn set_live_vdd_continuous(&mut self, volts: f64) {
        self.supply_blend = None;
        self.circuit.vdd = volts;
        self.fantasy_opamp = crate::supply_device::FantasyOpAmp::for_8580(
            volts,
            self.circuit.vth,
            self.circuit.vref,
        );
        self.update_curve();
        self.update_cutoff();
        let (vx0, vbp) = self
            .fantasy_opamp
            .reverse_node(self.fantasy_vc[0], self.fantasy_hints[0]);
        let (vx1, vlp) = self
            .fantasy_opamp
            .reverse_node(self.fantasy_vc[1], self.fantasy_hints[1]);
        self.fantasy_hints[0] = vx0;
        self.fantasy_hints[1] = vx1;
        self.fantasy_nodes[1] = vbp;
        self.fantasy_nodes[2] = vlp;
    }
    pub(crate) fn inherit_live_gains(&mut self, old: &Self, feedback: bool, drive: bool) {
        if feedback {
            self.feedback.inherit_gain(&old.feedback);
            self.update_cutoff();
        }
        if drive {
            self.res_drive.inherit_gain(&old.res_drive);
            self.update_cutoff();
        }
    }
    pub(crate) fn inherit_state(&mut self, old: &Self) {
        let q = old.charges();
        self.step = old.step;
        self.hp.inherit_state(&old.hp);
        self.bp.inherit_state(&old.bp);
        self.vhp = old.vhp;
        self.vbp = old.vbp;
        self.vlp = old.vlp;
        self.out = old.out;
        self.fantasy_vc = old.fantasy_vc;
        self.fantasy_last_dv = old.fantasy_last_dv;
        self.fantasy_nodes = old.fantasy_nodes;
        self.fantasy_out = old.fantasy_out;
        self.fantasy_hints = old.fantasy_hints;
        self.last_supply_amps = old.last_supply_amps;
        self.last_step_seconds = old.last_step_seconds;
        self.ext_volts = old.ext_volts;
        self.feedback.inherit_state(&old.feedback);
        self.res_drive.inherit_state(&old.res_drive);
        self.range_scale = old.range_scale;
        self.update_cutoff();
        if self.circuit.cap != old.circuit.cap
            || self.circuit.cap2 != old.circuit.cap2
            || self.tables.n16 != old.tables.n16
            || self.opamp_mode != old.opamp_mode
        {
            self.restore_charges(q);
        }
    }
    fn charges(&self) -> [f64; 2] {
        let caps = [
            self.circuit.cap * self.range_scale,
            self.circuit.cap2 * self.range_scale,
        ];
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            [self.fantasy_vc[0] * caps[0], self.fantasy_vc[1] * caps[1]]
        } else {
            [
                self.hp.capacitor_volts(&self.tables) * caps[0],
                self.bp.capacitor_volts(&self.tables) * caps[1],
            ]
        }
    }
    fn restore_charges(&mut self, q: [f64; 2]) {
        let v0 = q[0] / (self.circuit.cap * self.range_scale);
        let v1 = q[1] / (self.circuit.cap2 * self.range_scale);
        self.vbp = self.hp.restore_voltage(&self.tables, v0);
        self.vlp = self.bp.restore_voltage(&self.tables, v1);
        self.fantasy_vc = [v0, v1];
        self.fantasy_last_dv = [0.0, 0.0];
        let (vx0, vbp) = self
            .fantasy_opamp
            .reverse_node(v0, self.fantasy_hints[0]);
        let (vx1, vlp) = self
            .fantasy_opamp
            .reverse_node(v1, self.fantasy_hints[1]);
        self.fantasy_hints[0] = vx0;
        self.fantasy_hints[1] = vx1;
        self.fantasy_nodes[1] = vbp;
        self.fantasy_nodes[2] = vlp;
    }
    pub(crate) fn applied_vdd(&self) -> f64 {
        self.circuit.vdd
    }
    pub fn new() -> Self {
        let circuit = Circuit8580::STOCK;
        let integrator = Integrator8580 {
            vx: 0.0,
            vc: 0.0,
            last_delta: 0.0,
            n_vgt: 0.0,
            n_dac: 0.0,
        };
        let fantasy_opamp = crate::supply_device::FantasyOpAmp::for_8580(
            circuit.vdd,
            circuit.vth,
            circuit.vref,
        );
        let mid = fantasy_opamp.v_mid;
        let mut f = Self {
            tables: tables_8580(&circuit),
            circuit,
            supply_blend: None,
            hp: integrator.clone(),
            bp: integrator,
            vhp: 0.0,
            vbp: 0.0,
            vlp: 0.0,
            out: 32768.0,
            enabled: true,
            fc: 0,
            filt: 0,
            res: 0,
            voice3_off: false,
            hp_bp_lp: 0,
            vol: 0,
            curve: 0.5,
            feedback: Feedback::default(),
            res_drive: ResDrive::default(),
            ext_volts: 0.0,
            step: AnalogStep::TABLE_REFERENCE,
            last_step_seconds: 1e-6,
            range_scale: 1.0,
            substeps: 1,
            cached_wl: 0.0,
            cached_rate: 0.0,
            coupled_linear: super::floating::CoupledLinear::IDENTITY,
            opamp_mode: crate::supply_device::OpAmpMode::Vintage,
            fantasy_opamp,
            fantasy_vc: [0.0, 0.0],
            fantasy_last_dv: [0.0, 0.0],
            fantasy_nodes: [mid, mid, mid],
            fantasy_out: mid,
            fantasy_hints: [mid; 6],
            fantasy_vgt: circuit.vref * 1.5 - circuit.vth,
            fantasy_res_gains: circuit.resonance_gains(),
            last_supply_amps: 6.0 * fantasy_opamp.stage_supply_amps(mid, 0.0),
        };
        f.set_filter_curve(0.5);
        f.update_cutoff();
        f
    }

    #[cfg(feature = "experimental-supply")]
    pub(crate) fn set_experimental_substeps(&mut self, steps: u32) {
        self.substeps = steps;
    }
    pub(crate) fn set_supply_blend(&mut self, blend: Option<crate::live::SupplyBlend>) {
        self.supply_blend = blend;
    }
    pub(crate) fn supply_rate_envelope(&self) -> Option<(f64, f64)> {
        self.supply_blend
            .as_ref()
            .map(crate::live::SupplyBlend::envelope)
    }
    /// Cutoff W/L: the 11 register bits switch binary-weighted transistors.
    fn update_cutoff(&mut self) {
        let wl0 = self.circuit.dac_wl0;
        let wl = if self.fc == 0 {
            wl0 / 2.0
        } else {
            (0..11)
                .filter(|i| self.fc & (1 << i) != 0)
                .map(|i| wl0 * f64::from(1u32 << i))
                .sum()
        };
        let mut rate = crate::solver::rate_8580(&self.circuit, self.range_scale);
        if let Some(blend) = &self.supply_blend {
            let (voltage, weight) = blend.envelope();
            let mut circuit = self.circuit;
            circuit.vdd = voltage;
            rate = crate::solver::rate_8580(&circuit, self.range_scale) * weight;
        }
        let blended = self.supply_blend.is_some();
        if self.res_drive.active() {
            rate = rate.max(crate::feedback::required_substeps_per_second(
                self.circuit.cap * self.range_scale,
                crate::feedback::INJECTION_8580_OHMS,
            ));
        }
        if self.feedback.active() {
            rate = rate.max(if blended {
                crate::feedback::EXT_REQUIRED_RATE
            } else {
                2_000_000.0
            });
        }
        self.cached_wl = wl;
        self.cached_rate = rate;
        self.rebind_step();
    }

    #[inline]
    fn rebind_step(&mut self) {
        let seconds = self.step.seconds();
        self.substeps = if seconds * self.cached_rate <= 1.0 {
            1
        } else {
            (crate::math::ceil(seconds * self.cached_rate) as u32).max(1)
        };
        let step = self.step.subdivide(self.substeps);
        self.hp
            .set_fc(&self.tables, &self.circuit, self.cached_wl, step, self.range_scale);
        let mut second = self.circuit;
        second.cap = second.cap2;
        self.bp
            .set_fc(&self.tables, &second, self.cached_wl, step, self.range_scale);
        self.coupled_linear = if self.res_drive.active() || self.feedback.active() {
            super::floating::CoupledLinear::new(
                self.feedback.amount,
                self.res_drive.active(),
                crate::feedback::INJECTION_8580_OHMS,
                step.seconds(),
            )
        } else {
            super::floating::CoupledLinear::IDENTITY
        };
    }

    /// Gate voltage multiplier from the curve: 1.8 (dark) .. 1.2 (bright).
    fn update_curve(&mut self) {
        let cp = 1.8 - self.curve * 3.0 / 5.0;
        self.hp.set_v(&self.tables, &self.circuit, cp);
        self.bp.set_v(&self.tables, &self.circuit, cp);
        self.fantasy_vgt = self.circuit.vref * self.circuit.vdd_scale() * cp - self.circuit.vth;
    }

    /// Change the circuit's component values, keeping the integrators' charge;
    /// tables come from the cache ([`crate::prepare_tables`]).
    pub fn set_circuit(&mut self, circuit: &Circuit8580) {
        if *circuit != self.circuit {
            self.supply_blend = None;
            let q = self.charges();
            let before = (self.circuit.cap, self.circuit.cap2, self.tables.n16);
            self.circuit = *circuit;
            self.tables = tables_8580(circuit);
            self.fantasy_opamp = crate::supply_device::FantasyOpAmp::for_8580(
                circuit.vdd,
                circuit.vth,
                circuit.vref,
            );
            self.fantasy_res_gains = circuit.resonance_gains();
            self.update_curve();
            self.update_cutoff();
            if before != (self.circuit.cap, self.circuit.cap2, self.tables.n16) {
                self.restore_charges(q);
            }
        }
    }

    /// Live filter range: the capacitors x `scale` (no table work).
    pub(crate) fn set_range_scale(&mut self, scale: f64) {
        if scale != self.range_scale {
            let q = self.charges();
            self.range_scale = scale;
            self.update_cutoff();
            self.restore_charges(q);
        }
    }

    pub(crate) fn set_live_res_drive(&mut self, v: f64) {
        let was_active = self.res_drive.active();
        self.res_drive.set(v);
        if was_active != self.res_drive.active() {
            self.update_cutoff();
        }
    }

    pub(crate) fn set_live_feedback(&mut self, v: f64) {
        let prev = self.feedback.amount;
        self.feedback.set(v);
        if self.feedback.amount != prev {
            self.update_cutoff();
        }
    }

    /// Switch to `circuit` with its tables already built (a prepared voltage step).
    pub(crate) fn set_prepared(&mut self, circuit: &Circuit8580, tables: &Arc<Tables8580>) {
        let q = self.charges();
        let changed = self.circuit.cap != circuit.cap
            || self.circuit.cap2 != circuit.cap2
            || self.tables.n16 != tables.n16;
        self.circuit = *circuit;
        self.tables = Arc::clone(tables);
        self.fantasy_opamp = crate::supply_device::FantasyOpAmp::for_8580(
            circuit.vdd,
            circuit.vth,
            circuit.vref,
        );
        self.fantasy_res_gains = circuit.resonance_gains();
        self.update_curve();
        self.update_cutoff();
        if changed {
            self.restore_charges(q);
        }
    }

    /// Change the physical chip-cycle duration: cheap, safe on the audio thread.
    /// The cutoff stays in Hz.
    #[inline]
    pub(crate) fn set_step(&mut self, step: AnalogStep) {
        if step != self.step {
            self.step = step;
            self.rebind_step();
        }
    }

    /// Cutoff current factor of the integrators (Q16 diagnostic scale).
    pub(crate) fn cutoff_dac(&self) -> i32 {
        crate::math::round(self.hp.n_dac * 65536.0).clamp(0.0, f64::from(i32::MAX)) as i32
    }

    /// `[vhp, vbp, vlp, 0]`.
    pub(crate) fn nodes(&self) -> [i32; 4] {
        [self.vhp as i32, self.vbp as i32, self.vlp as i32, 0]
    }

    /// Evaluate an endpoint at a physical state for independent reference checks.
    #[cfg(test)]
    fn supply_endpoint(
        &self,
        tables: &Tables8580,
        circuit: &Circuit8580,
        capacitor_volts: [f64; 2],
        voices: [(f32, f32); 3],
        ext: f32,
        feedback_volts: f64,
    ) -> ([f64; 3], f64, [f64; 2], f64, usize) {
        let filt = if self.enabled { self.filt } else { 0 };
        let input = tables.stages.supply_input(
            voices,
            ext,
            self.ext_volts,
            circuit.ext_in_gain,
            filt,
            self.voice3_off,
            0.0035,
        );
        self.supply_endpoint_prepared(tables, circuit, capacitor_volts, input, feedback_volts)
    }

    fn supply_endpoint_prepared(
        &self,
        tables: &Tables8580,
        circuit: &Circuit8580,
        capacitor_volts: [f64; 2],
        input: super::stages::EndpointInput,
        feedback_volts: f64,
    ) -> ([f64; 3], f64, [f64; 2], f64, usize) {
        let stage = &tables.stages;
        let n16 = tables.n16;
        let w = capacitor_volts.map(|v| v * n16);
        let x = w.map(|v| super::floating::reverse_node(&tables.opamp_rev, v));
        let bp = x[0] - w[0];
        let lp = x[1] - w[1];
        let nsum = input.nsum;
        let mut nmix = input.nmix;
        let mut vsum = input.vsum;
        let mut vmix = input.vmix;
        if input.ext_filtered {
            vsum += stage.ext_coordinate_delta(feedback_volts * circuit.ext_in_gain, false);
        } else {
            vmix += stage.ext_coordinate_delta(feedback_volts * circuit.ext_in_gain, true);
        }
        let hp = stage.summer_value(nsum, vsum + lp + stage.resonance_value(self.res, bp));
        for (bit, value) in [(1, lp), (2, bp), (4, hp)] {
            if self.hp_bp_lp & bit != 0 {
                nmix += 1;
                vmix += value;
            }
        }
        let output = stage.volume_value(self.vol, stage.mixer_value(nmix, vmix));
        let cp = 1.8 - self.curve * 3.0 / 5.0;
        let gate = n16 * (circuit.vref * circuit.vdd_scale() * cp - circuit.vth - tables.vmin);
        let wl = circuit.dac_wl0
            * if self.fc == 0 {
                0.5
            } else {
                f64::from(self.fc)
            };
        let currents = core::array::from_fn(|i| {
            let input = if i == 0 { hp } else { bp };
            let a = ((gate - x[i]) / n16).max(0.0);
            let b = ((gate - input) / n16).max(0.0);
            circuit.ucox * 0.5 * wl * (a * a - b * b)
        });
        (
            [
                stage.volts_value(hp),
                stage.volts_value(bp),
                stage.volts_value(lp),
            ],
            stage.volts_value(output),
            currents,
            vmix / n16 + nmix as f64 * stage.volts_value(0.0),
            nmix,
        )
    }
    fn blended_supply_endpoint(
        &self,
        capacitor_volts: [f64; 2],
        inputs: &[super::stages::EndpointInput; 4],
        feedback_volts: f64,
    ) -> ([f64; 3], f64, [f64; 2], f64, usize) {
        let supply = self.supply_blend.as_ref().expect("prepared supply blend");
        let cubic = supply
            .cubic
            .as_ref()
            .expect("prepared 8580 cubic supply stencil");
        let mut nodes = [0.0; 3];
        let mut output = 0.0;
        let mut currents = [0.0; 2];
        let mut mixed = 0.0;
        let mut count = 0;
        for ((&w, &idx), &input) in cubic
            .weights
            .iter()
            .zip(&cubic.indices)
            .zip(inputs)
        {
            if w == 0.0 {
                continue;
            }
            let (voltage, crate::live::StepTables::M8580(tables)) = &supply.bank.steps[idx] else {
                unreachable!("supply bank model must match the 8580")
            };
            let mut circuit = self.circuit;
            circuit.vdd = *voltage;
            let (n, o, i, m, c) = self.supply_endpoint_prepared(
                tables,
                &circuit,
                capacitor_volts,
                input,
                feedback_volts,
            );
            for (dst, src) in nodes.iter_mut().zip(n) {
                *dst += w * src;
            }
            output += w * o;
            currents[0] += w * i[0];
            currents[1] += w * i[1];
            mixed += w * m;
            count = c;
        }
        (nodes, output, currents, mixed, count)
    }
    fn clock_analog_blended(&mut self, voices: [(f32, f32); 3], ext: f32) {
        let supply = self.supply_blend.as_ref().expect("prepared supply blend");
        let cubic = supply
            .cubic
            .as_ref()
            .expect("prepared 8580 cubic supply stencil");
        let filt = if self.enabled { self.filt } else { 0 };
        let inputs = core::array::from_fn(|j| {
            let (_, crate::live::StepTables::M8580(tables)) = &supply.bank.steps[cubic.indices[j]]
            else {
                unreachable!("supply bank model must match the 8580")
            };
            tables.stages.supply_input(
                voices,
                ext,
                self.ext_volts,
                self.circuit.ext_in_gain,
                filt,
                self.voice3_off,
                0.0035,
            )
        });
        let mut substeps = self.substeps;
        if self.res_drive.active() || self.feedback.active() {
            let mut req_rate = self.cached_rate;
            if self.res_drive.active() {
                req_rate = req_rate.max(crate::feedback::required_substeps_per_second(
                    self.circuit.cap * self.range_scale,
                    crate::feedback::INJECTION_8580_OHMS,
                ));
            }
            if self.feedback.active() {
                req_rate = req_rate.max(crate::feedback::EXT_REQUIRED_RATE);
            }
            let req = (crate::math::ceil(self.step.seconds() * req_rate) as u32).max(1);
            substeps = substeps.max(req);
        }
        let dt = self.step.seconds() / f64::from(substeps);
        let linear = super::floating::CoupledLinear::new(
            self.feedback.amount,
            self.res_drive.active(),
            crate::feedback::INJECTION_8580_OHMS,
            dt,
        );
        let n16 = self.tables.n16;
        let norm = n16 * 16384.0;
        let caps = [
            self.circuit.cap * self.range_scale,
            self.circuit.cap2 * self.range_scale,
        ];
        for _ in 0..substeps {
            let next = if self.res_drive.active() || self.feedback.active() {
                let drive = self.res_drive.state;
                let feedback = self.feedback.state;
                super::floating::rk4_coupled_linear(
                    [
                        self.hp.vc,
                        self.bp.vc,
                        drive.coupling_volts,
                        drive.output_volts,
                        feedback.buffer_volts,
                        feedback.coupling_volts,
                    ],
                    &linear,
                    |y| {
                        let feedback_state = crate::feedback::ExtState {
                            buffer_volts: y[4],
                            coupling_volts: y[5],
                        };
                        let fb = crate::feedback::ext_voltage(feedback_state, self.feedback.amount);
                        let (_, output, current, _, _) =
                            self.blended_supply_endpoint([y[0] / norm, y[1] / norm], &inputs, fb);
                        let module = crate::feedback::resonance_point(
                            crate::feedback::ResonanceState {
                                coupling_volts: y[2],
                                output_volts: y[3],
                            },
                            y[0] / norm,
                            self.res_drive.amount,
                            crate::feedback::INJECTION_8580_OHMS,
                        )
                        .expect("finite admitted resonance network");
                        let point = if self.feedback.active() {
                            crate::feedback::ext_point(feedback_state, output, self.feedback.amount)
                                .expect("finite admitted EXT network")
                        } else {
                            crate::feedback::ext_point(feedback_state, 0.0, 0.0).unwrap()
                        };
                        [
                            (current[0] + module.injection_amps) * dt / caps[0] * norm,
                            current[1] * dt / caps[1] * norm,
                            module.coupling_volts_per_second * dt,
                            module.output_volts_per_second * dt,
                            point.buffer_volts_per_second * dt,
                            point.coupling_volts_per_second * dt,
                        ]
                    },
                )
            } else {
                let y = super::floating::rk4([self.hp.vc, self.bp.vc], |y| {
                    let (_, _, i, _, _) =
                        self.blended_supply_endpoint([y[0] / norm, y[1] / norm], &inputs, 0.0);
                    [i[0] * dt / caps[0] * norm, i[1] * dt / caps[1] * norm]
                });
                [
                    y[0],
                    y[1],
                    self.res_drive.state.coupling_volts,
                    self.res_drive.state.output_volts,
                    self.feedback.state.buffer_volts,
                    self.feedback.state.coupling_volts,
                ]
            };
            let fb_state = crate::feedback::ExtState {
                buffer_volts: next[4],
                coupling_volts: next[5],
            };
            let fb = crate::feedback::ext_voltage(fb_state, self.feedback.amount);
            let (nodes, output, _, mixed, count) =
                self.blended_supply_endpoint([next[0] / norm, next[1] / norm], &inputs, fb);
            let vmin = self.tables.stages.volts_value(0.0);
            self.hp.commit(&self.tables, next[0]);
            self.bp.commit(&self.tables, next[1]);
            self.res_drive.state = crate::feedback::ResonanceState {
                coupling_volts: next[2],
                output_volts: next[3],
            };
            self.feedback.state = fb_state;
            self.vhp = (nodes[0] - vmin) * n16;
            self.vbp = (nodes[1] - vmin) * n16;
            self.vlp = (nodes[2] - vmin) * n16;
            let _ = (mixed, count);
            self.out = (output - vmin) * n16;
        }
        self.last_step_seconds = dt;
    }
    /// Analytic supply-aware fantasy 8580 CMOS filter step with exact per-branch
    /// KCL and physically calibrated output voltage (zero empirical fudge factor).
    fn clock_analog_fantasy(&mut self, voices: [(f32, f32); 3], ext: f32) {
        let op = self.fantasy_opamp;
        let vddt = op.vddt;
        let s = self.circuit.vdd_scale();
        let v_range = self.circuit.voice_range * s;
        let v_dc = self.circuit.vref * s;
        let mix_ratio = self.circuit.mixer_ratio;
        let res_gain = self.fantasy_res_gains[usize::from(self.res)];
        let vol_gain = f64::from(self.vol) / self.circuit.volume_div;
        let v_gt = self.fantasy_vgt;
        let k_int = 0.5 * self.circuit.ucox * self.cached_wl;

        let filt = if self.enabled { self.filt } else { 0 };
        let (lp_on, bp_on, hp_on) = (
            self.hp_bp_lp & 1 != 0,
            self.hp_bp_lp & 2 != 0,
            self.hp_bp_lp & 4 != 0,
        );
        let fe = filt & 8 != 0;
        let fb_active = self.feedback.active();
        let res_active = self.res_drive.active();

        let mut sum_w_fixed = 0.0;
        let mut sum_c_fixed = 0.0;
        let mut mix_w_fixed = 0.0;
        let mut mix_c_fixed = 0.0;

        for (i, &(v, _env)) in voices.iter().enumerate() {
            let vv = f64::from(v) * v_range + v_dc;
            let d = (vddt - vv).max(0.0);
            if filt & (1 << i) != 0 {
                sum_w_fixed += 1.0;
                sum_c_fixed += d * d;
            } else if !(i == 2 && self.voice3_off) {
                mix_w_fixed += mix_ratio;
                mix_c_fixed += mix_ratio * d * d;
            }
        }
        let ext_base_ac =
            f64::from(ext) * v_range + f64::from(self.ext_volts) * self.circuit.ext_in_gain;
        if !fb_active {
            let vv = ext_base_ac + v_dc;
            let d = (vddt - vv).max(0.0);
            if fe {
                sum_w_fixed += 1.0;
                sum_c_fixed += d * d;
            } else {
                mix_w_fixed += mix_ratio;
                mix_c_fixed += mix_ratio * d * d;
            }
        }

        let dt = self.step.seconds() / f64::from(self.substeps);
        let cap0 = self.circuit.cap * self.range_scale;
        let cap1 = self.circuit.cap2 * self.range_scale;
        let inv_cap0 = dt / cap0;
        let inv_cap1 = dt / cap1;
        let hints = core::cell::Cell::new(self.fantasy_hints);

        let eval_nodes = |vc: [f64; 2], feedback_v: f64| -> ([f64; 3], [f64; 4], f64) {
            let mut h = hints.get();
            let (vx0, vbp) = op.reverse_node(vc[0], h[0]);
            let (vx1, vlp) = op.reverse_node(vc[1], h[1]);
            let d_bp = (vddt - vbp).max(0.0);
            let (vx_res, vres) = op.solve_mos_stage(res_gain, res_gain * d_bp * d_bp, h[3]);
            let d_lp = (vddt - vlp).max(0.0);
            let d_res = (vddt - vres).max(0.0);
            let (w_sum, c_sum) = if fb_active && fe {
                let vv = ext_base_ac + feedback_v * self.circuit.ext_in_gain + v_dc;
                let d_ext = (vddt - vv).max(0.0);
                (sum_w_fixed + 3.0, sum_c_fixed + d_lp * d_lp + d_res * d_res + d_ext * d_ext)
            } else {
                (sum_w_fixed + 2.0, sum_c_fixed + d_lp * d_lp + d_res * d_res)
            };
            let (vx_sum, vhp) = op.solve_mos_stage(w_sum, c_sum, h[2]);
            h[0] = vx0;
            h[1] = vx1;
            h[2] = vx_sum;
            h[3] = vx_res;
            hints.set(h);
            ([vhp, vbp, vlp], [vx0, vx1, vx_sum, vx_res], vres)
        };

        let eval_out = |[vhp, vbp, vlp]: [f64; 3], feedback_v: f64| -> (f64, f64, f64, f64) {
            let mut h = hints.get();
            let mut w_mix = mix_w_fixed;
            let mut c_mix = mix_c_fixed;
            if fb_active && !fe {
                let vv = ext_base_ac + feedback_v * self.circuit.ext_in_gain + v_dc;
                let d_ext = (vddt - vv).max(0.0);
                w_mix += mix_ratio;
                c_mix += mix_ratio * d_ext * d_ext;
            }
            if lp_on {
                let d = (vddt - vlp).max(0.0);
                w_mix += mix_ratio;
                c_mix += mix_ratio * d * d;
            }
            if bp_on {
                let d = (vddt - vbp).max(0.0);
                w_mix += mix_ratio;
                c_mix += mix_ratio * d * d;
            }
            if hp_on {
                let d = (vddt - vhp).max(0.0);
                w_mix += mix_ratio;
                c_mix += mix_ratio * d * d;
            }
            let (vx_mix, vmix_out) = op.solve_mos_stage(w_mix, c_mix, h[4]);
            let d_mix = (vddt - vmix_out).max(0.0);
            let (vx_vol, vout) = op.solve_mos_stage(vol_gain, vol_gain * d_mix * d_mix, h[5]);
            h[4] = vx_mix;
            h[5] = vx_vol;
            hints.set(h);
            (vmix_out, vout, vx_mix, vx_vol)
        };

        let int_current = |vx: f64, vi: f64| -> f64 {
            let a = (v_gt - vx).max(0.0);
            let b = (v_gt - vi).max(0.0);
            k_int * (a * a - b * b)
        };

        let mut vc0 = self.fantasy_vc[0];
        let mut vc1 = self.fantasy_vc[1];
        let mut prev_vc = [vc0, vc1];
        if res_active || fb_active {
            let linear = self.coupled_linear;
            let mut drive = self.res_drive.state;
            let mut feedback = self.feedback.state;
            for _ in 0..self.substeps {
                prev_vc = [vc0, vc1];
                let next = super::floating::rk4_coupled_linear(
                    [
                        vc0,
                        vc1,
                        drive.coupling_volts,
                        drive.output_volts,
                        feedback.buffer_volts,
                        feedback.coupling_volts,
                    ],
                    &linear,
                    |y| {
                        let fb_state = crate::feedback::ExtState {
                            buffer_volts: y[4],
                            coupling_volts: y[5],
                        };
                        let fb_v = if fb_active {
                            crate::feedback::ext_voltage(fb_state, self.feedback.amount)
                        } else {
                            0.0
                        };
                        let (n, vx, _) = eval_nodes([y[0], y[1]], fb_v);
                        let i0 = int_current(vx[0], n[0]);
                        let i1 = int_current(vx[1], n[1]);
                        let (inj, d_rc, d_ro) = if res_active {
                            let m = crate::feedback::resonance_point(
                                crate::feedback::ResonanceState {
                                    coupling_volts: y[2],
                                    output_volts: y[3],
                                },
                                y[0],
                                self.res_drive.amount,
                                crate::feedback::INJECTION_8580_OHMS,
                            )
                            .expect("finite admitted resonance network");
                            (
                                m.injection_amps,
                                m.coupling_volts_per_second * dt,
                                m.output_volts_per_second * dt,
                            )
                        } else {
                            (0.0, 0.0, 0.0)
                        };
                        let (d_eb, d_ec) = if fb_active {
                            let vout = eval_out(n, fb_v).1;
                            let fp = crate::feedback::ext_point(
                                fb_state,
                                vout,
                                self.feedback.amount,
                            )
                            .expect("finite admitted EXT network");
                            (
                                fp.buffer_volts_per_second * dt,
                                fp.coupling_volts_per_second * dt,
                            )
                        } else {
                            (0.0, 0.0)
                        };
                        [(i0 + inj) * inv_cap0, i1 * inv_cap1, d_rc, d_ro, d_eb, d_ec]
                    },
                );
                vc0 = next[0];
                vc1 = next[1];
                drive = crate::feedback::ResonanceState {
                    coupling_volts: next[2],
                    output_volts: next[3],
                };
                feedback = crate::feedback::ExtState {
                    buffer_volts: next[4],
                    coupling_volts: next[5],
                };
            }
            self.res_drive.state = drive;
            self.feedback.state = feedback;
        } else {
            let mut cur_vx0 = self.fantasy_hints[0];
            let mut cur_vx1 = self.fantasy_hints[1];
            let mut cur_vbp = self.fantasy_nodes[1];
            let mut cur_vlp = self.fantasy_nodes[2];
            for _ in 0..self.substeps {
                prev_vc = [vc0, vc1];
                let mut h = hints.get();
                let d_bp = (vddt - cur_vbp).max(0.0);
                let (vx_res, vres) = op.solve_mos_stage(res_gain, res_gain * d_bp * d_bp, h[3]);
                let d_lp = (vddt - cur_vlp).max(0.0);
                let d_res = (vddt - vres).max(0.0);
                let (vx_sum, vhp1) = op.solve_mos_stage(
                    sum_w_fixed + 2.0,
                    sum_c_fixed + d_lp * d_lp + d_res * d_res,
                    h[2],
                );
                h[2] = vx_sum;
                h[3] = vx_res;
                hints.set(h);
                let k1_0 = int_current(cur_vx0, vhp1) * inv_cap0;
                let k1_1 = int_current(cur_vx1, cur_vbp) * inv_cap1;
                let mid = [vc0 + 0.5 * k1_0, vc1 + 0.5 * k1_1];
                let (n2, vx2, _) = eval_nodes(mid, 0.0);
                let k2_0 = int_current(vx2[0], n2[0]) * inv_cap0;
                let k2_1 = int_current(vx2[1], n2[1]) * inv_cap1;
                vc0 += k2_0;
                vc1 += k2_1;
                let (nx0, nbp) = op.reverse_node(vc0, vx2[0]);
                let (nx1, nlp) = op.reverse_node(vc1, vx2[1]);
                cur_vx0 = nx0;
                cur_vx1 = nx1;
                cur_vbp = nbp;
                cur_vlp = nlp;
                let mut h2 = hints.get();
                h2[0] = nx0;
                h2[1] = nx1;
                hints.set(h2);
            }
            let mut h = hints.get();
            let d_bp = (vddt - cur_vbp).max(0.0);
            let (vx_res, vres) = op.solve_mos_stage(res_gain, res_gain * d_bp * d_bp, h[3]);
            let d_lp = (vddt - cur_vlp).max(0.0);
            let d_res = (vddt - vres).max(0.0);
            let (vx_sum, vhp) = op.solve_mos_stage(
                sum_w_fixed + 2.0,
                sum_c_fixed + d_lp * d_lp + d_res * d_res,
                h[2],
            );
            h[2] = vx_sum;
            h[3] = vx_res;
            hints.set(h);
            let n = [vhp, cur_vbp, cur_vlp];
            let (vmix_out, vout, vx_mix, vx_vol) = eval_out(n, 0.0);
            self.fantasy_last_dv = [vc0 - prev_vc[0], vc1 - prev_vc[1]];
            self.fantasy_vc = [vc0, vc1];
            self.fantasy_nodes = n;
            self.fantasy_out = vout;
            self.fantasy_hints = [cur_vx0, cur_vx1, vx_sum, vx_res, vx_mix, vx_vol];
            let i_cap0 = self.fantasy_last_dv[0] * cap0 / dt;
            let i_cap1 = self.fantasy_last_dv[1] * cap1 / dt;
            self.last_supply_amps = op.stage_supply_amps(n[0], 0.0)
                + op.stage_supply_amps(vres, 0.0)
                + op.stage_supply_amps(n[1], i_cap0)
                + op.stage_supply_amps(n[2], i_cap1)
                + op.stage_supply_amps(vmix_out, 0.0)
                + op.stage_supply_amps(vout, 0.0);
            self.last_step_seconds = dt;
            return;
        }
        let fb_v = if fb_active {
            crate::feedback::ext_voltage(self.feedback.state, self.feedback.amount)
        } else {
            0.0
        };
        let (n, vx, vres) = eval_nodes([vc0, vc1], fb_v);
        let (vmix_out, vout, vx_mix, vx_vol) = eval_out(n, fb_v);
        self.fantasy_last_dv = [vc0 - prev_vc[0], vc1 - prev_vc[1]];
        self.fantasy_vc = [vc0, vc1];
        self.fantasy_nodes = n;
        self.fantasy_out = vout;
        self.fantasy_hints = [vx[0], vx[1], vx[2], vx[3], vx_mix, vx_vol];
        let i_cap0 = self.fantasy_last_dv[0] * cap0 / dt;
        let i_cap1 = self.fantasy_last_dv[1] * cap1 / dt;
        self.last_supply_amps = op.stage_supply_amps(n[0], 0.0)
            + op.stage_supply_amps(vres, 0.0)
            + op.stage_supply_amps(n[1], i_cap0)
            + op.stage_supply_amps(n[2], i_cap1)
            + op.stage_supply_amps(vmix_out, 0.0)
            + op.stage_supply_amps(vout, 0.0);
        self.last_step_seconds = dt;
    }

    /// Clock one cycle with the voices' analog values `(wave DAC x env DAC, env)`.
    pub fn clock_analog(&mut self, voices: [(f32, f32); 3], ext: f32) {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.clock_analog_fantasy(voices, ext);
            return;
        }
        if self.supply_blend.is_some() {
            self.clock_analog_blended(voices, ext);
            return;
        }
        let t = &*self.tables;
        let st = &t.stages;
        let ext = ext + st.ext_value(self.ext_volts * self.circuit.ext_in_gain as f32);
        let filt = if self.enabled { self.filt } else { 0 };
        let (lp_on, bp_on, hp_on) = (
            self.hp_bp_lp & 1 != 0,
            self.hp_bp_lp & 2 != 0,
            self.hp_bp_lp & 4 != 0,
        );
        let mut nsum = 0usize;
        let mut nmix = 0usize;
        let mut vsum = 0.0;
        let mut vmix = 0.0;
        for (i, &(v, env)) in voices.iter().enumerate() {
            if filt & (1 << i) != 0 {
                nsum += 1;
                vsum += st.voice(v, env);
            } else if !(i == 2 && self.voice3_off) {
                nmix += 1;
                vmix += st.mixer_voice(v, env);
            }
        }
        if filt & 8 != 0 {
            nsum += 1;
            vsum += st.voice(ext, 0.0035);
        } else {
            nmix += 1;
            vmix += st.mixer_voice(ext, 0.0035);
        }
        let inputs = vsum;
        let ext_filtered = filt & 8 != 0;
        let dt = self.step.seconds() / f64::from(self.substeps);
        let norm = t.n16 * 16384.0;
        let inv_norm = 1.0 / norm;
        let res_active = self.res_drive.active();
        let fb_active = self.feedback.active();
        let cap1_scale = dt / (self.circuit.cap * self.range_scale) * norm;

        let nodes_with_vx = |y: [f64; 2], feedback: f64| -> ([f64; 3], [f64; 2]) {
            let (vx0, bp) = self.hp.node_and_output(t, y[0]);
            let (vx1, lp) = self.bp.node_and_output(t, y[1]);
            let input = if fb_active && ext_filtered {
                inputs + st.ext_coordinate_delta(feedback * self.circuit.ext_in_gain, false)
            } else {
                inputs
            };
            let hp = st.summer_value(nsum, input + lp + st.resonance_value(self.res, bp));
            ([hp, bp, lp], [vx0, vx1])
        };
        let finish = |[hp, bp, lp]: [f64; 3], feedback: f64| {
            let mut count = nmix;
            let mut sum = if fb_active && !ext_filtered {
                vmix + st.ext_coordinate_delta(feedback * self.circuit.ext_in_gain, true)
            } else {
                vmix
            };
            if lp_on {
                count += 1;
                sum += lp;
            }
            if bp_on {
                count += 1;
                sum += bp;
            }
            if hp_on {
                count += 1;
                sum += hp;
            }
            (sum, st.volume_value(self.vol, st.mixer_value(count, sum)))
        };

        if res_active || fb_active {
            let linear = self.coupled_linear;
            let mut vc0 = self.hp.vc;
            let mut vc1 = self.bp.vc;
            let mut drive = self.res_drive.state;
            let mut feedback = self.feedback.state;
            for _ in 0..self.substeps {
                let next = super::floating::rk4_coupled_linear(
                    [
                        vc0,
                        vc1,
                        drive.coupling_volts,
                        drive.output_volts,
                        feedback.buffer_volts,
                        feedback.coupling_volts,
                    ],
                    &linear,
                    |y| {
                        let feedback_state = crate::feedback::ExtState {
                            buffer_volts: y[4],
                            coupling_volts: y[5],
                        };
                        let feedback_voltage = if fb_active {
                            crate::feedback::ext_voltage(feedback_state, self.feedback.amount)
                        } else {
                            0.0
                        };
                        let (n, vx) = nodes_with_vx([y[0], y[1]], feedback_voltage);
                        let d0 = self.hp.delta_with_vx(vx[0], n[0]);
                        let d1 = self.bp.delta_with_vx(vx[1], n[1]);
                        let (inj, d_rc, d_ro) = if res_active {
                            let module = crate::feedback::resonance_point(
                                crate::feedback::ResonanceState {
                                    coupling_volts: y[2],
                                    output_volts: y[3],
                                },
                                y[0] * inv_norm,
                                self.res_drive.amount,
                                crate::feedback::INJECTION_8580_OHMS,
                            )
                            .expect("finite admitted resonance network");
                            (
                                module.injection_amps * cap1_scale,
                                module.coupling_volts_per_second * dt,
                                module.output_volts_per_second * dt,
                            )
                        } else {
                            (0.0, 0.0, 0.0)
                        };
                        let (d_eb, d_ec) = if fb_active {
                            let fp = crate::feedback::ext_point(
                                feedback_state,
                                st.volts_value(finish(n, feedback_voltage).1),
                                self.feedback.amount,
                            )
                            .expect("finite admitted EXT network");
                            (
                                fp.buffer_volts_per_second * dt,
                                fp.coupling_volts_per_second * dt,
                            )
                        } else {
                            (0.0, 0.0)
                        };
                        [d0 + inj, d1, d_rc, d_ro, d_eb, d_ec]
                    },
                );
                vc0 = next[0];
                vc1 = next[1];
                drive = crate::feedback::ResonanceState {
                    coupling_volts: next[2],
                    output_volts: next[3],
                };
                feedback = crate::feedback::ExtState {
                    buffer_volts: next[4],
                    coupling_volts: next[5],
                };
            }
            let feedback_voltage = if fb_active {
                crate::feedback::ext_voltage(feedback, self.feedback.amount)
            } else {
                0.0
            };
            let (n, _) = nodes_with_vx([vc0, vc1], feedback_voltage);
            let (_mixed_input, out) = finish(n, feedback_voltage);
            self.hp.commit(t, vc0);
            self.bp.commit(t, vc1);
            self.res_drive.state = drive;
            self.feedback.state = feedback;
            self.vhp = n[0];
            self.vbp = n[1];
            self.vlp = n[2];
            self.out = out;
        } else {
            let mut vc0 = self.hp.vc;
            let mut vc1 = self.bp.vc;
            for _ in 0..self.substeps {
                let next = super::floating::rk2([vc0, vc1], |y| {
                    let (n, vx) = nodes_with_vx(y, 0.0);
                    [
                        self.hp.delta_with_vx(vx[0], n[0]),
                        self.bp.delta_with_vx(vx[1], n[1]),
                    ]
                });
                vc0 = next[0];
                vc1 = next[1];
            }
            let (n, _) = nodes_with_vx([vc0, vc1], 0.0);
            let (_mixed_input, out) = finish(n, 0.0);
            self.hp.commit(t, vc0);
            self.bp.commit(t, vc1);
            self.vhp = n[0];
            self.vbp = n[1];
            self.vlp = n[2];
            self.out = out;
        }
        self.last_step_seconds = dt;
        let op = self.fantasy_opamp;
        let cap0 = self.circuit.cap * self.range_scale;
        let cap1 = self.circuit.cap2 * self.range_scale;
        let i_cap0 = self.hp.last_delta / (16384.0 * t.n16) * cap0 / dt;
        let i_cap1 = self.bp.last_delta / (16384.0 * t.n16) * cap1 / dt;
        self.last_supply_amps = op.stage_supply_amps(st.volts_value(self.vhp), 0.0)
            + op.stage_supply_amps(st.volts_value(self.vbp), i_cap0)
            + op.stage_supply_amps(st.volts_value(self.vlp), i_cap1)
            + 2.0 * op.stage_supply_amps(op.v_mid, 0.0)
            + op.stage_supply_amps(st.volts_value(self.out), 0.0);
    }
    /// Apply an AC voltage to the EXT IN pin.
    pub(crate) fn set_ext_volts(&mut self, v: f32) {
        self.ext_volts = v;
    }

    /// AUDIO OUT volts per unit of [`FilterBehavior::output`].
    pub(crate) fn volts_per_unit(&self) -> f64 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            1.0 / FANTASY_UNITS_PER_VOLT
        } else {
            self.tables.stages.volts_per_step()
                / (f64::from(OUTPUT_SCALE) * self.tables.stages.out_scale())
        }
    }

    pub(crate) fn output_origin_volts(&self) -> f64 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_opamp.v_mid
        } else {
            self.tables.stages.volts_value(32768.0)
        }
    }

    pub(crate) fn output_units(&self) -> f64 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            (self.fantasy_out - self.fantasy_opamp.v_mid) * FANTASY_UNITS_PER_VOLT
        } else {
            (self.out - 32768.0) * f64::from(OUTPUT_SCALE) * self.tables.stages.out_scale()
        }
    }

    /// The volume amplifier output in volts (drives AUDIO OUT).
    pub(crate) fn audio_out_volts(&self) -> f32 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_out as f32
        } else {
            self.tables.stages.volts_value(self.out) as f32
        }
    }

    pub(crate) fn physical_probe(&self) -> crate::probe::PhysicalFilterProbe {
        let c = [
            self.circuit.cap * self.range_scale,
            self.circuit.cap2 * self.range_scale,
        ];
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            let op = self.fantasy_opamp;
            let res0 = self.fantasy_hints[0]
                - self.fantasy_vc[0]
                - op.evaluate(self.fantasy_hints[0]).0;
            let res1 = self.fantasy_hints[1]
                - self.fantasy_vc[1]
                - op.evaluate(self.fantasy_hints[1]).0;
            return crate::probe::PhysicalFilterProbe {
                nodes_volts: self.fantasy_nodes,
                capacitor_volts: self.fantasy_vc,
                charge_coulombs: [self.fantasy_vc[0] * c[0], self.fantasy_vc[1] * c[1]],
                last_step_current_amps: [
                    self.fantasy_last_dv[0] * c[0] / self.last_step_seconds,
                    self.fantasy_last_dv[1] * c[1] / self.last_step_seconds,
                ],
                opamp_constraint_residual_volts: [res0, res1],
                step_seconds: self.last_step_seconds,
                requested_capacitance_farads: c,
                applied_capacitance_farads: c,
                numerical_domain_limits: 0,
                volume_curve_endpoint: self.fantasy_out <= op.v_low + 1e-4
                    || self.fantasy_out >= op.v_high - 1e-4,
                volts_per_coordinate: 1.0 / FANTASY_UNITS_PER_VOLT,
            };
        }
        let coords = |s: &Integrator8580| {
            let scale = 16384.0;
            (s.vc / scale, s.last_delta / scale, s.vx, 0)
        };
        let wl = 0.00615
            * if self.fc == 0 {
                0.5
            } else {
                f64::from(self.fc)
            };
        let applied = |s: &Integrator8580| {
            if s.n_dac == 0.0 {
                f64::INFINITY
            } else {
                self.circuit.ucox * 0.5 * self.step.seconds() / f64::from(self.substeps)
                    * wl
                    * 16384.0
                    / (self.tables.n16 * s.n_dac)
            }
        };
        self.tables.stages.physical_probe(
            [self.vhp, self.vbp, self.vlp],
            [coords(&self.hp), coords(&self.bp)],
            c,
            [applied(&self.hp), applied(&self.bp)],
            self.last_step_seconds,
            self.out,
        )
    }
}

impl FilterBehavior for Filter8580 {
    /// Approximate path for callers with only combined voice outputs (full envelope).
    fn clock(&mut self, voice1: i32, voice2: i32, voice3: i32, ext_in: i32) {
        let a = |v: i32| (v as f32 / (4096.0 * 256.0), 1.0f32);
        self.clock_analog(
            [a(voice1), a(voice2), a(voice3)],
            ext_in as f32 / (4096.0 * 256.0),
        );
    }

    fn output(&self) -> i32 {
        self.output_units() as i32
    }

    fn reset(&mut self) {
        self.fc = 0;
        self.filt = 0;
        self.res = 0;
        self.voice3_off = false;
        self.hp_bp_lp = 0;
        self.vol = 0;
        self.vhp = 0.0;
        self.vbp = 0.0;
        self.vlp = 0.0;
        self.out = 32768.0;
        self.res_drive.reset_state();
        self.feedback.reset_state();
        self.hp.vx = 0.0;
        self.hp.vc = 0.0;
        self.hp.last_delta = 0.0;

        self.bp.vx = 0.0;
        self.bp.vc = 0.0;
        self.bp.last_delta = 0.0;

        let mid = self.fantasy_opamp.v_mid;
        self.fantasy_vc = [0.0, 0.0];
        self.fantasy_last_dv = [0.0, 0.0];
        self.fantasy_nodes = [mid, mid, mid];
        self.fantasy_out = mid;
        self.fantasy_hints = [mid; 6];
        self.last_supply_amps = 6.0 * self.fantasy_opamp.stage_supply_amps(mid, 0.0);

        self.update_cutoff();
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    fn get_enabled(&self) -> bool {
        self.enabled
    }

    /// 0 (dark) .. 1 (bright): the integrators' gate voltage multiplier 1.8 .. 1.2.
    fn set_filter_curve(&mut self, curve: f64) {
        self.curve = curve.clamp(0.0, 1.0);
        self.update_curve();
    }

    fn get_filter_curve(&self) -> f64 {
        self.curve
    }

    fn set_circuit(&mut self, circuit: &crate::circuit::Circuit) {
        self.set_opamp_mode(circuit.opamp_mode);
        Filter8580::set_circuit(self, &circuit.mos8580);
        self.set_live_feedback(circuit.ext_feedback);
        self.set_live_res_drive(circuit.res_drive);
    }

    fn get_fc_lo(&self) -> u8 {
        (self.fc & 7) as u8
    }

    fn get_fc_hi(&self) -> u8 {
        (self.fc >> 3) as u8
    }

    fn get_res_filt(&self) -> u8 {
        (self.res << 4) | (self.filt & 0x0f)
    }

    fn get_mode_vol(&self) -> u8 {
        (if self.voice3_off { 0x80 } else { 0 }) | (self.hp_bp_lp << 4) | (self.vol & 0x0f)
    }

    fn set_fc_lo(&mut self, value: u8) {
        self.fc = self.fc & 0x7f8 | u16::from(value) & 7;
        self.update_cutoff();
    }

    fn set_fc_hi(&mut self, value: u8) {
        self.fc = (u16::from(value) << 3) & 0x7f8 | self.fc & 7;
        self.update_cutoff();
    }

    fn set_res_filt(&mut self, value: u8) {
        self.res = (value >> 4) & 0x0f;
        self.filt = value & 0x0f;
    }

    fn set_mode_vol(&mut self, value: u8) {
        self.voice3_off = value & 0x80 != 0;
        self.hp_bp_lp = (value >> 4) & 7;
        self.vol = value & 0x0f;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resonance_gain_matches_the_die_ladder() {
        // 1/Q = 2^((4 - res) / 8) within the ladder's rounding.
        for (res, &g) in Circuit8580::STOCK.resonance_gains().iter().enumerate() {
            let ideal = crate::math::exp(core::f64::consts::LN_2 * (4.0 - res as f64) / 8.0);
            assert!(
                (g - ideal).abs() / ideal < 0.06,
                "res {res}: {g} vs {ideal}"
            );
        }
    }

    #[test]
    fn filters_and_stays_bounded() {
        let mut f = Filter8580::new();
        f.set_fc_lo(0);
        f.set_fc_hi(0x40);
        f.set_res_filt(0xf1);
        f.set_mode_vol(0x1f);
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        for i in 0..200_000 {
            let v = if (i / 500) % 2 == 0 { 0.4 } else { -0.4 };
            f.clock_analog([(v, 1.0), (0.0, 0.0035), (0.0, 0.0035)], 0.0);
            if i > 20_000 {
                lo = lo.min(f.output());
                hi = hi.max(f.output());
            }
        }
        assert!(hi > lo, "no output");
        assert!(hi < 32768 * 55 / 2 && lo > -32768 * 55 / 2, "{lo}..{hi}");
    }
}

#[cfg(test)]
mod supply_endpoint_reference_tests {
    use super::*;
    #[test]
    fn actual_prepared_endpoints_match_independent_kcl_at_real_sid_states() {
        let fixtures = include_str!(
            "../../../../tests/fixtures/supply/endpoint-fixtures-8580.csv"
        );
        let mut filter = Filter8580::new();
        filter.fc = 256;
        filter.filt = 8;
        filter.res = 15;
        filter.hp_bp_lp = 2;
        filter.vol = 15;
        let (mut worst_node, mut worst_current) = (0.0f64, 0.0f64);
        let mut count = 0;
        for line in fixtures.lines() {
            let a: alloc::vec::Vec<f64> = line.split(',').map(|x| x.parse().unwrap()).collect();
            assert_eq!(a.len(), 12);
            let mut c = Circuit8580::STOCK;
            c.vdd = a[0];
            let tables = tables_8580(&c);
            filter.set_ext_volts(a[3] as f32);
            let voices = [(a[4] as f32, a[5] as f32); 3];
            let (nodes, output, currents, _, _) =
                filter.supply_endpoint(&tables, &c, [a[1], a[2]], voices, 0.0, 0.0);
            for i in 0..3 {
                worst_node = worst_node.max((nodes[i] - a[6 + i]).abs());
            }
            worst_node = worst_node.max((output - a[9]).abs());
            for i in 0..2 {
                worst_current = worst_current.max((currents[i] - a[10 + i]).abs());
            }
            count += 1;
        }
        std::println!(
            "{count} endpoints: max node error {worst_node:e} V, current error {worst_current:e} A"
        );
        assert_eq!(count, 12);
        assert!(
            worst_node < 0.005 && worst_current < 1e-7,
            "frozen endpoint KCL bounds"
        );
    }
}
#[cfg(test)]
mod supply_blend_trajectory_tests {
    use super::*;
    #[test]
    fn prepared_8580_blend_tracks_independent_live_state_trajectory() {
        let data = include_str!(
            "../../../../tests/fixtures/supply/dynamic-fixture-8580.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = Filter8580::new();
        filter.fc = 256;
        filter.filt = 8;
        filter.res = 15;
        filter.hp_bp_lp = 2;
        filter.vol = 15;
        filter.set_step(AnalogStep::from_clock_hz(1_000_000.0));
        let mut circuit = cfg.circuit.mos8580;
        circuit.vdd = stock + 0.25;
        let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1 else {
            panic!("wrong bank model")
        };
        filter.set_prepared(&circuit, tables);
        filter.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
        filter.supply_blend = Some(crate::live::SupplyBlend {
            cubic: bank.cubic_interpolation_plan(stock + 0.25),
            bank,
            plan,
        });
        let voices = [(first[2] as f32, first[3] as f32); 3];
        let (mut worst_cap, mut worst_out, mut sum, mut n) = (0.0f64, 0.0f64, 0.0f64, 0usize);
        for row in lines {
            let a = parse(row);
            filter.set_ext_volts(a[0] as f32);
            filter.clock_analog(voices, 0.0);
            let caps = filter.physical_probe().capacitor_volts;
            for i in 0..2 {
                worst_cap = worst_cap.max((caps[i] - a[i + 1]).abs());
            }
            let error = f64::from(filter.audio_out_volts()) - a[3];
            worst_out = worst_out.max(error.abs());
            sum += error * error;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        std::println!(
            "{n} 8580 steps: capacitor peak {worst_cap:e} V, output peak {worst_out:e} V, output RMS {rms:e} V"
        );
        assert_eq!(n, 256);
        assert!(worst_cap < 0.005 && worst_out < 0.1 && rms < 0.02);
    }
}

#[cfg(test)]
mod supply_blend_feedback_tests {
    use super::*;
    #[test]
    fn fractional_supply_integrates_real_feedback_networks_against_independent_kcl() {
        let data = include_str!(
            "../../../../tests/fixtures/supply/feedback-fixture-8580-finest2.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = None;
        let mut last_route = 255;
        let mut n = 0usize;
        let (mut worst_cap, mut worst_module, mut worst_out, mut sum) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for row in lines {
            let a = parse(row);
            let route = a[0] as u8;
            if route != last_route {
                let mut f = Filter8580::new();
                f.fc = 256;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos8580;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, tables);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: bank.cubic_interpolation_plan(stock + 0.25),
                });
                filter = Some(f);
                last_route = route;
            }
            let f = filter.as_mut().unwrap();
            f.set_ext_volts(a[1] as f32);
            f.clock_analog([(first[2] as f32, first[3] as f32); 3], 0.0);
            let cap = f.physical_probe().capacitor_volts;
            for i in 0..2 {
                worst_cap = worst_cap.max((cap[i] - a[i + 2]).abs());
            }
            let states = [
                f.res_drive.state.coupling_volts,
                f.res_drive.state.output_volts,
                f.feedback.state.buffer_volts,
                f.feedback.state.coupling_volts,
            ];
            for i in 0..4 {
                let err = (states[i] - a[i + 4]).abs();
                if err > worst_module {
                    worst_module = err;
                    if err > 0.005 {
                        std::println!(
                            "module i={i} route={route} tick={} actual={} reference={} error={err}",
                            n % 128,
                            states[i],
                            a[i + 4]
                        );
                    }
                }
            }
            let e = f64::from(f.audio_out_volts()) - a[8];
            worst_out = worst_out.max(e.abs());
            sum += e * e;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        std::println!(
            "{n} coupled steps, cap {worst_cap:e} V, module {worst_module:e} V, output peak {worst_out:e} V, RMS {rms:e} V"
        );
        assert_eq!(n, 256);
        assert!(worst_cap < 0.005 && worst_module < 0.005 && worst_out < 0.1 && rms < 0.02);
    }
}

#[cfg(test)]
mod supply_exact_feedback_diagnostic {
    use super::*;
    #[test]
    #[ignore = "Diagnostic comparison of exact endpoint against the same independent circuit"]
    fn exact_supply_feedback_diagnostic() {
        let data = include_str!(
            "../../../../tests/fixtures/supply/feedback-fixture-8580-finest2.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock + 0.25, stock + 0.25);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = None;
        let mut last_route = 255;
        let mut n = 0usize;
        let (mut worst_cap, mut worst_module, mut worst_out, mut sum) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for row in lines {
            let a = parse(row);
            let route = a[0] as u8;
            if route != last_route {
                let mut f = Filter8580::new();
                f.fc = 256;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos8580;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, tables);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);

                filter = Some(f);
                last_route = route;
            }
            let f = filter.as_mut().unwrap();
            f.set_ext_volts(a[1] as f32);
            f.clock_analog([(first[2] as f32, first[3] as f32); 3], 0.0);
            let cap = f.physical_probe().capacitor_volts;
            for i in 0..2 {
                worst_cap = worst_cap.max((cap[i] - a[i + 2]).abs());
            }
            let states = [
                f.res_drive.state.coupling_volts,
                f.res_drive.state.output_volts,
                f.feedback.state.buffer_volts,
                f.feedback.state.coupling_volts,
            ];
            for i in 0..4 {
                let err = (states[i] - a[i + 4]).abs();
                if err > worst_module {
                    worst_module = err;
                    if err > 0.005 {
                        std::println!(
                            "module i={i} route={route} tick={} actual={} reference={} error={err}",
                            n % 128,
                            states[i],
                            a[i + 4]
                        );
                    }
                }
            }
            let e = f64::from(f.audio_out_volts()) - a[8];
            worst_out = worst_out.max(e.abs());
            sum += e * e;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        std::println!(
            "{n} coupled steps, cap {worst_cap:e} V, module {worst_module:e} V, output peak {worst_out:e} V, RMS {rms:e} V"
        );
        assert_eq!(n, 256);
        assert!(worst_cap < 0.005 && worst_module < 0.005 && worst_out < 0.1 && rms < 0.02);
    }
}
#[cfg(test)]
mod supply_cost_bench {
    use super::*;
    #[test]
    #[ignore = "Explicit bounded release measurement; not a deadline assertion"]
    fn actual_8580_fractional_supply_kernel_cost() {
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut c = cfg.circuit.mos8580;
        c.vdd = stock + 0.25;
        let mut exact = Filter8580::new();
        exact.fc = 256;
        exact.filt = 8;
        exact.res = 15;
        exact.hp_bp_lp = 2;
        exact.vol = 15;
        exact.set_step(AnalogStep::from_clock_hz(1_000_000.0));
        exact.set_prepared(&c, &tables_8580(&c));
        exact.set_live_res_drive(0.25);
        exact.set_live_feedback(0.25);
        let mut fractional = exact.clone();
        let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1 else {
            panic!("wrong bank model")
        };
        fractional.set_prepared(&c, tables);
        fractional.supply_blend = Some(crate::live::SupplyBlend {
            cubic: bank.cubic_interpolation_plan(stock + 0.25),
            bank,
            plan,
        });
        let run = |f: &mut Filter8580| {
            let start = std::time::Instant::now();
            for i in 0..10_000 {
                f.set_ext_volts(if i % 128 < 64 { 0.05 } else { 0.0 });
                f.clock_analog([(0.0, 0.0075); 3], 0.0);
                std::hint::black_box(f.audio_out_volts());
            }
            start.elapsed().as_secs_f64()
        };
        let exact_seconds = run(&mut exact);
        let blend_seconds = run(&mut fractional);
        std::println!(
            "8580 10000 actual filter cycles exact={exact_seconds:.6}s fractional={blend_seconds:.6}s ratio={:.3}",
            blend_seconds / exact_seconds
        );
    }
}

#[cfg(test)]
mod supply_ifrk_two_step_diagnostic {
    use super::*;
    #[test]
    #[ignore = "Exploratory two-substep circuit check; production admission unchanged"]
    fn two_step_feedback_against_independent_kcl() {
        let data = include_str!(
            "../../../../tests/fixtures/supply/feedback-fixture-8580-finest2.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = None;
        let mut last_route = 255;
        let mut n = 0usize;
        let (mut worst_cap, mut worst_module, mut worst_out, mut sum) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for row in lines {
            let a = parse(row);
            let route = a[0] as u8;
            if route != last_route {
                let mut f = Filter8580::new();
                f.fc = 256;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos8580;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, tables);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.substeps = 2;
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: bank.cubic_interpolation_plan(stock + 0.25),
                });
                filter = Some(f);
                last_route = route;
            }
            let f = filter.as_mut().unwrap();
            f.set_ext_volts(a[1] as f32);
            f.clock_analog([(first[2] as f32, first[3] as f32); 3], 0.0);
            let cap = f.physical_probe().capacitor_volts;
            for i in 0..2 {
                worst_cap = worst_cap.max((cap[i] - a[i + 2]).abs());
            }
            let states = [
                f.res_drive.state.coupling_volts,
                f.res_drive.state.output_volts,
                f.feedback.state.buffer_volts,
                f.feedback.state.coupling_volts,
            ];
            for i in 0..4 {
                let err = (states[i] - a[i + 4]).abs();
                if err > worst_module {
                    worst_module = err;
                    if err > 0.005 {
                        std::println!(
                            "module i={i} route={route} tick={} actual={} reference={} error={err}",
                            n % 128,
                            states[i],
                            a[i + 4]
                        );
                    }
                }
            }
            let e = f64::from(f.audio_out_volts()) - a[8];
            worst_out = worst_out.max(e.abs());
            sum += e * e;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        std::println!(
            "{n} coupled steps, cap {worst_cap:e} V, module {worst_module:e} V, output peak {worst_out:e} V, RMS {rms:e} V"
        );
        assert_eq!(n, 256);
        assert!(worst_cap < 0.005 && worst_module < 0.005 && worst_out < 0.1 && rms < 0.02);
    }
}

#[cfg(test)]
mod supply_ifrk_three_step_diagnostic {
    use super::*;
    #[test]
    #[ignore = "Exploratory three-substep circuit check; production admission unchanged"]
    fn three_step_feedback_against_independent_kcl() {
        let data = include_str!(
            "../../../../tests/fixtures/supply/feedback-fixture-8580-finest2.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = None;
        let mut last_route = 255;
        let mut n = 0usize;
        let (mut worst_cap, mut worst_module, mut worst_out, mut sum) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for row in lines {
            let a = parse(row);
            let route = a[0] as u8;
            if route != last_route {
                let mut f = Filter8580::new();
                f.fc = 256;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos8580;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, tables);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.substeps = 3;
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: bank.cubic_interpolation_plan(stock + 0.25),
                });
                filter = Some(f);
                last_route = route;
            }
            let f = filter.as_mut().unwrap();
            f.set_ext_volts(a[1] as f32);
            f.clock_analog([(first[2] as f32, first[3] as f32); 3], 0.0);
            let cap = f.physical_probe().capacitor_volts;
            for i in 0..2 {
                worst_cap = worst_cap.max((cap[i] - a[i + 2]).abs());
            }
            let states = [
                f.res_drive.state.coupling_volts,
                f.res_drive.state.output_volts,
                f.feedback.state.buffer_volts,
                f.feedback.state.coupling_volts,
            ];
            for i in 0..4 {
                let err = (states[i] - a[i + 4]).abs();
                if err > worst_module {
                    worst_module = err;
                    if err > 0.005 {
                        std::println!(
                            "module i={i} route={route} tick={} actual={} reference={} error={err}",
                            n % 128,
                            states[i],
                            a[i + 4]
                        );
                    }
                }
            }
            let e = f64::from(f.audio_out_volts()) - a[8];
            worst_out = worst_out.max(e.abs());
            sum += e * e;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        std::println!(
            "{n} coupled steps, cap {worst_cap:e} V, module {worst_module:e} V, output peak {worst_out:e} V, RMS {rms:e} V"
        );
        assert_eq!(n, 256);
        assert!(worst_cap < 0.005 && worst_module < 0.005 && worst_out < 0.1 && rms < 0.02);
    }
}

#[cfg(test)]
mod supply_three_step_cost_bench {
    use super::*;
    #[test]
    #[ignore = "Explicit bounded release measurement; not a deadline assertion"]
    fn actual_8580_fractional_supply_three_step_kernel_cost() {
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut c = cfg.circuit.mos8580;
        c.vdd = stock + 0.25;
        let mut exact = Filter8580::new();
        exact.fc = 256;
        exact.filt = 8;
        exact.res = 15;
        exact.hp_bp_lp = 2;
        exact.vol = 15;
        exact.set_step(AnalogStep::from_clock_hz(1_000_000.0));
        exact.set_prepared(&c, &tables_8580(&c));
        exact.set_live_res_drive(0.25);
        exact.set_live_feedback(0.25);
        let mut fractional = exact.clone();
        let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1 else {
            panic!("wrong bank model")
        };
        fractional.set_prepared(&c, tables);
        fractional.supply_blend = Some(crate::live::SupplyBlend {
            cubic: bank.cubic_interpolation_plan(stock + 0.25),
            bank,
            plan,
        });
        fractional.substeps = 3;
        let run = |f: &mut Filter8580| {
            let start = std::time::Instant::now();
            for i in 0..10_000 {
                f.set_ext_volts(if i % 128 < 64 { 0.05 } else { 0.0 });
                f.clock_analog([(0.0, 0.0075); 3], 0.0);
                std::hint::black_box(f.audio_out_volts());
            }
            start.elapsed().as_secs_f64()
        };
        let exact_seconds = run(&mut exact);
        let blend_seconds = run(&mut fractional);
        std::println!(
            "8580 10000 actual filter cycles exact={exact_seconds:.6}s fractional={blend_seconds:.6}s ratio={:.3}",
            blend_seconds / exact_seconds
        );
    }
}

#[cfg(test)]
mod supply_ifrk_one_step_diagnostic {
    use super::*;
    #[test]
    #[ignore = "Exploratory one-substep circuit check; production admission unchanged"]
    fn one_step_feedback_against_independent_kcl() {
        let data = include_str!(
            "../../../../tests/fixtures/supply/feedback-fixture-8580-finest2.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos8580);
        let stock = cfg.circuit.mos8580.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 1.0);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = None;
        let mut last_route = 255;
        let mut n = 0usize;
        let (mut worst_cap, mut worst_module, mut worst_out, mut sum) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for row in lines {
            let a = parse(row);
            let route = a[0] as u8;
            if route != last_route {
                let mut f = Filter8580::new();
                f.fc = 256;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos8580;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M8580(ref tables) = bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, tables);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.substeps = 1;
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: bank.cubic_interpolation_plan(stock + 0.25),
                });
                filter = Some(f);
                last_route = route;
            }
            let f = filter.as_mut().unwrap();
            f.set_ext_volts(a[1] as f32);
            f.clock_analog([(first[2] as f32, first[3] as f32); 3], 0.0);
            let cap = f.physical_probe().capacitor_volts;
            for i in 0..2 {
                worst_cap = worst_cap.max((cap[i] - a[i + 2]).abs());
            }
            let states = [
                f.res_drive.state.coupling_volts,
                f.res_drive.state.output_volts,
                f.feedback.state.buffer_volts,
                f.feedback.state.coupling_volts,
            ];
            for i in 0..4 {
                let err = (states[i] - a[i + 4]).abs();
                if err > worst_module {
                    worst_module = err;
                    if err > 0.005 {
                        std::println!(
                            "module i={i} route={route} tick={} actual={} reference={} error={err}",
                            n % 128,
                            states[i],
                            a[i + 4]
                        );
                    }
                }
            }
            let e = f64::from(f.audio_out_volts()) - a[8];
            worst_out = worst_out.max(e.abs());
            sum += e * e;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        std::println!(
            "{n} coupled steps, cap {worst_cap:e} V, module {worst_module:e} V, output peak {worst_out:e} V, RMS {rms:e} V"
        );
        assert_eq!(n, 256);
        assert!(worst_cap < 0.005 && worst_module < 0.005 && worst_out < 0.1 && rms < 0.02);
    }
}
