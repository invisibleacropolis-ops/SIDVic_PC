//! Phase 5 (H04) verification: complete versioned runtime snapshots covering
//! digital pipeline latches and all analog capacitor states.

use sidv_core::circuit::{Circuit, FeedbackTap};
use sidv_core::{
    Board, ChipConfig, ChipModel, FilterModel, RUNTIME_SNAPSHOT_VERSION, Sid,
};

#[test]
fn runtime_snapshot_replays_fantasy_6581_and_8580_identically() {
    for (model, live_vdd, tap) in [
        (ChipModel::Mos6581, 10.75, FeedbackTap::PreBoard),
        (ChipModel::Mos8580, 8.15, FeedbackTap::PostBoardJack),
    ] {
        let mut cfg = ChipConfig::new(model);
        cfg.filter_model = FilterModel::Ekv;
        cfg.circuit = Circuit::FANTASY;
        cfg.circuit.res_drive = 0.30;
        cfg.circuit.ext_feedback = 0.40;
        cfg.circuit.feedback_tap = tap;
        cfg.ext_filter = Board::FULL_C64;

        let mut sid = Sid::from_chip_config(&cfg);
        sid.write(0x01, 0x16);
        sid.write(0x05, 0x00);
        sid.write(0x06, 0xf0);
        sid.write(0x04, 0x21);
        sid.write(0x16, 0x58);
        sid.write(0x17, 0x99); // res=9, voice 1 + EXT filtered
        sid.write(0x18, 0x1f);
        sid.set_live_vdd(live_vdd);
        sid.set_live_filter_range(0.5);

        for _ in 0..8_000 {
            sid.clock();
        }
        let snap = sid.read_runtime_snapshot();
        assert_eq!(snap.version, RUNTIME_SNAPSHOT_VERSION);
        assert_eq!(snap.applied_vdd, Some(live_vdd));

        let mut forward = Vec::with_capacity(2_000);
        for _ in 0..2_000 {
            sid.clock();
            forward.push(sid.output_volts());
        }

        // Perturb chip state heavily before restoring.
        sid.write(0x18, 0x00);
        for _ in 0..2_000 {
            sid.clock();
        }

        sid.write_runtime_snapshot(&snap).expect("valid snapshot restore");
        let mut replayed = Vec::with_capacity(2_000);
        for _ in 0..2_000 {
            sid.clock();
            replayed.push(sid.output_volts());
        }

        let max_err = forward
            .iter()
            .zip(replayed.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f64, f64::max);
        assert!(
            max_err < 1e-9,
            "{model:?} ({tap:?}): restored trajectory must match forward run (max_err={max_err:e} V)"
        );

        // Invalid version & NaN rejection leave running state untouched.
        let before = sid.output_volts();
        let mut bad_ver = snap.clone();
        bad_ver.version = 999;
        assert!(sid.write_runtime_snapshot(&bad_ver).is_err());
        let mut bad_nan = snap;
        bad_nan.board_capacitor_volts[1] = f64::NAN;
        assert!(sid.write_runtime_snapshot(&bad_nan).is_err());
        assert_eq!(sid.output_volts(), before);
    }
}
