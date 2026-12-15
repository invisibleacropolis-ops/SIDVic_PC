//! Actual SID captures through rational time, aperture acquisition and the FIR.
use sidv_core::sampler::fixed::{
    CubicVoltageAcquisition, FixedReconstruction, ReconstructionError, ReconstructionKernel,
};
use sidv_core::sampler::timeline::{CycleTimeline, TimedVoltageAcquisition};
use sidv_core::{ChipConfig, ChipModel, SamplingMethod, Sid};
const ONE: u128 = 1 << 32;

fn chip(model: ChipModel) -> Sid {
    let mut cfg = ChipConfig::new(model);
    cfg.clock_freq = 1_000_000;
    cfg.sampling_method = SamplingMethod::None;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [
        (0, 52),
        (1, 18),
        (4, 0x21),
        (5, 0),
        (6, 0xf0),
        (22, 90),
        (23, 0x81),
        (24, 31),
    ] {
        sid.write(r, v);
    }
    sid
}

#[test]
fn real_cycles_keep_rational_time_and_fixed_host_counts_through_clock_edits() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for rate in [44_100, 48_000] {
            let mut sid = chip(model);
            let mut timeline = CycleTimeline::new(1_000_000, 1_000_000, 1.0).unwrap();
            let mut acquisition = TimedVoltageAcquisition::new(sid.output_volts()).unwrap();
            let mut output = FixedReconstruction::new(
                ReconstructionKernel::prepare_acquired(1_000_000, rate).unwrap(),
            );
            let mut count = 0;
            let mut expected_time = 0.0;
            for ratio in [1.0, 0.713, 8.0, 1.0 / 128.0, 2.35, 1.0] {
                let before = timeline.time();
                timeline.set_ratio(ratio).unwrap();
                assert_eq!(timeline.time(), before);
                // Preserve the actual floating physical frequency; do not
                // introduce a second clock quantization in the observation path.
                sid.set_live_clock(timeline.ratio());
                for _ in 0..128 {
                    let interval = timeline.advance_cycle().unwrap();
                    sid.clock_with_capture(|part, parts, v| {
                        acquisition
                            .push_endpoint(interval.endpoint(part, parts).unwrap(), v, |sample| {
                                output.push_voltage(sample).unwrap();
                                while let Some(v) = output.pop_voltage() {
                                    assert!(v.is_finite());
                                    count += 1;
                                }
                            })
                            .unwrap();
                    });
                    expected_time += 1.0 / timeline.ratio();
                    assert_eq!(acquisition.time(), timeline.time());
                    assert!((timeline.time() as f64 / ONE as f64 - expected_time).abs() < 1e-8);
                    let ticks = (timeline.time() / ONE) as u64;
                    assert_eq!(output.input_ticks(), ticks);
                    assert_eq!(count, ticks * u64::from(rate) / 1_000_000);
                }
            }
            assert_eq!(sid.cycle(), 6 * 128);
            assert!(count > 700, "must produce actual host-rate frames");
        }
    }
}

#[test]
fn timestamped_actual_voltage_segments_match_explicit_grid_intersections() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = chip(model);
        let mut timeline = CycleTimeline::new(1_000_000, 1_000_000, 0.713).unwrap();
        sid.set_live_clock(timeline.ratio());
        let mut actual = TimedVoltageAcquisition::new(sid.output_volts()).unwrap();
        let mut direct = CubicVoltageAcquisition::with_initial_voltage(sid.output_volts()).unwrap();
        let mut position = 0u128;
        let mut last = sid.output_volts();
        let mut observed = Vec::new();
        let mut expected = Vec::new();
        for _ in 0..512 {
            let interval = timeline.advance_cycle().unwrap();
            sid.clock_with_capture(|part, parts, v| {
                let end = interval.endpoint(part, parts).unwrap();
                actual.push_endpoint(end, v, |v| observed.push(v)).unwrap();
                // Independently enumerate grid intersections from this actual
                // circuit segment; direct aperture checks have separate exact
                // Gaussian-integration references in fixed_reconstruction_test.
                let first = position / ONE + 1;
                let last_grid = end / ONE;
                for tick in first..=last_grid {
                    let fraction = (tick * ONE - position) as f64 / (end - position) as f64;
                    let at_grid = last + (v - last) * fraction;
                    expected.push(direct.push_endpoint(ONE as u64, at_grid).unwrap().unwrap());
                }
                if !end.is_multiple_of(ONE) {
                    assert!(
                        direct
                            .push_endpoint((end % ONE) as u64, v)
                            .unwrap()
                            .is_none()
                    );
                }
                position = end;
                last = v;
            });
        }
        assert_eq!(observed.len(), expected.len());
        let error = observed
            .iter()
            .zip(&expected)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(error < 1e-12, "{model:?}: actual grid projection {error} V");
    }
}

#[test]
fn division_remainder_prevents_drift_on_actual_pal_cycles() {
    let mut sid = chip(ChipModel::Mos8580);
    sid.set_sampling_parameters(SamplingMethod::None, sidv_core::clock::PAL, 48_000)
        .unwrap();
    let mut timeline = CycleTimeline::new(1_000_000, sidv_core::clock::PAL, 1.0).unwrap();
    for cycle in 1..=10_000u128 {
        sid.clock();
        let interval = timeline.advance_cycle().unwrap();
        let expected = cycle * 1_000_000 * ONE / u128::from(sidv_core::clock::PAL);
        assert_eq!(interval.end, expected);
        assert_eq!(sid.cycle(), cycle as u64);
    }
    // Equivalent factorizations must retain the same physical-frequency clock;
    // an extra Q32 ratio quantizer would violate this existing analog contract.
    let mut a = CycleTimeline::new(1_000_000, sidv_core::clock::PAL, 1.0 / 128.0).unwrap();
    let mut b = CycleTimeline::new(
        1_000_000,
        500_000,
        f64::from(sidv_core::clock::PAL) / 128.0 / 500_000.0,
    )
    .unwrap();
    for _ in 0..128 {
        assert_eq!(a.advance_cycle(), b.advance_cycle());
    }
}

#[test]
fn invalid_timestamps_and_ratios_preserve_real_capture_continuation() {
    let mut sid = chip(ChipModel::Mos8580);
    let mut acquisition = TimedVoltageAcquisition::new(sid.output_volts()).unwrap();
    sid.clock_with_capture(|_, _, v| acquisition.push_endpoint(ONE, v, |_| {}).unwrap());
    let mut reference = acquisition.clone();
    for (end, volts, error) in [
        (ONE, 0.0, ReconstructionError::InvalidInterval),
        (2 * ONE, f64::NAN, ReconstructionError::InvalidVoltage),
        (9000 * ONE, 0.0, ReconstructionError::Capacity),
        (u128::MAX, 0.0, ReconstructionError::TimeOverflow),
    ] {
        assert_eq!(
            acquisition.push_endpoint(end, volts, |_| panic!("invalid endpoint emitted")),
            Err(error)
        );
        assert_eq!(acquisition.time(), ONE);
    }
    let mut a = Vec::new();
    let mut b = Vec::new();
    for tick in 2..128 {
        sid.clock_with_capture(|_, _, v| {
            acquisition
                .push_endpoint(tick * ONE, v, |v| a.push(v))
                .unwrap();
            reference
                .push_endpoint(tick * ONE, v, |v| b.push(v))
                .unwrap();
        });
    }
    assert_eq!(a, b);
    let mut timeline = CycleTimeline::new(1_000_000, 1_000_000, 0.713).unwrap();
    timeline.advance_cycle().unwrap();
    let mut reference = timeline.clone();
    assert_eq!(
        timeline.set_ratio(f64::NAN),
        Err(ReconstructionError::InvalidRatio)
    );
    assert_eq!(timeline.advance_cycle(), reference.advance_cycle());
}
