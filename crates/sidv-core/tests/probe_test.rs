use sidv_core::{ChipConfig, ChipModel, EnvState, Sid};

fn sid() -> Sid {
    Sid::from_chip_config(&ChipConfig::new(ChipModel::Mos6581))
}

#[test]
fn acc_advances_by_freq() {
    let mut s = sid();
    s.write(0x00, 0x34);
    s.write(0x01, 0x12);
    let start = s.probe().voices[0].acc;
    for _ in 0..100 {
        s.clock();
    }
    let p = s.probe();
    assert_eq!(p.voices[0].freq, 0x1234);
    assert_eq!(p.voices[0].acc, (start + 100 * 0x1234) & 0xff_ffff);
}

#[test]
fn test_bit_holds_acc_zero() {
    let mut s = sid();
    s.write(0x00, 0x00);
    s.write(0x01, 0x40);
    s.write(0x04, 0x08);
    for _ in 0..1000 {
        s.clock();
    }
    assert_eq!(s.probe().voices[0].acc, 0);
    s.write(0x04, 0x00);
    for _ in 0..10 {
        s.clock();
    }
    assert_ne!(s.probe().voices[0].acc, 0);
}

/// reSID's measured rate-counter periods; the attack takes 255 steps of one period.
const P: [u32; 16] = [9, 32, 63, 95, 149, 220, 267, 313, 392, 977, 1954, 3126, 3907, 11720, 19532, 31251];

#[test]
fn attack_rate_periods() {
    for (r, &period) in P.iter().enumerate() {
        let mut s = sid();
        s.write(0x05, (r as u8) << 4);
        s.write(0x06, 0xf0);
        s.write(0x04, 0x01);
        s.clock();
        assert_eq!(s.probe().voices[0].env_state, EnvState::Attack);
        let mut count = 1u32;
        while s.probe().voices[0].env_counter != 255 {
            s.clock();
            count += 1;
            assert!(count < 300 * (period + 1), "rate {r} never reached 255");
        }
        // Reaching 255 ends the attack phase.
        assert_eq!(s.probe().voices[0].env_state, EnvState::DecaySustain);
        let per_step = count / 255;
        assert!((period..=period + 1).contains(&per_step), "rate {r}: {per_step} cycles/step, expected {period}");
    }
}

#[test]
fn filter_regs_reflected() {
    let mut s = sid();
    for (r, v) in [(0x15, 0x05), (0x16, 0xa0), (0x17, 0xf7), (0x18, 0x3f)] {
        s.write(r, v);
    }
    let f = s.probe().filter;
    assert_eq!(f.fc, (0xa0 << 3) | 5);
    assert_eq!(f.res, 0xf);
    assert_eq!(f.filt, 7);
    assert_eq!(f.mode, 3);
    assert_eq!(f.vol, 0xf);
}

#[test]
fn probe_does_not_disturb() {
    let mut a = sid();
    let mut b = sid();
    for s in [&mut a, &mut b] {
        for (r, v) in [(0x18, 0x1f), (0x17, 0xf1), (0x16, 0x40), (0x05, 0x09), (0x06, 0xf0), (0x01, 0x1c), (0x04, 0x41), (0x03, 0x08)] {
            s.write(r, v);
        }
    }
    for i in 0..20_000 {
        a.clock();
        b.clock();
        let _ = a.probe();
        assert_eq!(a.output(), b.output(), "diverged at cycle {i}");
    }
}

#[test]
fn cycle_counts_every_path() {
    let mut s = sid();
    s.clock();
    s.clock_delta(9);
    let mut buf = [0i16; 64];
    let (_, rest) = s.sample(1000, &mut buf, 1);
    assert_eq!(s.cycle(), 10 + (1000 - rest) as u64);
    assert_eq!(s.probe().cycle, s.cycle());
}

/// The data bus value of a write decays to 0 after ~0x2000 cycles, whichever clocking
/// path is used (reads of write-only registers return the bus value).
#[test]
fn bus_value_decays_when_sampling() {
    let mut s = sid();
    s.write(0x00, 0xaa);
    assert_eq!(s.read(0x00), 0xaa);
    let mut buf = [0i16; 4096];
    let mut cycles = 0x3000u32;
    while cycles > 0 {
        let (_, rest) = s.sample(cycles, &mut buf, 1);
        cycles = rest;
    }
    assert_eq!(s.read(0x00), 0x00);
}

/// Minor: the probe shows the filter's computed cutoff control value (spline: w0
/// coefficient; EKV: the cutoff DAC output voltage code), not just the register.
#[test]
fn probe_shows_cutoff_dac() {
    for cfg in [ChipConfig::new(ChipModel::Mos8580), ChipConfig::new(ChipModel::Mos6581)] {
        let mut s = Sid::from_chip_config(&cfg);
        s.write(0x15, 0x00);
        s.write(0x16, 0x00);
        let low = s.probe().filter.cutoff_dac;
        s.write(0x15, 0x07);
        s.write(0x16, 0xff);
        let high = s.probe().filter.cutoff_dac;
        assert!(high > low, "{:?}: cutoff {low} -> {high}", cfg.model);
    }
}
