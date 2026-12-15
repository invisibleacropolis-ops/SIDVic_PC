use sidv_core::{ChipModel, Sid};

const CPU_FREQ: u32 = 985248;
const SAMPLE_FREQ: u32 = 44100;
const SAMPLE_COUNT: usize = 128;
const CYCLES_PER_SAMPLE: u32 = CPU_FREQ / SAMPLE_FREQ;

/// Verify each former PCM-vector scenario against a separately clocked actual
/// chip plus the declared acquisition/FIR. No regenerated PCM fixture is used.
fn assert_capture_matches_scalar(mut sid: Sid) {
    use sidv_core::sampler::fixed::{FixedReconstruction, ReconstructionKernel};
    use sidv_core::sampler::timeline::{CycleTimeline, TimedVoltageAcquisition};
    let mut reference = sid.clone();
    let mut timeline = CycleTimeline::new(1_000_000, CPU_FREQ, 1.0).unwrap();
    let mut acquisition = TimedVoltageAcquisition::new(reference.output_volts()).unwrap();
    let mut fixed = FixedReconstruction::new(
        ReconstructionKernel::prepare_acquired(1_000_000, SAMPLE_FREQ).unwrap(),
    );
    let delta = SAMPLE_COUNT as u32 * CYCLES_PER_SAMPLE;
    let mut expected = Vec::new();
    for _ in 0..delta {
        let interval = timeline.advance_cycle().unwrap();
        reference.clock_with_capture(|part, parts, volts| {
            acquisition
                .push_endpoint(interval.endpoint(part, parts).unwrap(), volts, |v| {
                    fixed.push_voltage(v).unwrap();
                    while let Some(v) = fixed.pop_voltage() {
                        expected.push(v);
                    }
                })
                .unwrap();
        });
    }
    let mut buffer = [0.0f64; SAMPLE_COUNT];
    let (n, rest) = sid.sample(delta, &mut buffer, 1);
    assert_eq!(rest, 0);
    assert_eq!(
        n,
        (u64::from(delta) * u64::from(SAMPLE_FREQ) / u64::from(CPU_FREQ)) as usize
    );
    assert_eq!(&buffer[..n], expected);
    let actual = sid.probe();
    let mut scalar = reference.probe();
    scalar.output_diagnostics = actual.output_diagnostics;
    assert_eq!(actual, scalar);
    assert_eq!(sid.read_digital_state(), reference.read_digital_state());
}
fn setup(sid: &mut Sid, voice: u8, waveform: u8, freq: u16, pw: u16, vol: u8) {
    let offset = voice * 7;
    let control = (waveform << 4) | 1;
    sid.write(offset, (freq & 0x00ff) as u8); // FREQ_LO
    sid.write(offset + 0x01, (freq >> 8) as u8); // FREQ_HI
    sid.write(offset + 0x02, (pw & 0x00ff) as u8); // PW_LO
    sid.write(offset + 0x03, (pw >> 8) as u8); // PW_HI
    sid.write(offset + 0x04, control); // CONTROL
    sid.write(offset + 0x05, 9); // ATTACK_DECAY
    sid.write(offset + 0x06, 0); // SUSTAIN_RELEASE
    sid.write(0x18, vol); // MODE_VOL
}

#[test]
fn filter_off() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(false);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_on() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_vol_8() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x18, 8); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_voice3_off() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x18, (0x08 << 4) | 0x04); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_hp_lp_lp() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x18, (0x07 << 4) | 0x04); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_filt_15() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x17, 0x0f); // RESFILT
    sid.write(0x18, (0x07 << 4) | 0x04); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_res_15() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x17, 0xf0); // RESFILT
    sid.write(0x18, (0x07 << 4) | 0x04); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_fc_255() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x15, 0xff); // FCLO
    sid.write(0x18, (0x07 << 4) | 0x04); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

#[test]
fn filter_fc_res_filt() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_external_filter_enabled(false);
    sid.set_filter_enabled(true);
    setup(&mut sid, 0, 4, 0x19b1, 0x0200, 4);
    setup(&mut sid, 1, 4, 0x29b1, 0x0100, 4);
    setup(&mut sid, 2, 4, 0x39b1, 0x0050, 4);
    sid.write(0x15, 0xff); // FCLO
    sid.write(0x17, 0xff); // RESFILT
    sid.write(0x18, (0x07 << 4) | 0x04); // MODE_VOL
    assert_capture_matches_scalar(sid);
}

// Filter curve parameter tests

#[test]
fn filter_curve_default() {
    let sid = Sid::new(ChipModel::Mos6581);
    assert!((sid.get_filter_curve() - 0.5).abs() < f64::EPSILON);
}

#[test]
fn filter_curve_set_get() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_filter_curve(0.2);
    assert!((sid.get_filter_curve() - 0.2).abs() < f64::EPSILON);
    sid.set_filter_curve(0.8);
    assert!((sid.get_filter_curve() - 0.8).abs() < f64::EPSILON);
}

#[test]
fn filter_curve_clamped() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_filter_curve(-0.5);
    assert!((sid.get_filter_curve() - 0.0).abs() < f64::EPSILON);
    sid.set_filter_curve(1.5);
    assert!((sid.get_filter_curve() - 1.0).abs() < f64::EPSILON);
}

/// Verify that different curve values produce different filter outputs
#[test]
fn filter_curve_affects_output() {
    fn sample_with_curve(curve: f64) -> Vec<f64> {
        let mut sid = Sid::new(ChipModel::Mos6581);
        sid.set_external_filter_enabled(false);
        sid.set_filter_enabled(true);
        sid.set_filter_curve(curve);
        // Route voice 1 through lowpass filter
        sid.write(0x00, 0xb1); // FREQ_LO
        sid.write(0x01, 0x19); // FREQ_HI
        sid.write(0x04, (2 << 4) | 1); // Sawtooth + gate
        sid.write(0x05, 0x00); // Attack=0, Decay=0
        sid.write(0x06, 0xf0); // Sustain=15, Release=0
        sid.write(0x15, 0x00); // FC_LO
        sid.write(0x16, 0x40); // FC_HI (mid-range cutoff)
        sid.write(0x17, 0x01); // RESFILT: voice 1 through filter
        sid.write(0x18, 0x1f); // Lowpass mode + volume 15
        sid.sample_frames(&mut [0.0f64; 128], 1); // settle the causal reconstruction
        // Diagnostic pin bypass can exceed host PCM range. Observe physical
        // volts so destination clipping cannot conceal the filter's response.
        let mut buffer = vec![0.0f64; 64];
        assert_eq!(sid.sample_frames(&mut buffer, 1), 64);
        buffer
    }

    let dark = sample_with_curve(0.0);
    let neutral = sample_with_curve(0.5);
    let bright = sample_with_curve(1.0);

    // Outputs should differ when curve changes
    assert_ne!(dark, neutral, "Dark and neutral should differ");
    assert_ne!(neutral, bright, "Neutral and bright should differ");
    assert_ne!(dark, bright, "Dark and bright should differ");
}
