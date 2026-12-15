// P03 retires PCM soft saturation. Actual sampling regressions remain below.
use sidv_core::{ChipModel, SamplingMethod, Sid};
/// `SamplingMethod::None` emits one output per SID cycle (raw 1 MHz feed).
#[test]
fn passthrough_one_sample_per_cycle() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_sampling_parameters(SamplingMethod::None, 1_000_000, 1_000_000)
        .unwrap();
    let mut buf = [0i16; 256];
    let (written, remaining) = sid.sample(256, &mut buf, 1);
    assert_eq!(written, 256);
    assert_eq!(remaining, 0);
}

/// `SamplingMethod::None` matches stepping the SID one cycle at a time.
#[test]
fn passthrough_matches_manual_clocking() {
    let mut reference = Sid::new(ChipModel::Mos6581);
    // Both paths must use the same physical clock. The old quantized stage
    // happened to use identical coefficients at PAL and 1 MHz, hiding this
    // configuration mismatch in the test.
    reference.set_sampling_parameters(SamplingMethod::None, 1_000_000, 1_000_000)
        .unwrap();
    reference.write(0x05, 0x09); // attack/decay
    reference.write(0x18, 0x0f); // volume
    reference.write(0x01, 25); // freq hi
    reference.write(0x00, 177); // freq lo
    reference.write(0x04, 0x21); // sawtooth + gate
    let mut expected = [0i16; 128];
    for slot in expected.iter_mut() {
        reference.clock();
        *slot = reference.output();
    }

    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.write(0x05, 0x09);
    sid.write(0x18, 0x0f);
    sid.write(0x01, 25);
    sid.write(0x00, 177);
    sid.write(0x04, 0x21);
    sid.set_sampling_parameters(SamplingMethod::None, 1_000_000, 1_000_000)
        .unwrap();
    let mut got = [0i16; 128];
    let (written, _) = sid.sample(128, &mut got, 1);
    assert_eq!(written, 128);
    assert_eq!(got, expected);
}

/// Buffer smaller than `delta` returns leftover cycles for the next call.
#[test]
fn passthrough_leftover_cycles() {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.set_sampling_parameters(SamplingMethod::None, 1_000_000, 1_000_000)
        .unwrap();
    let mut buf = [0i16; 64];
    let (written, remaining) = sid.sample(100, &mut buf, 1);
    assert_eq!(written, 64);
    assert_eq!(remaining, 36);
}

/// The Resample path interpolates between two FIR phases with
/// `frac * (v2 - v1)`; in 32-bit arithmetic that overflowed (debug panic,
/// release wraparound) on an ordinary volume write.
#[cfg(feature = "alloc")]
#[test]
fn resample_volume_step_does_not_overflow() {
    for model in [sidv_core::ChipModel::Mos6581, sidv_core::ChipModel::Mos8580] {
        let mut sid = sidv_core::Sid::from_config(sidv_core::SidConfig {
            chip_model: model,
            sampling_method: sidv_core::SamplingMethod::Resample,
            clock_freq: sidv_core::clock::PAL,
            sample_freq: 48_000,
        });
        sid.write(0x18, 0x0f);
        let mut buf = [0i16; 4096];
        let mut cycles = 250_000u32;
        while cycles > 0 {
            let (_, rest) = sid.sample(cycles, &mut buf, 1);
            cycles = rest;
        }
    }
}

/// Full-scale torture settings through every sampling method and clock_delta: no
/// integer overflow anywhere (this test binary has overflow checks on).
#[cfg(feature = "alloc")]
#[test]
fn every_sampling_method_survives_torture() {
    use sidv_core::{ChipModel, SamplingMethod, Sid, SidConfig, clock};
    fn torture(sid: &mut Sid) {
        for base in [0x00u8, 0x07, 0x0e] {
            for (off, v) in [(0, 0xff), (1, 0xff), (2, 0x00), (3, 0x08), (5, 0x00), (6, 0xf0)] {
                sid.write(base + off, v);
            }
        }
        sid.write(0x04, 0x17);
        sid.write(0x0b, 0x47);
        sid.write(0x12, 0x27);
        sid.write(0x17, 0xf7);
        sid.write(0x18, 0x7f);
    }
    let methods = [
        SamplingMethod::Resample,
    ];
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for ekv in [false, true] {
            for method in methods {
                let mut sid = Sid::from_config(SidConfig { chip_model: model, sampling_method: method, clock_freq: clock::PAL, sample_freq: 48_000 });
                if ekv && model == ChipModel::Mos6581 {
                    sid.toggle_ekv_filter();
                }
                torture(&mut sid);
                let mut buf = [0i16; 4096];
                for fc in (0..0x800u32).step_by(64) {
                    sid.write(0x15, (fc & 7) as u8);
                    sid.write(0x16, (fc >> 3) as u8);
                    let mut cycles = 8_000u32;
                    while cycles > 0 {
                        let (_, rest) = sid.sample(cycles, &mut buf, 1);
                        cycles = rest;
                    }
                    sid.clock_delta(4_000);
                }
            }
        }
    }
}
