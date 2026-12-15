//! Per-instance analog configuration of one SID chip.
//!
//! Every field is independent: changing `model` does not reset `dac` or
//! `ext_filter` to that model's defaults (a 6581 die with 8580-matched DACs is a
//! valid modded chip). Use [`ChipConfig::new`] for a stock chip.

use crate::ChipModel;
use crate::circuit::Circuit;
use crate::clock;
use crate::sampler::SamplingMethod;

/// Which filter model to run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterModel {
    /// Spline-interpolated cutoff curve (reSID-style; residfp-rs's 8580 filter).
    Spline,
    /// Physical circuit model ported from libresidfp (`ekv-filter` feature): the
    /// 6581's EKV transistor filter, or the 8580's op-amp filter.
    Ekv,
}

/// R-2R ladder parameters for the waveform and envelope DACs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DacParams {
    /// 2R/R resistor ratio (2.0 is ideal).
    pub r2r_ratio: f64,
    /// Fraction of a bit's contribution leaking through when the bit is off.
    pub leakage: f64,
    /// Whether the ladder has its termination resistor at bit 0.
    pub terminated: bool,
}

impl DacParams {
    /// Stock DAC parameters for a chip model.
    pub const fn for_model(model: ChipModel) -> Self {
        match model {
            ChipModel::Mos6581 => Self {
                r2r_ratio: 2.20,
                leakage: 0.0075,
                terminated: false,
            },
            ChipModel::Mos8580 => Self {
                r2r_ratio: 2.00,
                leakage: 0.0035,
                terminated: true,
            },
        }
    }
}

/// Circuit topology of the board output stage after SID pin 27 (`AUDIO OUT`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardTopology {
    /// Legacy piecewise-linear 2SC1815 follower and mid-band passive RF load
    /// (`Board::STOCK` default; preserves exact compatibility with historical
    /// `.sid` tune playback and reference pins).
    #[default]
    VintageLinear,
    /// Fantasy studio Class-A/push-pull output buffer: explicit on-die driver,
    /// wide bandwidth, smooth rail compliance, zero half-wave cutoff, and no
    /// RF modulator load.
    FantasyStudio,
    /// Full nonlinear C64 board: explicit on-die NMOS source follower, smooth
    /// Ebers-Moll 2SC1815 BJT with dynamic base-current loading on `R7/C37`,
    /// and frequency-dependent `C18/Q5` RF modulator network.
    FullC64,
}

/// The physical output stage after SID pin 27 (`AUDIO OUT`).
///
/// Supports the legacy piecewise-linear C64 reduction (`VintageLinear`), the
/// full nonlinear Ebers-Moll + `C18/Q5` C64 board (`FullC64`), and the modern
/// clean `FantasyStudio` Class-A/push-pull output buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Board {
    /// Output stage circuit topology.
    pub topology: BoardTopology,
    /// Series resistance feeding the follower/buffer input (R7), ohms.
    pub r_base: f64,
    /// Input impedance of what is plugged into the AUDIO OUT jack (ohms).
    pub load_ohms: f64,
    /// The low-pass cap on the follower's base (C37; C74 on the 250469), farads;
    /// 0 = removed.
    pub c_lp: f64,
    /// Output coupling capacitor (C13), farads.
    pub c_out: f64,
    /// The RF modulator's audio input loads the jack (stock); false = disconnected.
    pub modulator: bool,
}

impl Board {
    /// A stock C64 board into a 10 kOhm line input (vintage piecewise-linear).
    pub const STOCK: Self = Self {
        topology: BoardTopology::VintageLinear,
        r_base: 10e3,
        load_ohms: 10e3,
        c_lp: 1000e-12,
        c_out: 10e-6,
        modulator: true,
    };

    /// Clean fantasy studio output buffer: > 40 kHz bandwidth, 0.34 Hz subsonic
    /// corner (`47 uF` into `10 kOhm`), symmetric push-pull headroom, no RF load.
    pub const FANTASY_STUDIO: Self = Self {
        topology: BoardTopology::FantasyStudio,
        r_base: 100.0,
        load_ohms: 10e3,
        c_lp: 10e-12,
        c_out: 47e-6,
        modulator: false,
    };

    /// Full nonlinear C64 board with Ebers-Moll 2SC1815 follower and
    /// frequency-dependent `C18/Q5` RF modulator network.
    pub const FULL_C64: Self = Self {
        topology: BoardTopology::FullC64,
        ..Self::STOCK
    };
}

impl Default for Board {
    fn default() -> Self {
        Self::STOCK
    }
}

/// Complete per-instance configuration of one SID chip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChipConfig {
    /// Chip model: selects waveform tables, voice DC offsets and filter circuit.
    pub model: ChipModel,
    /// Filter implementation: the physical (libresidfp-derived) model or the spline one.
    pub filter_model: FilterModel,
    /// Filter curve 0.0 (dark) .. 1.0 (bright); 0.5 is the stock default.
    pub filter_curve: f64,
    /// 6581 EKV filter: cutoff DAC bias 0.0 .. 1.0 (the VCR gate offset that,
    /// with `filter_curve`, sets a particular chip's cutoff curve); 0.5 is stock.
    pub filter_bias: f64,
    /// Component values of the physical filters (Phase 2 mods); stock by default.
    pub circuit: Circuit,
    /// Waveform DAC ladder parameters.
    pub dac: DacParams,
    /// Independent envelope DAC ladder parameters.
    pub env_dac: DacParams,
    /// Board output-stage component values.
    pub ext_filter: Board,
    /// System clock in Hz.
    pub clock_freq: u32,
    /// Output sample rate in Hz.
    pub sample_freq: u32,
    /// Resampling method.
    pub sampling_method: SamplingMethod,
}

impl ChipConfig {
    /// The stock `model` chip on the same machine and board: resets the model,
    /// filter model and DACs to that chip's defaults; keeps the curve, output stage,
    /// clock, sample rate and sampling method.
    pub fn with_model(self, model: ChipModel) -> Self {
        let stock = Self::new(model);
        Self {
            model,
            filter_model: stock.filter_model,
            dac: stock.dac,
            env_dac: stock.env_dac,
            ..self
        }
    }

    /// Stock chip: EKV filter for the 6581, spline for the 8580, curve 0.5,
    /// stock DAC and output stage, PAL clock, 48 kHz, sinc resampling.
    pub fn new(model: ChipModel) -> Self {
        Self {
            model,
            filter_model: match model {
                _ if cfg!(feature = "ekv-filter") => FilterModel::Ekv,
                _ => FilterModel::Spline,
            },
            filter_curve: 0.5,
            filter_bias: 0.5,
            circuit: Circuit::default(),
            dac: DacParams::for_model(model),
            env_dac: DacParams::for_model(model),
            ext_filter: Board::STOCK,
            clock_freq: clock::PAL,
            sample_freq: 48_000,
            sampling_method: SamplingMethod::Resample,
        }
    }
}
