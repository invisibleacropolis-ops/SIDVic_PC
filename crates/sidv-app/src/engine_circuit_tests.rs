//! Production live-control application to an actual SID, not a stand-in chip.
use super::*;
use sidv_core::circuit::WaveMixer;

#[test]
fn idle_stack_control_preserves_strong_ps_and_removal_restores_it() {
    let mut cfg = ChipConfig::new(sidv_core::ChipModel::Mos6581);
    cfg.circuit.wave_mixer = WaveMixer::StrongPs;
    let mut actual = sidv_core::Sid::from_chip_config(&cfg);
    let mut expected = actual.clone();
    let base = configured_knobs(&cfg);
    for (reg, value) in [
        (0, 0xff),
        (1, 0xff),
        (2, 0xff),
        (3, 0x0f),
        (4, 0x61),
        (0x18, 15),
    ] {
        actual.write(reg, value);
        expected.write(reg, value);
    }
    for offsets in [[0.0; 7], [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], [0.0; 7]] {
        assert!(apply_chip_mod(&mut actual, &base, cfg.circuit.clock_bend, &offsets));
        expected.set_live_wave_mixer(if offsets[3] > 0.0 {
            WaveMixer::Summed
        } else {
            WaveMixer::StrongPs
        });
        for _ in 0..200 {
            actual.clock();
            expected.clock();
        }
        assert_eq!(actual.probe(), expected.probe());
        assert_eq!(actual.read_digital_state(), expected.read_digital_state());
    }
}

#[test]
fn idle_registry_controls_preserve_exact_saved_feedback_and_drive() {
    for model in [sidv_core::ChipModel::Mos6581, sidv_core::ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.circuit.res_drive = 0.123456;
        cfg.circuit.ext_feedback = 0.234567;
        let mut actual = sidv_core::Sid::from_chip_config(&cfg);
        let mut expected = actual.clone();
        for sid in [&mut actual, &mut expected] {
            for (reg, value) in [
                (0, 0x34),
                (1, 0x12),
                (4, 0x21),
                (5, 0),
                (6, 0xf0),
                (0x15, 7),
                (0x16, 0x80),
                (0x17, 0x9f),
                (0x18, 0x1f),
            ] {
                sid.write(reg, value);
            }
        }
        assert!(apply_chip_mod(
            &mut actual,
            &configured_knobs(&cfg),
            cfg.circuit.clock_bend,
            &[0.0; 7]
        ));
        for _ in 0..10000 {
            actual.clock();
            expected.clock();
        }
        assert_eq!(actual.probe(), expected.probe(), "{model:?}");
        let base = configured_knobs(&cfg);
        let mut moved_base = base;
        moved_base.res_boost = 50;
        moved_base.feedback = 40;
        assert!(apply_chip_mod(&mut actual, &moved_base, cfg.circuit.clock_bend, &[0.0; 7]));
        expected.set_live_res_drive(0.5);
        expected.set_live_ext_feedback(0.4);
        for _ in 0..1000 {
            actual.clock();
            expected.clock();
        }
        assert_eq!(
            actual.probe(),
            expected.probe(),
            "moved base remains effective"
        );
        assert!(apply_chip_mod(
            &mut actual,
            &base,
            cfg.circuit.clock_bend,
            &[0.0, 20.0, 10.0, 0.0, 0.0, 0.0, 0.0]
        ));
        expected.set_live_res_drive(0.32);
        expected.set_live_ext_feedback(0.33);
        for _ in 0..1000 {
            actual.clock();
            expected.clock();
        }
        assert_eq!(
            actual.probe(),
            expected.probe(),
            "registry modulation remains effective"
        );
        assert!(apply_chip_mod(&mut actual, &base, cfg.circuit.clock_bend, &[0.0; 7]));
        expected.set_live_res_drive(cfg.circuit.res_drive);
        expected.set_live_ext_feedback(cfg.circuit.ext_feedback);
        for _ in 0..1000 {
            actual.clock();
            expected.clock();
        }
        assert_eq!(
            actual.probe(),
            expected.probe(),
            "return to the exact saved base"
        );
    }
}

#[test]
fn clock_route_preserves_the_exact_configured_ratio_when_idle() {
    let mut cfg = ChipConfig::new(sidv_core::ChipModel::Mos8580);
    cfg.circuit.clock_bend = 1.73;
    let mut actual = sidv_core::Sid::from_chip_config(&cfg);
    let mut expected = actual.clone();
    let base = configured_knobs(&cfg);
    for sid in [&mut actual, &mut expected] {
        sid.write(0, 0x80);
        sid.write(1, 0x10);
        sid.write(4, 0x21);
        sid.write(5, 0);
        sid.write(6, 0xf0);
        sid.write(0x18, 0x0f);
    }
    assert!(apply_chip_mod(&mut actual, &base, cfg.circuit.clock_bend, &[0.0; 7]));
    for _ in 0..1000 { actual.clock(); expected.clock(); }
    assert_eq!(actual.probe(), expected.probe(), "idle route preserves 1.73× exactly");

    let mut offset = [0.0; 7];
    offset[6] = 12.0;
    assert!(apply_chip_mod(&mut actual, &base, cfg.circuit.clock_bend, &offset));
    expected.set_live_clock(2f64.powf(f64::from(base.clock + 12) / 12.0));
    for _ in 0..1000 { actual.clock(); expected.clock(); }
    assert_eq!(actual.probe(), expected.probe(), "clock route reaches actual chip");

    assert!(apply_chip_mod(&mut actual, &base, cfg.circuit.clock_bend, &[0.0; 7]));
    expected.set_live_clock(1.73);
    for _ in 0..1000 { actual.clock(); expected.clock(); }
    assert_eq!(actual.probe(), expected.probe(), "route removal restores exact ratio");
}
