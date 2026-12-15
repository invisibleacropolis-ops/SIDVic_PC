use sidv_core::{ChipModel, Sid};
#[cfg(all(feature = "alloc", feature = "std"))]
use sidv_core::{SamplingMethod, SidConfig, clock};

#[rustfmt::skip]
static SID_DATA: [u16; 51] = [
    25, 177, 250, 28, 214, 250,
    25, 177, 250, 25, 177, 250,
    25, 177, 125, 28, 214, 125,
    32, 94, 750, 25, 177, 250,
    28, 214, 250, 19, 63, 250,
    19, 63, 250, 19, 63, 250,
    21, 154, 63, 24, 63, 63,
    25, 177, 250, 24, 63, 125,
    19, 63, 250,
];

/// Render the actual SID note sequence for the audible-output check.
/// Uses note sequence from SID_DATA with attack/decay envelope.
fn generate_sid_output() -> Vec<i16> {
    let mut sid = Sid::new(ChipModel::Mos6581);
    sid.write(0x05, 0x09); // AD1
    sid.write(0x06, 0x00); // SR1
    sid.write(0x18, 0x0f); // MODVOL

    let mut outputs = Vec::new();
    let mut i = 0;
    while i < SID_DATA.len() {
        sid.write(0x01, SID_DATA[i] as u8); // FREQHI1
        sid.write(0x00, SID_DATA[i + 1] as u8); // FREQLO1
        sid.write(0x04, 0x21); // CR1
        for _ in 0..SID_DATA[i + 2] {
            sid.clock_delta(22);
            outputs.push(sid.output());
        }
        sid.write(0x04, 0x20); // CR1
        for _ in 0..50 {
            sid.clock_delta(22);
            outputs.push(sid.output());
        }
        i += 3;
    }
    outputs
}

#[cfg(all(feature = "alloc", feature = "std"))]
#[test]
fn config_defaults_match_new() {
    let via_new = Sid::new(ChipModel::Mos6581);
    let via_config = Sid::from_config(SidConfig::default());
    // Compare a few observable defaults
    assert_eq!(via_new.output(), via_config.output());
}

#[cfg(all(feature = "alloc", feature = "std"))]
#[test]
fn config_allows_custom_params() {
    let mut sid = Sid::from_config(SidConfig {
        chip_model: ChipModel::Mos8580,
        sampling_method: SamplingMethod::Resample,
        clock_freq: clock::NTSC,
        sample_freq: 48_000u32,
    });
    // Smoke check: write and sample without panic
    let mut buf = [0i16; 8];
    let (_written, _remaining) = sid.sample(10_000, &mut buf, 1);
}

/// Number of times the signal changes direction (rises after falling or vice versa).
fn direction_reversals(out: &[i16]) -> usize {
    let mut reversals = 0;
    let mut prev_dir = 0i32;
    for w in out.windows(2) {
        let dir = (w[1] as i32 - w[0] as i32).signum();
        if dir != 0 {
            if prev_dir != 0 && dir != prev_dir {
                reversals += 1;
            }
            prev_dir = dir;
        }
    }
    reversals
}

/// The note sequence must actually gate the voice: a sounding sawtooth reverses
/// direction every period, while an ungated voice only drifts with the output DC.
#[test]
fn note_sequence_is_audible() {
    let outputs = generate_sid_output();
    let reversals = direction_reversals(&outputs);
    assert!(reversals > 50, "voice never sounded: {reversals} direction reversals");
}

#[test]
fn bulk_clock_preserves_digital_timing_against_single_cycle_execution() {
    // The retired PCM vector encoded the old output-stage algorithm. Keep a
    // direct digital timing check; board audio has independent circuit checks
    // and the current workspace's explicitly versioned WAV baselines.
    let mut bulk = Sid::new(ChipModel::Mos6581);
    let mut stepped = Sid::new(ChipModel::Mos6581);
    for chip in [&mut bulk, &mut stepped] {
        for (reg, value) in [(0x05, 0x09), (0x06, 0), (0x18, 0x0f)] {
            chip.write(reg, value);
        }
    }
    for note in SID_DATA.chunks_exact(3) {
        for chip in [&mut bulk, &mut stepped] {
            chip.write(0x01, note[0] as u8);
            chip.write(0x00, note[1] as u8);
        }
        for (control, duration) in [(0x21, note[2]), (0x20, 50)] {
            bulk.write(0x04, control);
            stepped.write(0x04, control);
            for _ in 0..duration {
                bulk.clock_delta(22);
                for _ in 0..22 { stepped.clock(); }
                let a = bulk.probe().voices[0];
                let b = stepped.probe().voices[0];
                assert_eq!((a.acc, a.env_counter, a.env_state, a.rate_counter, a.exp_counter),
                           (b.acc, b.env_counter, b.env_state, b.rate_counter, b.exp_counter));
                assert_eq!(bulk.cycle(), stepped.cycle());
            }
        }
    }
}

/// Full-scale voices at maximum frequency with sync and ring, resonance 15, every
/// voice filtered, LP+BP+HP and maximum cutoff drive the spline filter's
/// `w0 * Vhp` product past i32 (as in C++ reSID, where it is undefined behaviour).
#[test]
fn extreme_filter_settings_do_not_overflow() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = Sid::new(model);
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
        for fc in (0..0x800u32).step_by(8) {
            sid.write(0x15, (fc & 7) as u8);
            sid.write(0x16, (fc >> 3) as u8);
            for _ in 0..500 {
                sid.clock();
            }
            sid.clock_delta(500);
        }
    }
}
