//! Actual SID transitions; constants/contracts are from the pinned upstream
//! waveform implementation, with hardware-test provenance recorded separately.
use sidv_core::{ChipConfig, ChipModel, Sid};

#[test]
fn short_test_pulse_does_not_instantly_erase_or_reseed_noise() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = Sid::from_chip_config(&ChipConfig::new(model));
        sid.write(0x0e, 0xff);
        sid.write(0x0f, 0xff);
        sid.write(0x12, 0x80);
        sid.clock_delta(3000);
        let before = sid.read_digital_state().shift_register[2];
        sid.write(0x12, 0x88);
        sid.clock();
        assert_eq!(
            sid.read_digital_state().shift_register[2],
            before,
            "{model:?}: short TEST holds the latched bits"
        );
        sid.write(0x12, 0x80);
        assert_ne!(
            sid.read_digital_state().shift_register[2],
            0x7ffff8,
            "release completes a shift, not a fixed reseed"
        );
    }
}

#[test]
fn combined_noise_changes_lfsr_and_survives_return_to_noise() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut combined = Sid::from_chip_config(&ChipConfig::new(model));
        let mut pure = combined.clone();
        combined.write(0x12, 0x90); // Noise + triangle at accumulator zero.
        pure.write(0x12, 0x80);
        combined.clock();
        pure.clock();
        assert_ne!(
            combined.read_digital_state().shift_register[2],
            pure.read_digital_state().shift_register[2],
            "{model:?}: real writeback must alter SRAM bits"
        );
        combined.write(0x12, 0x80);
        combined.clock();
        pure.clock();
        assert_ne!(
            combined.read(0x1b),
            pure.read(0x1b),
            "returning to noise retains the writeback damage"
        );
    }
}

#[test]
fn pulse_compare_reaches_output_on_the_following_cycle() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = Sid::from_chip_config(&ChipConfig::new(model));
        sid.write(0x11, 8);
        sid.write(0x12, 0x40);
        sid.clock_delta(2); // Drain the reset pulse latch with compare low.
        assert_eq!(sid.read(0x1b), 0);
        sid.write(0x11, 0); // Comparator becomes high, output is still delayed.
        sid.clock();
        assert_eq!(
            sid.read(0x1b),
            0,
            "{model:?}: width edits reach the pulse output one cycle later"
        );
        sid.clock();
        assert_eq!(sid.read(0x1b), 0xff);
    }
}

#[test]
fn readback_is_latched_and_8580_tri_saw_is_one_cycle_behind() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut sid = Sid::from_chip_config(&ChipConfig::new(model));
        sid.write(0x0e, 0xff);
        sid.write(0x0f, 0xff);
        sid.write(0x12, 0x28);
        sid.clock_delta(3);
        sid.write(0x12, 0x20);
        let mut previous = 0;
        for _ in 0..10 {
            sid.clock();
            let probe = sid.probe();
            let expected = if model == ChipModel::Mos8580 {
                previous
            } else {
                (probe.voices[2].waveform_out >> 4) as u8
            };
            assert_eq!(sid.read(0x1b), expected, "{model:?}");
            assert_eq!(sid.read(0x1b), expected);
            assert_eq!(
                sid.probe(),
                probe,
                "inspection cannot run a waveform phase again"
            );
            previous = (probe.voices[2].waveform_out >> 4) as u8;
        }
    }
}

#[test]
fn clone_and_digital_state_restore_preserve_waveform_phase_latches() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        for phase in 0..12 {
            let mut sid = Sid::from_chip_config(&cfg);
            sid.write(14, 0xff);
            sid.write(15, 0xff);
            sid.write(18, 0xa0);
            sid.clock_delta(phase);
            let state = sid.read_digital_state();
            let mut clone = sid.clone();
            let mut restored = Sid::from_chip_config(&cfg);
            restored.write_digital_state(&state);
            for n in 0..96 {
                if n == 20 {
                    for s in [&mut sid, &mut clone, &mut restored] {
                        s.write(18, 0x98);
                    }
                }
                if n == 23 {
                    for s in [&mut sid, &mut clone, &mut restored] {
                        s.write(18, 0x80);
                    }
                }
                for s in [&mut sid, &mut clone, &mut restored] {
                    s.clock();
                }
                assert_eq!(sid.read_digital_state(), clone.read_digital_state());
                assert_eq!(
                    sid.read_digital_state(),
                    restored.read_digital_state(),
                    "{model:?} phase {phase}, step {n}"
                );
                assert_eq!(sid.read(0x1b), restored.read(0x1b));
            }
        }
    }
}

#[test]
fn held_test_decay_phase_survives_a_digital_state_round_trip() {
    for (model, until_fade) in [(ChipModel::Mos6581, 50000), (ChipModel::Mos8580, 986000)] {
        let cfg = ChipConfig::new(model);
        let mut sid = Sid::from_chip_config(&cfg);
        sid.write(18, 0x98);
        sid.clock_delta(until_fade - 1);
        let mut restored = Sid::from_chip_config(&cfg);
        restored.write_digital_state(&sid.read_digital_state());
        for n in 0..10 {
            if n == 3 {
                sid.write(18, 0x80);
                restored.write(18, 0x80);
            }
            sid.clock();
            restored.clock();
            assert_eq!(sid.read_digital_state(), restored.read_digital_state());
        }
    }
}

#[test]
fn summed_wiring_isolates_noise_sram_from_the_diagnostic_combination_bus() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.circuit.wave_mixer = sidv_core::circuit::WaveMixer::Summed;
        let mut split = Sid::from_chip_config(&cfg);
        let mut pure = split.clone();
        split.write(18, 0x90);
        pure.write(18, 0x80);
        for _ in 0..100 {
            split.clock();
            pure.clock();
        }
        assert_eq!(
            split.read_digital_state().shift_register,
            pure.read_digital_state().shift_register
        );
        assert_ne!(
            split.read(0x1b),
            pure.read(0x1b),
            "OSC3 still reports the diagnostic bus"
        );
        split.write(18, 0x80);
        split.clock();
        pure.clock();
        assert_eq!(split.read(0x1b), pure.read(0x1b));
    }
}
