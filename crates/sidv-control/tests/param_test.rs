use sidv_control::param::{Registers, SidParam, display};

#[test]
fn frequency_splits_into_lo_then_hi() {
    let mut r = Registers::default();
    let writes = r.set(SidParam::Freq(1), 0x1234);
    assert_eq!(writes.as_slice(), &[(0x07, 0x34), (0x08, 0x12)]);
    assert_eq!(r.get(SidParam::Freq(1)), 0x1234);
}

#[test]
fn pulse_width_is_12_bits() {
    let mut r = Registers::default();
    assert_eq!(r.set(SidParam::PulseWidth(2), 0xfff).as_slice(), &[(0x10, 0xff), (0x11, 0x0f)]);
    assert_eq!(r.set(SidParam::PulseWidth(2), 0x1fff).as_slice(), &[(0x10, 0xff), (0x11, 0x0f)], "clamped");
}

#[test]
fn cutoff_is_3_low_bits_and_8_high_bits() {
    let mut r = Registers::default();
    assert_eq!(r.set(SidParam::Cutoff, 0x7ff).as_slice(), &[(0x15, 0x07), (0x16, 0xff)]);
    assert_eq!(r.set(SidParam::Cutoff, 0x401).as_slice(), &[(0x15, 0x01), (0x16, 0x80)]);
    assert_eq!(r.get(SidParam::Cutoff), 0x401);
}

#[test]
fn control_bits_keep_the_other_bits() {
    let mut r = Registers::default();
    r.set(SidParam::Saw(0), 1);
    r.set(SidParam::Gate(0), 1);
    assert_eq!(r.raw()[0x04], 0x21);
    assert_eq!(r.set(SidParam::Gate(0), 0).as_slice(), &[(0x04, 0x20)]);
    r.set(SidParam::Pulse(0), 1);
    r.set(SidParam::Ring(0), 1);
    r.set(SidParam::Sync(0), 1);
    r.set(SidParam::Test(0), 1);
    r.set(SidParam::Noise(0), 1);
    r.set(SidParam::Triangle(0), 1);
    assert_eq!(r.raw()[0x04], 0xfe);
}

#[test]
fn nibbles_keep_their_neighbour() {
    let mut r = Registers::default();
    r.set(SidParam::Attack(2), 0x0a);
    r.set(SidParam::Decay(2), 0x05);
    assert_eq!(r.raw()[0x13], 0xa5);
    r.set(SidParam::Sustain(2), 0x0f);
    r.set(SidParam::Release(2), 0x03);
    assert_eq!(r.raw()[0x14], 0xf3);
    r.set(SidParam::Resonance, 0x0c);
    r.set(SidParam::FilterVoice(0), 1);
    r.set(SidParam::FilterExt, 1);
    assert_eq!(r.raw()[0x17], 0xc9);
    r.set(SidParam::Volume, 0x0f);
    r.set(SidParam::LowPass, 1);
    r.set(SidParam::HighPass, 1);
    r.set(SidParam::Voice3Off, 1);
    assert_eq!(r.raw()[0x18], 0xdf);
    assert_eq!(r.set(SidParam::BandPass, 1).as_slice(), &[(0x18, 0xff)]);
}

#[test]
fn every_param_round_trips_its_max() {
    for p in SidParam::all() {
        let mut r = Registers::default();
        r.set(p, p.max());
        assert_eq!(r.get(p), p.max(), "{p:?}");
        r.set(p, 0);
        assert_eq!(r.get(p), 0, "{p:?}");
    }
    assert_eq!(SidParam::all().len(), 3 * 14 + 11);
}

#[test]
fn display_in_musical_units() {
    let pal = 985_248;
    assert_eq!(display(SidParam::Freq(0), 0x1cd6, pal), "433.5 Hz");
    assert_eq!(display(SidParam::PulseWidth(0), 0x800, pal), "50.0 %");
    assert_eq!(display(SidParam::Attack(0), 0, pal), "2 ms");
    assert_eq!(display(SidParam::Attack(0), 15, pal), "8 s");
    assert_eq!(display(SidParam::Decay(0), 9, pal), "750 ms");
    assert_eq!(display(SidParam::Release(0), 15, pal), "24 s");
    assert_eq!(display(SidParam::Sustain(0), 15, pal), "15");
    assert_eq!(display(SidParam::Gate(0), 1, pal), "on");
}

#[test]
fn from_raw_registers() {
    let mut raw = [0u8; 25];
    raw[0x00] = 0xd6;
    raw[0x01] = 0x1c;
    raw[0x04] = 0x41;
    let r = Registers::from_raw(raw);
    assert_eq!(r.get(SidParam::Freq(0)), 0x1cd6);
    assert_eq!(r.get(SidParam::Pulse(0)), 1);
    assert_eq!(r.get(SidParam::Gate(0)), 1);
}
