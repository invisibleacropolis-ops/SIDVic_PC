// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

#![no_std]
#![warn(missing_docs)]
//! Floating-point SID (MOS6581/8580) emulator derived from libresidfp.
//!
//! ## Feature flags
//! - `ekv-filter`: Enables a physics-based EKV transistor model for the 6581
//!   filter. Improves accuracy (especially on darker 6581 chips) at the cost of
//!   ~400KB of lookup tables and additional CPU usage. No effect on 8580.

#[cfg(all(feature = "alloc", not(feature = "std")))]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;
#[cfg(all(feature = "alloc", feature = "std"))]
extern crate std as alloc;
mod analog_time;
/// Per-instance analog chip configuration.
pub mod circuit;
mod combined;
pub mod config;
/// Active virtual-earth stereo summing console (`P09`).
pub mod console;
pub(crate) mod dac;
mod data;
/// ADSR envelope generator.
pub mod envelope;
/// External C64 audio output filter.
pub mod external_filter;
pub(crate) mod filter;
#[cfg(feature = "ekv-filter")]
pub(crate) mod filter_ekv;
mod live;
mod math;
/// Read-only inspection of internal chip state.
pub mod probe;
/// Audio resampling and output generation.
pub mod sampler;
mod sid;
/// Experimental bounded four-NMOS 6581 amplifier component.
pub mod supply_device;
/// Passive supply-network component; rack integration is pending.
pub mod supply_network;
pub(crate) mod synth;
pub(crate) mod voice;
/// Oscillator waveform generator.
pub mod wave;

/// Configuration for constructing a [`Sid`].
#[cfg(all(feature = "alloc", feature = "std"))]
pub use self::sid::SidConfig;

/// SID chip model selection.
///
/// The MOS 6581 was the original SID chip used in early C64s, featuring
/// a distinctive filter with analog imperfections. The MOS 8580 was a
/// later revision with a cleaner, more linear filter response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ChipModel {
    /// Original SID chip (1982) with characteristic analog filter quirks.
    #[default]
    Mos6581,
    /// Revised SID chip (1987) with cleaner, more linear filter.
    Mos8580,
}

/// Clock frequency constants for common C64 configurations.
pub mod clock {
    /// PAL C64 clock frequency (~985 kHz).
    pub const PAL: u32 = 985_248;
    /// NTSC C64 clock frequency (~1.02 MHz).
    pub const NTSC: u32 = 1_022_727;
}

/// Physical current-cell foundation for the declared fantasy feedback module.
pub mod feedback;
pub mod output;
pub mod physical_data;
pub mod variation;

pub use self::circuit::FeedbackTap;
pub use self::config::{Board, BoardTopology, ChipConfig, DacParams, FilterModel};
pub use self::console::{ChannelStrip, StereoConsole};
pub use self::dac::build_dac_table;
pub use self::envelope::AdsrMode;
pub use self::external_filter::BoardResponse;
pub use self::supply_device::{FantasyOpAmp, OpAmpMode};
pub use self::supply_network::{RackSupplyConfig, SupplyMode, SupplyNetwork};
pub use self::wave::BusLeakage;
pub use self::live::DacBank;
#[cfg(feature = "ekv-filter")]
pub use self::live::{SupplyInterpolationPlan, VddKey, VddPreparationKey, VddSteps};
pub use self::probe::{
    EnvState, ExtFilterProbe, FilterProbe, Probe, SupplyEvidence, SupplyState, SupplyStatus,
    VoiceProbe,
};
pub use self::sampler::SamplingMethod;
pub use self::sid::{
    CheckedConfig, ConfigError, DigitalState, PreparedConfig, RUNTIME_SNAPSHOT_VERSION,
    RuntimeSnapshot, Sid, prepare_reconstruction, prepare_tables, table_builds,
};
mod resource_audit;
/// Physical solver work admission and requested/applied telemetry.
pub mod solver;
pub use resource_audit::{ResourceActivity, resource_activity};
pub use solver::{SolverState, SolverStatus};
// Re-exported because `sampler::Sampler::new` takes a `Synth`.
pub use self::synth::Synth;

/// Error returned when sampling parameters are invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamplingError {
    /// Clock frequency must be non-zero.
    ZeroClockFreq,
    /// Sample frequency must be non-zero.
    ZeroSampleFreq,
    /// Rates lie outside the bounded direct reconstruction envelope.
    UnsupportedRates,
}
