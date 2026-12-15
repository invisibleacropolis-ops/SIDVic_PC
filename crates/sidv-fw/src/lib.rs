//! The SIDVicious firmware: the instrument OS of the mutant control computer.
//!
//! Firmware rules (roadmap Phase 4, D1): no `std`, no allocation, fixed memory, a
//! deterministic clock. The engine never touches a SID directly; every control tick it
//! hands back the register writes that changed, and the caller stamps them on the bus.
//!
//! The production OS owns its update grid, envelopes, LFOs and tracker tables.
//! Their public settings and timing are documented in `os` and `tracker`.

#![no_std]

pub mod drive;
pub mod midi;
pub mod os;
pub mod param;
pub mod store;
pub mod tracker;
pub mod validation;

/// A SID register write produced by the production OS on a control tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegWrite {
    pub reg: u8,
    pub value: u8,
}
