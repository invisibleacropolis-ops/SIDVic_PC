//! Actual SID supply handover and board capacitor continuity.
use sidv_core::{ChipConfig, ChipModel, Sid, SupplyStatus, VddSteps};
#[test]
fn prepared_live_supply_step_preserves_actual_capacitor_charge_without_elapsed_time() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.circuit.res_drive = 0.4;
        cfg.circuit.ext_feedback = 0.3;
        let base = match model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        let steps = VddSteps::prepare(&cfg, base, base + 1.0);
        let mut live = Sid::from_chip_config(&cfg);
        live.set_vdd_steps(steps);
        for (r, v) in [
            (0, 52),
            (1, 18),
            (4, 0x21),
            (6, 0xf0),
            (21, 0),
            (22, 64),
            (23, 0xf8),
            (24, 0x2f),
        ] {
            live.write(r, v);
        }
        live.set_ext_in_volts(0.05);
        live.clock_delta(10_000);
        let before = live.probe();
        let digital = live.read_digital_state();
        assert_eq!(live.set_live_vdd(base + 1.0), SupplyStatus::Applied);
        let after = live.probe();
        let mut cold_cfg = cfg;
        match model {
            ChipModel::Mos6581 => cold_cfg.circuit.mos6581.vdd = base + 1.0,
            ChipModel::Mos8580 => cold_cfg.circuit.mos8580.vdd = base + 1.0,
        };
        let cold = Sid::from_chip_config(&cold_cfg).probe();
        println!(
            "{model:?} before board=({:.12},{:.12},{:.12}), live step=({:.12},{:.12},{:.12}), cold=({:.12},{:.12},{:.12})",
            before.ext.base_volts,
            before.ext.coupling_volts,
            before.ext.output_volts,
            after.ext.base_volts,
            after.ext.coupling_volts,
            after.ext.output_volts,
            cold.ext.base_volts,
            cold.ext.coupling_volts,
            cold.ext.output_volts
        );
        assert_eq!(digital, live.read_digital_state());
        assert_eq!(before.cycle, after.cycle);
        for i in 0..2 {
            assert!(
                (before.physical_filter.unwrap().charge_coulombs[i]
                    - after.physical_filter.unwrap().charge_coulombs[i])
                    .abs()
                    < 1e-18
            );
        }
        assert_eq!(
            before.resonance.unwrap().coupling_coulombs,
            after.resonance.unwrap().coupling_coulombs
        );
        assert_eq!(
            before.resonance.unwrap().output_coulombs,
            after.resonance.unwrap().output_coulombs
        );
        assert_eq!(
            before.ext_feedback.unwrap().coupling_charge_coulombs,
            after.ext_feedback.unwrap().coupling_charge_coulombs
        );
        assert_eq!(
            before.ext_feedback.unwrap().buffer_charge_coulombs,
            after.ext_feedback.unwrap().buffer_charge_coulombs
        );
        assert!(
            (before.ext.base_volts - after.ext.base_volts).abs() < 1e-10,
            "base capacitor voltage must not jump without time"
        );
        assert!(
            (before.ext.coupling_volts - after.ext.coupling_volts).abs() < 1e-10,
            "output coupling capacitor voltage must not jump without time"
        );
    }
}

#[test]
fn cold_and_live_supply_histories_have_distinct_initial_physical_state() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let base = match model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        let mut live = Sid::from_chip_config(&cfg);
        live.set_vdd_steps(VddSteps::prepare(&cfg, base, base + 1.0));
        let before = live.probe();
        assert_eq!(live.set_live_vdd(base + 1.0), SupplyStatus::Applied);
        let changed = live.probe();
        let mut target = cfg;
        match model {
            ChipModel::Mos6581 => target.circuit.mos6581.vdd = base + 1.0,
            ChipModel::Mos8580 => target.circuit.mos8580.vdd = base + 1.0,
        };
        let mut cold = Sid::from_chip_config(&target);
        let initial = cold.probe();
        println!(
            "{model:?} initial live board {:?}, cold board {:?}; live filter charges {:?}, cold {:?}",
            changed.ext,
            initial.ext,
            changed.physical_filter.unwrap().charge_coulombs,
            initial.physical_filter.unwrap().charge_coulombs
        );
        assert!((before.ext.base_volts - changed.ext.base_volts).abs() < 1e-10);
        assert!((changed.ext.base_volts - initial.ext.base_volts).abs() > 0.01);
        assert_eq!(changed.cycle, 0);
        assert_eq!(initial.cycle, 0);
        for ticks in [200_000, 800_000] {
            live.clock_delta(ticks);
            cold.clock_delta(ticks);
            let a = live.probe();
            let b = cold.probe();
            println!(
                "{model:?} cycles {}: base live {:.12}, cold {:.12}; cap live {:.12}, cold {:.12}; pin live {:.12}, cold {:.12}",
                a.cycle,
                a.ext.base_volts,
                b.ext.base_volts,
                a.ext.coupling_volts,
                b.ext.coupling_volts,
                live.audio_out_volts().unwrap(),
                cold.audio_out_volts().unwrap()
            );
        }
        let a = live.probe();
        let b = cold.probe();
        assert!(
            (a.ext.base_volts - b.ext.base_volts).abs() < 1e-4,
            "same pin and supply must converge to the same board operating point"
        );
        assert!((a.ext.coupling_volts - b.ext.coupling_volts).abs() < 1e-4);
    }
}

#[test]
fn prepared_base_supply_handover_matches_live_step_from_identical_state() {
    use sidv_core::{CheckedConfig, PreparedConfig};
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let base = match model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        let mut a = Sid::from_chip_config(&cfg);
        a.set_vdd_steps(VddSteps::prepare(&cfg, base, base + 1.0));
        for (r, v) in [(21, 0), (22, 64), (23, 0xf8), (24, 0x2f)] {
            a.write(r, v);
        }
        a.set_ext_in_volts(0.05);
        a.clock_delta(5000);
        let mut b = a.clone();
        let mut target = cfg;
        match model {
            ChipModel::Mos6581 => target.circuit.mos6581.vdd = base + 1.0,
            ChipModel::Mos8580 => target.circuit.mos8580.vdd = base + 1.0,
        };
        let mut prepared = PreparedConfig::build(CheckedConfig::new(target).unwrap(), 61);
        let resources = sidv_core::resource_activity();
        assert_eq!(a.set_live_vdd(base + 1.0), SupplyStatus::Applied);
        b.apply_prepared(&mut prepared);
        assert_eq!(resources, sidv_core::resource_activity());
        for ticks in [0, 1000] {
            a.clock_delta(ticks);
            b.clock_delta(ticks);
            let x = a.probe();
            let y = b.probe();
            assert!(
                (x.ext.base_volts - y.ext.base_volts).abs() < 1e-10,
                "{model:?} base after {ticks}"
            );
            assert!(
                (x.ext.coupling_volts - y.ext.coupling_volts).abs() < 1e-10,
                "{model:?} cap after {ticks}"
            );
            assert!(
                (x.ext.output_volts - y.ext.output_volts).abs() < 1e-10,
                "{model:?} output after {ticks}"
            );
        }
    }
}

#[test]
fn resetting_a_physical_sid_keeps_its_absolute_board_input_reference() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let mut reset = Sid::from_chip_config(&cfg);
        let mut cold = Sid::from_chip_config(&cfg);
        reset.clock_delta(10_000);
        reset.reset();
        reset.clock_delta(1_000_000);
        cold.clock_delta(1_000_000);
        let a = reset.probe();
        let b = cold.probe();
        println!(
            "{model:?} reset base {:.12}, cold {:.12}; cap {:.12} / {:.12}",
            a.ext.base_volts, b.ext.base_volts, a.ext.coupling_volts, b.ext.coupling_volts
        );
        assert!((a.ext.base_volts - b.ext.base_volts).abs() < 1e-4);
        assert!((a.ext.coupling_volts - b.ext.coupling_volts).abs() < 1e-4);
    }
}
