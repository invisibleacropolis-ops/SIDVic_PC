// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

use super::config::{Board, ChipConfig, DacParams, FilterModel};
use super::envelope::State as EnvState;
use super::external_filter::ExternalFilter;
use super::sampler::{Sampler, SamplingMethod};
use super::synth::{FilterBehavior, Synth};
use super::{ChipModel, SamplingError};

use super::clock;

#[path = "prepared.rs"]
mod prepared;
pub use prepared::{CheckedConfig, ConfigError, PreparedConfig};

/// Default clock frequency: PAL C64 (~985 kHz)
const DEFAULT_CLOCK_FREQ: u32 = clock::PAL;
/// Default sample rate: CD quality (44.1 kHz)
const DEFAULT_SAMPLE_FREQ: u32 = 44100;
/// Bus value time-to-live in clock cycles (~8ms decay)
const BUS_VALUE_TTL: u32 = 0x2000;

pub mod reg {
    pub const FREQLO1: u8 = 0x00;
    pub const FREQHI1: u8 = 0x01;
    pub const PWLO1: u8 = 0x02;
    pub const PWHI1: u8 = 0x03;
    pub const CR1: u8 = 0x04;
    pub const AD1: u8 = 0x05;
    pub const SR1: u8 = 0x06;
    pub const FREQLO2: u8 = 0x07;
    pub const FREQHI2: u8 = 0x08;
    pub const PWLO2: u8 = 0x09;
    pub const PWHI2: u8 = 0x0a;
    pub const CR2: u8 = 0x0b;
    pub const AD2: u8 = 0x0c;
    pub const SR2: u8 = 0x0d;
    pub const FREQLO3: u8 = 0x0e;
    pub const FREQHI3: u8 = 0x0f;
    pub const PWLO3: u8 = 0x10;
    pub const PWHI3: u8 = 0x11;
    pub const CR3: u8 = 0x12;
    pub const AD3: u8 = 0x13;
    pub const SR3: u8 = 0x14;
    pub const FCLO: u8 = 0x15;
    pub const FCHI: u8 = 0x16;
    pub const RESFILT: u8 = 0x17;
    pub const MODVOL: u8 = 0x18;
    pub const POTX: u8 = 0x19;
    pub const POTY: u8 = 0x1a;
    pub const OSC3: u8 = 0x1b;
    pub const ENV3: u8 = 0x1c;
}

/// Register, envelope and waveform state, including cycle-phase latches.
/// This in-memory interface omits analog capacitor state, board and resampler
/// history. Full versioned runtime snapshots are separate work (H04).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DigitalState {
    /// All 32 SID registers ($D400-$D41F).
    pub sid_register: [u8; 32],
    /// Last value written to the data bus.
    pub bus_value: u8,
    /// Cycles until bus value decays to zero.
    pub bus_value_ttl: u32,
    /// External audio input level.
    pub ext_in: i32,
    /// Oscillator accumulators (24-bit, one per voice).
    pub accumulator: [u32; 3],
    /// Noise LFSR shift registers (23-bit, one per voice).
    pub shift_register: [u32; 3],
    /// Noise, pulse, readback and floating-bus phase latches.
    pub wave_pipeline: [crate::wave::WavePipeline; 3],
    /// Envelope generator states (0=Attack, 1=DecaySustain, 2=Release).
    pub envelope_state: [u8; 3],
    /// Current envelope output levels (0-255).
    pub envelope_counter: [u8; 3],
    /// Exponential counter values for envelope curve shaping.
    pub exponential_counter: [u8; 3],
    /// Exponential counter period for current envelope level.
    pub exponential_counter_period: [u8; 3],
    /// Flags indicating envelope is held at zero.
    pub hold_zero: [u8; 3],
    /// Rate counters for envelope timing.
    pub rate_counter: [u16; 3],
    /// Rate counter periods (from ADSR settings).
    pub rate_counter_period: [u16; 3],
}

/// Format version for [`RuntimeSnapshot`].
pub const RUNTIME_SNAPSHOT_VERSION: u32 = 1;

/// Complete versioned runtime snapshot of one [`Sid`] (`H04`): all digital
/// registers and pipeline latches plus all physical analog capacitor states
/// (integrators, resonance drive, pre-/post-board feedback, board C37/C13/C18,
/// and active live supply/range/clock state).
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSnapshot {
    /// Snapshot schema version (must equal [`RUNTIME_SNAPSHOT_VERSION`]).
    pub version: u32,
    /// Chip cycle counter at snapshot capture.
    pub cycle: u64,
    /// Complete digital registers, oscillator/noise pipelines, and envelope state.
    pub digital: DigitalState,
    /// Physical integrator capacitor voltages `[hp_vc, bp_vc]`, SI volts.
    pub filter_capacitor_volts: [f64; 2],
    /// Legacy spline filter state `[vhp, vbp, vlp, vnf]`.
    pub spline_state: [i32; 4],
    /// Fantasy resonance-drive module capacitor voltages `[coupling, output]`, V.
    pub res_drive_volts: [f64; 2],
    /// Pre-board EXT feedback capacitor voltages `[buffer, coupling]`, V.
    pub ext_feedback_volts: [f64; 2],
    /// Post-board jack feedback capacitor voltages `[buffer, coupling]`, V.
    pub jack_feedback_volts: [f64; 2],
    /// Board output stage capacitor voltages `[base_c37, cap_c13, rf_c18]`, V.
    pub board_capacitor_volts: [f64; 3],
    /// Last applied physical supply voltage `Vdd`, V (`None` for spline).
    pub applied_vdd: Option<f64>,
    /// Last applied live filter range offset, octaves.
    pub applied_range_octaves: f64,
    /// Active live clock bend ratio.
    pub live_clock: f64,
}

/// Panic with a clear message on a configuration the sampler cannot run.
fn assert_valid(cfg: &ChipConfig) {
    assert!(
        cfg.clock_freq != 0 && cfg.sample_freq != 0,
        "ChipConfig clock_freq and sample_freq must be non-zero"
    );
}

/// Warm shared fixed-time reconstruction coefficients off audio. Construction
/// pins its own resources; live clock edits never consult this cache.
#[cfg(feature = "alloc")]
pub fn prepare_reconstruction(cfg: &ChipConfig) {
    CheckedConfig::new(*cfg).expect("invalid output configuration");
    if cfg.sampling_method == SamplingMethod::Resample {
        drop(crate::sampler::prepared_kernel(cfg.sample_freq).expect("admitted output rate"));
    }
}
/// Warm physical lookup-table caches off-thread. This does not pin every resource
/// or make subsequent constructors/configuration real-time safe. Live callers
/// build an owned [`PreparedConfig`] and use [`Sid::apply_prepared`] instead.
pub fn prepare_tables(cfg: &ChipConfig) {
    CheckedConfig::validate_render(cfg).expect("invalid table configuration");
    #[cfg(feature = "ekv-filter")]
    if cfg.filter_model == FilterModel::Ekv {
        match cfg.model {
            ChipModel::Mos6581 => {
                let c = cfg.circuit.effective_6581();
                drop(crate::filter_ekv::config_6581(
                    &c,
                    cfg.filter_curve,
                    cfg.filter_bias,
                ));
                drop(crate::filter_ekv::stages_6581(&c));
            }
            ChipModel::Mos8580 => drop(crate::filter_ekv::tables_8580(&cfg.circuit.mos8580)),
        }
    }
    #[cfg(not(feature = "ekv-filter"))]
    let _ = cfg;
}

/// Lookup-table sets built so far in this process (for tests of [`prepare_tables`]).
#[doc(hidden)]
pub fn table_builds() -> usize {
    #[cfg(feature = "ekv-filter")]
    {
        crate::filter_ekv::BUILDS.load(core::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(feature = "ekv-filter"))]
    {
        0
    }
}

/// Clamp a filter curve to 0..=1; NaN keeps `previous`.
fn sanitize_curve(curve: f64, previous: f64) -> f64 {
    if curve.is_nan() {
        previous
    } else {
        curve.clamp(0.0, 1.0)
    }
}

/// MOS 6581/8580 SID chip emulator.
///
/// The SID (Sound Interface Device) is the legendary sound chip used in the
/// Commodore 64. This emulator accurately reproduces its three voices with
/// waveform generators, envelope generators, and the distinctive analog filter.
///
/// # Example
/// ```ignore
/// use sidv_core::{Sid, SidConfig, ChipModel, SamplingMethod, clock};
///
/// let config = SidConfig {
///     chip_model: ChipModel::Mos6581,
///     sampling_method: SamplingMethod::Resample,
///     clock_freq: clock::PAL,
///     sample_freq: 48_000,
/// };
/// let mut sid = Sid::from_config(config);
///
/// // Write to SID registers
/// sid.write(0x00, 0x00);  // Voice 1 frequency low
/// sid.write(0x01, 0x10);  // Voice 1 frequency high
/// sid.write(0x04, 0x11);  // Voice 1 control: gate + triangle
///
/// // Generate audio samples
/// let mut buffer = [0i16; 1024];
/// let (samples, remaining) = sid.sample(20000, &mut buffer, 1);
/// ```
#[derive(Clone)]
pub struct Sid {
    // Functional Units
    sampler: Sampler,
    // Configuration as currently applied
    config: ChipConfig,
    vdd_requested: f64,
    vdd_status: crate::SupplyStatus,
    solver_state: crate::SolverState,
    // Runtime State
    /// Cycles clocked since construction.
    cycle: u64,
    bus_value: u8,
    bus_value_ttl: u32,
    /// Live chip-knob modulation: the prepared DAC bank and supply steps, and the
    /// step in use.
    dac_bank: Option<alloc::sync::Arc<crate::live::DacBank>>,
    #[cfg(feature = "ekv-filter")]
    vdd_steps: Option<alloc::sync::Arc<crate::live::VddSteps>>,
    #[cfg(feature = "ekv-filter")]
    vdd_step: Option<usize>,
}

/// Configuration for constructing a [`Sid`].
#[cfg(all(feature = "alloc", feature = "std"))]
#[derive(Clone, Debug)]
pub struct SidConfig {
    /// SID chip model to emulate (default: MOS 6581).
    pub chip_model: ChipModel,
    /// Audio sampling method (default: `SamplingMethod::Resample`).
    pub sampling_method: SamplingMethod,
    /// SID clock frequency in Hz (default: PAL C64 clock).
    pub clock_freq: u32,
    /// Output sample rate in Hz (default: 44.1kHz).
    pub sample_freq: u32,
}

#[cfg(all(feature = "alloc", feature = "std"))]
impl Default for SidConfig {
    fn default() -> Self {
        Self {
            chip_model: ChipModel::default(),
            sampling_method: SamplingMethod::Resample,
            clock_freq: DEFAULT_CLOCK_FREQ,
            sample_freq: DEFAULT_SAMPLE_FREQ,
        }
    }
}

impl Sid {
    /// Construct a SID with default PAL clock, 44.1kHz sample rate, and fixed-time reconstruction.
    pub fn new(chip_model: ChipModel) -> Self {
        Self::from_config_defaults(
            chip_model,
            SamplingMethod::Resample,
            DEFAULT_CLOCK_FREQ,
            DEFAULT_SAMPLE_FREQ,
        )
    }

    #[inline]
    fn from_config_defaults(
        chip_model: ChipModel,
        sampling_method: SamplingMethod,
        clock_freq: u32,
        sample_freq: u32,
    ) -> Self {
        let synth = Synth::new(chip_model);
        let mut sid = Self {
            sampler: Sampler::new(synth),
            vdd_requested: match chip_model {
                ChipModel::Mos6581 => crate::circuit::Circuit6581::STOCK.vdd,
                ChipModel::Mos8580 => crate::circuit::Circuit8580::STOCK.vdd,
            },
            vdd_status: crate::SupplyStatus::Unsupported,
            solver_state: crate::SolverState::default(),
            config: ChipConfig {
                model: chip_model,
                filter_model: FilterModel::Spline,
                filter_curve: 0.5,
                filter_bias: 0.5,
                circuit: crate::circuit::Circuit::default(),
                dac: DacParams::for_model(chip_model),
                env_dac: DacParams::for_model(chip_model),
                ext_filter: Board::STOCK,
                clock_freq,
                sample_freq,
                sampling_method,
            },
            cycle: 0,
            bus_value: 0,
            bus_value_ttl: 0,
            dac_bank: None,
            #[cfg(feature = "ekv-filter")]
            vdd_steps: None,
            #[cfg(feature = "ekv-filter")]
            vdd_step: None,
        };
        sid.set_sampling_parameters(sampling_method, clock_freq, sample_freq)
            .expect("default sampling parameters are valid");
        sid
    }

    /// Build a SID instance from a configuration.
    #[cfg(all(feature = "alloc", feature = "std"))]
    /// Construct a SID from a full configuration.
    pub fn from_config(config: SidConfig) -> Self {
        Self::from_config_defaults(
            config.chip_model,
            config.sampling_method,
            config.clock_freq,
            config.sample_freq,
        )
    }

    /// Toggles between standard and EKV transistor model filter.
    ///
    /// The EKV filter uses physics-based MOS transistor modeling for more
    /// accurate 6581 filter behavior, but uses more CPU and memory (~388KB).
    /// Has no effect on 8580 chips (EKV model is 6581-specific).
    ///
    /// Returns `true` if now using EKV filter, `false` if using standard.
    #[cfg(feature = "ekv-filter")]
    pub fn toggle_ekv_filter(&mut self) -> bool {
        let ekv = self.sampler.synth.toggle_ekv_filter();
        self.config.filter_model = if ekv {
            FilterModel::Ekv
        } else {
            FilterModel::Spline
        };
        self.vdd_step = None;
        self.set_live_vdd(self.vdd_requested);
        ekv
    }

    /// Build a SID from a per-instance [`ChipConfig`].
    ///
    /// # Panics
    /// If any configured field is invalid or reconstruction exceeds its capacity.
    /// Use `try_from_chip_config` to receive an error instead.
    pub fn from_chip_config(cfg: &ChipConfig) -> Self {
        Self::try_from_chip_config(cfg).expect("invalid SID configuration")
    }

    /// Reject invalid physical fields before any table, sampler or warm-up work.
    pub fn try_from_chip_config(cfg: &ChipConfig) -> Result<Self, ConfigError> {
        CheckedConfig::validate_render(cfg)?;
        assert_valid(cfg);
        let mut sid = Self::from_config_defaults(
            cfg.model,
            cfg.sampling_method,
            cfg.clock_freq,
            cfg.sample_freq,
        );
        // Nothing has sounded yet, so there is no output to keep continuous.
        sid.configure_initial(cfg);
        sid.set_live_filter_range(0.0);
        // Cold construction explicitly starts the board at its configured
        // quiescent point; live operating-point edits preserve existing charge.
        sid.sampler.synth.ext_filter.reset();
        let scale = match cfg.model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd_scale(),
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd_scale(),
        };
        sid.sampler
            .synth
            .set_output_operating_point(ExternalFilter::pin_dc_for(cfg.model) * scale);
        // Start as a machine that has been on for a while: the physical filters
        // idle away from 0 V, and an uncharged output coupling cap would thump.
        // The diagnostic spline filter starts idle at 0 and must match `from_config`.
        let synth = &mut sid.sampler.synth;
        if cfg.filter_model == FilterModel::Ekv {
            let window =
                ((f64::from(cfg.clock_freq) * cfg.circuit.clock_bend / 20.0) as u32).max(1);
            synth.warm_filter(window);
            if !synth.precharge_physical_board() {
                let dc = synth
                    .mean_filter_output(window)
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                synth.ext_filter.shift_dc(dc);
            }
        }
        Ok(sid)
    }

    /// Offline convenience for the same owned handover used by live racks.
    /// Builds and destroys resources on this calling thread. Audio callbacks must
    /// use `PreparedConfig::build` off-thread, then `apply_prepared`, and reclaim
    /// the retired payload off-thread. Replacements use prepared idle filter
    /// state; no active-input warm-up or DC-matching simulation remains.
    /// Invalid fields panic before resource work; external callers should use
    /// `try_apply_config` for field-specific errors without changing running state.
    pub fn apply_config(&mut self, cfg: &ChipConfig) {
        self.try_apply_config(cfg).expect("invalid configuration");
    }

    /// Strict offline configuration admission; leaves this SID unchanged on error.
    pub fn try_apply_config(&mut self, cfg: &ChipConfig) -> Result<(), ConfigError> {
        let checked = CheckedConfig::new(*cfg)?;
        if *cfg == self.config {
            return Ok(());
        }
        let mut prepared = PreparedConfig::build(checked, 0);
        self.apply_prepared(&mut prepared);
        Ok(())
    }

    /// Cold construction only. Runtime edits use owned prepared handovers.
    fn configure_initial(&mut self, requested: &ChipConfig) {
        assert_valid(requested);
        let old = self.config;
        #[cfg(feature = "ekv-filter")]
        let follows_base = self.vdd_requested
            == match old.model {
                ChipModel::Mos6581 => old.circuit.mos6581.vdd,
                ChipModel::Mos8580 => old.circuit.mos8580.vdd,
            }
            || old.model != requested.model;
        let mut cfg = *requested;
        cfg.filter_curve = sanitize_curve(cfg.filter_curve, old.filter_curve);
        cfg.filter_bias = sanitize_curve(cfg.filter_bias, old.filter_bias);
        let synth = &mut self.sampler.synth;
        // A new configuration must not retain a stencil from the previous bank.
        // The Sid still owns that bank here, so clearing its filter reference
        // cannot reclaim the resources on the realtime thread.
        #[cfg(feature = "ekv-filter")]
        match &mut synth.filter_impl {
            crate::synth::FilterImpl::Ekv(f) => f.set_supply_blend(None),
            crate::synth::FilterImpl::Phys8580(f) => f.set_supply_blend(None),
            _ => {}
        }

        if cfg.model != old.model {
            synth.set_chip_model(cfg.model);
        }
        synth.set_ekv_filter(cfg.filter_model == FilterModel::Ekv);
        // A compatible bank owns its base tables even if global caches evicted
        // them while preparing other voltages. Rebind directly, without a build.
        #[cfg(feature = "ekv-filter")]
        let prepared = self
            .vdd_steps
            .as_ref()
            .filter(|s| s.compatible(&cfg))
            .and_then(|s| {
                let base = match cfg.model {
                    ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
                    ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
                };
                let i = s.nearest(base);
                ((s.steps[i].0 - base).abs() < 1e-9).then_some(&s.steps[i].1)
            });
        #[cfg(feature = "ekv-filter")]
        let rebound = match (prepared, &mut synth.filter_impl) {
            (Some(crate::live::StepTables::M6581(c, st)), crate::synth::FilterImpl::Ekv(f)) => {
                let eff = cfg.circuit.effective_6581();
                f.set_opamp_mode(cfg.circuit.opamp_mode);
                f.set_prepared_params(
                    cfg.filter_curve,
                    cfg.filter_bias,
                    &eff,
                    c,
                    st,
                );
                f.set_live_feedback(cfg.circuit.ext_feedback);
                f.set_live_res_drive(cfg.circuit.res_drive);
                true
            }
            (Some(crate::live::StepTables::M8580(t)), crate::synth::FilterImpl::Phys8580(f)) => {
                f.set_opamp_mode(cfg.circuit.opamp_mode);
                f.set_prepared(&cfg.circuit.mos8580, t);
                f.set_filter_curve(cfg.filter_curve);
                f.set_live_feedback(cfg.circuit.ext_feedback);
                f.set_live_res_drive(cfg.circuit.res_drive);
                true
            }
            _ => false,
        };
        #[cfg(not(feature = "ekv-filter"))]
        let rebound = false;
        if !rebound {
            synth
                .filter_impl
                .set_chip_params(cfg.filter_curve, cfg.filter_bias, &cfg.circuit);
        }
        synth.set_analog_clock(f64::from(cfg.clock_freq) * cfg.circuit.clock_bend);
        synth.set_wave_mixer(cfg.circuit.wave_mixer);
        synth.set_adsr_mode(cfg.circuit.adsr_mode);
        synth.set_bus_leakage(cfg.circuit.bus_leakage);
        synth.set_dac_balanced(cfg.circuit.dac_balanced);
        synth.set_feedback_tap(cfg.circuit.feedback_tap, cfg.circuit.ext_feedback);
        if cfg.dac != old.dac || cfg.env_dac != old.env_dac || cfg.model != old.model {
            synth.set_dac(&cfg.dac, &cfg.env_dac);
        }
        if cfg.ext_filter != old.ext_filter {
            synth.ext_filter.set_params(cfg.ext_filter);
        }
        // The pin's DC level follows the supply (see `Circuit6581::vdd_scale`).
        let vdd_scale = match cfg.model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd_scale(),
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd_scale(),
        };
        synth.set_output_operating_point(ExternalFilter::pin_dc_for(cfg.model) * vdd_scale);
        if (
            cfg.sampling_method,
            cfg.clock_freq,
            cfg.sample_freq,
            cfg.circuit.clock_bend,
        ) != (
            old.sampling_method,
            old.clock_freq,
            old.sample_freq,
            old.circuit.clock_bend,
        ) {
            self.config.circuit.clock_bend = cfg.circuit.clock_bend;
            self.set_sampling_parameters(cfg.sampling_method, cfg.clock_freq, cfg.sample_freq)
                .expect("validated by assert_valid");
        }
        self.config = cfg;
        // Configuration rebinds base tables: invalidate the selected-step cache
        // and retry a live request even when its offset did not change.
        #[cfg(feature = "ekv-filter")]
        {
            self.vdd_step = None;
            let target = if follows_base {
                match cfg.model {
                    ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
                    ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
                }
            } else {
                self.vdd_requested
            };
            self.set_live_vdd(target);
        }
    }

    // ---- live chip knobs (modulation): cheap, no table builds

    /// Filter range, live: every cutoff `octaves` higher (physical filters).
    pub fn set_live_filter_range(&mut self, octaves: f64) {
        use crate::SolverStatus;
        if !octaves.is_finite() {
            self.solver_state.status = SolverStatus::InvalidRequest;
            return;
        }
        self.solver_state.requested_range_octaves = octaves;
        let scale = crate::math::exp(-octaves * core::f64::consts::LN_2);
        if !scale.is_finite() || scale <= 0.0 {
            self.solver_state.status = SolverStatus::InvalidRequest;
            return;
        }
        let rate =
            crate::solver::required_rate(&self.config, scale, self.sampler.synth.applied_vdd());
        #[cfg(feature = "ekv-filter")]
        let rate = if let Some((highest, weight)) = self.sampler.synth.supply_rate_envelope() {
            crate::solver::required_rate(&self.config, scale, Some(highest)) * weight
        } else {
            rate
        };
        self.solver_state.requested_substeps_per_second = rate;
        if self.config.filter_model != FilterModel::Ekv {
            self.solver_state.status = SolverStatus::Unsupported;
        } else if !rate.is_finite() || rate > crate::solver::LIVE_SUBSTEPS_PER_SECOND {
            self.solver_state.status = SolverStatus::CapacityExceeded;
        } else {
            self.sampler.synth.set_live_filter_range(octaves);
            self.solver_state.applied_range_octaves = octaves;
            self.solver_state.status = SolverStatus::Applied;
        }
    }

    /// Last physical range request and its explicit admission result.
    pub const fn solver_state(&self) -> crate::SolverState {
        self.solver_state
    }

    /// Res boost, live (`circuit.res_drive`).
    pub fn set_live_res_drive(&mut self, v: f64) {
        self.sampler.synth.set_live_res_drive(v);
    }

    /// Feedback mod, live (`circuit.ext_feedback`).
    pub fn set_live_ext_feedback(&mut self, v: f64) {
        self.sampler.synth.set_live_feedback(v);
    }

    /// Wave stack, live (`circuit.wave_mixer`).
    pub fn set_live_wave_mixer(&mut self, m: crate::circuit::WaveMixer) {
        self.sampler.synth.set_wave_mixer(m);
    }

    /// The DAC bank live Bit crush picks from (build it off the audio thread).
    pub fn set_dac_bank(&mut self, bank: alloc::sync::Arc<crate::live::DacBank>) {
        self.dac_bank = Some(bank);
    }

    /// Bit crush, live: smoothly interpolates the bank's tables at `ratio`, or
    /// returns to the configured DAC (`None`, or no bank for this model).
    pub fn set_live_dac_ratio(&mut self, ratio: Option<f64>) {
        let tables = match (&self.dac_bank, ratio) {
            (Some(b), Some(r)) if b.model() == self.config.model && r.is_finite() => {
                Some(b.interpolated(r))
            }
            _ => None,
        };
        self.sampler.synth.set_live_dac_interpolated(tables);
    }

    /// The supply steps live Voltage picks from (prepare them off the audio thread).
    #[cfg(feature = "ekv-filter")]
    pub fn set_vdd_steps(&mut self, steps: alloc::sync::Arc<crate::live::VddSteps>) {
        drop(self.replace_vdd_steps(steps));
    }

    /// Install a bank, returning its previous owner for off-thread reclamation.
    #[cfg(feature = "ekv-filter")]
    pub fn replace_vdd_steps(
        &mut self,
        steps: alloc::sync::Arc<crate::live::VddSteps>,
    ) -> Option<alloc::sync::Arc<crate::live::VddSteps>> {
        let retired = self.vdd_steps.replace(steps);
        self.vdd_step = None;
        self.set_live_vdd(self.vdd_requested);
        retired
    }

    /// Voltage, live: the prepared step nearest `volts`; without prepared steps for
    /// this configuration the chip holds its supply. Continuous supply remains
    /// under development until its realtime cost meets the supported contract.
    #[cfg(feature = "ekv-filter")]
    pub fn set_live_vdd(&mut self, volts: f64) -> crate::SupplyStatus {
        use crate::SupplyStatus;
        use crate::live::StepTables;
        if !volts.is_finite() {
            self.vdd_status = SupplyStatus::InvalidRequest;
            return self.vdd_status;
        }
        self.vdd_requested = volts;
        let Some(applied) = self.sampler.synth.applied_vdd() else {
            self.vdd_status = SupplyStatus::Unsupported;
            return self.vdd_status;
        };
        let c = &self.config;
        // Fantasy analytic op-amp mode solves continuous supply physics directly
        // without stepped `VddSteps` table banks, table builds, or RAM overhead.
        if c.circuit.opamp_mode == crate::supply_device::OpAmpMode::Fantasy {
            let (lo, hi) = match c.model {
                ChipModel::Mos6581 => (3.0_f64.max(c.circuit.mos6581.vth + 0.5), 30.0),
                ChipModel::Mos8580 => (2.5_f64.max(c.circuit.mos8580.vth + 0.5), 24.0),
            };
            if !(lo..=hi).contains(&volts) {
                self.vdd_status = SupplyStatus::OutOfRange;
                return self.vdd_status;
            }
            if (volts - applied).abs() < 1e-12 {
                self.vdd_status = SupplyStatus::Applied;
                return self.vdd_status;
            }
            let range_scale =
                crate::math::exp(-self.solver_state.applied_range_octaves * core::f64::consts::LN_2);
            if crate::solver::required_rate(c, range_scale, Some(volts))
                > crate::solver::LIVE_SUBSTEPS_PER_SECOND
            {
                self.vdd_status = SupplyStatus::CapacityExceeded;
                return self.vdd_status;
            }
            let synth = &mut self.sampler.synth;
            let scale = match &mut synth.filter_impl {
                crate::synth::FilterImpl::Ekv(f) => {
                    f.set_live_vdd_continuous(volts);
                    volts / crate::circuit::Circuit6581::STOCK.vdd
                }
                crate::synth::FilterImpl::Phys8580(f) => {
                    f.set_live_vdd_continuous(volts);
                    volts / crate::circuit::Circuit8580::STOCK.vdd
                }
                _ => {
                    self.vdd_status = SupplyStatus::Unsupported;
                    return self.vdd_status;
                }
            };
            synth.set_output_operating_point(ExternalFilter::pin_dc_for(c.model) * scale);
            self.vdd_step = None;
            self.vdd_status = SupplyStatus::Applied;
            return self.vdd_status;
        }
        let base = match c.model {
            ChipModel::Mos6581 => c.circuit.mos6581.vdd,
            ChipModel::Mos8580 => c.circuit.mos8580.vdd,
        };
        if volts == base && applied == base {
            self.vdd_status = SupplyStatus::Applied;
            return self.vdd_status;
        }
        let Some(steps) = self.vdd_steps.as_ref().filter(|s| s.compatible(c)) else {
            self.vdd_status = SupplyStatus::Pending;
            return self.vdd_status;
        };
        if !steps.covers(volts) {
            self.vdd_status = SupplyStatus::OutOfRange;
            return self.vdd_status;
        }
        let i = steps.nearest(volts);
        if self.vdd_step == Some(i) {
            self.vdd_status = SupplyStatus::Applied;
            return self.vdd_status;
        }
        let (v, tables) = &steps.steps[i];
        let range_scale =
            crate::math::exp(-self.solver_state.applied_range_octaves * core::f64::consts::LN_2);
        if crate::solver::required_rate(c, range_scale, Some(*v))
            > crate::solver::LIVE_SUBSTEPS_PER_SECOND
        {
            self.vdd_status = SupplyStatus::CapacityExceeded;
            return self.vdd_status;
        }
        let mut circuit = c.circuit;
        let synth = &mut self.sampler.synth;
        let scale = match (tables, &mut synth.filter_impl) {
            (StepTables::M6581(config, stages), crate::synth::FilterImpl::Ekv(f)) => {
                circuit.mos6581.vdd = *v;
                let eff = circuit.effective_6581();
                f.set_supply_blend(None);
                f.set_prepared(&eff, config, stages);
                eff.vdd_scale()
            }
            (StepTables::M8580(t), crate::synth::FilterImpl::Phys8580(f)) => {
                circuit.mos8580.vdd = *v;
                f.set_supply_blend(None);
                f.set_prepared(&circuit.mos8580, t);
                circuit.mos8580.vdd_scale()
            }
            _ => {
                self.vdd_status = SupplyStatus::Unsupported;
                return self.vdd_status;
            }
        };
        synth.set_output_operating_point(ExternalFilter::pin_dc_for(c.model) * scale);
        self.vdd_step = Some(i);
        self.vdd_status = SupplyStatus::Applied;
        self.vdd_status
    }
    /// Explicit developer-only access to the candidate continuous-supply solver.
    /// This bypasses live admission and is not a realtime or calibrated mode.
    #[cfg(all(feature = "experimental-supply", feature = "ekv-filter"))]
    pub fn experimental_blended_supply(
        &mut self,
        volts: f64,
        substeps: u32,
    ) -> crate::SupplyStatus {
        use crate::SupplyStatus;
        use crate::live::{StepTables, SupplyBlend};
        if !volts.is_finite() || !(1..=64).contains(&substeps) {
            return SupplyStatus::InvalidRequest;
        }
        let Some(bank) = self
            .vdd_steps
            .as_ref()
            .filter(|b| b.compatible(&self.config))
        else {
            return SupplyStatus::Pending;
        };
        let Some(plan) = bank.interpolation_plan(volts) else {
            return SupplyStatus::OutOfRange;
        };
        let cubic = if self.config.model == ChipModel::Mos8580 {
            let Some(p) = bank.cubic_interpolation_plan(volts) else {
                return SupplyStatus::OutOfRange;
            };
            Some(p)
        } else {
            None
        };
        let blend = SupplyBlend {
            bank: alloc::sync::Arc::clone(bank),
            plan,
            cubic,
        };
        let mut circuit = self.config.circuit;
        let synth = &mut self.sampler.synth;
        let scale = match (&bank.steps[plan.indices[1]].1, &mut synth.filter_impl) {
            (StepTables::M6581(config, stages), crate::synth::FilterImpl::Ekv(f)) => {
                circuit.mos6581.vdd = volts;
                f.set_supply_blend(Some(blend));
                f.set_prepared(&circuit.mos6581, config, stages);
                f.set_experimental_substeps(substeps);
                circuit.mos6581.vdd_scale()
            }
            (StepTables::M8580(tables), crate::synth::FilterImpl::Phys8580(f)) => {
                circuit.mos8580.vdd = volts;
                f.set_supply_blend(Some(blend));
                f.set_prepared(&circuit.mos8580, tables);
                f.set_experimental_substeps(substeps);
                circuit.mos8580.vdd_scale()
            }
            _ => return SupplyStatus::Unsupported,
        };
        synth.set_output_operating_point(ExternalFilter::pin_dc_for(self.config.model) * scale);
        self.vdd_requested = volts;
        self.vdd_step = Some(plan.indices[1]);
        self.vdd_status = SupplyStatus::Applied;
        self.vdd_status
    }
    /// Actual model supply and the last request; this does not advance the chip.
    pub fn supply_state(&self) -> crate::SupplyState {
        let applied = self.sampler.synth.applied_vdd();
        let stock = match self.config.model {
            ChipModel::Mos6581 => crate::circuit::Circuit6581::STOCK.vdd,
            ChipModel::Mos8580 => crate::circuit::Circuit8580::STOCK.vdd,
        };
        crate::SupplyState {
            requested_volts: self.vdd_requested,
            applied_volts: applied,
            evidence: match applied {
                None => crate::SupplyEvidence::Unavailable,
                Some(v) if (v - stock).abs() < 1e-9 => crate::SupplyEvidence::StockModel,
                Some(_) => crate::SupplyEvidence::Extrapolated,
            },
            status: self.vdd_status,
            prepared: {
                #[cfg(feature = "ekv-filter")]
                {
                    (self.config.filter_model == FilterModel::Ekv
                        && self.config.circuit.opamp_mode
                            == crate::supply_device::OpAmpMode::Fantasy)
                        || self
                            .vdd_steps
                            .as_ref()
                            .is_some_and(|s| s.compatible(&self.config))
                }
                #[cfg(not(feature = "ekv-filter"))]
                {
                    false
                }
            },
        }
    }

    /// Instantaneous analog supply current `I_dd` drawn by this SID, in Amps.
    pub fn supply_current_amps(&self) -> f64 {
        self.sampler.synth.supply_current_amps()
    }

    /// An installed bank supports the proposed configuration, its exact base,
    /// and the current live request without looking up or building other tables.
    #[cfg(feature = "ekv-filter")]
    pub fn has_vdd_steps_for(&self, cfg: &ChipConfig) -> bool {
        if cfg.filter_model == FilterModel::Ekv
            && cfg.circuit.opamp_mode == crate::supply_device::OpAmpMode::Fantasy
        {
            return true;
        }
        let base = match cfg.model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        self.vdd_steps
            .as_ref()
            .is_some_and(|s| s.compatible(cfg) && s.contains(base) && s.covers(self.vdd_requested))
    }

    /// The configuration currently applied to this chip.
    pub const fn chip_config(&self) -> &ChipConfig {
        &self.config
    }

    /// Returns `true` if currently using the EKV transistor model filter.
    #[cfg(feature = "ekv-filter")]
    pub const fn is_ekv_filter_enabled(&self) -> bool {
        self.sampler.synth.is_ekv_filter_enabled()
    }

    /// Set sampling parameters for audio output.
    ///
    /// Run the chip at `bend` x the bus clock from now on (the clock pot, clock
    /// modulation), keeping the output sample rate: pitch, envelopes and noise follow
    /// the clock, the analog filter and output stage keep their response in Hz.
    /// Reconstruction is prepared at construction. Live edits allocate nothing;
    /// 1/128x .. 8x the base. `circuit.clock_bend` is the initial ratio.
    pub fn set_live_clock(&mut self, bend: f64) {
        if !bend.is_finite() {
            return;
        }
        let bend = bend.clamp(1.0 / 128.0, 8.0);
        // The chip's configuration follows, so a later reconfigure keeps the clock.
        self.config.circuit.clock_bend = bend;
        self.sampler.set_live_ratio(bend);
        let clock_hz = f64::from(self.config.clock_freq) * bend;
        self.sampler.synth.set_analog_clock(clock_hz);
    }

    /// The chip clock as a multiple of the bus clock (live).
    pub fn live_clock(&self) -> f64 {
        self.sampler.live_ratio()
    }

    /// # Errors
    /// Returns `SamplingError::ZeroClockFreq` if `clock_freq` is zero.
    /// Returns `SamplingError::ZeroSampleFreq` if `sample_freq` is zero.
    pub fn set_sampling_parameters(
        &mut self,
        method: SamplingMethod,
        clock_freq: u32,
        sample_freq: u32,
    ) -> Result<(), SamplingError> {
        // The sampler is set up for the bus clock; the chip then runs at the bus
        // clock times the clock bend. Reconstruction keeps its fixed time grid.
        self.sampler
            .set_parameters(method, clock_freq, sample_freq)?;
        self.config.sampling_method = method;
        self.config.clock_freq = clock_freq;
        let bend = self.config.circuit.clock_bend;
        self.set_live_clock(bend);
        self.config.sample_freq = sample_freq;
        Ok(())
    }

    /// Cycles clocked since construction (all clocking paths).
    pub const fn cycle(&self) -> u64 {
        self.cycle
    }

    /// Age the data-bus value by `cycles`; it decays to 0 when its TTL runs out.
    const fn age_bus(&mut self, cycles: u32) {
        if self.bus_value_ttl > 0 {
            if self.bus_value_ttl <= cycles {
                self.bus_value_ttl = 0;
                self.bus_value = 0;
            } else {
                self.bus_value_ttl -= cycles;
            }
        }
    }

    /// Apply an AC voltage (volts, on top of the pin's bias) to EXT IN; physical
    /// filters only. The datasheets allow up to 3 V p-p.
    pub fn set_ext_in_volts(&mut self, v: f32) {
        self.sampler.synth.set_ext_in_volts(v);
    }

    /// The physical filters' volume-amplifier output in volts, which drives the
    /// AUDIO OUT pin; `None` with a spline filter.
    pub fn audio_out_volts(&self) -> Option<f32> {
        self.sampler.synth.audio_out_volts()
    }

    pub(crate) const fn synth(&self) -> &Synth {
        &self.sampler.synth
    }

    /// Advance the SID by one clock cycle.
    pub fn clock(&mut self) {
        self.clock_with_capture(|_, _, _| {});
    }

    /// Advance one SID cycle and observe each actual analog subinterval endpoint
    /// before its digital edge. Coordinates `part / parts` span this cycle;
    /// volts are physical jack volts. This does not create host output frames.
    pub fn clock_with_capture(&mut self, capture: impl FnMut(u32, u32, f64)) {
        self.cycle += 1;
        // Age bus value.
        if self.bus_value_ttl > 0 {
            self.bus_value_ttl -= 1;
            if self.bus_value_ttl == 0 {
                self.bus_value = 0;
            }
        }
        // Clock synthesizer.
        self.sampler.synth.clock_with_capture(capture);
    }

    /// Advance the SID by `delta` cycles.
    pub fn clock_delta(&mut self, delta: u32) {
        self.cycle += delta as u64;
        // Age bus value.
        if self.bus_value_ttl >= delta {
            self.bus_value_ttl -= delta;
        } else {
            self.bus_value_ttl = 0;
        }
        if self.bus_value_ttl == 0 {
            self.bus_value = 0;
        }
        // Clock synthesizer.
        self.sampler.synth.clock_delta(delta);
    }

    /// Enable or disable the external output filter (C64 audio stage).
    ///
    /// The component-based board models the base RC, reduced emitter follower
    /// and loaded coupling capacitor. Stock corners are about 15.9 kHz / 4.06 Hz
    /// with the current mid-band RF-load reduction. Enabled by default;
    /// disabling is a diagnostic pin-signal bypass, not a legacy sound mode.
    pub const fn set_external_filter_enabled(&mut self, enabled: bool) {
        self.sampler.synth.ext_filter.set_enabled(enabled);
    }

    /// Enable or disable the internal SID filter.
    ///
    /// The internal filter is the characteristic multimode filter of the SID chip.
    /// Disabling bypasses all filter processing. Enabled by default.
    pub fn set_filter_enabled(&mut self, enabled: bool) {
        self.sampler.synth.filter_impl.set_enabled(enabled);
    }

    /// Whether both chips run the EKV filter on the same shared lookup tables.
    pub fn shares_filter_tables_with(&self, other: &Self) -> bool {
        self.sampler
            .synth
            .shares_filter_tables_with(&other.sampler.synth)
    }

    /// Whether the internal filter is enabled (not bypassed).
    pub fn is_filter_enabled(&self) -> bool {
        self.sampler.synth.filter_impl.get_enabled()
    }

    /// Set filter curve parameter for tuning to match specific SID chips.
    ///
    /// Range: 0.0 (dark/low frequencies) to 1.0 (bright/high frequencies)
    /// Default: 0.5
    /// Values outside 0..=1 are clamped; NaN is ignored.
    pub fn set_filter_curve(&mut self, curve: f64) {
        let curve = sanitize_curve(curve, self.config.filter_curve);
        self.sampler.synth.filter_impl.set_filter_curve(curve);
        self.config.filter_curve = curve;
    }

    /// Get current filter curve parameter.
    pub fn get_filter_curve(&self) -> f64 {
        self.sampler.synth.filter_impl.get_filter_curve()
    }

    /// Feed an external audio input sample.
    pub const fn input(&mut self, sample: i32) {
        // Voice outputs are 20 bits. Scale up to match three voices in order
        // to facilitate simulation of the MOS8580 "digi boost" hardware hack.
        self.sampler.synth.ext_in = (sample << 4) * 3;
    }

    /// Current mixed audio sample (16-bit).
    pub fn output(&self) -> i16 {
        self.sampler.synth.output()
    }

    /// Unquantized jack volts. Use this or a f64 sampling destination internally.
    pub fn output_volts(&self) -> f64 {
        self.sampler.synth.output_volts()
    }

    /// Apply an external AC source voltage to EXT IN through a finite source
    /// impedance `source_ohms` (loaded by EXT IN's nominal `150 kOhm` input).
    pub fn set_ext_in_volts_with_impedance(&mut self, source_volts: f32, source_ohms: f64) {
        self.sampler
            .synth
            .set_ext_in_volts_with_impedance(source_volts, source_ohms);
    }

    /// Last board emitter-node KCL residual in Amps (for `FullC64` verification).
    pub fn board_kcl_residual_amps(&self) -> f64 {
        self.sampler.synth.ext_filter.board_kcl_residual_amps()
    }

    /// Bounded output diagnostics, before explicit destination conversion.
    pub fn output_diagnostics(&self) -> crate::output::OutputDiagnostics {
        self.sampler.diagnostics
    }

    /// Reset all internal SID state.
    pub fn reset(&mut self) {
        self.sampler.reset();
        self.bus_value = 0;
        self.bus_value_ttl = 0;
    }

    /// Sample up to `delta` chip cycles. Returns (frames written, cycles remaining).
    /// Uses a fixed physical-time source grid and rational digital-cycle times.
    /// Only complete interleaved frames
    /// are written, in lane zero. Zero stride or insufficient space is a no-op.
    /// At clocks below the host rate, frames may be written without consuming a
    /// cycle. A `sample(0, ...)` call drains frames due at the current cycle;
    /// keep draining until the output buffer no longer fills before stopping.
    ///
    /// The example below shows how to clock the SID a specified amount of cycles
    /// while producing audio output:
    /// ``` ignore,
    /// let mut buffer = [0i16; 8192];
    /// while delta > 0 {
    ///     let (samples, next_delta) = self.resid.sample(delta, &mut buffer[..], 1);
    ///     let mut output = self.sound_buffer.lock().unwrap();
    ///     for i in 0..samples {
    ///         output.write(buffer[i]);
    ///     }
    ///     delta = next_delta;
    /// }
    /// ```
    pub fn sample<T: crate::output::OutputSample>(
        &mut self,
        delta: u32,
        buffer: &mut [T],
        interleave: usize,
    ) -> (usize, u32) {
        let (n, rest) = self.sampler.clock(delta, buffer, interleave);
        let consumed = delta - rest;
        self.cycle += consumed as u64;
        self.age_bus(consumed);
        (n, rest)
    }

    /// Evolve a held digital input for an explicit physical interval, without
    /// clocking oscillators, envelopes or the register bus. Returns false for
    /// nonfinite/negative intervals or intervals exceeding 1 ms. Zero is a no-op.
    /// A machine scheduler must subdivide longer holds on its canonical grid.
    pub fn advance_analog_seconds(&mut self, seconds: f64) -> bool {
        if !seconds.is_finite() || !(0.0..=0.001).contains(&seconds) {
            return false;
        }
        if seconds > 0.0 {
            self.sampler
                .synth
                .advance_analog(crate::analog_time::AnalogStep::from_seconds(seconds));
        }
        true
    }

    /// Commit one digital SID edge after a machine-owned physical interval.
    /// No analog time or reconstruction history is advanced by this operation.
    pub fn clock_digital_edge(&mut self) {
        self.cycle += 1;
        self.age_bus(1);
        self.sampler.synth.clock_digital();
    }

    /// Observe an externally reconstructed physical voltage in the same bounded
    /// output diagnostics used by direct SID sampling. Does not advance time.
    pub fn observe_output_voltage(&mut self, volts: f64) {
        crate::output::emit::<f64>(&mut self.sampler.diagnostics, volts);
    }

    /// Fill the provided buffer with up to `buffer.len() / interleave` samples.
    ///
    /// This helper produces audio frames without requiring the caller to
    /// compute SID clock deltas; it advances the chip as needed to fill the
    /// buffer and returns the number of frames written.
    ///
    /// Internally uses a large delta, so callers should interleave regular
    /// calls (e.g., once per audio callback) instead of relying on one huge
    /// invocation.
    pub fn sample_frames<T: crate::output::OutputSample>(
        &mut self,
        buffer: &mut [T],
        interleave: usize,
    ) -> usize {
        if interleave == 0 {
            return 0;
        }
        let frames = buffer.len() / interleave;
        if frames == 0 {
            return 0;
        }
        let (written, _remaining) = self.sample(u32::MAX, buffer, interleave);
        written
    }

    // -- Device I/O

    /// Read a SID register (applies bus decay).
    pub fn read(&self, reg: u8) -> u8 {
        self.sampler.synth.read(reg, self.bus_value)
    }

    /// Write a SID register.
    pub fn write(&mut self, reg: u8, value: u8) {
        self.bus_value = value;
        self.bus_value_ttl = BUS_VALUE_TTL;
        self.sampler.synth.write(reg, value);
    }

    // -- State

    /// Snapshot registers and digital generator state, including waveform latches.
    pub fn read_digital_state(&self) -> DigitalState {
        let mut state = DigitalState {
            sid_register: [0; 32],
            bus_value: 0,
            bus_value_ttl: 0,
            ext_in: 0,
            accumulator: [0; 3],
            shift_register: [0; 3],
            wave_pipeline: [crate::wave::WavePipeline::default(); 3],
            envelope_state: [0; 3],
            envelope_counter: [0; 3],
            exponential_counter: [0; 3],
            exponential_counter_period: [0; 3],
            hold_zero: [0; 3],
            rate_counter: [0; 3],
            rate_counter_period: [0; 3],
        };
        for i in 0..3 {
            let j = i * 7;
            let wave = &self.sampler.synth.voices[i].wave;
            let envelope = &self.sampler.synth.voices[i].envelope;
            state.sid_register[j] = wave.get_frequency_lo();
            state.sid_register[j + 1] = wave.get_frequency_hi();
            state.sid_register[j + 2] = wave.get_pulse_width_lo();
            state.sid_register[j + 3] = wave.get_pulse_width_hi();
            state.sid_register[j + 4] = wave.get_control() | envelope.get_control();
            state.sid_register[j + 5] = envelope.get_attack_decay();
            state.sid_register[j + 6] = envelope.get_sustain_release();
        }
        let filter = &self.sampler.synth.filter_impl;
        state.sid_register[0x15] = filter.get_fc_lo();
        state.sid_register[0x16] = filter.get_fc_hi();
        state.sid_register[0x17] = filter.get_res_filt();
        state.sid_register[0x18] = filter.get_mode_vol();
        for i in 0x19..0x1d {
            state.sid_register[i] = self.read(i as u8);
        }
        for i in 0x1d..0x20 {
            state.sid_register[i] = 0;
        }
        state.bus_value = self.bus_value;
        state.bus_value_ttl = self.bus_value_ttl;
        state.ext_in = self.sampler.synth.ext_in;
        for i in 0..3 {
            let wave = &self.sampler.synth.voices[i].wave;
            let envelope = &self.sampler.synth.voices[i].envelope;
            state.accumulator[i] = wave.get_acc();
            state.shift_register[i] = wave.get_shift();
            state.wave_pipeline[i] = wave.pipeline_state();
            state.envelope_state[i] = envelope.state as u8;
            state.envelope_counter[i] = envelope.envelope_counter;
            state.exponential_counter[i] = envelope.exponential_counter;
            state.exponential_counter_period[i] = envelope.exponential_counter_period;
            state.hold_zero[i] = if envelope.hold_zero { 1 } else { 0 };
            state.rate_counter[i] = envelope.rate_counter;
            state.rate_counter_period[i] = envelope.rate_counter_period;
        }
        state
    }

    /// Restore registers and digital generators; analog/resampler history is unchanged.
    pub fn write_digital_state(&mut self, state: &DigitalState) {
        for i in 0..0x19 {
            self.write(i, state.sid_register[i as usize]);
        }
        self.bus_value = state.bus_value;
        self.bus_value_ttl = state.bus_value_ttl;
        self.sampler.synth.ext_in = state.ext_in;
        for i in 0..3 {
            let envelope = &mut self.sampler.synth.voices[i].envelope;
            self.sampler.synth.voices[i].wave.acc = state.accumulator[i];
            self.sampler.synth.voices[i].wave.shift = state.shift_register[i];
            self.sampler.synth.voices[i]
                .wave
                .restore_pipeline(state.wave_pipeline[i]);
            envelope.state = match state.envelope_state[i] {
                0 => EnvState::Attack,
                1 => EnvState::DecaySustain,
                2 => EnvState::Release,
                _ => EnvState::Release, // Default to Release for invalid states
            };
            envelope.envelope_counter = state.envelope_counter[i];
            envelope.exponential_counter = state.exponential_counter[i];
            envelope.exponential_counter_period = state.exponential_counter_period[i];
            envelope.hold_zero = state.hold_zero[i] != 0;
            envelope.rate_counter = state.rate_counter[i];
            envelope.rate_counter_period = state.rate_counter_period[i];
        }
    }

    /// Capture a complete versioned runtime snapshot of both digital pipeline
    /// latches and all physical analog capacitor voltages (`H04`).
    pub fn read_runtime_snapshot(&self) -> RuntimeSnapshot {
        let (filter_capacitor_volts, res_drive_volts, ext_feedback_volts, spline_state) =
            match &self.sampler.synth.filter_impl {
                #[cfg(feature = "ekv-filter")]
                crate::synth::FilterImpl::Ekv(f) => {
                    let (c, r, fb) = f.snapshot_analog();
                    (c, r, fb, [0; 4])
                }
                #[cfg(feature = "ekv-filter")]
                crate::synth::FilterImpl::Phys8580(f) => {
                    let (c, r, fb) = f.snapshot_analog();
                    (c, r, fb, [0; 4])
                }
                crate::synth::FilterImpl::Standard(f) => {
                    ([0.0; 2], [0.0; 2], [0.0; 2], f.get_state())
                }
            };
        RuntimeSnapshot {
            version: RUNTIME_SNAPSHOT_VERSION,
            cycle: self.cycle,
            digital: self.read_digital_state(),
            filter_capacitor_volts,
            spline_state,
            res_drive_volts,
            ext_feedback_volts,
            jack_feedback_volts: self.sampler.synth.snapshot_jack_feedback(),
            board_capacitor_volts: self.sampler.synth.ext_filter.snapshot_volts(),
            applied_vdd: self.sampler.synth.applied_vdd(),
            applied_range_octaves: self.solver_state.applied_range_octaves,
            live_clock: self.live_clock(),
        }
    }

    /// Restore a complete versioned runtime snapshot (`H04`), rejecting
    /// incompatible versions or non-finite capacitor voltages before mutating state.
    pub fn write_runtime_snapshot(&mut self, snap: &RuntimeSnapshot) -> Result<(), ConfigError> {
        if snap.version != RUNTIME_SNAPSHOT_VERSION {
            return Err(ConfigError {
                field: "snapshot.version",
            });
        }
        let all_finite = snap.filter_capacitor_volts.iter().all(|v| v.is_finite())
            && snap.res_drive_volts.iter().all(|v| v.is_finite())
            && snap.ext_feedback_volts.iter().all(|v| v.is_finite())
            && snap.jack_feedback_volts.iter().all(|v| v.is_finite())
            && snap.board_capacitor_volts.iter().all(|v| v.is_finite())
            && snap.applied_range_octaves.is_finite()
            && snap.live_clock.is_finite()
            && snap.live_clock > 0.0
            && snap.applied_vdd.is_none_or(f64::is_finite);
        if !all_finite {
            return Err(ConfigError {
                field: "snapshot.analog_state",
            });
        }
        self.write_digital_state(&snap.digital);
        self.cycle = snap.cycle;
        self.set_live_clock(snap.live_clock);
        self.set_live_filter_range(snap.applied_range_octaves);
        #[cfg(feature = "ekv-filter")]
        if let Some(vdd) = snap.applied_vdd {
            self.set_live_vdd(vdd);
        }
        match &mut self.sampler.synth.filter_impl {
            #[cfg(feature = "ekv-filter")]
            crate::synth::FilterImpl::Ekv(f) => f.restore_analog(
                snap.filter_capacitor_volts,
                snap.res_drive_volts,
                snap.ext_feedback_volts,
            ),
            #[cfg(feature = "ekv-filter")]
            crate::synth::FilterImpl::Phys8580(f) => f.restore_analog(
                snap.filter_capacitor_volts,
                snap.res_drive_volts,
                snap.ext_feedback_volts,
            ),
            crate::synth::FilterImpl::Standard(f) => f.set_state(snap.spline_state),
        }
        self.sampler
            .synth
            .restore_jack_feedback(snap.jack_feedback_volts);
        self.sampler
            .synth
            .ext_filter
            .restore_volts(snap.board_capacitor_volts);
        Ok(())
    }
}
