//! What live chip-knob modulation switches between, prepared off the audio thread:
//! a bank of DAC tables (Bit crush) and filter table sets at supply steps (Voltage).
//! Switching to an entry is a pointer swap; a missing entry is never built live.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::ChipModel;
use crate::config::DacParams;
use crate::synth::DacTables;

/// DAC tables at R2R ratios 1.00 ..= 4.00 in 0.05 steps.
pub struct DacBank {
    model: ChipModel,
    tables: Vec<DacTables>,
}

impl DacBank {
    /// The first ratio, and the step between ratios.
    pub const FIRST: f64 = 1.0;
    /// Ratio step.
    pub const STEP: f64 = 0.05;

    /// Every ratio's tables for `model` (its other DAC parameters stock).
    pub fn build(model: ChipModel) -> Arc<Self> {
        Self::build_for(model, DacParams::for_model(model))
    }

    /// Every ratio's tables for `model`, preserving `base`'s leakage and termination.
    pub fn build_for(model: ChipModel, base: DacParams) -> Arc<Self> {
        let n = ((4.0 - Self::FIRST) / Self::STEP) as usize + 1;
        let tables = (0..n)
            .map(|i| {
                DacTables::build(&DacParams {
                    r2r_ratio: Self::FIRST + i as f64 * Self::STEP,
                    ..base
                })
            })
            .collect();
        Arc::new(Self { model, tables })
    }

    /// The model the bank was built for.
    pub fn model(&self) -> ChipModel {
        self.model
    }

    /// Bracketing tables and interpolation fraction `0.0..=1.0` for smooth,
    /// zipper-free continuous `r2r_ratio` modulation.
    pub(crate) fn interpolated(&self, ratio: f64) -> (&DacTables, &DacTables, f32) {
        let last = self.tables.len() - 1;
        let pos = ((ratio - Self::FIRST) / Self::STEP).clamp(0.0, last as f64);
        let lo = (pos as usize).min(last);
        let hi = (lo + 1).min(last);
        let frac = (pos - lo as f64) as f32;
        (&self.tables[lo], &self.tables[hi], frac)
    }
}

#[cfg(feature = "ekv-filter")]
pub(crate) enum StepTables {
    M6581(
        Arc<crate::filter_ekv::FilterModelConfig>,
        Arc<crate::filter_ekv::Stages>,
    ),
    M8580(Arc<crate::filter_ekv::Tables8580>),
}

/// Filter table sets of one chip configuration at supply steps 0.5 V apart.
/// Only table dependencies belong in the key; clock, DAC, board, runtime mods,
/// inactive chip circuit and the supply being swept do not.
#[cfg(feature = "ekv-filter")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VddKey {
    model: ChipModel,
    values: [u64; 36],
}

#[cfg(feature = "ekv-filter")]
impl VddKey {
    /// The active physical model's exact table dependencies, or None for spline.
    pub fn from_config(cfg: &crate::ChipConfig) -> Option<Self> {
        if cfg.filter_model != crate::FilterModel::Ekv {
            return None;
        }
        let mut values = [0; 36];
        match cfg.model {
            ChipModel::Mos6581 => {
                let c = cfg.circuit.effective_6581();
                let scalar = [
                    c.vth,
                    c.cap,
                    c.ucox,
                    c.wl_vcr,
                    c.wl_snake,
                    c.dac_zero,
                    c.dac_scale,
                    cfg.filter_curve.clamp(0.0, 1.0),
                    cfg.filter_bias.clamp(0.0, 1.0),
                    c.voice_range,
                    c.voice_dc,
                    c.voice_dc_env,
                    c.mixer_tr_ratio,
                    c.mixer_ratio,
                    c.volume_div,
                    c.cutoff_dac.r2r_ratio,
                    c.cutoff_dac.leakage,
                    if c.cutoff_dac.terminated { 1.0 } else { 0.0 },
                ];
                for (to, v) in values.iter_mut().zip(scalar.into_iter().chain(c.resonance)) {
                    *to = v.to_bits();
                }
            }
            ChipModel::Mos8580 => {
                let c = cfg.circuit.mos8580;
                let scalar = [c.vth, c.vref, c.voice_range, c.mixer_ratio, c.volume_div];
                for (to, v) in values
                    .iter_mut()
                    .zip(scalar.into_iter().chain(c.resonance_gains()))
                {
                    *to = v.to_bits();
                }
            }
        }
        Some(Self {
            model: cfg.model,
            values,
        })
    }
}

#[cfg(feature = "ekv-filter")]
/// Prepared physical filter tables for an explicit finite voltage range.
pub struct VddSteps {
    pub(crate) key: VddKey,
    pub(crate) steps: Vec<(f64, StepTables)>,
}

/// Three existing supply-table coordinates and their physical interpolation weights.
/// This describes resources only; it does not apply continuous live voltage.
#[cfg(feature = "ekv-filter")]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupplyInterpolationPlan {
    /// Bank indices, in increasing voltage order for a three-point stencil.
    pub indices: [usize; 3],
    /// Corresponding prepared supply voltages.
    pub voltages: [f64; 3],
    /// Quadratic Lagrange weights; an isolated exact table uses [0, 1, 0].
    pub weights: [f64; 3],
}
/// Four consecutive prepared tables for cubic physical-unit interpolation.
#[cfg(feature = "ekv-filter")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct CubicSupplyPlan {
    pub(crate) indices: [usize; 4],
    pub(crate) weights: [f64; 4],
}
/// Owned prepared bank and selected stencil for an active physical solve.
#[cfg(feature = "ekv-filter")]
#[derive(Clone)]
pub(crate) struct SupplyBlend {
    pub(crate) bank: Arc<VddSteps>,
    pub(crate) plan: SupplyInterpolationPlan,
    pub(crate) cubic: Option<CubicSupplyPlan>,
}
#[cfg(feature = "ekv-filter")]
impl SupplyBlend {
    /// Largest contributing supply and absolute weight sum for conservative
    /// physical solver admission. Zero-weight endpoints do not affect the rate.
    pub(crate) fn envelope(&self) -> (f64, f64) {
        let mut max_voltage = 0.0f64;
        let mut total = 0.0;
        if let Some(cubic) = &self.cubic {
            for i in 0..4 {
                let weight = cubic.weights[i].abs();
                if weight > 0.0 {
                    max_voltage = max_voltage.max(self.bank.steps[cubic.indices[i]].0);
                    total += weight;
                }
            }
        } else {
            for i in 0..3 {
                let weight = self.plan.weights[i].abs();
                if weight > 0.0 {
                    max_voltage = max_voltage.max(self.bank.steps[self.plan.indices[i]].0);
                    total += weight;
                }
            }
        }
        (max_voltage, total)
    }
}
/// The app's bounded live bank: stock +/-6 V on a 0.5 V grid, plus the exact
/// configured base when it is not on that grid. At most 26 table sets per chip.
#[cfg(feature = "ekv-filter")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VddPreparationKey {
    tables: VddKey,
    extra_base: Option<u64>,
}

#[cfg(feature = "ekv-filter")]
impl VddPreparationKey {
    /// Plan compatibility; ordinary clock/DAC/board edits cannot invalidate it.
    pub fn from_config(cfg: &crate::ChipConfig) -> Option<Self> {
        let tables = VddKey::from_config(cfg)?;
        let (base, stock) = match cfg.model {
            ChipModel::Mos6581 => (
                cfg.circuit.mos6581.vdd,
                crate::circuit::Circuit6581::STOCK.vdd,
            ),
            ChipModel::Mos8580 => (
                cfg.circuit.mos8580.vdd,
                crate::circuit::Circuit8580::STOCK.vdd,
            ),
        };
        if !base.is_finite() {
            return None;
        }
        let index = (base - stock) / VddSteps::STEP;
        let on_grid =
            (-12.0..=12.0).contains(&index) && (index - crate::math::round(index)).abs() < 1e-9;
        Some(Self {
            tables,
            extra_base: if on_grid { None } else { Some(base.to_bits()) },
        })
    }
}

#[cfg(feature = "ekv-filter")]
impl core::fmt::Debug for VddSteps {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "VddSteps({:?}, {} steps)",
            self.key.model,
            self.steps.len()
        )
    }
}

#[cfg(feature = "ekv-filter")]
impl VddSteps {
    /// Volts between steps.
    pub const STEP: f64 = 0.5;

    /// Admit every voltage in the bounded live bank before any table work.
    pub fn validate_live(cfg: &crate::ChipConfig) -> Result<(), crate::ConfigError> {
        crate::CheckedConfig::new(*cfg)?;
        let (stock, threshold) = match cfg.model {
            ChipModel::Mos6581 => (
                crate::circuit::Circuit6581::STOCK.vdd,
                cfg.circuit.mos6581.vth,
            ),
            ChipModel::Mos8580 => (
                crate::circuit::Circuit8580::STOCK.vdd,
                cfg.circuit.mos8580.vth,
            ),
        };
        if cfg.filter_model != crate::FilterModel::Ekv {
            return Err(crate::ConfigError {
                field: "supply.filter_model",
            });
        }
        if threshold >= stock - 6.0 {
            return Err(crate::ConfigError {
                field: "supply.threshold/range",
            });
        }
        Ok(())
    }

    /// Build the bounded live-modulation plan, including an off-grid base supply.
    pub fn prepare_live(cfg: &crate::ChipConfig) -> Arc<Self> {
        Self::validate_live(cfg).expect("invalid live supply configuration");
        let plan = VddPreparationKey::from_config(cfg).expect("invalid live supply plan");
        let stock = match cfg.model {
            ChipModel::Mos6581 => crate::circuit::Circuit6581::STOCK.vdd,
            ChipModel::Mos8580 => crate::circuit::Circuit8580::STOCK.vdd,
        };
        let mut bank = Self::prepare(cfg, stock - 6.0, stock + 6.0);
        if let Some(base) = plan.extra_base {
            let base = f64::from_bits(base);
            let extra = Self::prepare(cfg, base, base);
            let bank = Arc::get_mut(&mut bank).expect("new bank has one owner");
            bank.steps.push((
                base,
                match &extra.steps[0].1 {
                    StepTables::M6581(c, s) => StepTables::M6581(Arc::clone(c), Arc::clone(s)),
                    StepTables::M8580(t) => StepTables::M8580(Arc::clone(t)),
                },
            ));
            bank.steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        bank
    }

    /// Build the steps `from ..= to` volts for `cfg` (slow: call off the audio thread).
    pub fn prepare(cfg: &crate::ChipConfig, from: f64, to: f64) -> Arc<Self> {
        Self::try_prepare(cfg, from, to).expect("invalid supply preparation")
    }

    /// Bounded explicit bank admission. Errors occur before any cache/build work.
    pub fn try_prepare(
        cfg: &crate::ChipConfig,
        from: f64,
        to: f64,
    ) -> Result<Arc<Self>, crate::ConfigError> {
        crate::CheckedConfig::validate_render(cfg)?;
        let (lo, hi, threshold) = match cfg.model {
            ChipModel::Mos6581 => (3.0, 30.0, cfg.circuit.mos6581.vth),
            ChipModel::Mos8580 => (2.5, 24.0, cfg.circuit.mos8580.vth),
        };
        if !from.is_finite()
            || !to.is_finite()
            || from > to
            || from < lo
            || to > hi
            || from <= threshold
        {
            return Err(crate::ConfigError {
                field: "supply.range",
            });
        }
        if cfg.filter_model != crate::FilterModel::Ekv {
            return Err(crate::ConfigError {
                field: "supply.filter_model",
            });
        }
        let key = VddKey::from_config(cfg).expect("supply tables require a physical filter");
        assert!(
            from.is_finite() && to.is_finite() && from <= to,
            "invalid supply range"
        );
        let count = ((to - from + 1e-9) / Self::STEP) as usize + 1;
        let mut steps = Vec::with_capacity(count);
        for index in 0..count {
            let v = from + index as f64 * Self::STEP;
            let mut c = cfg.circuit;
            let tables = match cfg.model {
                ChipModel::Mos6581 => {
                    c.mos6581.vdd = v;
                    let eff = c.effective_6581();
                    StepTables::M6581(
                        crate::filter_ekv::config_6581(
                            &eff,
                            cfg.filter_curve,
                            cfg.filter_bias,
                        ),
                        crate::filter_ekv::stages_6581(&eff),
                    )
                }
                ChipModel::Mos8580 => {
                    c.mos8580.vdd = v;
                    StepTables::M8580(crate::filter_ekv::tables_8580(&c.mos8580))
                }
            };
            steps.push((v, tables));
        }
        Ok(Arc::new(Self { key, steps }))
    }

    /// Table compatibility key, independent of live controls and swept voltage.
    pub const fn key(&self) -> VddKey {
        self.key
    }

    /// Number of owned voltage/table sets (the app live plan is bounded to 26).
    pub fn voltage_count(&self) -> usize {
        self.steps.len()
    }

    /// Whether this bank's tables apply to the configuration's physical model.
    pub fn compatible(&self, cfg: &crate::ChipConfig) -> bool {
        VddKey::from_config(cfg) == Some(self.key)
    }

    /// Select existing equally spaced tables for physical-unit interpolation.
    ///
    /// A result describes the table stencil only. It does not establish a
    /// calibrated supply model, passivity, solver cost, or realtime suitability.
    pub fn interpolation_plan(&self, volts: f64) -> Option<SupplyInterpolationPlan> {
        if !volts.is_finite() {
            return None;
        }
        const TOL: f64 = 1e-9;
        let find = |value: f64| {
            self.steps
                .iter()
                .position(|(v, _)| (*v - value).abs() < TOL)
        };
        let make = |center: usize| {
            let v = self.steps[center].0;
            let left = find(v - Self::STEP)?;
            let right = find(v + Self::STEP)?;
            let f = (volts - v) / Self::STEP;
            Some(SupplyInterpolationPlan {
                indices: [left, center, right],
                voltages: [self.steps[left].0, v, self.steps[right].0],
                weights: [0.5 * f * (f - 1.0), 1.0 - f * f, 0.5 * f * (f + 1.0)],
            })
        };
        // The lower point is the preferred center, ensuring neighboring
        // intervals meet exactly at their shared prepared table.
        for (i, (center, _)) in self.steps.iter().enumerate() {
            if volts >= *center - TOL
                && volts <= *center + Self::STEP + TOL
                && let Some(plan) = make(i)
            {
                return Some(plan);
            }
        }
        // First interval has no previous point: center it at its upper point.
        for (i, (center, _)) in self.steps.iter().enumerate() {
            if volts >= *center - Self::STEP - TOL
                && volts <= *center + TOL
                && let Some(plan) = make(i)
            {
                return Some(plan);
            }
        }
        // An isolated configured base remains available exactly at that point.
        let i = find(volts)?;
        Some(SupplyInterpolationPlan {
            indices: [i; 3],
            voltages: [self.steps[i].0; 3],
            weights: [0.0, 1.0, 0.0],
        })
    }
    /// Select four consecutive half-volt entries without allocating; only a
    /// complete connected grid interval is eligible, never an isolated base.
    #[allow(dead_code)] // Used by the inactive continuous-supply candidate.
    pub(crate) fn cubic_interpolation_plan(&self, volts: f64) -> Option<CubicSupplyPlan> {
        let quadratic = self.interpolation_plan(volts)?;
        let [a, b, c] = quadratic.indices;
        if a == b || b == c {
            return None;
        }
        let find = |v: f64| self.steps.iter().position(|(x, _)| (*x - v).abs() < 1e-9);
        let indices = if let Some(d) = find(self.steps[c].0 + Self::STEP) {
            [a, b, c, d]
        } else if let Some(z) = find(self.steps[a].0 - Self::STEP) {
            [z, a, b, c]
        } else {
            return None;
        };
        let v = indices.map(|i| self.steps[i].0);
        let weights = core::array::from_fn(|i| {
            let mut w = 1.0;
            for j in 0..4 {
                if i != j {
                    w *= (volts - v[j]) / (v[i] - v[j]);
                }
            }
            w
        });
        Some(CubicSupplyPlan { indices, weights })
    }
    /// The request is in range and within half a grid step of an owned table.
    /// This excludes gaps to a distant extra base supply in a live bank.
    pub fn covers(&self, volts: f64) -> bool {
        volts >= self.steps[0].0 - 1e-9
            && volts <= self.steps[self.steps.len() - 1].0 + 1e-9
            && (self.steps[self.nearest(volts)].0 - volts).abs() <= Self::STEP / 2.0 + 1e-9
    }

    /// An exact base table is present (within floating-point grid roundoff).
    pub fn contains(&self, volts: f64) -> bool {
        (self.steps[self.nearest(volts)].0 - volts).abs() < 1e-9
    }

    /// The step nearest `volts`.
    pub(crate) fn nearest(&self, volts: f64) -> usize {
        let mut best = 0;
        for (i, (v, _)) in self.steps.iter().enumerate() {
            if (v - volts).abs() < (self.steps[best].0 - volts).abs() {
                best = i;
            }
        }
        best
    }
}
