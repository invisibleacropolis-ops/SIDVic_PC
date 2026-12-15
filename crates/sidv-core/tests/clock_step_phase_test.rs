//! Real resampler partial-call phase at a downward live clock step.
use sidv_core::{ChipConfig, ChipModel, FilterModel, Sid};

#[test]
fn down_clock_steps_keep_a_bounded_sample_phase_after_partial_calls() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Ekv;
        cfg.sample_freq = 48_000;
        sidv_core::prepare_reconstruction(&cfg);
        let mut seed = Sid::from_chip_config(&cfg);
        seed.set_live_clock(2.0);
        let mut out = [0i16; 256];
        for phase in 0..80 {
            let mut sid = seed.clone();
            sid.sample(phase, &mut out, 1);
            sid.set_live_clock(0.5);
            let (samples, rest) = sid.sample(1000, &mut out, 1);
            assert_eq!(rest, 0);
            assert!(
                samples >= 90,
                "{model:?} partial phase {phase}: only {samples} samples from 1000 cycles"
            );
        }
    }
}
