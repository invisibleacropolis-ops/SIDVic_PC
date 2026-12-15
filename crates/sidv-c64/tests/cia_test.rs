//! Behavioural tests for the CIA 6526 model (`sidv_c64::cia::Cia`).

use sidv_c64::cia::Cia;

const PRA: u8 = 0x00;
const PRB: u8 = 0x01;
const DDRA: u8 = 0x02;
const DDRB: u8 = 0x03;
const TALO: u8 = 0x04;
const TAHI: u8 = 0x05;
const TBLO: u8 = 0x06;
const TBHI: u8 = 0x07;
const TODTS: u8 = 0x08;
const TODSEC: u8 = 0x09;
const TODMIN: u8 = 0x0a;
const TODHR: u8 = 0x0b;
const ICR: u8 = 0x0d;
const CRA: u8 = 0x0e;
const CRB: u8 = 0x0f;

fn set_latch_a(cia: &mut Cia, value: u16) {
    cia.write(TALO, value as u8);
    cia.write(TAHI, (value >> 8) as u8);
}

fn set_latch_b(cia: &mut Cia, value: u16) {
    cia.write(TBLO, value as u8);
    cia.write(TBHI, (value >> 8) as u8);
}

fn counter_b(cia: &mut Cia) -> u16 {
    u16::from(cia.read(TBLO)) | (u16::from(cia.read(TBHI)) << 8)
}

fn tick_n(cia: &mut Cia, n: usize) {
    for _ in 0..n {
        cia.tick();
    }
}

#[test]
fn timer_a_period_is_latch_plus_one() {
    let mut cia = Cia::new();
    cia.write(ICR, 0x81);
    set_latch_a(&mut cia, 0x0100);
    cia.write(CRA, 0x11);
    let mut underflows = Vec::new();
    for cycle in 0..257 * 22 {
        cia.tick();
        // Reading the ICR clears the flags, so each underflow is seen once,
        // on the cycle it happens.
        if cia.read(ICR) & 0x01 != 0 {
            underflows.push(cycle);
        }
    }
    assert!(underflows.len() >= 21, "got {} underflows", underflows.len());
    for pair in underflows.windows(2).take(20) {
        assert_eq!(pair[1] - pair[0], 257);
    }
}

#[test]
fn one_shot_stops() {
    let mut cia = Cia::new();
    set_latch_a(&mut cia, 3);
    cia.write(CRA, 0x19);
    assert_eq!(cia.read(CRA) & 1, 1, "running right after the start write");
    let mut underflows = 0;
    for _ in 0..200 {
        cia.tick();
        if cia.read(ICR) & 0x01 != 0 {
            underflows += 1;
        }
    }
    assert_eq!(underflows, 1);
    assert_eq!(cia.read(CRA) & 1, 0);
}

#[test]
fn icr_read_clears_and_releases_irq() {
    let mut cia = Cia::new();
    cia.write(ICR, 0x81);
    set_latch_a(&mut cia, 2);
    cia.write(CRA, 0x11);
    assert!(!cia.interrupt());
    let mut cycles = 0;
    while !cia.interrupt() {
        cia.tick();
        cycles += 1;
        assert!(cycles < 50, "no IRQ raised");
    }
    assert_eq!(cia.read(ICR), 0x81);
    assert!(!cia.interrupt());
    assert_eq!(cia.read(ICR), 0x00);
}

#[test]
fn icr_mask_set_clear() {
    let mut cia = Cia::new();
    cia.write(ICR, 0x81);
    cia.write(ICR, 0x7f); // clears every mask bit
    set_latch_a(&mut cia, 2);
    cia.write(CRA, 0x11);
    tick_n(&mut cia, 20);
    assert!(!cia.interrupt(), "masked source must not raise the IRQ");
    assert_eq!(cia.read(ICR), 0x01, "flag is set, IR bit is not");

    // Bit 7 clear removes only the bits written as one.
    let mut cia = Cia::new();
    cia.write(ICR, 0x83);
    cia.write(ICR, 0x01);
    set_latch_a(&mut cia, 2);
    set_latch_b(&mut cia, 2);
    cia.write(CRB, 0x11);
    cia.write(CRA, 0x11);
    tick_n(&mut cia, 20);
    assert_eq!(cia.read(ICR), 0x83, "TB is still unmasked");
}

#[test]
fn timer_b_counts_timer_a() {
    let mut cia = Cia::new();
    cia.write(ICR, 0x01);
    set_latch_a(&mut cia, 3);
    set_latch_b(&mut cia, 0x0010);
    cia.write(CRB, 0x51); // start, force load, count TA underflows
    cia.write(CRA, 0x11);
    let mut underflows = 0u16;
    let mut cycles = 0;
    while underflows < 5 {
        cia.tick();
        cycles += 1;
        assert!(cycles < 100);
        if cia.read(ICR) & 0x01 != 0 {
            underflows += 1;
        }
    }
    // The cascade has a two-cycle delay; the next underflow is four cycles
    // after the last one.
    tick_n(&mut cia, 3);
    assert_eq!(counter_b(&mut cia), 0x0010 - 5);
}

#[test]
fn latch_hi_write_loads_stopped_timer() {
    let mut cia = Cia::new();
    cia.write(TALO, 0xab);
    assert_eq!(cia.read(TALO), 0x00);
    cia.write(TAHI, 0xcd);
    assert_eq!(cia.read(TAHI), 0x00, "load takes a cycle");
    tick_n(&mut cia, 2);
    assert_eq!(cia.read(TALO), 0xab);
    assert_eq!(cia.read(TAHI), 0xcd);
}

#[test]
fn reset_state_reads_like_a_6526() {
    let mut cia = Cia::new();
    assert_eq!(cia.read(PRA), 0xff);
    assert_eq!(cia.read(PRB), 0xff);
    assert_eq!(cia.read(DDRA), 0x00);
    assert_eq!(cia.read(CRA), 0x08);
    assert_eq!(cia.read(CRB), 0x08);
    assert!(!cia.interrupt());
}

#[test]
fn ports_read_latch_for_outputs_and_high_for_inputs() {
    let mut cia = Cia::new();
    cia.write(DDRA, 0x0f);
    cia.write(PRA, 0x05);
    assert_eq!(cia.read(PRA), 0xf5);
    assert_eq!(cia.port_a(), 0xf5);
    cia.write(DDRB, 0xff);
    cia.write(PRB, 0x3c);
    assert_eq!(cia.read(PRB), 0x3c);
    assert_eq!(cia.port_b(), 0x3c);
    assert_eq!(cia.read(DDRB), 0xff);
}

#[test]
fn register_index_wraps_at_sixteen() {
    let mut cia = Cia::new();
    cia.write(0x10 | DDRA, 0x81);
    assert_eq!(cia.read(DDRA), 0x81);
    assert_eq!(cia.read(0x30 | DDRA), 0x81);
}

#[test]
fn unloaded_timer_wraps_without_panicking() {
    let mut cia = Cia::new();
    cia.write(CRA, 0x01); // start without a force load: counter is 0
    tick_n(&mut cia, 100);
    cia.write(CRB, 0x01);
    tick_n(&mut cia, 100);
}

#[test]
fn flag_pin_falling_edge_sets_icr_bit_4() {
    let mut cia = Cia::new();
    cia.write(ICR, 0x90);
    cia.set_flag(true);
    tick_n(&mut cia, 5);
    assert!(!cia.interrupt());
    cia.set_flag(false);
    tick_n(&mut cia, 5);
    assert!(cia.interrupt());
    assert_eq!(cia.read(ICR), 0x90);
    // The edge is consumed: no second event while the pin stays low.
    tick_n(&mut cia, 5);
    assert_eq!(cia.read(ICR), 0x00);
}

#[test]
fn cnt_pin_clocks_timer_a_in_cnt_mode() {
    let mut cia = Cia::new();
    set_latch_a(&mut cia, 0x0010);
    cia.write(CRA, 0x31); // start, force load, count CNT edges
    tick_n(&mut cia, 5);
    assert_eq!(cia.read(TALO), 0x10, "no edges, no counting");
    for _ in 0..5 {
        cia.set_cnt(false);
        tick_n(&mut cia, 3);
        cia.set_cnt(true);
        tick_n(&mut cia, 3);
    }
    tick_n(&mut cia, 5);
    assert_eq!(cia.read(TALO), 0x10 - 5);
}

fn set_tod(cia: &mut Cia, hr: u8, min: u8, sec: u8, tenth: u8) {
    cia.write(TODHR, hr);
    cia.write(TODMIN, min);
    cia.write(TODSEC, sec);
    cia.write(TODTS, tenth); // starts the clock
}

fn pulses(cia: &mut Cia, n: usize) {
    for _ in 0..n {
        cia.tick_tod();
    }
}

fn read_tod(cia: &mut Cia) -> (u8, u8, u8, u8) {
    let hr = cia.read(TODHR); // latches
    let min = cia.read(TODMIN);
    let sec = cia.read(TODSEC);
    let tenth = cia.read(TODTS); // releases the latch
    (hr, min, sec, tenth)
}

#[test]
fn tod_advances_one_tenth_per_six_pulses_at_60hz() {
    let mut cia = Cia::new();
    set_tod(&mut cia, 0x01, 0x59, 0x59, 0x09);
    assert_eq!(read_tod(&mut cia), (0x01, 0x59, 0x59, 0x09));
    pulses(&mut cia, 5);
    assert_eq!(read_tod(&mut cia), (0x01, 0x59, 0x59, 0x09));
    pulses(&mut cia, 1);
    assert_eq!(read_tod(&mut cia), (0x02, 0x00, 0x00, 0x00));
}

#[test]
fn tod_divides_by_five_in_50hz_mode() {
    let mut cia = Cia::new();
    cia.write(CRA, 0x80);
    assert_eq!(cia.read(CRA), 0x80);
    set_tod(&mut cia, 0x01, 0x00, 0x00, 0x00);
    pulses(&mut cia, 5);
    assert_eq!(read_tod(&mut cia), (0x01, 0x00, 0x00, 0x01));
}

#[test]
fn tod_hours_toggle_pm_and_wrap_twelve_to_one() {
    let mut cia = Cia::new();
    set_tod(&mut cia, 0x11, 0x59, 0x59, 0x09);
    pulses(&mut cia, 6);
    assert_eq!(read_tod(&mut cia), (0x92, 0x00, 0x00, 0x00));
    set_tod(&mut cia, 0x92, 0x59, 0x59, 0x09);
    pulses(&mut cia, 6);
    assert_eq!(read_tod(&mut cia), (0x81, 0x00, 0x00, 0x00));
}

#[test]
fn tod_read_latch_holds_until_tenths_are_read() {
    let mut cia = Cia::new();
    set_tod(&mut cia, 0x01, 0x00, 0x00, 0x00);
    let hr = cia.read(TODHR);
    pulses(&mut cia, 60);
    assert_eq!(hr, 0x01);
    assert_eq!(cia.read(TODSEC), 0x00, "latched");
    assert_eq!(cia.read(TODTS), 0x00, "latched, and releases the latch");
    assert_eq!(cia.read(TODSEC), 0x01, "live again");
}

#[test]
fn tod_stops_after_hours_write_until_tenths_write() {
    let mut cia = Cia::new();
    cia.write(TODHR, 0x03);
    pulses(&mut cia, 60);
    assert_eq!(read_tod(&mut cia), (0x03, 0x00, 0x00, 0x00));
    cia.write(TODTS, 0x00);
    pulses(&mut cia, 6);
    assert_eq!(read_tod(&mut cia), (0x03, 0x00, 0x00, 0x01));
}

#[test]
fn tod_alarm_raises_icr_bit_2() {
    let mut cia = Cia::new();
    cia.write(CRB, 0x80); // TOD writes go to the alarm
    cia.write(TODHR, 0x01);
    cia.write(TODMIN, 0x00);
    cia.write(TODSEC, 0x00);
    cia.write(TODTS, 0x01);
    cia.write(CRB, 0x00);
    cia.write(ICR, 0x84);
    set_tod(&mut cia, 0x01, 0x00, 0x00, 0x00);
    pulses(&mut cia, 5);
    tick_n(&mut cia, 5);
    assert!(!cia.interrupt());
    pulses(&mut cia, 1);
    tick_n(&mut cia, 5);
    assert!(cia.interrupt());
    assert_eq!(cia.read(ICR), 0x84);
}
