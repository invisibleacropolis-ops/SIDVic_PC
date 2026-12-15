//! Real SID continuous Vdd behavior against independent KCL trajectories.
use sidv_core::{ChipConfig, ChipModel, Sid, SupplyStatus, VddSteps};
fn stock(c: &ChipConfig) -> f64 {
    match c.model {
        ChipModel::Mos6581 => c.circuit.mos6581.vdd,
        ChipModel::Mos8580 => c.circuit.mos8580.vdd,
    }
}
#[test]
#[ignore = "Continuous supply candidate is inactive until realtime capacity is resolved"]
fn actual_sid_fractional_supply_tracks_independent_physical_trajectory() {
    for (model, data, cutoff) in [
        (
            ChipModel::Mos6581,
            include_str!("../../../tests/fixtures/supply/dynamic-fixture.csv"),
            1100u16,
        ),
        (
            ChipModel::Mos8580,
            include_str!("../../../tests/fixtures/supply/dynamic-fixture-8580.csv"),
            256u16,
        ),
    ] {
        let mut cfg = ChipConfig::new(model);
        cfg.clock_freq = 1_000_000;
        let base = stock(&cfg);
        let mut sid = Sid::from_chip_config(&cfg);
        for (r, v) in [
            (21, (cutoff & 7) as u8),
            (22, (cutoff >> 3) as u8),
            (23, 0xf8),
            (24, 0x2f),
        ] {
            sid.write(r, v);
        }
        sid.clock_delta(512);
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<Vec<_>>()
        };
        let mut lines = data.lines();
        let first = parse(lines.next().unwrap());
        let before = sid.probe().physical_filter.unwrap().capacitor_volts;
        for i in 0..2 {
            assert!((before[i] - first[i]).abs() < 1e-10);
        }
        sid.set_vdd_steps(VddSteps::prepare(&cfg, base - 0.5, base + 1.0));
        assert_eq!(sid.set_live_vdd(base + 0.25), SupplyStatus::Applied);
        assert!((sid.supply_state().applied_volts.unwrap() - (base + 0.25)).abs() < 1e-9);
        let after = sid.probe().physical_filter.unwrap().capacitor_volts;
        for i in 0..2 {
            assert!((after[i] - before[i]).abs() < 1e-10);
        }
        let (mut cap_peak, mut out_peak, mut sum, mut mean, mut n) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0usize);
        for row in lines {
            let a = parse(row);
            sid.set_ext_in_volts(a[0] as f32);
            sid.clock();
            let cap = sid.probe().physical_filter.unwrap().capacitor_volts;
            for i in 0..2 {
                cap_peak = cap_peak.max((cap[i] - a[i + 1]).abs());
            }
            let e = f64::from(sid.audio_out_volts().unwrap()) - a[3];
            out_peak = out_peak.max(e.abs());
            sum += e * e;
            mean += e;
            n += 1;
        }
        let rms = (sum / n as f64).sqrt();
        mean /= n as f64;
        println!(
            "{model:?}: {n} live cycles cap={cap_peak:e} V pin peak={out_peak:e} V RMS={rms:e} V mean={mean:e} V"
        );
        assert_eq!(n, 256);
        assert!(cap_peak < 0.005 && out_peak < 0.1 && rms < 0.02 && mean.abs() < 0.01);
    }
}
#[test]
#[ignore = "Continuous supply candidate is inactive until realtime capacity is resolved"]
fn live_supply_sweep_keeps_physical_charge_across_grid_and_stencil_boundaries() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let base = stock(&cfg);
        let mut sid = Sid::from_chip_config(&cfg);
        let bank = VddSteps::prepare(&cfg, base - 1.0, base + 1.5);
        sid.set_vdd_steps(bank);
        sid.write(23, 0xf8);
        sid.write(24, 0x2f);
        sid.set_ext_in_volts(0.05);
        sid.clock_delta(256);
        let before = sid.probe();
        let cap = before.physical_filter.unwrap().capacitor_volts;
        let board = before.ext;
        for offset in [
            0.001, 0.124, 0.25, 0.499, 0.5, 0.501, 0.75, 0.999, 1.0, 0.75, 0.5, 0.25, 0.0,
        ] {
            assert_eq!(
                sid.set_live_vdd(base + offset),
                SupplyStatus::Applied,
                "{model:?} {offset}"
            );
            let p = sid.probe();
            assert!((p.supply.applied_volts.unwrap() - (base + offset)).abs() < 1e-9);
            let next = p.physical_filter.unwrap().capacitor_volts;
            for i in 0..2 {
                assert!((next[i] - cap[i]).abs() < 1e-10, "{model:?} {offset}");
            }
            assert!((p.ext.base_volts - board.base_volts).abs() < 1e-10);
            assert!((p.ext.coupling_volts - board.coupling_volts).abs() < 1e-10);
        }
        assert_eq!(sid.set_live_vdd(base + 2.0), SupplyStatus::OutOfRange);
    }
}

#[test]
#[ignore = "Continuous supply candidate is inactive until realtime capacity is resolved"]
fn actual_sid_fractional_supply_tracks_feedback_for_both_ext_routes() {
    for (model, data, cutoff) in [
        (
            ChipModel::Mos6581,
            include_str!(
                "../../../tests/fixtures/supply/feedback-fixture-6581-finer.csv"
            ),
            1100u16,
        ),
        (
            ChipModel::Mos8580,
            include_str!(
                "../../../tests/fixtures/supply/feedback-fixture-8580-finest2.csv"
            ),
            256u16,
        ),
    ] {
        let mut cfg = ChipConfig::new(model);
        cfg.clock_freq = 1_000_000;
        let base = stock(&cfg);
        let mut initial = Sid::from_chip_config(&cfg);
        for (r, v) in [
            (21, (cutoff & 7) as u8),
            (22, (cutoff >> 3) as u8),
            (23, 0xf8),
            (24, 0x2f),
        ] {
            initial.write(r, v);
        }
        initial.clock_delta(512);
        let bank = VddSteps::prepare(&cfg, base - 0.5, base + 1.0);
        let parse = |s: &str| {
            s.split(',')
                .map(|v| v.parse::<f64>().unwrap())
                .collect::<Vec<_>>()
        };
        let mut lines = data.lines();
        let first = parse(lines.next().unwrap());
        let initial_caps = initial.probe().physical_filter.unwrap().capacitor_volts;
        for i in 0..2 {
            assert!((initial_caps[i] - first[i]).abs() < 1e-10);
        }
        let mut sid = initial.clone();
        let mut last = 255u8;
        let mut count = 0usize;
        let (mut cap_peak, mut module_peak, mut output_peak, mut sum, mut mean) =
            (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for line in lines {
            let a = parse(line);
            let route = a[0] as u8;
            if route != last {
                sid = initial.clone();
                sid.write(23, 0xf0 | route);
                sid.set_vdd_steps(bank.clone());
                sid.set_live_res_drive(0.25);
                sid.set_live_ext_feedback(0.25);
                assert_eq!(sid.set_live_vdd(base + 0.25), SupplyStatus::Applied);
                last = route;
            }
            sid.set_ext_in_volts(a[1] as f32);
            sid.clock();
            let p = sid.probe();
            let caps = p.physical_filter.unwrap().capacitor_volts;
            for i in 0..2 {
                cap_peak = cap_peak.max((caps[i] - a[2 + i]).abs());
            }
            let r = p.resonance.unwrap();
            let f = p.ext_feedback.unwrap();
            let states = [
                r.coupling_volts,
                r.output_volts,
                f.buffer_volts,
                f.coupling_volts,
            ];
            for i in 0..4 {
                module_peak = module_peak.max((states[i] - a[4 + i]).abs());
            }
            let e = f64::from(sid.audio_out_volts().unwrap()) - a[8];
            output_peak = output_peak.max(e.abs());
            sum += e * e;
            mean += e;
            count += 1;
        }
        let rms = (sum / count as f64).sqrt();
        mean /= count as f64;
        println!(
            "{model:?}: {count} coupled SID cycles cap {cap_peak:e} V module {module_peak:e} V pin peak {output_peak:e} V RMS {rms:e} V mean {mean:e} V"
        );
        assert_eq!(count, 256);
        assert!(
            cap_peak < 0.005
                && module_peak < 0.005
                && output_peak < 0.1
                && rms < 0.02
                && mean.abs() < 0.01
        );
    }
}
