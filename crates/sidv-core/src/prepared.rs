//! Owned configuration handover. Construction and destruction belong off audio.
use super::*;

/// A rejected preparation input; no tables have been built for this request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigError {
    /// Field or capacity that failed admission.
    pub field: &'static str,
}
impl core::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "unsupported configuration field: {}", self.field)
    }
}
impl core::error::Error for ConfigError {}

/// Finite, bounded numerical inputs admitted to resource preparation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CheckedConfig(ChipConfig);
impl CheckedConfig {
    /// Reject unsupported numerical inputs before any resource work.
    pub fn new(cfg: ChipConfig) -> Result<Self, ConfigError> {
        Self::check(cfg, true)
    }
    /// Check a fixed offline render without requiring unused 8x live resources.
    /// The same physical field rules apply; larger offline clock/rate ranges
    /// remain subject to the actual reconstruction storage limit.
    pub fn validate_render(cfg: &ChipConfig) -> Result<(), ConfigError> {
        Self::check(*cfg, false).map(|_| ())
    }
    fn check(cfg: ChipConfig, live: bool) -> Result<Self, ConfigError> {
        let check = |field, value: f64, min, max| {
            if value.is_finite() && (min..=max).contains(&value) {
                Ok(())
            } else {
                Err(ConfigError { field })
            }
        };
        check(
            "clock_freq",
            f64::from(cfg.clock_freq),
            50_000.0,
            if live { 3_000_000.0 } else { 64_000_000.0 },
        )?;
        check(
            "sample_freq",
            f64::from(cfg.sample_freq),
            8_000.0,
            if live { 192_000.0 } else { 384_000.0 },
        )?;
        // Fixed-grid history is independent of SID clock ratios.
        check("filter_curve", cfg.filter_curve, 0.0, 1.0)?;
        check("filter_bias", cfg.filter_bias, 0.0, 1.0)?;
        let c = cfg.circuit;
        check("clock_bend", c.clock_bend, 1.0 / 128.0, 8.0)?;
        check("ext_feedback", c.ext_feedback, 0.0, 1.0)?;
        check("res_drive", c.res_drive, 0.0, 1.0)?;
        // Validate inactive circuits too: changing the die must not reveal NaN data.
        let a = c.mos6581;
        let b = c.mos8580;
        for (field, v, lo, hi) in [
            ("6581.vdd", a.vdd, 3.0, 30.0),
            ("6581.vth", a.vth, 0.01, 5.0),
            ("6581.cap", a.cap, 10e-12, 100e-9),
            ("6581.cap2", a.cap2, 10e-12, 100e-9),
            ("6581.ucox", a.ucox, 1e-9, 0.01),
            ("6581.wl_vcr", a.wl_vcr, 1e-6, 1000.0),
            ("6581.wl_snake", a.wl_snake, 1e-6, 1000.0),
            ("6581.dac_zero", a.dac_zero, 0.0, 64.0),
            ("6581.dac_scale", a.dac_scale, 0.0, 64.0),
            ("6581.voice_range", a.voice_range, 0.0, 64.0),
            ("6581.voice_dc", a.voice_dc, 0.0, 64.0),
            ("6581.voice_dc_env", a.voice_dc_env, 0.0, 64.0),
            ("6581.mixer_tr_ratio", a.mixer_tr_ratio, 1e-6, 1000.0),
            ("6581.mixer_ratio", a.mixer_ratio, 1e-6, 1000.0),
            ("6581.volume_div", a.volume_div, 0.01, 1000.0),
            ("6581.ext_in_gain", a.ext_in_gain, 0.0, 100.0),
            ("6581.cutoff_dac.r2r_ratio", a.cutoff_dac.r2r_ratio, 1.0, 4.0),
            ("6581.cutoff_dac.leakage", a.cutoff_dac.leakage, 0.0, 0.2),
            ("8580.vdd", b.vdd, 2.5, 24.0),
            ("8580.vth", b.vth, 0.01, 5.0),
            ("8580.vref", b.vref, 0.01, 24.0),
            ("8580.cap", b.cap, 0.22e-9, 2.2e-6),
            ("8580.cap2", b.cap2, 0.22e-9, 2.2e-6),
            ("8580.ucox", b.ucox, 1e-9, 0.01),
            ("8580.dac_wl0", b.dac_wl0, 1e-6, 1.0),
            ("8580.voice_range", b.voice_range, 0.0, 64.0),
            ("8580.mixer_ratio", b.mixer_ratio, 1e-6, 1000.0),
            ("8580.volume_div", b.volume_div, 0.01, 1000.0),
            ("8580.ext_in_gain", b.ext_in_gain, 0.0, 100.0),
            ("dac.r2r_ratio", cfg.dac.r2r_ratio, 1.0, 4.0),
            ("dac.leakage", cfg.dac.leakage, 0.0, 0.2),
            ("env_dac.r2r_ratio", cfg.env_dac.r2r_ratio, 1.0, 4.0),
            ("env_dac.leakage", cfg.env_dac.leakage, 0.0, 0.2),
            ("board.r_base", cfg.ext_filter.r_base, 100.0, 100_000.0),
            (
                "board.load_ohms",
                cfg.ext_filter.load_ohms,
                1.0,
                10_000_000.0,
            ),
            ("board.c_lp", cfg.ext_filter.c_lp, 0.0, 1e-3),
            ("board.c_out", cfg.ext_filter.c_out, 1e-9, 0.01),
        ] {
            check(field, v, lo, hi)?;
        }
        if a.vth >= a.vdd || b.vth >= b.vdd {
            return Err(ConfigError {
                field: "threshold/supply",
            });
        }
        for v in a.resonance {
            check("6581.resonance", v, 0.0, 100.0)?;
        }
        for v in b.res_feedback.into_iter().chain(b.res_input) {
            check("8580.resistors", v, 1e-6, 1000.0)?;
        }
        #[cfg(not(feature = "ekv-filter"))]
        if cfg.filter_model == FilterModel::Ekv {
            return Err(ConfigError {
                field: "physical filter unavailable",
            });
        }
        let rate = crate::solver::required_rate(&cfg, 1.0, None);
        let limit = if live {
            crate::solver::LIVE_SUBSTEPS_PER_SECOND
        } else {
            crate::solver::RENDER_SUBSTEPS_PER_SECOND
        };
        if !rate.is_finite() || rate > limit {
            return Err(ConfigError {
                field: if live {
                    "live analog solver capacity"
                } else {
                    "capture analog solver capacity"
                },
            });
        }
        Ok(Self(cfg))
    }
    /// Admitted configuration, immutable through this boundary.
    pub const fn config(&self) -> &ChipConfig {
        &self.0
    }
}

/// All resources for one validated configuration, with its request generation.
/// Apply exchanges ownership; the returned payload contains the retired chip.
/// Never drop it on an audio thread.
pub struct PreparedConfig {
    pub(crate) sid: Sid,
    generation: u64,
}
impl core::fmt::Debug for PreparedConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PreparedConfig")
            .field("generation", &self.generation)
            .field("config", &self.sid.config)
            .finish()
    }
}
impl PreparedConfig {
    /// Build DACs, physical tables, sampler/FIR history and live clock resources.
    pub fn build(checked: CheckedConfig, generation: u64) -> Self {
        let cfg = checked.config();
        let mut sid = Sid::from_chip_config(cfg);
        sid.set_dac_bank(crate::DacBank::build_for(cfg.model, cfg.dac));
        Self { sid, generation }
    }
    /// Generation assigned by the requesting owner.
    pub const fn generation(&self) -> u64 {
        self.generation
    }
    /// Configuration whose resources are owned by this payload.
    pub const fn config(&self) -> &ChipConfig {
        &self.sid.config
    }
    #[cfg(feature = "ekv-filter")]
    /// Include prepared supply coverage; call off audio.
    pub fn with_supply(mut self, steps: alloc::sync::Arc<crate::VddSteps>) -> Self {
        self.sid.set_vdd_steps(steps);
        self
    }
}

impl Sid {
    /// Bounded handover, with no table/cache lookup, warm-up, allocation or drop.
    /// Same die/filter retains analog state. A replacement starts from prepared
    /// idle filter state. Digital state, board charge and sampler history survive.
    /// The payload owns every retired resource until reclaimed off audio.
    pub fn apply_prepared(&mut self, prepared: &mut PreparedConfig) {
        let next = &mut prepared.sid;
        let state = self.read_digital_state();
        next.write_digital_state(&state);
        next.cycle = self.cycle;
        next.sampler.set_live_ratio(self.live_clock());
        next.sampler
            .synth
            .filter_impl
            .set_enabled(self.is_filter_enabled());
        next.sampler
            .synth
            .set_analog_clock(f64::from(next.config.clock_freq) * self.live_clock());
        if self.config.model == next.config.model {
            next.sampler.synth.inherit_filter_state(&self.sampler.synth);
            // Keep an admitted inherited range exactly: an unnecessary Q/C
            // restore would erase the last-step current and round the state.
            let inherited = self.solver_state.applied_range_octaves;
            let scale = crate::math::exp(-inherited * core::f64::consts::LN_2);
            let rate =
                crate::solver::required_rate(&next.config, scale, next.sampler.synth.applied_vdd());
            if rate > crate::solver::LIVE_SUBSTEPS_PER_SECOND {
                next.sampler.synth.set_live_filter_range(0.0);
                next.solver_state.applied_range_octaves = 0.0;
            } else {
                next.solver_state.applied_range_octaves = inherited;
            }
            next.set_live_filter_range(self.solver_state.requested_range_octaves);
            next.sampler.synth.inherit_live_gains(
                &self.sampler.synth,
                self.config.circuit.ext_feedback == next.config.circuit.ext_feedback,
                self.config.circuit.res_drive == next.config.circuit.res_drive,
            );
            let same_wave = self.config.dac == next.config.dac;
            let same_env = self.config.env_dac == next.config.env_dac;
            next.sampler
                .synth
                .inherit_dacs(&mut self.sampler.synth, same_wave, same_env);
            if same_wave && self.dac_bank.is_some() {
                core::mem::swap(&mut next.dac_bank, &mut self.dac_bank);
            }
        }
        next.sampler
            .synth
            .ext_filter
            .inherit_state(&self.sampler.synth.ext_filter);
        next.sampler.inherit_history(&mut self.sampler);
        next.config.circuit.clock_bend = next.sampler.live_ratio();
        #[cfg(feature = "ekv-filter")]
        {
            if next.vdd_steps.is_none()
                && self
                    .vdd_steps
                    .as_ref()
                    .is_some_and(|s| s.compatible(&next.config))
            {
                next.vdd_steps = self.vdd_steps.clone();
            }
            let base = |c: &ChipConfig| match c.model {
                ChipModel::Mos6581 => c.circuit.mos6581.vdd,
                ChipModel::Mos8580 => c.circuit.mos8580.vdd,
            };
            let target = if self.config.model == next.config.model
                && self.vdd_requested != base(&self.config)
            {
                self.vdd_requested
            } else {
                base(&next.config)
            };
            next.set_live_vdd(target);
        }
        core::mem::swap(self, next);
    }
}
