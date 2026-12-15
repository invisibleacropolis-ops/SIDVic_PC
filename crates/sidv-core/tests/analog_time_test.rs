//! Exercise real SID filters through clock changes, not a replacement filter.
#![cfg(feature = "ekv-filter")]

use sidv_core::{ChipConfig, ChipModel, FilterModel, SamplingMethod, Sid, clock};

#[test]
fn equal_absolute_clocks_have_equal_analog_trajectories() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Ekv;
        cfg.sampling_method = SamplingMethod::Resample;
        let seed = Sid::from_chip_config(&cfg);
        for (bus, ratio, reference_bus) in [
            (clock::PAL, 1.0 / 128.0, 500_000),
            (clock::NTSC, 1.0 / 128.0, 500_000),
            (clock::PAL, 1.0, 1_000_000),
            (clock::NTSC, 1.0, 1_000_000),
            (clock::PAL, 8.0, 2_000_000),
            (clock::NTSC, 8.0, 2_000_000),
        ] {
            let mut a = seed.clone();
            let mut b = seed.clone();
            a.set_sampling_parameters(SamplingMethod::Resample, bus, 48_000)
                .unwrap();
            a.set_live_clock(ratio);
            b.set_sampling_parameters(SamplingMethod::Resample, reference_bus, 48_000)
                .unwrap();
            b.set_live_clock(f64::from(bus) * ratio / f64::from(reference_bus));
            for sid in [&mut a, &mut b] {
                for (reg, value) in [
                    (0, 73),
                    (1, 19),
                    (5, 0),
                    (6, 0xf0),
                    (0x15, 3),
                    (0x16, 96),
                    (0x17, 0xa1),
                    (0x18, 0x1f),
                    (4, 0x21),
                ] {
                    sid.write(reg, value);
                }
                sid.set_live_ext_feedback(0.5);
                sid.set_live_res_drive(0.1);
            }
            for cycle in 0..20_000 {
                a.clock();
                b.clock();
                assert_eq!(
                    a.probe().filter,
                    b.probe().filter,
                    "{model:?} bus {bus} ratio {ratio}, tick {cycle}: same absolute clock"
                );
            }
        }
    }
}

#[test]
fn filter_switching_keeps_the_current_physical_time_step() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.sampling_method = SamplingMethod::Resample;
        let mut a = Sid::from_chip_config(&cfg);
        let mut b = a.clone();
        a.set_sampling_parameters(SamplingMethod::Resample, clock::NTSC, 48_000)
            .unwrap();
        b.set_sampling_parameters(SamplingMethod::Resample, 1_000_000, 48_000)
            .unwrap();
        b.set_live_clock(f64::from(clock::NTSC) / 1e6);
        for _ in 0..3 {
            for sid in [&mut a, &mut b] {
                sid.toggle_ekv_filter();
                sid.write(0x18, 0x1f);
                sid.write(0x17, 0x08);
                sid.write(0x16, 90);
                sid.set_ext_in_volts(0.2);
            }
            for cycle in 0..2000 {
                a.clock();
                b.clock();
                assert_eq!(a.probe().filter, b.probe().filter, "{model:?}, {cycle}");
            }
        }
    }
}

/// Drive the actual EXT IN/filter with the same continuous 200 Hz signal on
/// progressively finer chip grids. This is a numerical convergence check, not
/// a hardware transfer-function reference. The 1 MHz and finer responses must
/// stay within 1% of the 8 MHz solve.
#[test]
fn physical_filter_response_converges_as_the_time_grid_is_refined() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut levels = Vec::new();
        for hz in [250_000, 500_000, 1_000_000, 2_000_000, 4_000_000, 8_000_000] {
            let mut cfg = ChipConfig::new(model);
            cfg.filter_model = FilterModel::Ekv;
            cfg.sampling_method = SamplingMethod::Resample;
            cfg.clock_freq = hz;
            let mut sid = Sid::from_chip_config(&cfg);
            for (reg, value) in [(0x15, 0), (0x16, 50), (0x17, 8), (0x18, 0x1f)] {
                sid.write(reg, value);
            }
            let (mut re, mut im) = (0.0, 0.0);
            let count = hz / 20; // ten complete periods, after ten settling periods
            for tick in 0..2 * count {
                let phase = 2.0 * std::f64::consts::PI * 200.0 * f64::from(tick) / f64::from(hz);
                sid.set_ext_in_volts((0.05 * phase.sin()) as f32);
                sid.clock();
                if tick >= count {
                    let output = f64::from(sid.probe().filter.output);
                    re += output * phase.cos();
                    im += output * phase.sin();
                }
            }
            levels.push(2.0 * re.hypot(im) / f64::from(count));
        }
        let reference = levels[5];
        let errors: Vec<_> = levels.iter().map(|v| (v / reference - 1.0).abs()).collect();
        eprintln!("{model:?}: 250k..8M gain levels {levels:?}, relative errors {errors:?}");
        assert!(reference > 1.0, "must measure a real signal");
        assert!(
            errors[2..].iter().all(|&error| error < 0.01),
            "{model:?}: {errors:?}"
        );
        assert!(errors[4] < errors[0], "refinement should reduce gain error");
    }
}
