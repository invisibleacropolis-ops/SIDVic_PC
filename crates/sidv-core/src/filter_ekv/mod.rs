// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

//! EKV transistor model filter for 6581.
//!
//! This module implements a physics-based MOS transistor model for accurate
//! emulation of the 6581 SID filter. The model uses the EKV (Enz-Krummenacher-
//! Vittoz) equations which provide smooth transitions between subthreshold,
//! triode, and saturation modes.
//!
//! The filter consists of two integrator stages (HP and BP) connected in a
//! state-variable filter topology.
//!
//! Memory footprint: ~388KB for lookup tables (generated at runtime).

mod cache;
mod config;
mod f8580;
mod floating;
mod integrator;
mod opamp;
mod stages;

use alloc::sync::Arc;

pub(crate) use self::cache::BUILDS;
use self::cache::Cache;
pub use self::config::FilterModelConfig;
pub use self::f8580::Filter8580;
pub(crate) use self::f8580::{Tables8580, tables_8580};
use self::integrator::Integrator6581;
pub(crate) use self::stages::Stages;
use self::stages::{Feedback, ResDrive};
use super::filter::FilterBehavior;
use crate::analog_time::AnalogStep;
use crate::circuit::{Circuit, Circuit6581, bits};

/// Physics-based EKV filter for 6581.
///
/// Uses two integrators in a state-variable filter topology with lookup tables
/// for accurate transistor modeling.
#[derive(Clone)]
pub struct Filter6581Ekv {
    /// Filter model configuration and lookup tables, shared between clones
    /// (copy-on-write when one clone changes its range).
    config: Arc<FilterModelConfig>,

    /// Optional prepared physical supply interpolation, not yet enabled by Sid.
    supply_blend: Option<crate::live::SupplyBlend>,

    /// Highpass integrator stage.
    hp_integrator: Integrator6581,

    /// Bandpass integrator stage.
    bp_integrator: Integrator6581,

    /// Highpass output voltage.
    vhp: f64,

    /// Bandpass output voltage.
    vbp: f64,

    /// Lowpass output voltage.
    vlp: f64,

    /// Mixer input (unfiltered voices + selected filter outputs), normalized.
    vnf: f64,

    /// Op-amp summer / resonance / mixer / volume tables (shared, process-wide).
    stages: Arc<Stages>,

    /// Volume amplifier output, normalized 16-bit voltage (32768 = mid rail).
    out: f64,

    // Configuration
    enabled: bool,
    fc: u16,
    filt: u8,
    res: u8,

    // Mode
    voice3_off: bool,
    hp_bp_lp: u8,
    vol: u8,

    /// Last filter curve set via `set_filter_curve` (0.5 = stock).
    curve: f64,

    /// Cutoff DAC bias (0.5 = stock).
    bias: f64,

    /// Component values.
    circuit: Circuit6581,

    /// Feedback mod (AUDIO OUT -> EXT IN).
    feedback: Feedback,

    /// Fantasy resonance drive.
    res_drive: ResDrive,

    /// AC voltage applied to the EXT IN pin (on top of its bias).
    ext_volts: f32,

    /// Physical duration of one chip cycle; independent of table reference time.
    step: AnalogStep,
    last_step_seconds: f64,

    /// Live filter range: the integration capacitance x this (2^-octaves).
    range_scale: f64,

    /// How the integrators step at this capacitance and clock.
    plan: config::StepPlan,
    plan_bp: config::StepPlan,
    /// Cached required substep rate (1/s) independent of `step` duration.
    cached_rate: f64,
    /// Cached integrating-factor coefficients for active feedback/resonance.
    coupled_linear: floating::CoupledLinear,
    /// Op-amp and stage solver mode (vintage spline LUTs vs fantasy continuous analytic).
    opamp_mode: crate::supply_device::OpAmpMode,
    /// Continuous supply-aware analytic op-amp (used when `opamp_mode == Fantasy`).
    fantasy_opamp: crate::supply_device::FantasyOpAmp,
    /// Physical integrator capacitor voltages `[hp_vc, bp_vc]` in SI volts (`Fantasy` mode).
    fantasy_vc: [f64; 2],
    /// Last substep capacitor voltage increments in SI volts (`Fantasy` mode).
    fantasy_last_dv: [f64; 2],
    /// Solved filter nodes `[vhp, vbp, vlp]` in SI volts (`Fantasy` mode).
    fantasy_nodes: [f64; 3],
    /// Solved volume amplifier output in SI volts (`Fantasy` mode).
    fantasy_out: f64,
    /// Warm-started Newton `vx` hints `[hp_int, bp_int, summer, res, mixer, volume]`, V.
    fantasy_hints: [f64; 6],
    /// Precomputed `0.5 * (vddt - vw)^2` for 6581 VCR control in SI V².
    fantasy_vw_half_sq: f64,
    /// Last computed instantaneous analog supply draw `I_dd`, A.
    last_supply_amps: f64,
}

/// Physical voltage-to-unit scale for `OpAmpMode::Fantasy` (exact power-of-two
/// LSB = 152.58789 uV; zero empirical fudge factor).
const FANTASY_UNITS_PER_VOLT: f64 = 6553.6;

static CONFIGS: Cache<FilterModelConfig> = Cache::new(8);
static STAGES: Cache<Stages> = Cache::new(4);

/// Integrator tables for `circuit` at `range` / `bias` (cached).
pub(crate) fn config_6581(circuit: &Circuit6581, range: f64, bias: f64) -> Arc<FilterModelConfig> {
    let (range, bias) = (range.clamp(0.0, 1.0), bias.clamp(0.0, 1.0));
    let mut key = bits(&[
        circuit.vdd,
        circuit.vth,
        circuit.cap,
        circuit.ucox,
        circuit.wl_vcr,
        circuit.wl_snake,
        circuit.dac_zero,
        circuit.dac_scale,
        circuit.cutoff_dac.r2r_ratio,
        circuit.cutoff_dac.leakage,
        if circuit.cutoff_dac.terminated { 1.0 } else { 0.0 },
        range,
        bias,
    ]);
    key.insert(0, 6581);
    CONFIGS.get(key, || FilterModelConfig::build(circuit, range, bias))
}

/// Op-amp stage tables for `circuit` (cached; independent of the cutoff knobs).
pub(crate) fn stages_6581(circuit: &Circuit6581) -> Arc<Stages> {
    let mut key = bits(&[
        circuit.vdd,
        circuit.vth,
        circuit.voice_range,
        circuit.voice_dc,
        circuit.voice_dc_env,
        circuit.mixer_tr_ratio,
        circuit.mixer_ratio,
        circuit.volume_div,
    ]);
    key.extend(bits(&circuit.resonance));
    key.insert(0, 6581);
    STAGES.get(key, || config::build_stages(circuit))
}

impl Filter6581Ekv {
    pub(crate) fn ext_feedback_probe(&self) -> crate::feedback::ExtProbe {
        let out_v = if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_out
        } else {
            self.stages.volts_value(self.out)
        };
        crate::feedback::ext_probe(self.feedback.state, out_v, self.feedback.amount)
    }
    pub(crate) fn resonance_probe(&self) -> crate::feedback::ResonanceProbe {
        let cap_v = if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_vc[0]
        } else {
            self.hp_integrator.vc / (16384.0 * self.config.get_n16())
        };
        crate::feedback::probe(
            self.res_drive.state,
            cap_v,
            self.res_drive.amount,
            crate::feedback::INJECTION_6581_OHMS,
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
            let inv_n16 = 1.0 / self.config.get_n16();
            [
                self.hp_integrator.physical_coordinates(&self.config).0 * inv_n16,
                self.bp_integrator.physical_coordinates(&self.config).0 * inv_n16,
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
    /// Continuously update analog `Vdd` in `OpAmpMode::Fantasy` without table
    /// builds, preserving integrator capacitor charge `Q = C * Vc`.
    pub(crate) fn set_live_vdd_continuous(&mut self, volts: f64) {
        self.supply_blend = None;
        self.circuit.vdd = volts;
        self.fantasy_opamp = crate::supply_device::FantasyOpAmp::for_6581(volts, self.circuit.vth);
        self.rebind_integrators();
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
            self.rebind_integrators();
        }
        if drive {
            self.res_drive.inherit_gain(&old.res_drive);
            self.rebind_integrators();
        }
    }
    pub(crate) fn inherit_state(&mut self, old: &Self) {
        self.step = old.step;
        let charge = old.charges();
        self.hp_integrator.inherit_state(&old.hp_integrator);
        self.bp_integrator.inherit_state(&old.bp_integrator);
        self.vhp = old.vhp;
        self.vbp = old.vbp;
        self.vlp = old.vlp;
        self.vnf = old.vnf;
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
        self.rebind_integrators();
        if self.circuit.cap != old.circuit.cap
            || self.circuit.cap2 != old.circuit.cap2
            || self.config.get_n16() != old.config.get_n16()
            || self.opamp_mode != old.opamp_mode
        {
            self.restore_charges(charge);
        }
        self.update_cutoff();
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
                self.hp_integrator.physical_coordinates(&self.config).0 / self.config.get_n16()
                    * caps[0],
                self.bp_integrator.physical_coordinates(&self.config).0 / self.config.get_n16()
                    * caps[1],
            ]
        }
    }
    fn restore_charges(&mut self, q: [f64; 2]) {
        let v0 = q[0] / (self.circuit.cap * self.range_scale);
        let v1 = q[1] / (self.circuit.cap2 * self.range_scale);
        self.vbp = self.hp_integrator.restore_voltage(&self.config, v0);
        self.vlp = self.bp_integrator.restore_voltage(&self.config, v1);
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
    /// Creates a new EKV filter with default configuration.
    pub fn new() -> Self {
        let circuit = Circuit6581::STOCK;
        let config = config_6581(&circuit, 0.5, 0.5);
        let hp_integrator = Integrator6581::new(&config);
        let bp_integrator = Integrator6581::new(&config);

        let fantasy_opamp =
            crate::supply_device::FantasyOpAmp::for_6581(circuit.vdd, circuit.vth);
        let mid = fantasy_opamp.v_mid;
        let mut filter = Self {
            config,
            supply_blend: None,
            hp_integrator,
            bp_integrator,
            vhp: 0.0,
            vbp: 0.0,
            vlp: 0.0,
            vnf: 0.0,
            stages: stages_6581(&circuit),
            out: 0.0,
            enabled: true,
            fc: 0,
            filt: 0,
            res: 0,
            voice3_off: false,
            hp_bp_lp: 0,
            vol: 0,
            curve: 0.5,
            bias: 0.5,
            circuit,
            feedback: Feedback::default(),
            res_drive: ResDrive::default(),
            ext_volts: 0.0,
            step: AnalogStep::TABLE_REFERENCE,
            last_step_seconds: 1e-6,
            range_scale: 1.0,
            plan: config::StepPlan::UNITY,
            plan_bp: config::StepPlan::UNITY,
            cached_rate: 0.0,
            coupled_linear: floating::CoupledLinear::IDENTITY,
            opamp_mode: crate::supply_device::OpAmpMode::Vintage,
            fantasy_opamp,
            fantasy_vc: [0.0, 0.0],
            fantasy_last_dv: [0.0, 0.0],
            fantasy_nodes: [mid, mid, mid],
            fantasy_out: mid,
            fantasy_hints: [mid; 6],
            fantasy_vw_half_sq: 0.0,
            last_supply_amps: 6.0 * fantasy_opamp.stage_supply_amps(mid, 0.0),
        };
        filter.rebind_integrators();
        filter.update_cutoff();
        filter
    }

    /// Cutoff DAC output (Vw voltage code) for the current cutoff register.
    pub(crate) fn cutoff_dac(&self) -> u16 {
        self.config.get_f0_dac(self.fc as usize) as u16
    }

    /// Whether both filters use the same shared lookup tables.
    pub fn shares_tables_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.config, &other.config)
    }

    /// Sets the filter range for tuning to match specific SID chips.
    ///
    /// Range: 0.0 to 1.0
    /// - 0.0: Lowest cutoff frequencies
    /// - 0.5: Default (20e-6 uCox)
    /// - 1.0: Highest cutoff frequencies
    pub fn set_filter_range(&mut self, adjustment: f64) {
        let curve = adjustment.clamp(0.0, 1.0);
        if curve != self.curve {
            self.curve = curve;
            self.refresh_config();
        }
    }

    /// Sets the cutoff DAC bias (0..=1, 0.5 = stock); see
    /// [`FilterModelConfig::set_filter_bias`].
    pub fn set_filter_bias(&mut self, bias: f64) {
        let bias = bias.clamp(0.0, 1.0);
        if bias != self.bias {
            self.bias = bias;
            self.refresh_config();
        }
    }

    /// Pick up the tables for the current circuit, range and bias.
    fn refresh_config(&mut self) {
        self.config = config_6581(&self.circuit, self.curve, self.bias);
        self.rebind_integrators();
        self.update_cutoff();
    }

    #[cfg(feature = "experimental-supply")]
    pub(crate) fn set_experimental_substeps(&mut self, steps: u32) {
        self.plan.substeps = steps;
        self.plan_bp.substeps = steps;
    }
    pub(crate) fn set_supply_blend(&mut self, blend: Option<crate::live::SupplyBlend>) {
        self.supply_blend = blend;
    }
    pub(crate) fn supply_rate_envelope(&self) -> Option<(f64, f64)> {
        self.supply_blend
            .as_ref()
            .map(crate::live::SupplyBlend::envelope)
    }
    fn rebind_integrators(&mut self) {
        let mut rate =
            crate::solver::rate_6581(&self.circuit, self.config.u_cox(), self.range_scale);
        if let Some(blend) = &self.supply_blend {
            let (voltage, weight) = blend.envelope();
            let mut circuit = self.circuit;
            circuit.vdd = voltage;
            rate =
                crate::solver::rate_6581(&circuit, self.config.u_cox(), self.range_scale) * weight;
        }
        let blended = self.supply_blend.is_some();
        if self.res_drive.active() {
            // The nonlinear rail-compliance emitter branch (5 kOhm / 470 pF) is outside
            // CoupledLinear's linear load rate, so retain the conservative physical rate.
            rate = rate.max(crate::feedback::required_substeps_per_second(
                self.circuit.cap * self.range_scale,
                crate::feedback::INJECTION_6581_OHMS,
            ));
        }
        if self.feedback.active() {
            // Integrating factor solves the stiff 100 Ohm / 10 nF buffer RC exactly.
            rate = rate.max(if blended {
                crate::feedback::EXT_REQUIRED_RATE
            } else {
                2_000_000.0
            });
        }
        self.cached_rate = rate;
        self.rebind_step();
    }

    #[inline]
    fn rebind_step(&mut self) {
        let seconds = self.step.seconds();
        let steps = if seconds * self.cached_rate <= 1.0 {
            1
        } else {
            (crate::math::ceil(seconds * self.cached_rate) as u32).max(1)
        };
        let table = self.config.c_table();
        let c1 = self
            .step
            .effective_capacitance(self.circuit.cap * self.range_scale);
        let c2 = self
            .step
            .effective_capacitance(self.circuit.cap2 * self.range_scale);
        self.plan = config::StepPlan::with_substeps(table, c1, steps);
        self.plan_bp = config::StepPlan::with_substeps(table, c2, steps);
        self.hp_integrator.rebind(&self.config, self.plan);
        self.bp_integrator.rebind(&self.config, self.plan_bp);
        self.coupled_linear = if self.res_drive.active() || self.feedback.active() {
            floating::CoupledLinear::new(
                self.feedback.amount,
                self.res_drive.active(),
                crate::feedback::INJECTION_6581_OHMS,
                seconds / f64::from(steps),
            )
        } else {
            floating::CoupledLinear::IDENTITY
        };
    }

    /// Change the physical chip-cycle duration now: no table work, safe on the
    /// audio thread. The cutoff stays in Hz.
    #[inline]
    pub(crate) fn set_step(&mut self, step: AnalogStep) {
        if step != self.step {
            self.step = step;
            self.rebind_step();
        }
    }

    /// Live filter range: the capacitors x `scale` (a cap change is a change of the
    /// integration rate; no table work).
    pub(crate) fn set_range_scale(&mut self, scale: f64) {
        if scale != self.range_scale {
            let q = self.charges();
            self.range_scale = scale;
            self.rebind_integrators();
            self.restore_charges(q);
        }
    }

    pub(crate) fn set_live_res_drive(&mut self, v: f64) {
        let was_active = self.res_drive.active();
        self.res_drive.set(v);
        if was_active != self.res_drive.active() {
            self.rebind_integrators();
        }
    }

    pub(crate) fn set_live_feedback(&mut self, v: f64) {
        let prev = self.feedback.amount;
        self.feedback.set(v);
        if self.feedback.amount != prev {
            self.rebind_integrators();
        }
    }

    pub(crate) fn set_opamp_mode(&mut self, mode: crate::supply_device::OpAmpMode) {
        if self.opamp_mode != mode {
            let q = self.charges();
            self.opamp_mode = mode;
            self.fantasy_opamp = crate::supply_device::FantasyOpAmp::for_6581(
                self.circuit.vdd,
                self.circuit.vth,
            );
            self.restore_charges(q);
            self.update_cutoff();
        }
    }

    /// Switch to `circuit` with its tables already built (a prepared voltage step).
    pub(crate) fn set_prepared(
        &mut self,
        circuit: &Circuit6581,
        config: &Arc<FilterModelConfig>,
        stages: &Arc<Stages>,
    ) {
        let changed = self.circuit.cap != circuit.cap
            || self.circuit.cap2 != circuit.cap2
            || self.config.get_n16() != config.get_n16();
        let q = self.charges();
        self.circuit = *circuit;
        self.config = Arc::clone(config);
        self.stages = Arc::clone(stages);
        self.fantasy_opamp =
            crate::supply_device::FantasyOpAmp::for_6581(circuit.vdd, circuit.vth);
        self.rebind_integrators();
        if changed {
            self.restore_charges(q);
        }
        self.update_cutoff();
    }

    pub(crate) fn set_prepared_params(
        &mut self,
        curve: f64,
        bias: f64,
        circuit: &Circuit6581,
        config: &Arc<FilterModelConfig>,
        stages: &Arc<Stages>,
    ) {
        self.supply_blend = None;
        self.curve = curve;
        self.bias = bias;
        self.set_prepared(circuit, config, stages);
    }

    /// Returns internal filter state [vhp, vbp, vlp, vnf] for filter switching.
    #[allow(dead_code)]
    pub const fn get_state(&self) -> [i32; 4] {
        [
            self.vhp as i32,
            self.vbp as i32,
            self.vlp as i32,
            self.vnf as i32,
        ]
    }

    /// Updates the cutoff frequency by setting the Vw voltage on both integrators.
    fn update_cutoff(&mut self) {
        let vw = self.config.get_f0_dac(self.fc as usize);
        self.hp_integrator.set_vw(&self.config, vw);
        self.bp_integrator.set_vw(&self.config, vw);
        let s = self.circuit.vdd_scale();
        let dac_zero_eff = FilterModelConfig::dac_zero_for(self.bias)
            + (self.circuit.dac_zero - Circuit6581::STOCK.dac_zero);
        let vw_volts =
            (dac_zero_eff + self.circuit.dac_scale * self.config.get_f0_dac_norm(self.fc as usize))
                * s;
        let d = self.fantasy_opamp.vddt - vw_volts;
        self.fantasy_vw_half_sq = 0.5 * d * d;
    }

    /// Evaluate an endpoint at a physical state for independent reference checks.
    #[cfg(test)]
    fn supply_endpoint(
        &self,
        config: &FilterModelConfig,
        stage: &Stages,
        capacitor_volts: [f64; 2],
        voices: [(f32, f32); 3],
        ext: f32,
        feedback_volts: f64,
    ) -> ([f64; 3], f64, [f64; 2], f64, usize) {
        let filt = if self.enabled { self.filt } else { 0 };
        let input = stage.supply_input(
            voices,
            ext,
            self.ext_volts,
            self.circuit.ext_in_gain,
            filt,
            self.voice3_off,
            0.0075,
        );
        self.supply_endpoint_prepared(config, stage, capacitor_volts, input, feedback_volts)
    }

    fn supply_endpoint_prepared(
        &self,
        config: &FilterModelConfig,
        stage: &Stages,
        capacitor_volts: [f64; 2],
        input: stages::EndpointInput,
        feedback_volts: f64,
    ) -> ([f64; 3], f64, [f64; 2], f64, usize) {
        let n16 = config.get_n16();
        let w = capacitor_volts.map(|v| v * n16);
        let x = w.map(|v| config.capacitor_node(v));
        let bp = x[0] - w[0];
        let lp = x[1] - w[1];
        let nsum = input.nsum;
        let mut nmix = input.nmix;
        let mut vsum = input.vsum;
        let mut vmix = input.vmix;
        if input.ext_filtered {
            vsum += stage.ext_coordinate_delta(feedback_volts * self.circuit.ext_in_gain, false);
        } else {
            vmix += stage.ext_coordinate_delta(feedback_volts * self.circuit.ext_in_gain, true);
        }
        let hp = stage.summer_value(nsum, vsum + lp + stage.resonance_value(self.res, bp));
        for (bit, value) in [(1, lp), (2, bp), (4, hp)] {
            if self.hp_bp_lp & bit != 0 {
                nmix += 1;
                vmix += value;
            }
        }
        let output = stage.volume_value(self.vol, stage.mixer_value(nmix, vmix));
        let cutoff = config.get_f0_dac(self.fc as usize);
        let caps = [
            self.circuit.cap * self.range_scale,
            self.circuit.cap2 * self.range_scale,
        ];
        let currents = core::array::from_fn(|i| {
            let input = if i == 0 { hp } else { bp };
            let mult = config.c_table() / caps[i];
            config.current_increment(x[i], input, cutoff, mult) * caps[i] / (n16 * 16384.0 * 1e-6)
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
        inputs: &[stages::EndpointInput; 3],
        feedback_volts: f64,
    ) -> ([f64; 3], f64, [f64; 2], f64, usize) {
        let supply = self.supply_blend.as_ref().expect("prepared supply blend");
        let mut nodes = [0.0; 3];
        let mut output = 0.0;
        let mut currents = [0.0; 2];
        let mut mixed = 0.0;
        let mut count = 0;
        for (j, input) in inputs.iter().enumerate() {
            let weight = supply.plan.weights[j];
            if weight == 0.0 {
                continue;
            }
            let crate::live::StepTables::M6581(config, stages) =
                &supply.bank.steps[supply.plan.indices[j]].1
            else {
                unreachable!("supply bank model must match the 6581")
            };
            let (n, o, i, m, c) = self.supply_endpoint_prepared(
                config,
                stages,
                capacitor_volts,
                *input,
                feedback_volts,
            );
            for k in 0..3 {
                nodes[k] += weight * n[k];
            }
            for k in 0..2 {
                currents[k] += weight * i[k];
            }
            output += weight * o;
            mixed += weight * m;
            count = c;
        }
        (nodes, output, currents, mixed, count)
    }

    fn clock_analog_blended(&mut self, voices: [(f32, f32); 3], ext: f32) {
        let supply = self.supply_blend.as_ref().expect("prepared supply blend");
        let filt = if self.enabled { self.filt } else { 0 };
        let inputs = core::array::from_fn(|j| {
            let crate::live::StepTables::M6581(_, stage) =
                &supply.bank.steps[supply.plan.indices[j]].1
            else {
                unreachable!("supply bank model must match the 6581")
            };
            stage.supply_input(
                voices,
                ext,
                self.ext_volts,
                self.circuit.ext_in_gain,
                filt,
                self.voice3_off,
                0.0075,
            )
        });
        let mut substeps = self.plan.substeps;
        if self.res_drive.active() || self.feedback.active() {
            let mut req_rate = self.cached_rate;
            if self.res_drive.active() {
                req_rate = req_rate.max(crate::feedback::required_substeps_per_second(
                    self.circuit.cap * self.range_scale,
                    crate::feedback::INJECTION_6581_OHMS,
                ));
            }
            if self.feedback.active() {
                req_rate = req_rate.max(crate::feedback::EXT_REQUIRED_RATE);
            }
            let req = (crate::math::ceil(self.step.seconds() * req_rate) as u32).max(1);
            substeps = substeps.max(req);
        }
        let dt = self.step.seconds() / f64::from(substeps);
        let linear = floating::CoupledLinear::new(
            self.feedback.amount,
            self.res_drive.active(),
            crate::feedback::INJECTION_6581_OHMS,
            dt,
        );
        let n16 = self.config.get_n16();
        let norm = n16 * 16384.0;
        let caps = [
            self.circuit.cap * self.range_scale,
            self.circuit.cap2 * self.range_scale,
        ];
        for _ in 0..substeps {
            let next = if self.res_drive.active() || self.feedback.active() {
                let drive = self.res_drive.state;
                let feedback = self.feedback.state;
                floating::rk4_coupled_linear(
                    [
                        self.hp_integrator.vc,
                        self.bp_integrator.vc,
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
                            crate::feedback::INJECTION_6581_OHMS,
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
                let y = floating::rk4([self.hp_integrator.vc, self.bp_integrator.vc], |y| {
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
            let vmin = self.stages.volts_value(0.0);
            self.hp_integrator.commit(next[0]);
            self.bp_integrator.commit(next[1]);
            self.res_drive.state = crate::feedback::ResonanceState {
                coupling_volts: next[2],
                output_volts: next[3],
            };
            self.feedback.state = fb_state;
            self.vhp = (nodes[0] - vmin) * n16;
            self.vbp = (nodes[1] - vmin) * n16;
            self.vlp = (nodes[2] - vmin) * n16;
            self.vnf = (mixed - count as f64 * vmin) * n16;
            self.out = (output - vmin) * n16;
        }
        self.last_step_seconds = dt;
    }
    /// Analytic supply-aware fantasy 6581 filter step with exact per-branch KCL.
    fn clock_analog_fantasy(&mut self, voices: [(f32, f32); 3], ext: f32) {
        let op = self.fantasy_opamp;
        let vddt = op.vddt;
        let s = self.circuit.vdd_scale();
        let v_range = self.circuit.voice_range * s;
        let v_dc = self.circuit.voice_dc * s;
        let v_dc_env = self.circuit.voice_dc_env * s;
        let mix_tr = self.circuit.mixer_tr_ratio;
        let mix_ratio = self.circuit.mixer_ratio;
        let res_gain = self.circuit.resonance[usize::from(self.res)];
        let vol_gain = f64::from(self.vol) / self.circuit.volume_div;
        let u_cox = self.config.u_cox();
        let wl_snake = self.circuit.wl_snake;
        let wl_vcr = self.circuit.wl_vcr;
        let vw_half_sq = self.fantasy_vw_half_sq;
        let vth = self.circuit.vth;

        let filt = if self.enabled { self.filt } else { 0 };
        let (f1, f2, f3, fe) = (filt & 1 != 0, filt & 2 != 0, filt & 4 != 0, filt & 8 != 0);
        let (lp_on, bp_on, hp_on) = (
            self.hp_bp_lp & 1 != 0,
            self.hp_bp_lp & 2 != 0,
            self.hp_bp_lp & 4 != 0,
        );
        let fb_active = self.feedback.active();
        let res_active = self.res_drive.active();

        let mut sum_w_fixed = 0.0;
        let mut sum_c_fixed = 0.0;
        let mut mix_w_fixed = 0.0;
        let mut mix_c_fixed = 0.0;

        for (i, (&(v, env), filtered)) in voices.iter().zip([f1, f2, f3]).enumerate() {
            let dc = v_dc + v_dc_env * f64::from(env);
            if filtered {
                let vv = f64::from(v) * v_range + dc;
                let d = (vddt - vv).max(0.0);
                sum_w_fixed += 1.0;
                sum_c_fixed += d * d;
            } else if !(i == 2 && self.voice3_off) {
                let vv = f64::from(v) * v_range * mix_tr + dc;
                let d = (vddt - vv).max(0.0);
                mix_w_fixed += mix_ratio;
                mix_c_fixed += mix_ratio * d * d;
            }
        }
        let ext_base_ac =
            f64::from(ext) * v_range + f64::from(self.ext_volts) * self.circuit.ext_in_gain;
        let ext_dc = v_dc + v_dc_env * 0.0075;
        if !fb_active {
            if fe {
                let vv = ext_base_ac + ext_dc;
                let d = (vddt - vv).max(0.0);
                sum_w_fixed += 1.0;
                sum_c_fixed += d * d;
            } else {
                let vv = ext_base_ac * mix_tr + ext_dc;
                let d = (vddt - vv).max(0.0);
                mix_w_fixed += mix_ratio;
                mix_c_fixed += mix_ratio * d * d;
            }
        }

        let dt = self.step.seconds() / f64::from(self.plan.substeps);
        let cap0 = self.circuit.cap * self.range_scale;
        let cap1 = self.circuit.cap2 * self.range_scale;
        let inv_cap0 = dt / cap0;
        let inv_cap1 = dt / cap1;
        let hints = core::cell::Cell::new(self.fantasy_hints);
        let cfg = &*self.config;

        let eval_nodes = |vc: [f64; 2], feedback_v: f64| -> ([f64; 3], [f64; 4], f64) {
            let mut h = hints.get();
            let (vx0, vbp) = op.reverse_node(vc[0], h[0]);
            let (vx1, vlp) = op.reverse_node(vc[1], h[1]);
            let d_bp = (vddt - vbp).max(0.0);
            let (vx_res, vres) = op.solve_mos_stage(res_gain, res_gain * d_bp * d_bp, h[3]);
            let d_lp = (vddt - vlp).max(0.0);
            let d_res = (vddt - vres).max(0.0);
            let (w_sum, c_sum) = if fb_active && fe {
                let vv = ext_base_ac + feedback_v * self.circuit.ext_in_gain + ext_dc;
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
                let vv = (ext_base_ac + feedback_v * self.circuit.ext_in_gain) * mix_tr + ext_dc;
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

        let mut vc0 = self.fantasy_vc[0];
        let mut vc1 = self.fantasy_vc[1];
        let mut prev_vc = [vc0, vc1];
        if res_active || fb_active {
            let linear = self.coupled_linear;
            let mut drive = self.res_drive.state;
            let mut feedback = self.feedback.state;
            for _ in 0..self.plan.substeps {
                prev_vc = [vc0, vc1];
                let next = floating::rk4_coupled_linear(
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
                        let i0 = cfg.ekv_6581_current_amps(
                            vddt, vth, u_cox, wl_snake, wl_vcr, vw_half_sq, vx[0], n[0],
                        );
                        let i1 = cfg.ekv_6581_current_amps(
                            vddt, vth, u_cox, wl_snake, wl_vcr, vw_half_sq, vx[1], n[1],
                        );
                        let (inj, d_rc, d_ro) = if res_active {
                            let m = crate::feedback::resonance_point(
                                crate::feedback::ResonanceState {
                                    coupling_volts: y[2],
                                    output_volts: y[3],
                                },
                                y[0],
                                self.res_drive.amount,
                                crate::feedback::INJECTION_6581_OHMS,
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
            // Fast RK2 (Midpoint): stage 1 reuses the already-converged integrator
            // node voltages `(vx0, vbp, vx1, vlp)` from the previous step's end
            // (since `vc0, vc1` haven't moved yet!), saving 2 reverse_node solves
            // per substep while remaining algebraically identical to full RK2.
            let mut cur_vx0 = self.fantasy_hints[0];
            let mut cur_vx1 = self.fantasy_hints[1];
            let mut cur_vbp = self.fantasy_nodes[1];
            let mut cur_vlp = self.fantasy_nodes[2];
            for _ in 0..self.plan.substeps {
                prev_vc = [vc0, vc1];
                let mut h = hints.get();
                let d_bp = (vddt - cur_vbp).max(0.0);
                let (vx_res, vres) = op.solve_mos_stage(res_gain, res_gain * d_bp * d_bp, h[3]);
                let d_lp = (vddt - cur_vlp).max(0.0);
                let d_res = (vddt - vres).max(0.0);
                let (vx_sum, vhp1) =
                    op.solve_mos_stage(sum_w_fixed + 2.0, sum_c_fixed + d_lp * d_lp + d_res * d_res, h[2]);
                h[2] = vx_sum;
                h[3] = vx_res;
                hints.set(h);
                let k1_0 = cfg.ekv_6581_current_amps(
                    vddt, vth, u_cox, wl_snake, wl_vcr, vw_half_sq, cur_vx0, vhp1,
                ) * inv_cap0;
                let k1_1 = cfg.ekv_6581_current_amps(
                    vddt, vth, u_cox, wl_snake, wl_vcr, vw_half_sq, cur_vx1, cur_vbp,
                ) * inv_cap1;
                let mid = [vc0 + 0.5 * k1_0, vc1 + 0.5 * k1_1];
                let (n2, vx2, _) = eval_nodes(mid, 0.0);
                let k2_0 = cfg.ekv_6581_current_amps(
                    vddt, vth, u_cox, wl_snake, wl_vcr, vw_half_sq, vx2[0], n2[0],
                ) * inv_cap0;
                let k2_1 = cfg.ekv_6581_current_amps(
                    vddt, vth, u_cox, wl_snake, wl_vcr, vw_half_sq, vx2[1], n2[1],
                ) * inv_cap1;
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

    /// Clock one cycle from the voices' analog outputs: `(wave DAC x env DAC, env)`
    /// per voice and the EXT IN level (libresidfp `Filter::clock`).
    pub fn clock_analog(&mut self, voices: [(f32, f32); 3], ext: f32) {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.clock_analog_fantasy(voices, ext);
            return;
        }
        if self.supply_blend.is_some() {
            self.clock_analog_blended(voices, ext);
            return;
        }
        let st = &*self.stages;
        let ext = ext + st.ext_value(self.ext_volts * self.circuit.ext_in_gain as f32);
        let filt = if self.enabled { self.filt } else { 0 };
        let (f1, f2, f3, fe) = (filt & 1 != 0, filt & 2 != 0, filt & 4 != 0, filt & 8 != 0);
        let (lp_on, bp_on, hp_on) = (
            self.hp_bp_lp & 1 != 0,
            self.hp_bp_lp & 2 != 0,
            self.hp_bp_lp & 4 != 0,
        );

        let mut nsum = 0usize;
        let mut nmix = 0usize;
        let mut vsum = 0.0;
        let mut vmix = 0.0;
        for (i, (&(v, env), filtered)) in voices.iter().zip([f1, f2, f3]).enumerate() {
            if filtered {
                nsum += 1;
                vsum += st.voice(v, env);
            } else if !(i == 2 && self.voice3_off) {
                // Voice 3 is silenced by voice3off only when it is not filtered.
                nmix += 1;
                vmix += st.mixer_voice(v, env);
            }
        }
        if fe {
            nsum += 1;
            vsum += st.voice(ext, 0.0075);
        } else {
            nmix += 1;
            vmix += st.mixer_voice(ext, 0.0075);
        }

        let inputs = vsum;
        let ext_filtered = filt & 8 != 0;
        let dt = self.step.seconds() / f64::from(self.plan.substeps);
        let norm = self.config.get_n16() * 16384.0;
        let inv_norm = 1.0 / norm;
        let res_active = self.res_drive.active();
        let fb_active = self.feedback.active();
        let cap1_scale = dt / (self.circuit.cap * self.range_scale) * norm;

        let nodes_with_vx = |y: [f64; 2], feedback: f64| -> ([f64; 3], [f64; 2]) {
            let (vx0, bp) = self.hp_integrator.node_and_output(&self.config, y[0]);
            let (vx1, lp) = self.bp_integrator.node_and_output(&self.config, y[1]);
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
            let mut vc0 = self.hp_integrator.vc;
            let mut vc1 = self.bp_integrator.vc;
            let mut drive = self.res_drive.state;
            let mut feedback = self.feedback.state;
            for _ in 0..self.plan.substeps {
                let next = floating::rk4_coupled_linear(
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
                        let d0 = self.hp_integrator.delta_with_vx(&self.config, vx[0], n[0]);
                        let d1 = self.bp_integrator.delta_with_vx(&self.config, vx[1], n[1]);
                        let (inj, d_rc, d_ro) = if res_active {
                            let module = crate::feedback::resonance_point(
                                crate::feedback::ResonanceState {
                                    coupling_volts: y[2],
                                    output_volts: y[3],
                                },
                                y[0] * inv_norm,
                                self.res_drive.amount,
                                crate::feedback::INJECTION_6581_OHMS,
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
            let (mixed_input, out) = finish(n, feedback_voltage);
            self.hp_integrator.commit(vc0);
            self.bp_integrator.commit(vc1);
            self.res_drive.state = drive;
            self.feedback.state = feedback;
            self.vhp = n[0];
            self.vbp = n[1];
            self.vlp = n[2];
            self.vnf = mixed_input;
            self.out = out;
        } else {
            let mut vc0 = self.hp_integrator.vc;
            let mut vc1 = self.bp_integrator.vc;
            for _ in 0..self.plan.substeps {
                let next = floating::rk2([vc0, vc1], |y| {
                    let (n, vx) = nodes_with_vx(y, 0.0);
                    [
                        self.hp_integrator.delta_with_vx(&self.config, vx[0], n[0]),
                        self.bp_integrator.delta_with_vx(&self.config, vx[1], n[1]),
                    ]
                });
                vc0 = next[0];
                vc1 = next[1];
            }
            let (n, _) = nodes_with_vx([vc0, vc1], 0.0);
            let (mixed_input, out) = finish(n, 0.0);
            self.hp_integrator.commit(vc0);
            self.bp_integrator.commit(vc1);
            self.vhp = n[0];
            self.vbp = n[1];
            self.vlp = n[2];
            self.vnf = mixed_input;
            self.out = out;
        }
        self.last_step_seconds = dt;
        let op = self.fantasy_opamp;
        let cap0 = self.circuit.cap * self.range_scale;
        let cap1 = self.circuit.cap2 * self.range_scale;
        let i_cap0 = self.hp_integrator.physical_coordinates(&self.config).1
            / self.config.get_n16()
            * cap0
            / dt;
        let i_cap1 = self.bp_integrator.physical_coordinates(&self.config).1
            / self.config.get_n16()
            * cap1
            / dt;
        self.last_supply_amps = op.stage_supply_amps(self.stages.volts_value(self.vhp), 0.0)
            + op.stage_supply_amps(self.stages.volts_value(self.vbp), i_cap0)
            + op.stage_supply_amps(self.stages.volts_value(self.vlp), i_cap1)
            + 2.0 * op.stage_supply_amps(op.v_mid, 0.0)
            + op.stage_supply_amps(self.stages.volts_value(self.out), 0.0);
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
            self.stages.volts_per_step() * 2.0 / (33.0 * self.stages.out_scale())
        }
    }

    pub(crate) fn output_origin_volts(&self) -> f64 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_opamp.v_mid
        } else {
            self.stages.volts_value(32768.0)
        }
    }

    pub(crate) fn output_units(&self) -> f64 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            (self.fantasy_out - self.fantasy_opamp.v_mid) * FANTASY_UNITS_PER_VOLT
        } else {
            (self.out - 32768.0) * 16.5 * self.stages.out_scale()
        }
    }

    /// AUDIO OUT pin voltage swing source: the volume amplifier output in volts.
    pub(crate) fn audio_out_volts(&self) -> f32 {
        if self.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            self.fantasy_out as f32
        } else {
            self.stages.volts_value(self.out) as f32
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
        let applied = [self.plan, self.plan_bp].map(|p| {
            self.config.c_table() * self.step.seconds() / 1e-6 / (f64::from(p.substeps) * p.mult)
        });
        self.stages.physical_probe(
            [self.vhp, self.vbp, self.vlp],
            [
                self.hp_integrator.physical_coordinates(&self.config),
                self.bp_integrator.physical_coordinates(&self.config),
            ],
            c,
            applied,
            self.last_step_seconds,
            self.out,
        )
    }
}

impl FilterBehavior for Filter6581Ekv {
    #[inline]
    /// Approximate path for callers that only have the combined voice outputs
    /// (`Synth` uses [`Filter6581Ekv::clock_analog`] with the real envelope values):
    /// the DC term assumes a full envelope.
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
        self.vnf = 0.0;
        self.out = 0.0;
        self.hp_integrator.reset();
        self.res_drive.reset_state();
        self.feedback.reset_state();
        self.bp_integrator.reset();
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

    /// Set filter curve parameter (API compatibility with simplified filter).
    ///
    /// For EKV filter, this maps to filter range adjustment.
    fn set_filter_curve(&mut self, curve: f64) {
        // Map curve 0-1 to filter range 0-1; 0.5 is the stock uCox.
        self.set_filter_range(curve);
    }

    fn get_filter_curve(&self) -> f64 {
        self.curve
    }

    fn set_filter_bias(&mut self, bias: f64) {
        Filter6581Ekv::set_filter_bias(self, bias);
    }

    fn set_circuit(&mut self, circuit: &Circuit) {
        FilterBehavior::set_chip_params(self, self.curve, self.bias, circuit);
    }

    fn set_chip_params(&mut self, curve: f64, bias: f64, circuit: &Circuit) {
        let before = (
            self.circuit.cap,
            self.circuit.cap2,
            self.config.get_n16(),
            self.opamp_mode,
        );
        let q = self.charges();
        let (curve, bias) = (curve.clamp(0.0, 1.0), bias.clamp(0.0, 1.0));
        let eff = circuit.effective_6581();
        self.supply_blend = None;
        self.opamp_mode = circuit.opamp_mode;
        self.fantasy_opamp =
            crate::supply_device::FantasyOpAmp::for_6581(eff.vdd, eff.vth);
        if (curve, bias, &eff) != (self.curve, self.bias, &self.circuit) {
            if eff != self.circuit {
                self.stages = stages_6581(&eff);
            }
            (self.curve, self.bias, self.circuit) = (curve, bias, eff);
            self.refresh_config();
        } else {
            self.rebind_integrators();
            self.update_cutoff();
        }
        self.set_live_feedback(circuit.ext_feedback);
        self.set_live_res_drive(circuit.res_drive);
        if before
            != (
                self.circuit.cap,
                self.circuit.cap2,
                self.config.get_n16(),
                self.opamp_mode,
            )
        {
            self.restore_charges(q);
        }
    }

    fn get_fc_hi(&self) -> u8 {
        (self.fc >> 3) as u8
    }

    fn get_fc_lo(&self) -> u8 {
        (self.fc & 0x007) as u8
    }

    fn get_mode_vol(&self) -> u8 {
        let value = if self.voice3_off { 0x80 } else { 0 };
        value | (self.hp_bp_lp << 4) | (self.vol & 0x0f)
    }

    fn get_res_filt(&self) -> u8 {
        (self.res << 4) | (self.filt & 0x0f)
    }

    fn set_fc_hi(&mut self, value: u8) {
        self.fc = ((value as u16) << 3) & 0x7f8 | self.fc & 0x007;
        self.update_cutoff();
    }

    fn set_fc_lo(&mut self, value: u8) {
        self.fc = self.fc & 0x7f8 | (value as u16) & 0x007;
        self.update_cutoff();
    }

    fn set_mode_vol(&mut self, value: u8) {
        self.voice3_off = value & 0x80 != 0;
        self.hp_bp_lp = (value >> 4) & 0x07;
        self.vol = value & 0x0f;
    }

    fn set_res_filt(&mut self, value: u8) {
        self.res = (value >> 4) & 0x0f;
        self.filt = value & 0x0f;
    }
}

impl Default for Filter6581Ekv {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// Low-pass step response at resonance `res`: (overshoot as a fraction of the
    /// step, peak-to-peak wobble left in the last 4000 cycles as a fraction).
    fn step_response(res: u8) -> (f64, f64) {
        let mut f = Filter6581Ekv::new();
        f.set_fc_lo(0x00);
        f.set_fc_hi(0x60);
        f.set_res_filt((res << 4) | 0x01);
        f.set_mode_vol(0x1f);
        let quiet = [(0.0f32, 0.0075f32); 3];
        for _ in 0..20_000 {
            f.clock_analog(quiet, 0.0);
        }
        let before = f.vlp;
        let mut out = Vec::new();
        for _ in 0..40_000 {
            f.clock_analog([(0.4, 1.0), (0.0, 0.0075), (0.0, 0.0075)], 0.0);
            out.push(f.vlp);
        }
        let tail = &out[out.len() - 4000..];
        let settled = tail.iter().sum::<f64>() / tail.len() as f64;
        let step = settled - before;
        let peak =
            out.iter().copied().fold(
                f64::NAN,
                |m: f64, v: f64| if step >= 0.0 { m.max(v) } else { m.min(v) },
            );
        let wobble = tail.iter().copied().fold(f64::MIN, f64::max)
            - tail.iter().copied().fold(f64::MAX, f64::min);
        ((peak - settled) / step, wobble / step.abs())
    }

    /// The resonance knob must give a usable, growing resonant peak and the filter
    /// must stay stable (ringing dies away) even at resonance 15.
    #[test]
    fn resonance_is_audible_and_stable() {
        let r: Vec<(f64, f64)> = [0u8, 4, 8, 12, 15]
            .iter()
            .map(|&res| step_response(res))
            .collect();
        for (i, &(over, wobble)) in r.iter().enumerate() {
            assert!(
                wobble.is_finite() && wobble < 0.02,
                "res step {i}: still ringing/unstable, wobble {wobble:.3} (all: {r:?})"
            );
            assert!(over.is_finite(), "res step {i}: {r:?}");
        }
        for w in r.windows(2) {
            assert!(
                w[1].0 >= w[0].0 - 0.01,
                "overshoot must not fall as resonance rises: {r:?}"
            );
        }
        assert!(
            r[4].0 > r[0].0 + 0.25,
            "resonance 15 must ring clearly more than 0: {r:?}"
        );
        assert!(
            r[3].0 > r[0].0 + 0.10,
            "resonance 12 must already be audible: {r:?}"
        );
    }

    #[test]
    fn clones_share_tables() {
        let mut a = Filter6581Ekv::new();
        a.set_fc_lo(0x07);
        a.set_fc_hi(0x40);
        a.set_res_filt(0x81);
        a.set_mode_vol(0x1f);
        let mut b = a.clone();
        assert!(alloc::sync::Arc::ptr_eq(&a.config, &b.config));
        b.set_filter_range(0.9);
        assert!(!alloc::sync::Arc::ptr_eq(&a.config, &b.config));
        // Same input, different range: outputs must diverge; the original is untouched.
        let mut reference = a.clone();
        let mut diverged = false;
        for i in 0..2000 {
            let v = if (i / 50) % 2 == 0 { 300_000 } else { -300_000 };
            a.clock(v, 0, 0, 0);
            b.clock(v, 0, 0, 0);
            reference.clock(v, 0, 0, 0);
            diverged |= a.output() != b.output();
            assert_eq!(
                a.output(),
                reference.output(),
                "original changed with the clone"
            );
        }
        assert!(diverged, "clone's range change had no effect");
    }

    /// Minor 4: an unchanged range keeps the tables shared, and setting the range
    /// directly updates the reported curve.
    #[test]
    fn unchanged_range_keeps_sharing() {
        let a = Filter6581Ekv::new();
        let mut b = a.clone();
        b.set_filter_range(0.5);
        assert!(alloc::sync::Arc::ptr_eq(&a.config, &b.config));
        b.set_filter_range(0.7);
        assert_eq!(b.get_filter_curve(), 0.7);
    }

    #[test]
    fn filter_creates_without_panic() {
        let _filter = Filter6581Ekv::new();
    }

    #[test]
    fn filter_clock_produces_output() {
        let mut filter = Filter6581Ekv::new();

        // Enable all voices through filter
        filter.set_res_filt(0x0f);
        // Enable lowpass output
        filter.set_mode_vol(0x1f);

        // Clock with some input
        for _ in 0..1000 {
            filter.clock(0x7fff << 7, 0, 0, 0);
        }

        // Should produce some output
        let output = filter.output();
        assert!(output != 0, "Filter should produce non-zero output");
    }

    #[test]
    fn filter_reset_clears_state() {
        let mut filter = Filter6581Ekv::new();

        filter.set_fc_hi(0xff);
        filter.set_res_filt(0xff);
        filter.set_mode_vol(0xff);

        for _ in 0..100 {
            filter.clock(0x7fff << 7, 0x7fff << 7, 0x7fff << 7, 0);
        }

        filter.reset();

        assert_eq!(filter.fc, 0);
        assert_eq!(filter.filt, 0);
        assert_eq!(filter.res, 0);
        assert_eq!(filter.vhp, 0.0);
        assert_eq!(filter.vbp, 0.0);
        assert_eq!(filter.vlp, 0.0);
    }

    #[test]
    fn filter_disabled_bypasses() {
        // Disabled, every voice goes straight to the mixer, as if none were routed.
        let mut off = Filter6581Ekv::new();
        off.set_enabled(false);
        off.set_res_filt(0x0f);
        off.set_mode_vol(0x1f);
        let mut unrouted = Filter6581Ekv::new();
        unrouted.set_res_filt(0x00);
        unrouted.set_mode_vol(0x1f);
        let env =
            crate::dac::build_dac_table(8, &crate::DacParams::for_model(crate::ChipModel::Mos6581));
        let voices = [(0.3, env[200]), (-0.2, env[100]), (0.1, env[50])];
        for _ in 0..1000 {
            off.clock_analog(voices, 0.0);
            unrouted.clock_analog(voices, 0.0);
        }
        assert_eq!(off.out, unrouted.out);
    }

    #[test]
    fn filter_voice_routing() {
        // An unrouted voice reaches the mixer input at once; a routed one does not.
        let mut f = Filter6581Ekv::new();
        f.set_mode_vol(0x1f);
        let quiet = [(0.0, 0.0075), (0.0, 0.0075), (0.0, 0.0075)];
        let loud = [(0.5, 1.0), (0.0, 0.0075), (0.0, 0.0075)];
        f.set_res_filt(0x00);
        f.clock_analog(quiet, 0.0);
        let base = f.vnf;
        f.clock_analog(loud, 0.0);
        assert!(f.vnf > base, "unrouted voice 1 changes the mixer input");

        let mut g = Filter6581Ekv::new();
        g.set_mode_vol(0x00); // no filter outputs into the mixer
        g.set_res_filt(0x01);
        g.clock_analog(quiet, 0.0);
        let base = g.vnf;
        g.clock_analog(loud, 0.0);
        assert_eq!(g.vnf, base, "routed voice 1 bypasses the mixer");
    }
}

#[cfg(test)]
mod supply_endpoint_reference_tests {
    use super::*;
    #[test]
    fn actual_prepared_endpoints_match_independent_kcl_at_real_sid_states() {
        let fixtures =
            include_str!("../../../../tests/fixtures/supply/endpoint-fixtures.csv");
        let mut filter = Filter6581Ekv::new();
        filter.fc = 1100;
        filter.filt = 8;
        filter.res = 15;
        filter.hp_bp_lp = 2;
        filter.vol = 15;
        let (mut worst_node, mut worst_current) = (0.0f64, 0.0f64);
        let mut count = 0;
        for line in fixtures.lines() {
            let a: alloc::vec::Vec<f64> = line.split(',').map(|x| x.parse().unwrap()).collect();
            assert_eq!(a.len(), 12);
            let mut c = Circuit6581::STOCK;
            c.vdd = a[0];
            let config = config_6581(&c, 0.5, 0.5);
            let stages = stages_6581(&c);
            filter.set_ext_volts(a[3] as f32);
            let voices = [(a[4] as f32, a[5] as f32); 3];
            let (nodes, output, currents, _, _) =
                filter.supply_endpoint(&config, &stages, [a[1], a[2]], voices, 0.0, 0.0);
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
    fn prepared_6581_blend_tracks_independent_live_state_trajectory() {
        let data =
            include_str!("../../../../tests/fixtures/supply/dynamic-fixture.csv");
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut filter = Filter6581Ekv::new();
        filter.fc = 1100;
        filter.filt = 8;
        filter.res = 15;
        filter.hp_bp_lp = 2;
        filter.vol = 15;
        filter.set_step(AnalogStep::from_clock_hz(1_000_000.0));
        let mut circuit = cfg.circuit.mos6581;
        circuit.vdd = stock + 0.25;
        let crate::live::StepTables::M6581(ref config, ref stages) = bank.steps[plan.indices[1]].1
        else {
            panic!("wrong bank model")
        };
        filter.set_prepared(&circuit, config, stages);
        filter.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
        filter.supply_blend = Some(crate::live::SupplyBlend {
            bank,
            plan,
            cubic: None,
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
            "{n} 6581 steps: capacitor peak {worst_cap:e} V, output peak {worst_out:e} V, output RMS {rms:e} V"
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
        let data =
            include_str!("../../../../tests/fixtures/supply/feedback-fixture.csv");
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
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
                let mut f = Filter6581Ekv::new();
                f.fc = 1100;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos6581;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M6581(ref config, ref stages) =
                    bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, config, stages);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: None,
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
                worst_module = worst_module.max((states[i] - a[i + 4]).abs());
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
    fn actual_6581_fractional_supply_kernel_cost() {
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut c = cfg.circuit.mos6581;
        c.vdd = stock + 0.25;
        let mut exact = Filter6581Ekv::new();
        exact.fc = 1100;
        exact.filt = 8;
        exact.res = 15;
        exact.hp_bp_lp = 2;
        exact.vol = 15;
        exact.set_step(AnalogStep::from_clock_hz(1_000_000.0));
        exact.set_prepared(&c, &config_6581(&c, 0.5, 0.5), &stages_6581(&c));
        exact.set_live_res_drive(0.25);
        exact.set_live_feedback(0.25);
        let mut fractional = exact.clone();
        let crate::live::StepTables::M6581(ref config, ref stages) = bank.steps[plan.indices[1]].1
        else {
            panic!("wrong bank model")
        };
        fractional.set_prepared(&c, config, stages);
        fractional.supply_blend = Some(crate::live::SupplyBlend {
            bank,
            plan,
            cubic: None,
        });
        let run = |f: &mut Filter6581Ekv| {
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
            "6581 10000 actual filter cycles exact={exact_seconds:.6}s fractional={blend_seconds:.6}s ratio={:.3}",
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
            "../../../../tests/fixtures/supply/feedback-fixture-6581-finer.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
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
                let mut f = Filter6581Ekv::new();
                f.fc = 1100;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos6581;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M6581(ref config, ref stages) =
                    bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, config, stages);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.plan.substeps = 2;
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: None,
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
                worst_module = worst_module.max((states[i] - a[i + 4]).abs());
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
            "../../../../tests/fixtures/supply/feedback-fixture-6581-finer.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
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
                let mut f = Filter6581Ekv::new();
                f.fc = 1100;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos6581;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M6581(ref config, ref stages) =
                    bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, config, stages);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.plan.substeps = 3;
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: None,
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
                worst_module = worst_module.max((states[i] - a[i + 4]).abs());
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
    fn actual_6581_fractional_supply_three_step_kernel_cost() {
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
        let plan = bank.interpolation_plan(stock + 0.25).unwrap();
        let mut c = cfg.circuit.mos6581;
        c.vdd = stock + 0.25;
        let mut exact = Filter6581Ekv::new();
        exact.fc = 1100;
        exact.filt = 8;
        exact.res = 15;
        exact.hp_bp_lp = 2;
        exact.vol = 15;
        exact.set_step(AnalogStep::from_clock_hz(1_000_000.0));
        exact.set_prepared(&c, &config_6581(&c, 0.5, 0.5), &stages_6581(&c));
        exact.set_live_res_drive(0.25);
        exact.set_live_feedback(0.25);
        let mut fractional = exact.clone();
        let crate::live::StepTables::M6581(ref config, ref stages) = bank.steps[plan.indices[1]].1
        else {
            panic!("wrong bank model")
        };
        fractional.set_prepared(&c, config, stages);
        fractional.supply_blend = Some(crate::live::SupplyBlend {
            bank,
            plan,
            cubic: None,
        });
        fractional.plan.substeps = 3;
        let run = |f: &mut Filter6581Ekv| {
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
            "6581 10000 actual filter cycles exact={exact_seconds:.6}s fractional={blend_seconds:.6}s ratio={:.3}",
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
            "../../../../tests/fixtures/supply/feedback-fixture-6581-finer.csv"
        );
        let mut lines = data.lines();
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<alloc::vec::Vec<_>>()
        };
        let first = parse(lines.next().unwrap());
        let cfg = crate::ChipConfig::new(crate::ChipModel::Mos6581);
        let stock = cfg.circuit.mos6581.vdd;
        let bank = crate::VddSteps::prepare(&cfg, stock - 0.5, stock + 0.5);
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
                let mut f = Filter6581Ekv::new();
                f.fc = 1100;
                f.filt = route;
                f.res = 15;
                f.hp_bp_lp = 2;
                f.vol = 15;
                f.set_step(AnalogStep::from_clock_hz(1_000_000.0));
                let mut circuit = cfg.circuit.mos6581;
                circuit.vdd = stock + 0.25;
                let crate::live::StepTables::M6581(ref config, ref stages) =
                    bank.steps[plan.indices[1]].1
                else {
                    panic!("wrong bank model")
                };
                f.set_prepared(&circuit, config, stages);
                f.restore_charges([first[0] * circuit.cap, first[1] * circuit.cap2]);
                f.set_live_res_drive(0.25);
                f.set_live_feedback(0.25);
                f.plan.substeps = 1;
                f.supply_blend = Some(crate::live::SupplyBlend {
                    bank: Arc::clone(&bank),
                    plan,
                    cubic: None,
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
                worst_module = worst_module.max((states[i] - a[i + 4]).abs());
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
