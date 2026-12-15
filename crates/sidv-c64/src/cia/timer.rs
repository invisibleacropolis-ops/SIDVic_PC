//! One 6526 timer (A or B) with its count/load/PB-output delay pipeline.
//!
//! Ported from zinc64's `timer.rs` (GPL-3.0, Sebastian Jastrzebski), itself
//! after "A Software Model of the CIA6526" by Wolfgang Lorenz. Changes: the
//! `bit_field` crate is replaced by plain bit operations, the counter wraps
//! instead of panicking when an unloaded timer decrements past zero, and
//! `new` starts in the reset state.

use super::delay::CycleCounter;

const CYCLE_DELAY_MASK: u16 = !(Delay::Load0 as u16 | Delay::PbLow0 as u16);

#[derive(PartialEq)]
pub(crate) enum Mode {
    TimerA,
    TimerB,
}

#[derive(PartialEq)]
enum InputMode {
    SystemClock,
    External,
    TimerA,
    TimerAWithCnt,
}

#[derive(PartialEq)]
enum OutputMode {
    Pulse,
    Toggle,
}

#[derive(PartialEq)]
enum RunMode {
    Continuous,
    OneShot,
}

pub(crate) struct Timer {
    // Configuration
    mode: Mode,
    enabled: bool,
    input_mode: InputMode,
    output_mode: OutputMode,
    pb_on: bool,
    run_mode: RunMode,
    // Runtime state
    counter: u16,
    delay: CycleCounter,
    latch: u16,
    pb_output: bool,
    pb_toggle: bool,
}

impl Timer {
    /// A timer in the 6526 reset state.
    pub(crate) fn new(mode: Mode) -> Self {
        let mut timer = Self {
            mode,
            enabled: false,
            input_mode: InputMode::SystemClock,
            output_mode: OutputMode::Pulse,
            pb_on: false,
            run_mode: RunMode::OneShot,
            counter: 0,
            delay: CycleCounter::new(CYCLE_DELAY_MASK),
            latch: 0,
            pb_output: false,
            pb_toggle: false,
        };
        timer.reset();
        timer
    }

    pub(crate) fn is_pb_on(&self) -> bool {
        self.pb_on
    }

    #[cfg(test)]
    pub(crate) fn get_counter(&self) -> u16 {
        self.counter
    }

    #[cfg(test)]
    pub(crate) fn get_latch(&self) -> u16 {
        self.latch
    }

    pub(crate) fn get_pb_output(&self) -> bool {
        self.pb_output
    }

    // ---- reset ----
    pub(crate) fn reset(&mut self) {
        self.enabled = false;
        self.input_mode = InputMode::SystemClock;
        self.output_mode = OutputMode::Pulse;
        self.pb_on = false;
        self.run_mode = RunMode::OneShot;
        self.counter = 0;
        self.delay.reset();
        self.latch = 0xffff;
        self.pb_output = false;
        self.pb_toggle = false;
    }

    // ---- counting ----
    pub(crate) fn feed_source(&mut self, timer_a_output: bool, cnt_rising: bool) {
        match self.input_mode {
            InputMode::SystemClock => {
                // Already fed through by Count0 in self.enable
            }
            InputMode::External => {
                // In CNT mode, the input must be synchronized with phi2. A
                // rising edge on CNT sets Count0; at each system clock the
                // pipeline shifts left, and since the autofeed never sets
                // Count0 in this mode a single 1 travels through to Count3,
                // which then decrements the counter.
                if cnt_rising {
                    self.delay.feed(Delay::Count0 as u16);
                }
            }
            InputMode::TimerA => {
                if timer_a_output {
                    self.delay.feed(Delay::Count1 as u16);
                }
            }
            InputMode::TimerAWithCnt => {
                if timer_a_output && cnt_rising {
                    self.delay.feed(Delay::Count0 as u16);
                }
            }
        }
    }

    /// Advance one phi2 cycle. Returns true on an underflow.
    pub(crate) fn clock(&mut self) -> bool {
        // Decrement counter
        if self.delay.has_cycle(Delay::Count3 as u16) {
            self.counter = self.counter.wrapping_sub(1);
        }
        // Underflow counter
        let underflow = if self.counter == 0 && self.delay.has_cycle(Delay::Count2 as u16) {
            // Update PB output
            self.pb_toggle = !self.pb_toggle;
            if self.pb_on {
                self.pb_output = match self.output_mode {
                    OutputMode::Toggle => !self.pb_output,
                    OutputMode::Pulse => {
                        self.delay.feed(Delay::PbLow0 as u16);
                        true
                    }
                };
            }
            // In one-shot mode the timer counts down from the latched value
            // to zero, interrupts, reloads the latch, then stops. In
            // continuous mode it repeats the procedure.
            self.delay.feed(Delay::Load1 as u16);
            if self.run_mode == RunMode::OneShot {
                self.enable(false);
                self.delay.remove(Delay::Count2 as u16);
            }
            true
        } else {
            false
        };
        // Load counter
        if self.delay.has_cycle(Delay::Load1 as u16) {
            self.counter = self.latch;
            // Whenever the counter is reloaded from the latch, either by
            // underflow or by setting the force load bit of the CRA to 1,
            // the next clock is removed from the pipeline.
            self.delay.remove(Delay::Count2 as u16);
        }
        // Reset PB output
        if self.delay.has_cycle(Delay::PbLow1 as u16) {
            self.pb_output = false;
        }
        // Shift delay counters
        self.delay.clock();
        underflow
    }

    // ---- registers ----
    pub(crate) fn get_counter_lo(&self) -> u8 {
        (self.counter & 0xff) as u8
    }

    pub(crate) fn get_counter_hi(&self) -> u8 {
        (self.counter >> 8) as u8
    }

    /// Control register as read back (bit 4 force-load and, for timer A,
    /// bit 7 are not held here).
    pub(crate) fn get_config(&self) -> u8 {
        let mut config = 0u8;
        if self.enabled {
            config |= 0x01;
        }
        if self.pb_on {
            config |= 0x02;
        }
        if self.output_mode == OutputMode::Toggle {
            config |= 0x04;
        }
        if self.run_mode == RunMode::OneShot {
            config |= 0x08;
        }
        config |= match self.input_mode {
            InputMode::SystemClock => 0x00,
            InputMode::External => 0x20,
            InputMode::TimerA => 0x40,
            InputMode::TimerAWithCnt => 0x60,
        };
        config
    }

    pub(crate) fn set_latch_lo(&mut self, value: u8) {
        self.latch = (self.latch & 0xff00) | u16::from(value);
    }

    pub(crate) fn set_latch_hi(&mut self, value: u8) {
        self.latch = (u16::from(value) << 8) | (self.latch & 0x00ff);
        if !self.enabled {
            self.delay.feed(Delay::Load0 as u16);
        }
    }

    pub(crate) fn set_config(&mut self, value: u8) {
        let prev_enabled = self.enabled;
        self.pb_on = value & 0x02 != 0;
        self.output_mode = if value & 0x04 != 0 {
            OutputMode::Toggle
        } else {
            OutputMode::Pulse
        };
        self.run_mode = if value & 0x08 != 0 {
            RunMode::OneShot
        } else {
            RunMode::Continuous
        };
        if value & 0x10 != 0 {
            self.delay.feed(Delay::Load0 as u16);
        }
        let input_bits = match self.mode {
            Mode::TimerA => (value >> 5) & 1,
            Mode::TimerB => (value >> 5) & 3,
        };
        self.input_mode = match input_bits {
            0 => InputMode::SystemClock,
            1 => InputMode::External,
            2 => InputMode::TimerA,
            _ => InputMode::TimerAWithCnt,
        };
        self.enable(value & 0x01 != 0);
        // Update PB output
        if self.enabled && !prev_enabled {
            self.pb_toggle = true;
        }
        if self.pb_on {
            self.pb_output = match self.output_mode {
                OutputMode::Pulse => self.delay.has_cycle(Delay::PbLow1 as u16),
                OutputMode::Toggle => self.pb_toggle,
            };
        }
    }

    // ---- shared ----
    fn enable(&mut self, enabled: bool) {
        self.enabled = enabled;
        if enabled && self.input_mode == InputMode::SystemClock {
            // Two clocks after bit 0 in the CRA has been set to 1, the timer
            // starts counting from its current value back to zero.
            self.delay.feed(Delay::Count0 as u16);
            self.delay.feed(Delay::Count1 as u16);
            self.delay.autofeed(Delay::Count0 as u16, true);
        } else {
            self.delay.remove(Delay::Count0 as u16);
            self.delay.remove(Delay::Count1 as u16);
            self.delay.autofeed(Delay::Count0 as u16, false);
        }
    }
}

enum Delay {
    Count0 = 1,
    Count1 = 1 << 1,
    Count2 = 1 << 2,
    Count3 = 1 << 3,
    Load0 = 1 << 4,
    Load1 = 1 << 5,
    PbLow0 = 1 << 6,
    PbLow1 = 1 << 7,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_delay_2c() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0x00);
        timer.set_latch_lo(0x02);
        timer.set_latch_hi(0x00);
        timer.clock();
        timer.clock();
        timer.set_config(0x01);
        timer.clock(); // Count0|Count1
        assert_eq!(timer.get_counter(), 0x02);
        timer.clock(); // Count2
        assert_eq!(timer.get_counter(), 0x02);
        timer.clock(); // Count3
        assert_eq!(timer.get_counter(), 0x01);
    }

    #[test]
    fn load_delay_1c() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0x00);
        timer.set_latch_lo(0x02);
        timer.set_latch_hi(0x00);
        timer.clock(); // Load0
        assert_eq!(timer.get_counter(), 0x00);
        timer.clock(); // Load1
        assert_eq!(timer.get_counter(), 0x02);
    }

    #[test]
    fn pb_output_pulse() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0x00);
        timer.set_latch_lo(0x02);
        timer.set_latch_hi(0x00);
        timer.clock();
        timer.clock();
        timer.set_config(0x03);
        timer.clock(); // Count0|Count1
        timer.clock(); // Count2
        assert_eq!(timer.get_counter(), 0x02);
        assert!(!timer.get_pb_output());
        timer.clock(); // Count3
        assert_eq!(timer.get_counter(), 0x01);
        assert!(!timer.get_pb_output());
        timer.clock(); // Count3|Underflow|Load1
        assert_eq!(timer.get_counter(), 0x02);
        assert!(timer.get_pb_output());
        timer.clock(); // Count2
        assert_eq!(timer.get_counter(), 0x02);
        assert!(!timer.get_pb_output());
        timer.clock(); // Count3
        assert_eq!(timer.get_counter(), 0x01);
        assert!(!timer.get_pb_output());
        timer.clock(); // Count3|Underflow|Load1
        assert_eq!(timer.get_counter(), 0x02);
        assert!(timer.get_pb_output());
    }

    #[test]
    fn reload_delay_0c() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0x00);
        timer.set_latch_lo(0x02);
        timer.set_latch_hi(0x00);
        timer.clock();
        timer.clock();
        timer.set_config(0x01);
        timer.clock(); // Count0|Count1
        timer.clock(); // Count2
        timer.clock(); // Count3
        assert_eq!(timer.get_counter(), 0x01);
        let output = timer.clock(); // Count3|Underflow|Load1
        assert!(output);
        assert_eq!(timer.get_counter(), 0x02);
    }

    #[test]
    fn reload_count_delay_1c() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0x00);
        timer.set_latch_lo(0x02);
        timer.set_latch_hi(0x00);
        timer.clock();
        timer.clock();
        timer.set_config(0x01);
        timer.clock(); // Count0|Count1
        timer.clock(); // Count2
        timer.clock(); // Count3
        timer.clock(); // Count3|Underflow|Load1
        assert_eq!(timer.get_counter(), 0x02);
        timer.clock(); // Count2
        assert_eq!(timer.get_counter(), 0x02);
    }

    #[test]
    fn reload_scenario() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0x00);
        timer.set_latch_lo(0x02);
        timer.set_latch_hi(0x00);
        timer.clock();
        timer.clock();
        timer.set_config(0x01);
        timer.clock(); // Count0|Count1
        timer.clock(); // Count2
        assert_eq!(timer.get_counter(), 0x02);
        timer.clock(); // Count3
        assert_eq!(timer.get_counter(), 0x01);
        timer.clock(); // Count3|Underflow|Load1
        assert_eq!(timer.get_counter(), 0x02);
        timer.clock(); // Count2
        assert_eq!(timer.get_counter(), 0x02);
        timer.clock(); // Count3
        assert_eq!(timer.get_counter(), 0x01);
        timer.clock(); // Count3|Underflow|Load1
        assert_eq!(timer.get_counter(), 0x02);
    }

    #[test]
    fn set_config() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0b_0010_1001);
        assert!(timer.enabled);
        assert!(timer.run_mode == RunMode::OneShot);
        assert!(timer.input_mode == InputMode::External);
    }

    #[test]
    fn set_and_get_config() {
        let mut timer = Timer::new(Mode::TimerA);
        timer.set_config(0b_0010_1001);
        assert_eq!(0b_0010_1001, timer.get_config());
    }

    #[test]
    fn timer_b_input_modes_round_trip() {
        for config in [0x01u8, 0x21, 0x41, 0x61] {
            let mut timer = Timer::new(Mode::TimerB);
            timer.set_config(config);
            assert_eq!(config, timer.get_config());
        }
    }
}
