//! Accounting checks use the actual SID, its circuit probes and scalar clock API.
use sidv_core::{ChipConfig, ChipModel, FilterModel, SamplingMethod, Sid};

fn chip(model: ChipModel, method: SamplingMethod) -> Sid {
    let cfg = ChipConfig {
        filter_model: FilterModel::Ekv,
        sampling_method: method,
        clock_freq: 1_000_000,
        sample_freq: 48_000,
        ..ChipConfig::new(model)
    };
    let mut sid = Sid::from_chip_config(&cfg);
    for (reg, value) in [
        (0x00, 0x34),
        (0x01, 0x12),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x04, 0x21),
        (0x15, 0x07),
        (0x16, 0x80),
        (0x17, 0x91),
        (0x18, 0x1f),
    ] {
        sid.write(reg, value);
    }
    sid
}

#[test]
fn filtered_output_clocks_all_1000_cycles() {
    let mut sid = chip(ChipModel::Mos6581, SamplingMethod::Resample);
    let (_, rest) = sid.sample(1000, &mut [0; 256], 1);
    assert_eq!(rest, 0);
    assert_eq!(sid.probe().cycle, 1000);
    assert_eq!(sid.probe().voices[0].acc, 4_660_000);
}

#[test]
fn filtered_state_matches_actual_scalar_clocking() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = chip(model, SamplingMethod::Resample);
        let mut reference = sid.clone();
        let (_, rest) = sid.sample(1000, &mut [0; 256], 1);
        for _ in 0..1000 - rest {
            reference.clock();
        }
        assert_eq!(sid.read_digital_state(), reference.read_digital_state(), "{model:?}");
        let actual = sid.probe();
        let mut expected = reference.probe();
        expected.output_diagnostics = actual.output_diagnostics;
        assert_eq!(
            actual, expected,
            "{model:?}: physical state is independent of output conversion counters"
        );
    }
}

#[test]
fn public_multi_cycle_advance_has_the_same_physical_state() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for filter in [FilterModel::Ekv, FilterModel::Spline] {
            let mut cfg = ChipConfig::new(model);
            cfg.filter_model = filter;
            let mut sid = Sid::from_chip_config(&cfg);
            for (reg, value) in [
                (0, 0x34),
                (1, 0x12),
                (4, 0x21),
                (5, 0),
                (6, 0xf0),
                (0x17, 0x91),
                (0x18, 0x1f),
            ] {
                sid.write(reg, value);
            }
            let mut reference = sid.clone();
            for delta in [0, 1, 17, 1000] {
                sid.clock_delta(delta);
                for _ in 0..delta {
                    reference.clock();
                }
                assert_eq!(
                    sid.probe(),
                    reference.probe(),
                    "{model:?}/{filter:?}, {delta}"
                );
                assert_eq!(sid.read_digital_state(), reference.read_digital_state());
            }
        }
    }
}

const METHODS: [SamplingMethod; 2] = [SamplingMethod::None, SamplingMethod::Resample];

/// Host frame count follows physical elapsed time, with no 16.16 period drift.
#[test]
fn output_policy_honors_the_fixed_physical_time_rate() {
    for method in METHODS {
        let seed = chip(ChipModel::Mos6581, method);
        for ratio in [1.0 / 128.0, 1.0, 8.0] {
            let mut sid = seed.clone();
            sid.set_live_clock(ratio);
            let (n, rest) = sid.sample(1000, &mut [0; 8192], 1);
            assert_eq!(rest, 0);
            let expected = if method == SamplingMethod::None {
                1000
            } else {
                (1000.0 / ratio * 48_000.0 / 1_000_000.0) as usize
            };
            assert_eq!(n, expected, "{method:?}, ratio {ratio}");
        }
    }
}
/// Each returned consumption is checked against the real digital, filter and
/// board state, not just against the SID wrapper's cycle counter.
#[test]
fn every_method_and_buffer_boundary_matches_scalar_state() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for method in METHODS {
            let mut sid = chip(model, method);
            let mut reference = sid.clone();
            for ratio in [1.0, 8.0, 0.5, 1.0 / 128.0, 2.0, 1.0] {
                sid.set_live_clock(ratio);
                reference.set_live_clock(ratio);
                for (delta, len, stride) in [
                    (1000, 0, 1),
                    (1000, 1, 2),
                    (1000, 8, 0),
                    (0, 3, 1),
                    (1, 1, 1),
                    (31, 2, 2),
                    (1000, 7, 3),
                    (333, 256, 1),
                    (5000, 4096, 2),
                ] {
                    let mut output = vec![12345; len];
                    let (n, rest) = sid.sample(delta, &mut output, stride);
                    let capacity = len.checked_div(stride).unwrap_or(0);
                    assert!(n <= capacity && rest <= delta);
                    for _ in 0..delta - rest {
                        reference.clock();
                    }
                    assert_eq!(
                        sid.read_digital_state(),
                        reference.read_digital_state(),
                        "{model:?}/{method:?}, ratio {ratio}, {delta}/{len}/{stride}"
                    );
                    let actual = sid.probe();
                    let mut expected = reference.probe();
                    expected.output_diagnostics = actual.output_diagnostics;
                    assert_eq!(
                        actual, expected,
                        "{model:?}/{method:?}, ratio {ratio}, {delta}/{len}/{stride}"
                    );
                    for (i, value) in output.iter().enumerate() {
                        if stride == 0 || i % stride != 0 || i / stride >= n {
                            assert_eq!(*value, 12345, "unwritten lane/padding");
                        }
                    }
                }
            }
        }
    }
}

fn render(
    sid: &mut Sid,
    cycles: u32,
    chunks: &[u32],
    capacities: &[usize],
    stride: usize,
) -> Vec<i16> {
    let mut output = Vec::new();
    let mut remaining = cycles;
    let mut call = 0;
    while remaining > 0 {
        let delta = remaining.min(chunks[call % chunks.len()]);
        let frames = capacities[call % capacities.len()];
        let mut buffer = vec![0; frames * stride + stride - 1];
        let (n, rest) = sid.sample(delta, &mut buffer, stride);
        assert!(n > 0 || rest < delta, "renderer must make progress");
        remaining -= delta - rest;
        output.extend((0..n).map(|i| buffer[i * stride]));
        call += 1;
    }
    // A full last buffer can leave more host instants in this input cycle's bucket.
    loop {
        let mut buffer = [0; 64];
        let (n, rest) = sid.sample(0, &mut buffer, 1);
        assert_eq!(rest, 0);
        output.extend_from_slice(&buffer[..n]);
        if n < buffer.len() {
            break;
        }
    }
    output
}

#[test]
fn pcm_phase_state_and_rate_are_invariant_to_partitions_and_clock_edits() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for method in METHODS {
            for (clock, rate) in [(985_248, 44_100), (1_022_727, 96_000)] {
                let mut whole = chip(model, method);
                whole.set_sampling_parameters(method, clock, rate).unwrap();
                let mut split = whole.clone();
                for (step, ratio) in [1.0, 8.0, 0.5, 1.0 / 128.0, 2.0, 1.0]
                    .into_iter()
                    .enumerate()
                {
                    whole.set_live_clock(ratio);
                    split.set_live_clock(ratio);
                    // Real gate, frequency and volume writes at identical chip times.
                    for sid in [&mut whole, &mut split] {
                        sid.write(0x00, 0x34 + step as u8 * 9);
                        sid.write(0x04, if step == 2 { 0x20 } else { 0x21 });
                        sid.write(0x18, 0x1f - step as u8);
                    }
                    let a = render(&mut whole, 1057, &[u32::MAX], &[16384], 1);
                    let b = render(
                        &mut split,
                        1057,
                        &[1, 3, 79, 1000, 7],
                        &[1, 3, 16, 2, 127],
                        3,
                    );
                    assert_eq!(a, b, "{model:?}/{method:?}, {clock}/{rate}, step {step}");
                    assert_eq!(whole.probe(), split.probe());
                    assert_eq!(whole.read_digital_state(), split.read_digital_state());
                }
            }
        }
    }
}

/// The retired linear/one-cycle reconstruction is replaced by the actual fixed-
/// time path, not retained as a compatibility mode. Compare public sampling
/// against independently clocked real chips plus the declared aperture/FIR.
#[test]
fn direct_sampling_matches_explicit_actual_capture_and_reconstruction() {
    use sidv_core::sampler::fixed::{FixedReconstruction, ReconstructionKernel};
    use sidv_core::sampler::timeline::{CycleTimeline, TimedVoltageAcquisition};
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = chip(model, SamplingMethod::Resample);
        let mut reference = sid.clone();
        let mut time = CycleTimeline::new(1_000_000, 1_000_000, 1.0).unwrap();
        let mut acquire = TimedVoltageAcquisition::new(reference.output_volts()).unwrap();
        let mut fixed = FixedReconstruction::new(
            ReconstructionKernel::prepare_acquired(1_000_000, 48_000).unwrap(),
        );
        for ratio in [1.0, 0.713, 8.0, 1.0 / 128.0, 2.35] {
            sid.set_live_clock(ratio);
            reference.set_live_clock(ratio);
            time.set_ratio(ratio).unwrap();
            let mut expected = Vec::new();
            for _ in 0..512 {
                let interval = time.advance_cycle().unwrap();
                reference.clock_with_capture(|part, parts, volts| {
                    acquire
                        .push_endpoint(interval.endpoint(part, parts).unwrap(), volts, |v| {
                            fixed.push_voltage(v).unwrap();
                            while let Some(v) = fixed.pop_voltage() {
                                expected.push(sidv_core::output::pcm16(v));
                            }
                        })
                        .unwrap();
                });
            }
            assert_eq!(
                render(&mut sid, 512, &[1, 4, 17], &[1, 31, 2], 2),
                expected,
                "{model:?}, {ratio}"
            );
            assert_eq!(sid.read_digital_state(), reference.read_digital_state());
        }
    }
}
#[test]
fn frame_helper_respects_interleave_and_zero_capacity() {
    for method in METHODS {
        let mut sid = chip(ChipModel::Mos8580, method);
        let before = sid.probe();
        assert_eq!(sid.sample_frames(&mut [0; 3], 0), 0);
        assert_eq!(sid.sample_frames(&mut [0; 1], 2), 0);
        assert_eq!(sid.probe(), before);
        let mut output = [12345; 17];
        assert_eq!(sid.sample_frames(&mut output, 3), 5);
        for (i, sample) in output.iter().enumerate() {
            if i % 3 != 0 || i >= 15 {
                assert_eq!(*sample, 12345);
            }
        }
    }
}

#[test]
fn reset_discards_output_history_and_replays_the_real_chip() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for method in METHODS {
            let mut sid = chip(model, method);
            sid.set_live_clock(0.5);
            sid.reset();
            let mut reference = sid.clone();
            for (reg, value) in [(0, 0x87), (1, 0x43), (4, 0x21), (6, 0xf0), (0x18, 15)] {
                sid.write(reg, value);
            }
            render(&mut sid, 5000, &[5000], &[8192], 1);
            sid.reset();
            for chip in [&mut sid, &mut reference] {
                for (reg, value) in [(0, 0x34), (1, 0x12), (4, 0x21), (6, 0xf0), (0x18, 15)] {
                    chip.write(reg, value);
                }
            }
            assert_eq!(
                render(&mut sid, 2000, &[2000], &[8192], 1),
                render(&mut reference, 2000, &[1, 19, 47], &[1, 5, 31], 2),
                "{model:?}/{method:?}"
            );
            assert_eq!(sid.read_digital_state(), reference.read_digital_state());
            let actual = sid.probe();
            let mut expected = reference.probe();
            // Reset preserves the lifetime cycle counter, not the sample history.
            expected.cycle += 5000;
            assert_eq!(actual, expected);
        }
    }
}
