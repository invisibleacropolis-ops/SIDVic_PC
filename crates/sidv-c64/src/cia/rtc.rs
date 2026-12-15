//! The 6526 time-of-day counter (binary fields, BCD conversion is done by
//! the register interface).
//!
//! Ported from zinc64's `rtc.rs` (GPL-3.0, Sebastian Jastrzebski). Changes:
//! the counters tolerate out-of-range values written by software instead of
//! overflowing, and `tick` reports whether the clock advanced.

#[derive(Clone, Copy)]
pub(crate) struct Rtc {
    enabled: bool,
    hours: u8,
    minutes: u8,
    seconds: u8,
    tenth: u8,
    pm: bool,
}

impl Rtc {
    pub(crate) fn new() -> Self {
        Self {
            enabled: true,
            hours: 0,
            minutes: 0,
            seconds: 0,
            tenth: 0,
            pm: false,
        }
    }

    pub(crate) fn hours(&self) -> u8 {
        self.hours
    }

    pub(crate) fn minutes(&self) -> u8 {
        self.minutes
    }

    pub(crate) fn seconds(&self) -> u8 {
        self.seconds
    }

    pub(crate) fn tenth(&self) -> u8 {
        self.tenth
    }

    pub(crate) fn pm(&self) -> bool {
        self.pm
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(crate) fn set_hours(&mut self, value: u8) {
        self.hours = value;
    }

    pub(crate) fn set_minutes(&mut self, value: u8) {
        self.minutes = value;
    }

    pub(crate) fn set_seconds(&mut self, value: u8) {
        self.seconds = value;
    }

    pub(crate) fn set_tenth(&mut self, value: u8) {
        self.tenth = value;
    }

    pub(crate) fn set_pm(&mut self, pm: bool) {
        self.pm = pm;
    }

    /// Advance by one tenth of a second. Returns false while stopped.
    pub(crate) fn tick(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        self.tenth += 1;
        if self.tenth >= 10 {
            self.tenth = 0;
            self.seconds += 1;
            if self.seconds >= 60 {
                self.seconds = 0;
                self.minutes += 1;
                if self.minutes >= 60 {
                    self.minutes = 0;
                    self.hours += 1;
                    if self.hours == 12 {
                        self.pm = !self.pm;
                    }
                    if self.hours >= 13 {
                        self.hours = 1;
                    }
                }
            }
        }
        true
    }

    /// Compare the time fields only (not the run state).
    pub(crate) fn same_time(&self, other: &Rtc) -> bool {
        self.hours == other.hours
            && self.minutes == other.minutes
            && self.seconds == other.seconds
            && self.tenth == other.tenth
            && self.pm == other.pm
    }
}
