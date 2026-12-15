// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

#![allow(clippy::cast_lossless)]

use super::ChipModel;
use super::analog_time::AnalogStep;
use super::config::DacParams;
use super::dac::build_dac_table;
use super::external_filter::ExternalFilter;
use super::filter::Filter;
pub use super::filter::FilterBehavior;
#[cfg(feature = "ekv-filter")]
use super::filter_ekv::{Filter6581Ekv, Filter8580};
use super::sid::reg;
use super::voice::Voice;
use super::wave::Syncable;

/// Runtime-selectable filter implementation.
///
/// Allows switching between the standard spline-based filter and the
/// physics-based EKV transistor model (when the `ekv-filter` feature is enabled).
#[derive(Clone)]
pub enum FilterImpl {
    /// Standard filter using spline interpolation lookup tables.
    Standard(Filter),
    /// EKV transistor model filter for accurate 6581 emulation (feature-gated).
    #[cfg(feature = "ekv-filter")]
    Ekv(Filter6581Ekv),
    /// libresidfp's physical 8580 filter (feature-gated).
    #[cfg(feature = "ekv-filter")]
    Phys8580(Filter8580),
}

/// Forwards all FilterBehavior methods to the inner filter.
macro_rules! forward_filter_method {
    ($self:ident, $method:ident $(, $arg:expr)*) => {
        match $self {
            Self::Standard(f) => f.$method($($arg),*),
            #[cfg(feature = "ekv-filter")]
            Self::Ekv(f) => f.$method($($arg),*),
            #[cfg(feature = "ekv-filter")]
            Self::Phys8580(f) => f.$method($($arg),*),
        }
    };
}

impl FilterBehavior for FilterImpl {
    #[inline]
    fn clock(&mut self, v1: i32, v2: i32, v3: i32, ext: i32) {
        forward_filter_method!(self, clock, v1, v2, v3, ext);
    }
    #[inline]
    fn output(&self) -> i32 {
        forward_filter_method!(self, output)
    }
    fn reset(&mut self) {
        forward_filter_method!(self, reset);
    }
    fn set_enabled(&mut self, enabled: bool) {
        forward_filter_method!(self, set_enabled, enabled);
    }
    fn get_enabled(&self) -> bool {
        forward_filter_method!(self, get_enabled)
    }
    fn set_filter_curve(&mut self, curve: f64) {
        forward_filter_method!(self, set_filter_curve, curve);
    }
    fn get_filter_curve(&self) -> f64 {
        forward_filter_method!(self, get_filter_curve)
    }
    fn set_filter_bias(&mut self, bias: f64) {
        forward_filter_method!(self, set_filter_bias, bias);
    }
    fn set_chip_params(&mut self, curve: f64, bias: f64, circuit: &crate::circuit::Circuit) {
        match self {
            Self::Standard(f) => f.set_chip_params(curve, bias, circuit),
            #[cfg(feature = "ekv-filter")]
            Self::Ekv(f) => f.set_chip_params(curve, bias, circuit),
            #[cfg(feature = "ekv-filter")]
            Self::Phys8580(f) => f.set_chip_params(curve, bias, circuit),
        }
    }
    fn set_circuit(&mut self, circuit: &crate::circuit::Circuit) {
        match self {
            Self::Standard(f) => FilterBehavior::set_circuit(f, circuit),
            #[cfg(feature = "ekv-filter")]
            Self::Ekv(f) => FilterBehavior::set_circuit(f, circuit),
            #[cfg(feature = "ekv-filter")]
            Self::Phys8580(f) => FilterBehavior::set_circuit(f, circuit),
        }
    }
    fn get_fc_lo(&self) -> u8 {
        forward_filter_method!(self, get_fc_lo)
    }
    fn get_fc_hi(&self) -> u8 {
        forward_filter_method!(self, get_fc_hi)
    }
    fn get_res_filt(&self) -> u8 {
        forward_filter_method!(self, get_res_filt)
    }
    fn get_mode_vol(&self) -> u8 {
        forward_filter_method!(self, get_mode_vol)
    }
    fn set_fc_lo(&mut self, value: u8) {
        forward_filter_method!(self, set_fc_lo, value);
    }
    fn set_fc_hi(&mut self, value: u8) {
        forward_filter_method!(self, set_fc_hi, value);
    }
    fn set_res_filt(&mut self, value: u8) {
        forward_filter_method!(self, set_res_filt, value);
    }
    fn set_mode_vol(&mut self, value: u8) {
        forward_filter_method!(self, set_mode_vol, value);
    }
}

/// DAC lookup tables for waveform (12-bit) and envelope (8-bit)
#[derive(Clone)]
pub struct DacTables {
    /// Waveform DAC: 4096 entries for 12-bit input
    pub wav: alloc::sync::Arc<[f32]>,
    /// Envelope DAC: 256 entries for 8-bit input
    pub env: alloc::sync::Arc<[f32]>,
}

impl DacTables {
    pub(crate) fn build(params: &DacParams) -> Self {
        Self::build_split(params, params)
    }

    pub(crate) fn build_split(wave: &DacParams, envelope: &DacParams) -> Self {
        crate::resource_audit::record(0, 1, 0);
        Self {
            wav: build_dac_table(12, wave).into(),
            env: build_dac_table(8, envelope).into(),
        }
    }
}

/// SID synthesizer: voices, filters, DACs, and mixing.
#[derive(Clone)]
pub struct Synth {
    pub(crate) ext_filter: ExternalFilter,
    /// Filter implementation (standard or EKV)
    pub(crate) filter_impl: FilterImpl,
    pub(crate) voices: [Voice; 3],
    pub(crate) ext_in: i32,
    /// DAC nonlinearity tables for accurate R-2R ladder emulation
    pub dac: DacTables,
    /// Upper bracketing waveform DAC table and linear blend weight for smooth
    /// continuous live Bit Crush (`dac_wav_blend == 0.0` uses `dac.wav` directly).
    dac_wav_hi: alloc::sync::Arc<[f32]>,
    dac_wav_blend: f32,
    /// The configured DAC (what live Bit crush returns to).
    base_dac: DacTables,
    /// Chip model for filter switching (used by ekv-filter feature)
    #[allow(dead_code)]
    chip_model: ChipModel,
    analog_step: AnalogStep,
    feedback_tap: crate::circuit::FeedbackTap,
    jack_feedback_amount: f64,
    jack_feedback_state: crate::feedback::ExtState,
    ext_pin_volts: f32,
}

// slice::rotate_left is inefficient for small arrays:
// https://github.com/rust-lang/rust/issues/89714
// Note: Cannot be const fn because it's used with &mut T which doesn't impl Copy
fn rotate3<T>([a, b, c]: [T; 3], i: usize) -> [T; 3] {
    match i {
        0 => [a, b, c],
        1 => [b, c, a],
        2 => [c, a, b],
        _ => panic!("index out of bounds"),
    }
}

impl Synth {
    pub(crate) fn inherit_dacs(&mut self, old: &mut Self, wave: bool, envelope: bool) {
        if wave {
            core::mem::swap(&mut self.dac.wav, &mut old.dac.wav);
            core::mem::swap(&mut self.dac_wav_hi, &mut old.dac_wav_hi);
            core::mem::swap(&mut self.dac_wav_blend, &mut old.dac_wav_blend);
            core::mem::swap(&mut self.base_dac.wav, &mut old.base_dac.wav);
        }
        if envelope {
            core::mem::swap(&mut self.dac.env, &mut old.dac.env);
            core::mem::swap(&mut self.base_dac.env, &mut old.base_dac.env);
        }
    }

    pub(crate) fn inherit_live_gains(&mut self, old: &Self, feedback: bool, drive: bool) {
        if feedback {
            self.jack_feedback_amount = old.jack_feedback_amount;
        }
        match (&mut self.filter_impl, &old.filter_impl) {
            #[cfg(feature = "ekv-filter")]
            (FilterImpl::Ekv(to), FilterImpl::Ekv(from)) => {
                to.inherit_live_gains(from, feedback, drive)
            }
            #[cfg(feature = "ekv-filter")]
            (FilterImpl::Phys8580(to), FilterImpl::Phys8580(from)) => {
                to.inherit_live_gains(from, feedback, drive)
            }
            _ => {
                let _ = (feedback, drive);
            }
        }
    }
    pub(crate) fn inherit_filter_state(&mut self, old: &Self) {
        self.jack_feedback_state = old.jack_feedback_state;
        self.ext_pin_volts = old.ext_pin_volts;
        match (&mut self.filter_impl, &old.filter_impl) {
            (FilterImpl::Standard(to), FilterImpl::Standard(from)) => {
                to.set_state(from.get_state())
            }
            #[cfg(feature = "ekv-filter")]
            (FilterImpl::Ekv(to), FilterImpl::Ekv(from)) => to.inherit_state(from),
            #[cfg(feature = "ekv-filter")]
            (FilterImpl::Phys8580(to), FilterImpl::Phys8580(from)) => to.inherit_state(from),
            _ => {}
        }
    }
    /// Create a synthesizer for the given chip model with default filter/DAC state.
    pub fn new(chip_model: ChipModel) -> Self {
        let dac = DacTables::build(&DacParams::for_model(chip_model));
        Self {
            ext_filter: ExternalFilter::new(chip_model),
            filter_impl: FilterImpl::Standard(Filter::new(chip_model)),
            voices: core::array::from_fn(|_| Voice::new(chip_model)),
            ext_in: 0,
            dac_wav_hi: dac.wav.clone(),
            dac_wav_blend: 0.0,
            dac: dac.clone(),
            base_dac: dac,
            chip_model,
            analog_step: AnalogStep::from_clock_hz(f64::from(super::clock::PAL)),
            feedback_tap: crate::circuit::FeedbackTap::PreBoard,
            jack_feedback_amount: 0.0,
            jack_feedback_state: crate::feedback::ExtState::default(),
            ext_pin_volts: 0.0,
        }
    }

    /// Toggles between standard and EKV transistor model filter.
    ///
    /// Returns `true` if now using EKV, `false` if using standard.
    /// Only affects 6581 chips; 8580 always uses standard filter.
    #[cfg(feature = "ekv-filter")]
    pub fn toggle_ekv_filter(&mut self) -> bool {
        let enabled = match (&self.filter_impl, self.chip_model) {
            (FilterImpl::Standard(old), ChipModel::Mos6581) => {
                let mut new_filter = Filter6581Ekv::new();
                new_filter.set_fc_lo(old.get_fc_lo());
                new_filter.set_fc_hi(old.get_fc_hi());
                new_filter.set_res_filt(old.get_res_filt());
                new_filter.set_mode_vol(old.get_mode_vol());
                self.filter_impl = FilterImpl::Ekv(new_filter);
                // Reset external filter to avoid discontinuity reaction
                self.ext_filter.reset();
                true
            }
            (FilterImpl::Ekv(old), _) => {
                let mut new_filter = Filter::new(self.chip_model);
                new_filter.set_fc_lo(old.get_fc_lo());
                new_filter.set_fc_hi(old.get_fc_hi());
                new_filter.set_res_filt(old.get_res_filt());
                new_filter.set_mode_vol(old.get_mode_vol());
                self.filter_impl = FilterImpl::Standard(new_filter);
                // Reset external filter to avoid discontinuity reaction
                self.ext_filter.reset();
                false
            }
            (FilterImpl::Standard(old), ChipModel::Mos8580) => {
                let mut new_filter = FilterImpl::Phys8580(Filter8580::new());
                Self::transfer_filter(&FilterImpl::Standard(*old), &mut new_filter);
                new_filter.set_filter_curve(old.get_filter_curve());
                self.filter_impl = new_filter;
                self.ext_filter.reset();
                true
            }
            (FilterImpl::Phys8580(old), _) => {
                let mut new_filter = FilterImpl::Standard(Filter::new(self.chip_model));
                Self::transfer_filter(&FilterImpl::Phys8580(old.clone()), &mut new_filter);
                new_filter.set_filter_curve(old.get_filter_curve());
                self.filter_impl = new_filter;
                self.ext_filter.reset();
                false
            }
        };
        self.bind_filter_time();
        let pin_dc = self.ext_filter.operating_pin_volts();
        self.set_output_operating_point(pin_dc);
        enabled
    }

    /// Returns `true` if using EKV filter.
    #[cfg(feature = "ekv-filter")]
    pub const fn is_ekv_filter_enabled(&self) -> bool {
        matches!(
            self.filter_impl,
            FilterImpl::Ekv(_) | FilterImpl::Phys8580(_)
        )
    }

    /// Mean internal-filter output over the next `cycles` cycles, computed on a
    /// throwaway copy (this synth is not advanced).
    pub(crate) fn mean_filter_output(&self, cycles: u32) -> i64 {
        crate::resource_audit::record(0, 0, u64::from(cycles));
        let mut probe = self.clone();
        let mut sum = 0i64;
        for _ in 0..cycles {
            probe.clock();
            sum += probe.filter_impl.output() as i64;
        }
        sum / cycles.max(1) as i64
    }

    /// Replace the internal filter's circuit state with the state it reaches after
    /// `cycles` cycles of the current input, run on a throwaway copy, so a freshly
    /// switched filter does not start from zero.
    pub(crate) fn warm_filter(&mut self, cycles: u32) {
        crate::resource_audit::record(0, 0, u64::from(cycles));
        let mut probe = self.clone();
        for _ in 0..cycles {
            probe.clock();
        }
        self.filter_impl = probe.filter_impl;
    }

    /// Rebuild the waveform and envelope DAC tables.
    pub(crate) fn set_dac(&mut self, params: &DacParams, envelope: &DacParams) {
        self.dac = DacTables::build_split(params, envelope);
        self.dac_wav_hi = self.dac.wav.clone();
        self.dac_wav_blend = 0.0;
        self.base_dac = self.dac.clone();
    }

    /// Live DAC tables (continuous interpolation between two bank entries), or
    /// back to the configured ones (`None`).
    pub(crate) fn set_live_dac_interpolated(&mut self, tables: Option<(&DacTables, &DacTables, f32)>) {
        match tables {
            Some((lo, hi, blend)) => {
                self.dac.wav = lo.wav.clone();
                self.dac_wav_hi = hi.wav.clone();
                self.dac_wav_blend = blend;
            }
            None => {
                self.dac.wav = self.base_dac.wav.clone();
                self.dac_wav_hi = self.base_dac.wav.clone();
                self.dac_wav_blend = 0.0;
            }
        }
        self.dac.env = self.base_dac.env.clone();
    }

    /// Live filter range in octaves (the physical filters).
    pub(crate) fn set_live_filter_range(&mut self, octaves: f64) {
        let scale = crate::math::exp(-octaves * core::f64::consts::LN_2);
        match &mut self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.set_range_scale(scale),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.set_range_scale(scale),
            _ => {}
        }
    }

    pub(crate) fn set_live_res_drive(&mut self, v: f64) {
        match &mut self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.set_live_res_drive(v),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.set_live_res_drive(v),
            _ => {}
        }
    }

    pub(crate) fn set_live_feedback(&mut self, v: f64) {
        let amt = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        if self.feedback_tap == crate::circuit::FeedbackTap::PostBoardJack {
            self.jack_feedback_amount = amt;
            if amt == 0.0 {
                self.apply_filter_ext_volts(self.ext_pin_volts);
            }
            match &mut self.filter_impl {
                #[cfg(feature = "ekv-filter")]
                FilterImpl::Ekv(f) => f.set_live_feedback(0.0),
                #[cfg(feature = "ekv-filter")]
                FilterImpl::Phys8580(f) => f.set_live_feedback(0.0),
                _ => {}
            }
        } else {
            self.jack_feedback_amount = 0.0;
            self.apply_filter_ext_volts(self.ext_pin_volts);
            match &mut self.filter_impl {
                #[cfg(feature = "ekv-filter")]
                FilterImpl::Ekv(f) => f.set_live_feedback(amt),
                #[cfg(feature = "ekv-filter")]
                FilterImpl::Phys8580(f) => f.set_live_feedback(amt),
                _ => {}
            }
        }
    }

    /// Copy filter registers from one filter implementation to another. The curve,
    /// bias and circuit are left to the caller ([`crate::Sid`]'s configure sets
    /// them in one step, so a physical filter picks up one prepared table set).
    fn transfer_filter(from: &FilterImpl, to: &mut FilterImpl) {
        to.set_fc_lo(from.get_fc_lo());
        to.set_fc_hi(from.get_fc_hi());
        to.set_res_filt(from.get_res_filt());
        to.set_mode_vol(from.get_mode_vol());
        to.set_enabled(from.get_enabled());
    }

    /// Switch chip model in place: voices keep oscillator/envelope state, the
    /// filter keeps its registers and curve (its circuit state restarts), and the
    /// external filter keeps its state and clock-dependent coefficients.
    pub(crate) fn set_chip_model(&mut self, chip_model: ChipModel) {
        for v in &mut self.voices {
            v.set_chip_model(chip_model);
        }
        let mut filter = FilterImpl::Standard(Filter::new(chip_model));
        Self::transfer_filter(&self.filter_impl, &mut filter);
        self.filter_impl = filter;
        self.ext_filter.set_chip_model(chip_model);
        self.chip_model = chip_model;
    }

    /// Select the EKV (`true`) or spline filter, keeping registers and curve.
    /// The EKV model exists only for the 6581; returns whether EKV is now active.
    pub(crate) fn set_ekv_filter(&mut self, ekv: bool) -> bool {
        #[cfg(feature = "ekv-filter")]
        {
            let want = ekv;
            if want != self.is_ekv_filter_enabled() {
                let mut filter = if want && self.chip_model == ChipModel::Mos6581 {
                    FilterImpl::Ekv(Filter6581Ekv::new())
                } else if want {
                    FilterImpl::Phys8580(Filter8580::new())
                } else {
                    FilterImpl::Standard(Filter::new(self.chip_model))
                };
                Self::transfer_filter(&self.filter_impl, &mut filter);
                self.filter_impl = filter;
            }
            self.bind_filter_time();
            want
        }
        #[cfg(not(feature = "ekv-filter"))]
        {
            let _ = ekv;
            false
        }
    }

    /// Whether both synths run the EKV filter on the same shared tables.
    pub(crate) fn shares_filter_tables_with(&self, other: &Self) -> bool {
        match (&self.filter_impl, &other.filter_impl) {
            #[cfg(feature = "ekv-filter")]
            (FilterImpl::Ekv(a), FilterImpl::Ekv(b)) => a.shares_tables_with(b),
            _ => false,
        }
    }

    /// Computed cutoff control value: spline w0, or the EKV cutoff DAC output.
    pub(crate) fn filter_cutoff_dac(&self) -> i32 {
        match &self.filter_impl {
            FilterImpl::Standard(f) => f.cutoff_w0(),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.cutoff_dac() as i32,
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.cutoff_dac(),
        }
    }

    /// Internal filter node values `[vhp, vbp, vlp, vnf]`.
    pub(crate) fn filter_nodes(&self) -> [i32; 4] {
        match &self.filter_impl {
            FilterImpl::Standard(f) => [f.vhp, f.vbp, f.vlp, f.vnf],
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.get_state(),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.nodes(),
        }
    }

    pub(crate) fn physical_filter_probe(&self) -> Option<crate::probe::PhysicalFilterProbe> {
        match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => Some(f.physical_probe()),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => Some(f.physical_probe()),
            _ => None,
        }
    }

    pub(crate) fn ext_feedback_probe(&self) -> Option<crate::feedback::ExtProbe> {
        match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => Some(f.ext_feedback_probe()),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => Some(f.ext_feedback_probe()),
            _ => None,
        }
    }
    pub(crate) fn resonance_probe(&self) -> Option<crate::feedback::ResonanceProbe> {
        match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => Some(f.resonance_probe()),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => Some(f.resonance_probe()),
            _ => None,
        }
    }

    /// Return a voice with its sync source/destination rotated for index `i`.
    pub fn syncable_voice(&self, i: usize) -> Syncable<&'_ Voice> {
        let [a, b, c] = &self.voices;
        let [main, sync_dest, sync_source] = rotate3([a, b, c], i);
        Syncable {
            main,
            sync_dest,
            sync_source,
        }
    }

    /// Return a mutable voice with its sync source/destination rotated for index `i`.
    pub fn syncable_voice_mut(&mut self, i: usize) -> Syncable<&'_ mut Voice> {
        let [a, b, c] = &mut self.voices;
        let [main, sync_dest, sync_source] = rotate3([a, b, c], i);
        Syncable {
            main,
            sync_dest,
            sync_source,
        }
    }

    /// Evolve the preceding held-input interval, then commit one digital edge.
    pub fn clock(&mut self) {
        self.clock_with_capture(|_, _, _| {});
    }

    /// Clock one digital edge, observing the actual analog solves preceding it.
    /// Each endpoint is at `part / parts` of this SID interval. Capture observes
    /// jack volts before host calibration and never clocks digital state.
    pub fn clock_with_capture(&mut self, capture: impl FnMut(u32, u32, f64)) {
        self.advance_analog_with_capture(self.analog_step, capture);
        self.clock_digital();
    }

    pub(crate) fn clock_digital(&mut self) {
        // Clock amplitude modulators.
        for i in 0..3 {
            self.voices[i].envelope.clock();
        }
        // Clock oscillators.
        for i in 0..3 {
            self.voices[i].wave.clock_accumulator();
        }
        // Latch each physical waveform bus once. Filter and inspection only read
        // these latches, so OSC3 reads cannot clock pulse/noise pipelines again.
        for i in 0..3 {
            let source_acc = self.syncable_voice(i).sync_source.wave.acc;
            self.voices[i].wave.clock_output(source_acc);
        }
        // Sync is committed at the cycle boundary, after this cycle's outputs
        // and any 6581 bus-induced MSB pulldown, matching the pinned SID clock.
        for i in 0..3 {
            self.syncable_voice_mut(i).wave().synchronize();
        }
        // The diagnostic spline model is a discrete filter, not a physical
        // capacitor network. It updates only on digital edges.
        if matches!(self.filter_impl, FilterImpl::Standard(_)) {
            self.clock_filter();
        }
    }

    pub(crate) fn advance_analog(&mut self, step: AnalogStep) {
        self.advance_analog_with_capture(step, |_, _, _| {});
    }

    fn advance_analog_with_capture(
        &mut self,
        step: AnalogStep,
        mut capture: impl FnMut(u32, u32, f64),
    ) {
        // A slow digital clock must not hide a complete board transient between
        // two observations. Evolve both filter and board at <= 1.02 us (so stock
        // PAL 1.015 us stays a single step while slow clocks like 250 kHz still
        // subdivide into 4x 1 us steps); the filter retains its stricter circuit
        // solver limit. Plain clocking uses exactly these solves too.
        const MAX_EXTERNAL_STEP_SECONDS: f64 = 1.02e-6;
        let parts = crate::math::ceil(step.seconds() / MAX_EXTERNAL_STEP_SECONDS).max(1.0) as u32;
        let step = AnalogStep::from_seconds(step.seconds() / f64::from(parts));
        self.bind_filter_interval(step);
        self.ext_filter.set_step(step);
        let dt = step.seconds();
        for part in 1..=parts {
            self.advance_analog_part(dt);
            capture(part, parts, self.output_volts());
        }
    }

    fn advance_analog_part(&mut self, dt: f64) {
        if self.feedback_tap == crate::circuit::FeedbackTap::PostBoardJack
            && self.jack_feedback_amount > 0.0
        {
            // Couple actual post-board AUDIO OUT jack voltage through the
            // finite-impedance EXT pot + 1 uF coupling network into EXT IN.
            let jack_v = self.ext_filter.output_volts();
            let amt = self.jack_feedback_amount;
            let r_branch = crate::feedback::EXT_POT_OHMS * (1.0 - amt)
                + crate::feedback::EXT_INPUT_OHMS;
            let alpha_buf = -crate::math::exp_m1(
                -dt / (crate::feedback::EXT_BUFFER_OHMS * crate::feedback::EXT_BUFFER_FARADS),
            );
            let alpha_cpl = -crate::math::exp_m1(
                -dt / (r_branch * crate::feedback::EXT_COUPLING_FARADS),
            );
            // Unconditionally stable exponential update for both RC stages.
            let buf_prev = self.jack_feedback_state.buffer_volts;
            let cpl_prev = self.jack_feedback_state.coupling_volts;
            let buf_next = buf_prev + alpha_buf * (jack_v - buf_prev);
            let buf_mid = 0.5 * (buf_prev + buf_next);
            let cpl_next = cpl_prev + alpha_cpl * (buf_mid - cpl_prev);
            self.jack_feedback_state = crate::feedback::ExtState {
                buffer_volts: buf_next,
                coupling_volts: cpl_next,
            };
            let fb_v = crate::feedback::ext_voltage(self.jack_feedback_state, amt) as f32;
            self.apply_filter_ext_volts(self.ext_pin_volts + fb_v);
        }
        if !matches!(self.filter_impl, FilterImpl::Standard(_)) {
            self.clock_filter();
        }
        let units = match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.output_units(),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.output_units(),
            FilterImpl::Standard(f) => f64::from(f.output()),
        };
        self.ext_filter.clock_units(units);
    }

    /// Convert the actual clock once and share its duration with analog blocks.
    pub(crate) fn set_analog_clock(&mut self, clock_hz: f64) {
        self.analog_step = AnalogStep::from_clock_hz(clock_hz);
        let cycle_s = self.analog_step.seconds();
        for v in &mut self.voices {
            v.wave.set_cycle_seconds(cycle_s);
        }
        // The next actual interval binds its (possibly finer) duration. Merely
        // changing the future clock must not replace the last physical solve's
        // coefficients/probe with a full digital-cycle interval.
    }

    fn bind_filter_time(&mut self) {
        self.bind_filter_interval(self.analog_step);
    }

    fn bind_filter_interval(&mut self, step: AnalogStep) {
        match &mut self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.set_step(step),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.set_step(step),
            _ => {}
        }
        let _ = step;
    }

    /// AUDIO OUT DC level and volts per unit for the board output stage.
    pub(crate) fn set_output_operating_point(&mut self, pin_dc: f64) {
        let (volts_per_unit, origin) = match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => (f.volts_per_unit(), Some(f.output_origin_volts())),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => (f.volts_per_unit(), Some(f.output_origin_volts())),
            _ => (crate::external_filter::SPLINE_VOLTS_PER_UNIT, None),
        };
        self.ext_filter.set_operating_point(pin_dc, volts_per_unit);
        if let Some(origin) = origin {
            self.ext_filter
                .set_input_reference((pin_dc - origin) / volts_per_unit);
        }
    }

    /// Initialize the board at the warmed physical filter output on cold start.
    pub(crate) fn precharge_physical_board(&mut self) -> bool {
        let units = match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.output_units(),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.output_units(),
            _ => return false,
        };
        self.ext_filter.initialize_at_input(units);
        true
    }

    pub(crate) fn applied_vdd(&self) -> Option<f64> {
        match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => Some(f.applied_vdd()),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => Some(f.applied_vdd()),
            _ => None,
        }
    }

    /// Instantaneous analog supply draw `I_dd` in Amps (physical filters; 0 for spline).
    pub(crate) fn supply_current_amps(&self) -> f64 {
        match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.supply_current_amps(),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.supply_current_amps(),
            _ => 0.0,
        }
    }

    #[cfg(feature = "ekv-filter")]
    pub(crate) fn supply_rate_envelope(&self) -> Option<(f64, f64)> {
        match &self.filter_impl {
            FilterImpl::Ekv(f) => f.supply_rate_envelope(),
            FilterImpl::Phys8580(f) => f.supply_rate_envelope(),
            _ => None,
        }
    }
    /// The physical filters' volume-amplifier output in volts (AUDIO OUT before the
    /// pin's source follower); `None` for the spline filters.
    pub fn audio_out_volts(&self) -> Option<f32> {
        match &self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => Some(f.audio_out_volts()),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => Some(f.audio_out_volts()),
            _ => None,
        }
    }

    fn apply_filter_ext_volts(&mut self, v: f32) {
        match &mut self.filter_impl {
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Ekv(f) => f.set_ext_volts(v),
            #[cfg(feature = "ekv-filter")]
            FilterImpl::Phys8580(f) => f.set_ext_volts(v),
            _ => {}
        }
    }

    /// Apply an AC voltage to the EXT IN pin (physical filters; ignored otherwise).
    pub fn set_ext_in_volts(&mut self, v: f32) {
        self.ext_pin_volts = v;
        let fb = if self.feedback_tap == crate::circuit::FeedbackTap::PostBoardJack
            && self.jack_feedback_amount > 0.0
        {
            crate::feedback::ext_voltage(self.jack_feedback_state, self.jack_feedback_amount) as f32
        } else {
            0.0
        };
        self.apply_filter_ext_volts(v + fb);
    }

    /// Apply an AC voltage from an external source with finite output impedance `source_ohms`,
    /// loaded by SID EXT IN's nominal `150 kOhm` input resistance.
    pub fn set_ext_in_volts_with_impedance(&mut self, source_volts: f32, source_ohms: f64) {
        let r_src = source_ohms.max(0.0);
        let loaded = if r_src.is_finite() {
            let r_in = crate::feedback::EXT_INPUT_OHMS;
            source_volts * (r_in / (r_in + r_src)) as f32
        } else {
            0.0
        };
        self.set_ext_in_volts(loaded);
    }

    pub(crate) fn set_feedback_tap(&mut self, tap: crate::circuit::FeedbackTap, amount: f64) {
        self.feedback_tap = tap;
        self.set_live_feedback(amount);
    }

    pub(crate) fn snapshot_jack_feedback(&self) -> [f64; 2] {
        [
            self.jack_feedback_state.buffer_volts,
            self.jack_feedback_state.coupling_volts,
        ]
    }

    pub(crate) fn restore_jack_feedback(&mut self, volts: [f64; 2]) {
        self.jack_feedback_state = crate::feedback::ExtState {
            buffer_volts: volts[0],
            coupling_volts: volts[1],
        };
    }

    /// Set the waveform-to-DAC wiring of all three voices.
    pub(crate) fn set_wave_mixer(&mut self, mixer: crate::circuit::WaveMixer) {
        for v in &mut self.voices {
            v.wave.set_mixer(mixer);
        }
    }

    /// Set the ADSR envelope circuit mode of all three voices.
    pub(crate) fn set_adsr_mode(&mut self, mode: crate::envelope::AdsrMode) {
        for v in &mut self.voices {
            v.envelope.set_mode(mode);
        }
    }

    /// Set the waveform bus leakage / latch model of all three voices.
    pub(crate) fn set_bus_leakage(&mut self, leakage: crate::wave::BusLeakage) {
        for v in &mut self.voices {
            v.wave.set_leakage(leakage);
        }
    }

    /// Enable or disable DC-balanced multiplying DAC on all three voices.
    pub(crate) fn set_dac_balanced(&mut self, balanced: bool) {
        for v in &mut self.voices {
            v.set_dac_balanced(balanced);
        }
    }

    /// Advance the complete circuit by `delta` individual SID cycles.
    /// Equivalent to repeated `clock()` calls, including waveform pipelines,
    /// changing DAC inputs and analog/board state. Zero cycles is a no-op.
    pub fn clock_delta(&mut self, delta: u32) {
        for _ in 0..delta {
            self.clock();
        }
    }

    /// Clock the internal filter once with this cycle's voice outputs.
    /// The EKV filter takes analog voice values plus envelopes (libresidfp's model);
    /// the spline filter takes the combined DAC outputs.
    fn clock_filter(&mut self) {
        let blend = self.dac_wav_blend;
        #[cfg(feature = "ekv-filter")]
        if let FilterImpl::Ekv(_) = self.filter_impl {
            let voices = if blend == 0.0 {
                [0, 1, 2].map(|i| self.syncable_voice(i).analog(&self.dac.wav, &self.dac.env))
            } else {
                [0, 1, 2].map(|i| {
                    self.syncable_voice(i).analog_blended(
                        &self.dac.wav,
                        &self.dac_wav_hi,
                        blend,
                        &self.dac.env,
                    )
                })
            };
            let ext = self.ext_in as f32 / (4096.0 * 256.0);
            if let FilterImpl::Ekv(f) = &mut self.filter_impl {
                f.clock_analog(voices, ext);
            }
            return;
        }
        #[cfg(feature = "ekv-filter")]
        if let FilterImpl::Phys8580(_) = self.filter_impl {
            let voices = if blend == 0.0 {
                [0, 1, 2].map(|i| self.syncable_voice(i).analog(&self.dac.wav, &self.dac.env))
            } else {
                [0, 1, 2].map(|i| {
                    self.syncable_voice(i).analog_blended(
                        &self.dac.wav,
                        &self.dac_wav_hi,
                        blend,
                        &self.dac.env,
                    )
                })
            };
            let ext = self.ext_in as f32 / (4096.0 * 256.0);
            if let FilterImpl::Phys8580(f) = &mut self.filter_impl {
                f.clock_analog(voices, ext);
            }
            return;
        }
        let v = if blend == 0.0 {
            [0, 1, 2].map(|i| {
                self.syncable_voice(i)
                    .output_dac(&self.dac.wav, &self.dac.env)
            })
        } else {
            [0, 1, 2].map(|i| {
                self.syncable_voice(i).output_dac_blended(
                    &self.dac.wav,
                    &self.dac_wav_hi,
                    blend,
                    &self.dac.env,
                )
            })
        };
        self.filter_impl.clock(v[0], v[1], v[2], self.ext_in);
    }

    /// Physical jack voltage, before host calibration or numeric clipping.
    pub fn output_volts(&self) -> f64 {
        self.ext_filter.output_volts()
    }

    /// Explicit diagnostic/PCM output boundary; reconstruction uses volts.
    pub fn output(&self) -> i16 {
        crate::output::pcm16(self.output_volts())
    }

    /// Reset synthesizer state (voices, filter, external filter).
    pub fn reset(&mut self) {
        self.ext_filter.reset();
        self.filter_impl.reset();
        let pin_dc = self.ext_filter.operating_pin_volts();
        self.set_output_operating_point(pin_dc);
        for i in 0..3 {
            self.voices[i].reset();
        }
        self.ext_in = 0;
        self.jack_feedback_state = crate::feedback::ExtState::default();
        self.apply_filter_ext_volts(self.ext_pin_volts);
    }

    /// Read a SID register, applying bus decay rules.
    pub fn read(&self, reg: u8, bus_value: u8) -> u8 {
        match reg {
            reg::POTX => 0xff,
            reg::POTY => 0xff,
            reg::OSC3 => self.syncable_voice(2).wave().read_osc(),
            reg::ENV3 => self.voices[2].envelope.read_env(),
            _ => bus_value,
        }
    }

    /// Write a SID register.
    pub fn write(&mut self, reg: u8, value: u8) {
        match reg {
            reg::FREQLO1 => self.voices[0].wave.set_frequency_lo(value),
            reg::FREQHI1 => self.voices[0].wave.set_frequency_hi(value),
            reg::PWLO1 => self.voices[0].wave.set_pulse_width_lo(value),
            reg::PWHI1 => self.voices[0].wave.set_pulse_width_hi(value),
            reg::CR1 => self.voices[0].set_control(value),
            reg::AD1 => self.voices[0].envelope.set_attack_decay(value),
            reg::SR1 => self.voices[0].envelope.set_sustain_release(value),
            reg::FREQLO2 => self.voices[1].wave.set_frequency_lo(value),
            reg::FREQHI2 => self.voices[1].wave.set_frequency_hi(value),
            reg::PWLO2 => self.voices[1].wave.set_pulse_width_lo(value),
            reg::PWHI2 => self.voices[1].wave.set_pulse_width_hi(value),
            reg::CR2 => self.voices[1].set_control(value),
            reg::AD2 => self.voices[1].envelope.set_attack_decay(value),
            reg::SR2 => self.voices[1].envelope.set_sustain_release(value),
            reg::FREQLO3 => self.voices[2].wave.set_frequency_lo(value),
            reg::FREQHI3 => self.voices[2].wave.set_frequency_hi(value),
            reg::PWLO3 => self.voices[2].wave.set_pulse_width_lo(value),
            reg::PWHI3 => self.voices[2].wave.set_pulse_width_hi(value),
            reg::CR3 => self.voices[2].set_control(value),
            reg::AD3 => self.voices[2].envelope.set_attack_decay(value),
            reg::SR3 => self.voices[2].envelope.set_sustain_release(value),
            reg::FCLO => self.filter_impl.set_fc_lo(value),
            reg::FCHI => self.filter_impl.set_fc_hi(value),
            reg::RESFILT => self.filter_impl.set_res_filt(value),
            reg::MODVOL => self.filter_impl.set_mode_vol(value),
            _ => {}
        }
    }
}
