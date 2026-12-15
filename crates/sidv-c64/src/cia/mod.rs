//! MOS 6526 CIA: two interval timers, a time-of-day clock, the interrupt
//! control register and two 8-bit ports.
//!
//! CIA1 drives the CPU's /IRQ and CIA2 its /NMI; the machine wires
//! [`Cia::interrupt`] to the right line, calls [`Cia::tick`] once per phi2
//! cycle and [`Cia::tick_tod`] at the mains frequency.
//!
//! Ported from zinc64's `chip/cia/` (GPL-3.0, Sebastian Jastrzebski), a
//! cycle-exact model with delay pipelines after "A Software Model of the
//! CIA6526" by Wolfgang Lorenz. Kept: the timer pipelines and the ICR/IRQ
//! delay. Removed: logging, the `signal` pin/port types, and keyboard and
//! joystick handling (ports are plain latches here; inputs read high).
//! Changed: the time-of-day clock was completed (see [`Cia::tick_tod`]).

mod delay;
mod rtc;
mod timer;

use delay::CycleCounter;
use rtc::Rtc;
use timer::{Mode, Timer};

/// Register indices (`address & 0x0F`).
pub mod reg {
    /// Port A data.
    pub const PRA: u8 = 0x00;
    /// Port B data.
    pub const PRB: u8 = 0x01;
    /// Port A data direction.
    pub const DDRA: u8 = 0x02;
    /// Port B data direction.
    pub const DDRB: u8 = 0x03;
    /// Timer A low byte.
    pub const TALO: u8 = 0x04;
    /// Timer A high byte.
    pub const TAHI: u8 = 0x05;
    /// Timer B low byte.
    pub const TBLO: u8 = 0x06;
    /// Timer B high byte.
    pub const TBHI: u8 = 0x07;
    /// Time of day, tenths of a second.
    pub const TODTS: u8 = 0x08;
    /// Time of day, seconds.
    pub const TODSEC: u8 = 0x09;
    /// Time of day, minutes.
    pub const TODMIN: u8 = 0x0a;
    /// Time of day, hours (bit 7 = PM).
    pub const TODHR: u8 = 0x0b;
    /// Serial data register (not modelled).
    pub const SDR: u8 = 0x0c;
    /// Interrupt control and status.
    pub const ICR: u8 = 0x0d;
    /// Control register A.
    pub const CRA: u8 = 0x0e;
    /// Control register B.
    pub const CRB: u8 = 0x0f;
}

/// ICR event bits.
const EVENT_TIMER_A: u8 = 0;
const EVENT_TIMER_B: u8 = 1;
const EVENT_ALARM: u8 = 2;
const EVENT_FLAG: u8 = 4;

/// IRQ pipeline stages: an event enters at `Interrupt0` and the line is
/// asserted one cycle later.
const INT0: u16 = 1;
const INT1: u16 = 1 << 1;

#[derive(Default)]
struct IrqControl {
    data: u8,
    mask: u8,
}

impl IrqControl {
    fn set_event(&mut self, bit: u8) {
        self.data |= 1 << bit;
    }

    fn is_triggered(&self) -> bool {
        (self.mask & self.data) != 0
    }

    /// ICR as read: the flags plus the IR bit.
    fn get_data(&self) -> u8 {
        let ir = if self.is_triggered() { 0x80 } else { 0x00 };
        self.data | ir
    }

    fn update_mask(&mut self, value: u8) {
        // Bit 7 selects set or clear; mask bits written as one are affected.
        if value & 0x80 != 0 {
            self.mask |= value & 0x1f;
        } else {
            self.mask &= !(value & 0x1f);
        }
    }
}

/// One 6526 chip.
pub struct Cia {
    irq_control: IrqControl,
    irq_delay: CycleCounter,
    irq_asserted: bool,
    timer_a: Timer,
    timer_b: Timer,
    tod_alarm: Rtc,
    tod_clock: Rtc,
    tod_latch: Option<Rtc>,
    tod_divider: u8,
    tod_50hz: bool,
    tod_set_alarm: bool,
    cnt: bool,
    cnt_rising: bool,
    flag: bool,
    flag_falling: bool,
    pra: u8,
    prb: u8,
    ddra: u8,
    ddrb: u8,
}

impl Default for Cia {
    fn default() -> Self {
        Self::new()
    }
}

impl Cia {
    /// A chip in the reset state.
    pub fn new() -> Self {
        Self {
            irq_control: IrqControl::default(),
            irq_delay: CycleCounter::new(0xffff),
            irq_asserted: false,
            timer_a: Timer::new(Mode::TimerA),
            timer_b: Timer::new(Mode::TimerB),
            tod_alarm: Rtc::new(),
            tod_clock: Rtc::new(),
            tod_latch: None,
            tod_divider: 0,
            tod_50hz: false,
            tod_set_alarm: false,
            cnt: true,
            cnt_rising: false,
            flag: true,
            flag_falling: false,
            pra: 0,
            prb: 0,
            ddra: 0,
            ddrb: 0,
        }
    }

    /// A low on /RES: ports become inputs, timer latches all ones, all other
    /// registers zero. The time of day restarts from 00:00:00.0.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    // ---- pins ----

    /// Drive the FLAG input. A falling edge sets ICR bit 4.
    pub fn set_flag(&mut self, high: bool) {
        if self.flag && !high {
            self.flag_falling = true;
        }
        self.flag = high;
    }

    /// Drive the CNT input. A rising edge clocks a timer in CNT mode.
    pub fn set_cnt(&mut self, high: bool) {
        if !self.cnt && high {
            self.cnt_rising = true;
        }
        self.cnt = high;
    }

    /// Level of the /IRQ (CIA1) or /NMI (CIA2) output: true while asserted.
    /// It is released by reading the ICR.
    pub fn interrupt(&self) -> bool {
        self.irq_asserted
    }

    /// Port A as seen on the pins: output bits from the latch, input bits
    /// pulled high.
    pub fn port_a(&self) -> u8 {
        self.pra | !self.ddra
    }

    /// Port B as seen on the pins, including the timer outputs on PB6/PB7
    /// when enabled.
    pub fn port_b(&self) -> u8 {
        let mut result = self.prb | !self.ddrb;
        // A control bit routes the timer output to PB6 (timer A) or PB7
        // (timer B), overriding the DDRB bit.
        if self.timer_a.is_pb_on() {
            result = (result & !0x40) | if self.timer_a.get_pb_output() { 0x40 } else { 0 };
        }
        if self.timer_b.is_pb_on() {
            result = (result & !0x80) | if self.timer_b.get_pb_output() { 0x80 } else { 0 };
        }
        result
    }

    // ---- clock ----

    /// Advance one phi2 cycle.
    pub fn tick(&mut self) {
        let cnt_rising = core::mem::take(&mut self.cnt_rising);
        self.timer_a.feed_source(false, cnt_rising);
        let timer_a_output = self.timer_a.clock();
        self.timer_b.feed_source(timer_a_output, cnt_rising);
        let timer_b_output = self.timer_b.clock();

        // Any interrupt source sets its flag in the ICR; a flag enabled by
        // the mask also raises IR and, one cycle later, the IRQ output.
        let mut event = false;
        if timer_a_output {
            self.irq_control.set_event(EVENT_TIMER_A);
            event = true;
        }
        if timer_b_output {
            self.irq_control.set_event(EVENT_TIMER_B);
            event = true;
        }
        if core::mem::take(&mut self.flag_falling) {
            self.irq_control.set_event(EVENT_FLAG);
            event = true;
        }
        if event && self.irq_control.is_triggered() {
            self.irq_delay.feed(INT0);
        }
        if self.irq_delay.has_cycle(INT1) {
            self.irq_asserted = true;
        }
        self.irq_delay.clock();
    }

    /// One pulse of the 50/60 Hz TOD input. The chip divides by six (CRA bit
    /// 7 clear, 60 Hz) or five (set, 50 Hz) to get tenths of a second, and
    /// raises the alarm flag (ICR bit 2) when the clock reaches the alarm.
    pub fn tick_tod(&mut self) {
        if !self.tod_clock.is_enabled() {
            return;
        }
        self.tod_divider += 1;
        let divisor = if self.tod_50hz { 5 } else { 6 };
        if self.tod_divider < divisor {
            return;
        }
        self.tod_divider = 0;
        self.tod_clock.tick();
        if self.tod_clock.same_time(&self.tod_alarm) {
            self.irq_control.set_event(EVENT_ALARM);
            if self.irq_control.is_triggered() {
                self.irq_delay.feed(INT0);
            }
        }
    }

    // ---- registers ----

    /// Read a register (`reg` is taken modulo 16). Reading the ICR clears
    /// the flags and releases the interrupt output; reading TOD hours
    /// latches the clock until the tenths are read.
    pub fn read(&mut self, reg: u8) -> u8 {
        let reg = reg & 0x0f;
        let value = self.peek(reg);
        match reg {
            reg::TODHR => {
                if self.tod_latch.is_none() {
                    self.tod_latch = Some(self.tod_clock);
                }
            }
            reg::TODTS => self.tod_latch = None,
            reg::ICR => {
                // The flags are cleared and the IRQ returns high following
                // a read of the ICR.
                self.irq_control.data = 0;
                self.irq_delay.reset();
                self.irq_asserted = false;
            }
            _ => {}
        }
        value
    }

    /// Read a register without side effects.
    pub fn peek(&self, reg: u8) -> u8 {
        let tod = self.tod_latch.as_ref().unwrap_or(&self.tod_clock);
        match reg & 0x0f {
            reg::PRA => self.port_a(),
            reg::PRB => self.port_b(),
            reg::DDRA => self.ddra,
            reg::DDRB => self.ddrb,
            reg::TALO => self.timer_a.get_counter_lo(),
            reg::TAHI => self.timer_a.get_counter_hi(),
            reg::TBLO => self.timer_b.get_counter_lo(),
            reg::TBHI => self.timer_b.get_counter_hi(),
            reg::TODTS => to_bcd(tod.tenth()),
            reg::TODSEC => to_bcd(tod.seconds()),
            reg::TODMIN => to_bcd(tod.minutes()),
            reg::TODHR => to_bcd(tod.hours()) | if tod.pm() { 0x80 } else { 0 },
            reg::ICR => self.irq_control.get_data(),
            reg::CRA => self.timer_a.get_config() | if self.tod_50hz { 0x80 } else { 0 },
            reg::CRB => self.timer_b.get_config() | if self.tod_set_alarm { 0x80 } else { 0 },
            _ => 0, // SDR is not modelled
        }
    }

    /// Write a register (`reg` is taken modulo 16).
    pub fn write(&mut self, reg: u8, value: u8) {
        match reg & 0x0f {
            reg::PRA => self.pra = value,
            reg::PRB => self.prb = value,
            reg::DDRA => self.ddra = value,
            reg::DDRB => self.ddrb = value,
            reg::TALO => self.timer_a.set_latch_lo(value),
            reg::TAHI => self.timer_a.set_latch_hi(value),
            reg::TBLO => self.timer_b.set_latch_lo(value),
            reg::TBHI => self.timer_b.set_latch_hi(value),
            reg::TODTS => {
                let alarm = self.tod_set_alarm;
                let tod = self.tod_target(alarm);
                tod.set_tenth(from_bcd(value & 0x0f));
                if !alarm {
                    // Writing the tenths restarts a clock stopped by a
                    // write to the hours.
                    self.tod_clock.set_enabled(true);
                    self.tod_divider = 0;
                }
            }
            reg::TODSEC => {
                let alarm = self.tod_set_alarm;
                self.tod_target(alarm).set_seconds(from_bcd(value & 0x7f));
            }
            reg::TODMIN => {
                let alarm = self.tod_set_alarm;
                self.tod_target(alarm).set_minutes(from_bcd(value & 0x7f));
            }
            reg::TODHR => {
                let alarm = self.tod_set_alarm;
                let tod = self.tod_target(alarm);
                tod.set_hours(from_bcd(value & 0x1f));
                tod.set_pm(value & 0x80 != 0);
                if !alarm {
                    // Stops the clock until the tenths are written.
                    self.tod_clock.set_enabled(false);
                }
            }
            reg::SDR => {}
            reg::ICR => {
                self.irq_control.update_mask(value);
                if self.irq_control.is_triggered() {
                    self.irq_delay.feed(INT0);
                }
            }
            reg::CRA => {
                self.timer_a.set_config(value);
                self.tod_50hz = value & 0x80 != 0;
            }
            reg::CRB => {
                self.timer_b.set_config(value);
                self.tod_set_alarm = value & 0x80 != 0;
            }
            _ => unreachable!(),
        }
    }

    fn tod_target(&mut self, alarm: bool) -> &mut Rtc {
        if alarm {
            &mut self.tod_alarm
        } else {
            &mut self.tod_clock
        }
    }
}

fn to_bcd(num: u8) -> u8 {
    ((num / 10) << 4) | (num % 10)
}

fn from_bcd(decimal: u8) -> u8 {
    (decimal >> 4) * 10 + (decimal & 0x0f)
}

#[cfg(test)]
mod tests {
    use super::reg::*;
    use super::*;

    // The zinc64 rig drove the chip through a flag pin and an IRQ line; here
    // the chip owns both, so the rig is the chip itself.
    fn setup_cia() -> Cia {
        let mut cia = Cia::new();
        cia.reset();
        cia
    }

    #[test]
    fn timer_a_interrupt() {
        let mut cia = setup_cia();
        cia.write(TALO, 0x01);
        cia.write(TAHI, 0x00);
        cia.tick(); // LOAD0
        cia.tick(); // LOAD1
        cia.write(ICR, 0x81); // enable irq for timer a
        cia.write(CRA, 0b_0000_1001_u8);
        cia.tick(); // COUNT0|COUNT1
        assert!(!cia.interrupt());
        cia.tick(); // COUNT2
        assert!(!cia.interrupt());
        cia.tick(); // COUNT3|INT0
        assert!(!cia.interrupt());
        cia.tick(); // INT1
        assert_eq!(1, cia.timer_a.get_counter());
        assert!(cia.interrupt());
    }

    #[test]
    fn timer_b_interrupt() {
        let mut cia = setup_cia();
        cia.write(TBLO, 0x01);
        cia.write(TBHI, 0x00);
        cia.tick(); // LOAD0
        assert_eq!(0, cia.timer_b.get_counter());
        cia.tick(); // LOAD1
        assert_eq!(1, cia.timer_b.get_counter());
        cia.write(ICR, 0x82); // enable irq for timer b
        cia.write(CRB, 0b_0000_1001_u8);
        cia.tick(); // COUNT0|COUNT1
        assert!(!cia.interrupt());
        cia.tick(); // COUNT2
        assert!(!cia.interrupt());
        cia.tick(); // COUNT3|INT0
        assert!(!cia.interrupt());
        cia.tick(); // INT1
        assert_eq!(1, cia.timer_b.get_counter());
        assert!(cia.interrupt());
    }

    #[test]
    fn read_regs() {
        let mut cia = setup_cia();
        assert_eq!(0xff, cia.read(PRA));
        assert_eq!(0xff, cia.read(PRB));
        assert_eq!(0x00, cia.read(DDRA));
        assert_eq!(0x00, cia.read(DDRB));
        assert_eq!(0x00, cia.read(TALO));
        assert_eq!(0x00, cia.read(TAHI));
        assert_eq!(0x00, cia.read(TBLO));
        assert_eq!(0x00, cia.read(TBHI));
        assert_eq!(0x00, cia.read(TODTS));
        assert_eq!(0x00, cia.read(TODSEC));
        assert_eq!(0x00, cia.read(TODMIN));
        assert_eq!(0x00, cia.read(TODHR));
        assert_eq!(0x00, cia.read(SDR));
        assert_eq!(0x00, cia.read(ICR));
        assert_eq!(0x08, cia.read(CRA));
        assert_eq!(0x08, cia.read(CRB));
    }

    #[test]
    fn write_reg_0x00() {
        let mut cia = setup_cia();
        cia.write(PRA, 0xff);
        assert_eq!(0xff, cia.pra);
    }

    #[test]
    fn write_reg_0x01() {
        let mut cia = setup_cia();
        cia.write(PRB, 0xff);
        assert_eq!(0xff, cia.prb);
    }

    #[test]
    fn write_reg_0x02() {
        let mut cia = setup_cia();
        cia.write(DDRA, 0xff);
        assert_eq!(0xff, cia.ddra);
    }

    #[test]
    fn write_reg_0x03() {
        let mut cia = setup_cia();
        cia.write(DDRB, 0xff);
        assert_eq!(0xff, cia.ddrb);
    }

    #[test]
    fn write_reg_0x04() {
        let mut cia = setup_cia();
        cia.write(TALO, 0xab);
        assert_eq!(0xab, cia.timer_a.get_latch() & 0x00ff);
    }

    #[test]
    fn write_reg_0x05() {
        let mut cia = setup_cia();
        cia.write(TAHI, 0xcd);
        assert_eq!(0xcd, (cia.timer_a.get_latch() & 0xff00) >> 8);
    }

    #[test]
    fn write_reg_0x06() {
        let mut cia = setup_cia();
        cia.write(TBLO, 0xab);
        assert_eq!(0xab, cia.timer_b.get_latch() & 0x00ff);
    }

    #[test]
    fn write_reg_0x07() {
        let mut cia = setup_cia();
        cia.write(TBHI, 0xcd);
        assert_eq!(0xcd, (cia.timer_b.get_latch() & 0xff00) >> 8);
    }

    #[test]
    fn write_reg_0x0d() {
        let mut cia = setup_cia();
        cia.write(ICR, 0b10000011u8);
        assert_eq!(0b00000011u8, cia.irq_control.mask);
        cia.write(ICR, 0b00000010u8);
        assert_eq!(0b00000001u8, cia.irq_control.mask);
    }

    #[test]
    fn write_timer_a_value() {
        let mut cia = setup_cia();
        cia.write(TALO, 0xab);
        assert_eq!(0x0000, cia.timer_a.get_counter());
        cia.write(TAHI, 0xcd);
        assert_eq!(0x0000, cia.timer_a.get_counter());
        cia.tick();
        cia.tick();
        assert_eq!(0xcdab, cia.timer_a.get_counter());
    }

    #[test]
    fn write_timer_b_value() {
        let mut cia = setup_cia();
        cia.write(TBLO, 0xab);
        assert_eq!(0x00, cia.timer_b.get_counter());
        cia.write(TBHI, 0xcd);
        cia.tick();
        cia.tick();
        assert_eq!(0xcdab, cia.timer_b.get_counter());
    }

    // Program CIA1TAB - TA, TB, PB67 and ICR in cascaded mode
    //
    // Both latches are set to 2. TA counts system clocks, TB counts TA
    // underflows (cascaded). PB6 is high for one cycle when TA underflows,
    // PB7 is toggled when TB underflows. IMR is $02.
    //
    // TA  01 02 02 01 02 02 01 02 02 01 02 02
    // TB  02 02 02 01 01 01 00 00 02 02 02 02
    // PB  80 C0 80 80 C0 80 80 C0 00 00 40 00
    // ICR 00 01 01 01 01 01 01 01 03 83 83 83

    #[test]
    fn program_cia1tab() {
        let mut cia = setup_cia();
        cia.write(DDRB, 0x7f);
        cia.write(ICR, 0x82);
        cia.write(CRA, 0x00);
        cia.write(CRB, 0x00);
        cia.write(TALO, 0x02);
        cia.write(TAHI, 0x00);
        cia.write(TBLO, 0x02);
        cia.write(TBHI, 0x00);
        cia.tick();
        cia.tick();
        cia.write(CRB, 0x47);
        cia.write(CRA, 0x03);
        cia.tick(); // Count0|Count1
        cia.tick(); // Count2
        cia.tick(); // Count3
        assert_eq!(cia.timer_a.get_counter(), 0x01);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0x80);
        assert_eq!(cia.irq_control.data, 0x00);
        cia.tick(); // Count3|Underflow|Load1
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0xc0);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count2
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0x80);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count3
        assert_eq!(cia.timer_a.get_counter(), 0x01);
        assert_eq!(cia.timer_b.get_counter(), 0x01);
        assert_eq!(cia.read(PRB), 0x80);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count3|Underflow|Load1
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x01);
        assert_eq!(cia.read(PRB), 0xc0);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count2
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x01);
        assert_eq!(cia.read(PRB), 0x80);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count3
        assert_eq!(cia.timer_a.get_counter(), 0x01);
        assert_eq!(cia.timer_b.get_counter(), 0x00);
        assert_eq!(cia.read(PRB), 0x80);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count3|Underflow|Load1
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x00);
        assert_eq!(cia.read(PRB), 0xc0);
        assert_eq!(cia.irq_control.data, 0x01);
        cia.tick(); // Count2
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0x00);
        assert_eq!(cia.irq_control.data, 0x03);
        cia.tick(); // Count3
        assert_eq!(cia.timer_a.get_counter(), 0x01);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0x00);
        assert_eq!(cia.irq_control.data, 0x03); // 0x83
        cia.tick(); // Count3|Underflow|Load1
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0x40);
        assert_eq!(cia.irq_control.data, 0x03); // 0x83
        cia.tick(); // Count2
        assert_eq!(cia.timer_a.get_counter(), 0x02);
        assert_eq!(cia.timer_b.get_counter(), 0x02);
        assert_eq!(cia.read(PRB), 0x00);
        assert_eq!(cia.irq_control.data, 0x03); // 0x83
    }
}
