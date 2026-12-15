//! Real circuit evolution observed without changing its digital clock count.
#![cfg(feature = "ekv-filter")]
use sidv_core::{ChipConfig, ChipModel, FilterModel, SamplingMethod, Sid, clock};

fn chip(model: ChipModel, hz: u32) -> Sid {
    let mut cfg = ChipConfig::new(model);
    cfg.clock_freq = hz;
    cfg.sampling_method = SamplingMethod::None;
    cfg.filter_model = FilterModel::Ekv;
    let mut sid = Sid::from_chip_config(&cfg);
    for (reg, value) in [
        (0, 0x34),
        (1, 0x12),
        (4, 0x21),
        (5, 0),
        (6, 0xf0),
        (0x15, 3),
        (0x16, 90),
        (0x17, 0x81),
        (0x18, 0x1f),
    ] {
        sid.write(reg, value);
    }
    sid.set_ext_in_volts(0.1);
    sid
}

#[test]
fn capture_preserves_actual_scalar_state_and_digital_edges() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for hz in [50_000, clock::PAL, clock::NTSC, 2_000_000] {
            let seed = chip(model, hz);
            for ratio in [1.0 / 128.0, 0.713, 1.0, 2.35, 8.0] {
                let mut observed = seed.clone();
                observed.set_live_clock(ratio);
                let mut scalar = observed.clone();
                let duration = 1.0 / (f64::from(hz) * ratio);
                for cycle in 1..=8 {
                    let mut count = 0;
                    let mut endpoint = 0.0;
                    observed.clock_with_capture(|part, parts, volts| {
                        count += 1;
                        assert_eq!(part, count);
                        assert!(duration / f64::from(parts) <= 1.02e-6 * (1.0 + 1e-14));
                        assert!(volts.is_finite());
                        endpoint = volts;
                    });
                    scalar.clock();
                    assert!(count > 0);
                    assert_eq!(observed.cycle(), cycle);
                    assert_eq!(observed.probe(), scalar.probe(), "{model:?}/{hz}/{ratio}");
                    assert_eq!(observed.read_digital_state(), scalar.read_digital_state());
                    assert_eq!(endpoint, scalar.output_volts());
                }
            }
        }
    }
}

#[test]
fn slow_clock_captures_real_board_evolution_between_digital_edges() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        // Four actual 1 us circuit solves per 250 kHz digital cycle. A second
        // SID explicitly evolves held inputs, then commits exactly one edge.
        let mut observed = chip(model, 250_000);
        let mut explicit = observed.clone();
        let mut varied_within_cycle = false;
        for _ in 0..64 {
            let mut voltages = [0.0; 4];
            observed.clock_with_capture(|part, parts, volts| {
                assert_eq!(parts, 4);
                voltages[(part - 1) as usize] = volts;
            });
            for &volts in &voltages {
                assert!(explicit.advance_analog_seconds(1e-6));
                assert_eq!(volts, explicit.output_volts());
            }
            explicit.clock_digital_edge();
            varied_within_cycle |= voltages.windows(2).any(|w| (w[1] - w[0]).abs() > 1e-9);
            assert_eq!(observed.probe(), explicit.probe());
            assert_eq!(observed.read_digital_state(), explicit.read_digital_state());
        }
        assert!(varied_within_cycle, "must observe a changing real circuit");
    }
}
