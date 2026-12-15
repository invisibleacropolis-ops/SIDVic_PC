//! Phase 3 rack power-supply tests: Fantasy Regulated isolation vs SharedRail sag.

use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
use sidv_core::circuit::Circuit;
use sidv_core::{
    ChipConfig, ChipModel, FilterModel, RackSupplyConfig, SamplingMethod, SupplyMode,
};

fn fantasy_machine(count: usize, model: ChipModel) -> Machine {
    let mut chip = ChipConfig::new(model);
    chip.filter_model = FilterModel::Ekv;
    chip.circuit = Circuit::FANTASY;
    chip.sampling_method = SamplingMethod::Resample;
    chip.sample_freq = 48_000;
    let sids = (0..count)
        .map(|i| SidSlot {
            base: 0xd400 + (i as u16) * 0x20,
            chip,
        })
        .collect();
    let mut m = Machine::new(&MachineConfig {
        video: VideoStandard::Pal,
        sids,
    });
    m.prepare_audio_storage(8192);
    m
}

fn drive_voice(m: &mut Machine, sid: usize, active: bool) {
    m.write_sid(sid, 0x01, 0x18);
    m.write_sid(sid, 0x05, 0x00);
    m.write_sid(sid, 0x06, 0xf0);
    m.write_sid(sid, 0x04, if active { 0x21 } else { 0x20 });
    m.write_sid(sid, 0x16, 0x48);
    m.write_sid(sid, 0x17, 0x91);
    m.write_sid(sid, 0x18, 0x1f);
}

#[test]
fn regulated_supply_has_zero_interchip_crosstalk() {
    let mut quiet_neighbor = fantasy_machine(2, ChipModel::Mos6581);
    let mut loud_neighbor = fantasy_machine(2, ChipModel::Mos6581);
    drive_voice(&mut quiet_neighbor, 1, true);
    drive_voice(&mut loud_neighbor, 0, true);
    drive_voice(&mut loud_neighbor, 1, true);

    let mut buf = [0.0f64; 4096];
    for _ in 0..80 {
        quiet_neighbor.run(500);
        loud_neighbor.run(500);
        let _ = quiet_neighbor.drain_mono_into(&mut buf).unwrap();
        let _ = loud_neighbor.drain_mono_into(&mut buf).unwrap();
    }

    let v0 = quiet_neighbor.sid(1).supply_state().applied_volts.unwrap();
    let v1 = loud_neighbor.sid(1).supply_state().applied_volts.unwrap();
    assert_eq!(v0, v1, "regulated supply must not sag under neighbor load");
    assert_eq!(
        quiet_neighbor.sid(1).output_volts(),
        loud_neighbor.sid(1).output_volts(),
        "regulated supply must have zero inter-chip crosstalk"
    );
}

#[test]
fn shared_rail_sags_dynamically_across_chips_and_restores_cleanly() {
    let mut m = fantasy_machine(2, ChipModel::Mos6581);
    let nominal = m.rail_volts(ChipModel::Mos6581);
    m.set_supply_config(RackSupplyConfig {
        mode: SupplyMode::SharedRail,
        resistance_ohms: 15.0,
        capacitance_farads: 200e-6,
    });
    drive_voice(&mut m, 0, true);
    drive_voice(&mut m, 1, true);

    // Run ~20 ms (> 6 RC time constants at R=15 Ohm, C=200 uF => tau = 3 ms).
    let mut buf = [0.0f64; 4096];
    for _ in 0..40 {
        m.run(500);
        let _ = m.drain_mono_into(&mut buf).unwrap();
    }

    let sagged = m.rail_volts(ChipModel::Mos6581);
    let expected_min_drop = 0.4; // 2 chips * ~25 mA * 15 Ohm ~ 0.75 V drop
    assert!(
        nominal - sagged > expected_min_drop,
        "shared rail must sag under 2-chip load: nominal={nominal:.4} V, sagged={sagged:.4} V"
    );
    for c in 0..2 {
        let applied = m.sid(c).supply_state().applied_volts.unwrap();
        assert!(
            (applied - sagged).abs() < 1e-9,
            "chip {c} must continuously track shared rail voltage {sagged:.6} V (got {applied:.6} V)"
        );
    }

    // Switching back to Regulated restores exact nominal Vdd immediately.
    m.set_supply_config(RackSupplyConfig::REGULATED);
    for c in 0..2 {
        let restored = m.sid(c).supply_state().applied_volts.unwrap();
        assert!((restored - nominal).abs() < 1e-9);
    }
}
