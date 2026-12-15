//! Shift-register pipeline used to model the 6526's internal delays.
//!
//! Ported from zinc64's `cycle_counter.rs` (GPL-3.0, Sebastian Jastrzebski).

/// A bit-per-stage delay pipeline. Each `clock` shifts every stage along by
/// one; `feed` injects a one-shot bit and `autofeed` a bit re-injected on
/// every clock.
pub(crate) struct CycleCounter {
    mask: u16,
    cycles: u16,
    feed: u16,
}

impl CycleCounter {
    /// `mask` selects the stages that survive a shift.
    pub(crate) fn new(mask: u16) -> Self {
        Self {
            mask,
            cycles: 0,
            feed: 0,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.cycles = 0;
        self.feed = 0;
    }

    pub(crate) fn feed(&mut self, mask: u16) {
        self.cycles |= mask;
    }

    pub(crate) fn has_cycle(&self, mask: u16) -> bool {
        self.cycles & mask != 0
    }

    pub(crate) fn remove(&mut self, mask: u16) {
        self.cycles &= !mask;
    }

    pub(crate) fn clock(&mut self) {
        self.cycles = ((self.cycles << 1) & self.mask) | self.feed;
    }

    pub(crate) fn autofeed(&mut self, mask: u16, enabled: bool) {
        if enabled {
            self.feed |= mask;
        } else {
            self.feed &= !mask;
        }
    }
}
