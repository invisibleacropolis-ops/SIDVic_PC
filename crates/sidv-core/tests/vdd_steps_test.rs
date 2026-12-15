//! Voltage modulation never builds tables on the audio thread: it switches among
//! prepared steps, and holds when none is ready. In its own binary: the table-build
//! counter is process-wide.

use sidv_core::{ChipConfig, ChipModel, FilterModel, Sid, VddSteps, table_builds};

const RATE: u32 = 48_000;
static TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The chip on its physical filter model (EKV 6581 / physical 8580).
fn physical(model: ChipModel) -> ChipConfig {
    let mut c = ChipConfig::new(model);
    c.filter_model = FilterModel::Ekv;
    c
}

fn run(sid: &mut Sid, ms: usize) -> Vec<i16> {
    let mut out = Vec::new();
    let mut buf = [0i16; 2048];
    while out.len() < RATE as usize * ms / 1000 {
        let (n, _) = sid.sample(5_000, &mut buf, 1);
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn tone(sid: &mut Sid) {
    for (r, v) in [
        (0x00, 0xd3),
        (0x01, 0x07),
        (0x06, 0xf0),
        (0x16, 0x40),
        (0x17, 0x41),
        (0x18, 0x1f),
        (0x04, 0x21),
    ] {
        sid.write(r, v);
    }
}

#[test]
fn voltage_steps() {
    let _guard = TESTS.lock().unwrap();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = physical(model);
        cfg.sample_freq = RATE;
        sidv_core::prepare_tables(&cfg);
        // Unprepared: holds the chip's own supply (sounds exactly as stock).
        let mut a = Sid::from_chip_config(&cfg);
        let mut b = Sid::from_chip_config(&cfg);
        tone(&mut a);
        tone(&mut b);
        a.set_live_vdd(5.0);
        assert_eq!(
            run(&mut a, 100),
            run(&mut b, 100),
            "{model:?}: unprepared voltage holds"
        );
        // Prepared: stepping builds nothing.
        let steps = VddSteps::prepare(&cfg, 6.0, 14.0);
        let built = table_builds();
        a.set_vdd_steps(steps);
        for k in 0..40 {
            a.set_live_vdd(6.0 + f64::from(k) * 0.2);
            run(&mut a, 5);
        }
        assert_eq!(
            table_builds(),
            built,
            "{model:?}: no builds while modulating"
        );
    }
}

#[test]
fn prepared_supply_still_changes_sound_after_a_clock_move() {
    let _guard = TESTS.lock().unwrap();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = physical(model);
        cfg.sample_freq = RATE;
        cfg.sampling_method = sidv_core::SamplingMethod::Resample;
        let base = if model == ChipModel::Mos6581 {
            cfg.circuit.mos6581.vdd
        } else {
            cfg.circuit.mos8580.vdd
        };
        let steps = VddSteps::prepare(&cfg, base, base + 1.0);
        let mut seed = Sid::from_chip_config(&cfg);
        seed.set_vdd_steps(steps);
        tone(&mut seed);
        run(&mut seed, 100);
        seed.set_live_clock(2.0);
        let mut moved = seed.clone();
        let mut held = seed;
        moved.set_live_vdd(base + 1.0);
        assert_eq!(
            moved.supply_state().status,
            sidv_core::SupplyStatus::Applied
        );
        assert_eq!(moved.supply_state().applied_volts, Some(base + 1.0));
        assert!(moved.supply_state().prepared);
        let a = run(&mut moved, 100);
        let b = run(&mut held, 100);
        let changed = a.iter().zip(&b).filter(|(a, b)| a != b).count();
        assert!(
            changed > 100,
            "{model:?}: prepared +1 V after 2x clock changed {changed} samples"
        );
    }
}

#[test]
fn late_resources_apply_the_unchanged_request_and_failures_hold_real_supply() {
    use sidv_core::SupplyStatus;
    let _guard = TESTS.lock().unwrap();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = physical(model);
        let mut sid = Sid::from_chip_config(&cfg);
        let base = sid.supply_state().applied_volts.unwrap();
        assert_eq!(sid.set_live_vdd(base + 1.0), SupplyStatus::Pending);
        assert_eq!(sid.supply_state().applied_volts, Some(base));
        let steps = VddSteps::prepare(&cfg, base, base + 1.0);
        let builds = table_builds();
        sid.set_vdd_steps(steps); // no repeated request: arrival must retry it
        assert_eq!(sid.supply_state().status, SupplyStatus::Applied);
        assert_eq!(sid.supply_state().requested_volts, base + 1.0);
        assert_eq!(sid.supply_state().applied_volts, Some(base + 1.0));
        assert_eq!(sid.set_live_vdd(base + 2.0), SupplyStatus::OutOfRange);
        assert_eq!(sid.supply_state().applied_volts, Some(base + 1.0));
        assert_eq!(sid.set_live_vdd(f64::NAN), SupplyStatus::InvalidRequest);
        assert_eq!(sid.supply_state().applied_volts, Some(base + 1.0));
        assert_eq!(table_builds(), builds);
        assert_eq!(sid.probe().supply, sid.supply_state());
    }
    let mut cfg = physical(ChipModel::Mos6581);
    cfg.filter_model = FilterModel::Spline;
    let mut sid = Sid::from_chip_config(&cfg);
    assert_eq!(sid.set_live_vdd(13.0), SupplyStatus::Unsupported);
    assert_eq!(sid.supply_state().applied_volts, None);
}

#[test]
fn live_banks_cover_modulation_and_exact_off_grid_base_with_bounded_storage() {
    let _guard = TESTS.lock().unwrap();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = physical(model);
        let stock = if model == ChipModel::Mos6581 {
            cfg.circuit.mos6581.vdd
        } else {
            cfg.circuit.mos8580.vdd
        };
        if model == ChipModel::Mos6581 {
            cfg.circuit.mos6581.vdd += 0.13;
        } else {
            cfg.circuit.mos8580.vdd += 0.13;
        }
        let bank = VddSteps::prepare_live(&cfg);
        assert_eq!(bank.voltage_count(), 26);
        let mut sid = Sid::from_chip_config(&cfg);
        sid.set_vdd_steps(bank);
        let built = table_builds();
        assert_eq!(
            sid.set_live_vdd(stock + 1.0),
            sidv_core::SupplyStatus::Applied
        );
        assert!((sid.supply_state().applied_volts.unwrap() - stock - 1.0).abs() < 1e-9);
        assert_eq!(
            sid.set_live_vdd(stock + 0.13),
            sidv_core::SupplyStatus::Applied
        );
        assert!((sid.supply_state().applied_volts.unwrap() - stock - 0.13).abs() < 1e-9);
        assert_eq!(table_builds(), built);
    }
}
