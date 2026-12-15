//! Slow actual SID cycles produce a finite burst of fixed-time host frames.
use sidv_core::{CheckedConfig, ChipConfig, ChipModel, PreparedConfig, SamplingMethod, Sid};

fn slow_chip(model: ChipModel, rate: u32) -> Sid {
    let mut cfg = ChipConfig::new(model);
    cfg.clock_freq = 50_000;
    cfg.sample_freq = rate;
    cfg.sampling_method = SamplingMethod::Resample;
    cfg.circuit.clock_bend = 1.0 / 128.0;
    let mut sid = Sid::from_chip_config(&cfg);
    for (r, v) in [(0, 52), (1, 18), (4, 0x21), (6, 0xf0), (24, 15)] {
        sid.write(r, v);
    }
    sid
}

fn drain(sid: &mut Sid) -> Vec<f64> {
    let mut result = Vec::new();
    loop {
        let mut block = [0.0; 7];
        let (n, rest) = sid.sample(0, &mut block, 1);
        assert_eq!(rest, 0);
        result.extend_from_slice(&block[..n]);
        if n < block.len() {
            return result;
        }
    }
}

#[test]
fn slowest_cycle_retains_all_384khz_frames_across_zero_cycle_drains() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut small = slow_chip(model, 384_000);
        let mut whole = small.clone();
        for cycle in 1..=4 {
            let mut first = [0.0];
            assert_eq!(small.sample(1, &mut first, 1), (1, 0));
            let digital = small.read_digital_state();
            let mut a = first.to_vec();
            a.extend(drain(&mut small));
            assert_eq!(
                small.read_digital_state(),
                digital,
                "draining cannot clock a SID edge"
            );
            assert_eq!(small.cycle(), cycle);
            let mut block = [0.0; 1024];
            let (n, rest) = whole.sample(1, &mut block, 1);
            assert_eq!(rest, 0);
            assert_eq!(a, block[..n]);
            let expected_total = cycle * 384_000 * 128 / 50_000;
            let prior_total = (cycle - 1) * 384_000 * 128 / 50_000;
            assert_eq!(n as u64, expected_total - prior_total);
            assert_eq!(small.probe(), whole.probe());
        }
    }
}

#[test]
fn prepared_handover_preserves_partially_drained_actual_output_queue() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = slow_chip(model, 192_000);
        assert_eq!(sid.sample(1, &mut [0.0; 1], 1), (1, 0));
        let mut control = sid.clone();
        let mut prepared =
            PreparedConfig::build(CheckedConfig::new(*sid.chip_config()).unwrap(), 19);
        let before = sidv_core::resource_activity();
        sid.apply_prepared(&mut prepared);
        assert_eq!(sidv_core::resource_activity(), before);
        assert_eq!(sid.probe(), control.probe());
        let a = drain(&mut sid);
        let b = drain(&mut control);
        assert_eq!(a, b);
        assert_eq!(a.len(), 490);
        assert_eq!(sid.probe(), control.probe());
        let mut a = [0.0; 1024];
        let mut b = [0.0; 1024];
        assert_eq!(sid.sample(1, &mut a, 1), control.sample(1, &mut b, 1));
        assert_eq!(a, b);
    }
}

#[test]
fn rate_changes_start_a_new_output_epoch_without_advancing_the_physical_chip() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = slow_chip(model, 192_000);
        assert_eq!(sid.sample(1, &mut [0.0f64; 1], 1), (1, 0));
        let before = sid.probe();
        let registers = sid.read_digital_state();
        sid.set_sampling_parameters(SamplingMethod::Resample, 50_000, 48_000)
            .unwrap();
        assert_eq!(sid.probe(), before);
        assert_eq!(sid.read_digital_state(), registers);
        assert_eq!(
            sid.sample(0, &mut [0.0f64; 1024], 1),
            (0, 0),
            "the old epoch's 490 queued frames must be retired"
        );
        let paused = sid.probe();
        for _ in 0..17 {
            assert_eq!(sid.sample(0, &mut [0.0f64; 7], 1), (0, 0));
        }
        assert_eq!(
            sid.probe(),
            paused,
            "no elapsed input preserves the entire stream"
        );
        let mut scalar = sid.clone();
        let (frames, rest) = sid.sample(1, &mut [0.0f64; 256], 1);
        scalar.clock();
        assert_eq!((frames, rest), (122, 0));
        let actual = sid.probe();
        let mut expected = scalar.probe();
        expected.output_diagnostics = actual.output_diagnostics;
        assert_eq!(actual, expected);
        assert_eq!(sid.read_digital_state(), scalar.read_digital_state());
    }
}
