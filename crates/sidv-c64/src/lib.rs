//! SIDVicious C64 machine: a cycle-stepped 6510 CPU and the hardware around
//! the SID chip from `sidv-core`.
//!
//! The emulation is `no_std` + `alloc`; the default `std` feature only adds
//! file loading.

#![no_std]
#![warn(missing_docs)]

extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod cia;
pub mod cpu;
pub mod driver;
pub mod kernal_stub;
pub mod machine;
pub mod memory;
pub mod sid_bus;
pub mod sid_lane;
pub mod sid_file;
pub mod tune;
pub mod vic;

pub use cia::Cia;
pub use cpu::{Cpu, CpuBus, Lines, Registers};
pub use machine::{Machine, MachineConfig, SidWrite, mix_mono};
pub use memory::{IoTarget, Memory};
pub use sid_bus::{MAX_SIDS, SidSlot, valid_sid_base};
pub use sid_lane::{BusTime, LANE_CAPACITY, LaneCommit, LaneFull, LaneStatus, LaneWrite};
pub use sid_file::{ClockPref, ModelPref, SidFile, SidFileError, SidKind};
pub use tune::{Tune, TuneError, TuneEvent, TuneOptions, psid_iomap};
pub use vic::{Vic, VideoStandard};
