//! Phase 4 verification: on-die driver, nonlinear Ebers-Moll FullC64 board + C18/Q5 RF,
//! FantasyStudio push-pull buffer, post-board jack feedback, EXT source impedance,
//! and Fantasy Active Stereo Summing Console.

use sidv_core::circuit::{Circuit, FeedbackTap};
use sidv_core::{
    Board, BoardTopology, ChannelStrip, ChipConfig, ChipModel, FilterModel, Sid, StereoConsole,
};

#[test]
fn full_c64_ebers_moll_board_kcl_residual_and_rf_c18_dynamics() {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.filter_model = FilterModel::Ekv;
    cfg.circuit = Circuit::FANTASY;
    cfg.ext_filter = Board::FULL_C64;
    let mut sid_rf = Sid::from_chip_config(&cfg);

    cfg.ext_filter.modulator = false;
    let mut sid_no_rf = Sid::from_chip_config(&cfg);

    for sid in [&mut sid_rf, &mut sid_no_rf] {
        sid.write(0x01, 0x0c);
        sid.write(0x05, 0x00);
        sid.write(0x06, 0xf0);
        sid.write(0x04, 0x21);
        sid.write(0x16, 0x70);
        sid.write(0x17, 0x41);
        sid.write(0x18, 0x1f);
    }

    let mut max_res = 0.0f64;
    let mut diff_energy = 0.0f64;
    for _ in 0..20_000 {
        sid_rf.clock();
        sid_no_rf.clock();
        max_res = max_res
            .max(sid_rf.board_kcl_residual_amps().abs())
            .max(sid_no_rf.board_kcl_residual_amps().abs());
        let d = sid_rf.output_volts() - sid_no_rf.output_volts();
        diff_energy += d * d;
    }
    assert!(
        max_res <= 1e-12,
        "FullC64 Ebers-Moll emitter KCL residual must be <= 1e-12 A (got {max_res:e} A)"
    );
    assert!(
        diff_energy > 1e-3,
        "C18/Q5 RF modulator network must measurably load the jack (diff_energy={diff_energy:e})"
    );
}

#[test]
fn fantasy_studio_board_is_wideband_linear_and_zero_cutoff_into_32_ohms() {
    let studio = Board::FANTASY_STUDIO;
    let resp = studio.response(6.0);
    assert!(resp.hp_hz < 1.0, "studio HP corner should be < 1 Hz (got {})", resp.hp_hz);
    assert!(resp.lp_hz > 100e3, "studio LP corner should be > 100 kHz (got {})", resp.lp_hz);
    assert!(resp.gain > 0.99, "studio passband gain should be > 0.99 (got {})", resp.gain);

    // Even into 32 Ohm headphones, FantasyStudio push-pull has zero half-wave cutoff.
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.filter_model = FilterModel::Ekv;
    cfg.circuit = Circuit::FANTASY;
    cfg.ext_filter = Board {
        load_ohms: 32.0,
        ..Board::FANTASY_STUDIO
    };
    let mut sid = Sid::from_chip_config(&cfg);
    sid.write(0x01, 0x10);
    sid.write(0x05, 0x00);
    sid.write(0x06, 0xf0);
    sid.write(0x04, 0x41); // pulse
    sid.write(0x03, 0x08);
    sid.write(0x18, 0x0f);
    // Let the 47 uF coupling cap settle past the initial volume-on transient.
    for _ in 0..30_000 {
        sid.clock();
    }
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for _ in 0..30_000 {
        sid.clock();
        let v = sid.output_volts();
        assert!(v.is_finite());
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    assert!(min_v < -0.1 && max_v > 0.1, "symmetric swing expected: [{min_v}, {max_v}]");
    // Check symmetry (push-pull does not half-wave clip negative swing into 32 Ohm).
    let ratio = (min_v.abs() / max_v.abs()).min(max_v.abs() / min_v.abs());
    assert!(ratio > 0.7, "studio push-pull swing should stay symmetric into 32 Ohm (ratio={ratio})");
}

#[test]
fn post_board_jack_feedback_and_ext_source_impedance_loading() {
    let mut cfg_hi = ChipConfig::new(ChipModel::Mos8580);
    cfg_hi.filter_model = FilterModel::Ekv;
    cfg_hi.circuit = Circuit::FANTASY;
    cfg_hi.circuit.feedback_tap = FeedbackTap::PostBoardJack;
    cfg_hi.circuit.ext_feedback = 0.8;
    cfg_hi.ext_filter = Board {
        topology: BoardTopology::FullC64,
        load_ohms: 47_000.0,
        modulator: false,
        ..Board::STOCK
    };

    let mut cfg_lo = cfg_hi;
    cfg_lo.ext_filter.load_ohms = 32.0;

    let mut sid_hi = Sid::from_chip_config(&cfg_hi);
    let mut sid_lo = Sid::from_chip_config(&cfg_lo);
    for sid in [&mut sid_hi, &mut sid_lo] {
        sid.write(0x01, 0x14);
        sid.write(0x05, 0x00);
        sid.write(0x06, 0xf0);
        sid.write(0x04, 0x21);
        sid.write(0x16, 0x50);
        sid.write(0x17, 0x89); // voice 1 + EXT filtered
        sid.write(0x18, 0x1f);
    }
    let mut diff = 0.0f64;
    for _ in 0..10_000 {
        sid_hi.clock();
        sid_lo.clock();
        // Compare internal filter audio_out_volts (pre-board): if post-board jack
        // feedback is truly coupled, changing the external board load alters the
        // internal filter's own pre-board output!
        let a = f64::from(sid_hi.audio_out_volts().unwrap());
        let b = f64::from(sid_lo.audio_out_volts().unwrap());
        diff += (a - b).abs();
    }
    assert!(
        diff > 1e-2,
        "post-board jack feedback must couple external board load back into internal filter (diff={diff:e})"
    );

    // Verify finite EXT IN source-impedance voltage divider (150 kOhm input load).
    let mut base = ChipConfig::new(ChipModel::Mos8580);
    base.filter_model = FilterModel::Ekv;
    base.circuit = Circuit::FANTASY;
    base.ext_filter = Board::FANTASY_STUDIO;
    let mut s_zero_z = Sid::from_chip_config(&base);
    let mut s_150k_z = Sid::from_chip_config(&base);
    for s in [&mut s_zero_z, &mut s_150k_z] {
        s.write(0x18, 0x0f);
    }
    // 150 kOhm source into 150 kOhm EXT IN => exact 0.5x divider!
    s_zero_z.set_ext_in_volts_with_impedance(0.4, 0.0);
    s_150k_z.set_ext_in_volts_with_impedance(0.4, 150_000.0);
    for _ in 0..4000 {
        s_zero_z.clock();
        s_150k_z.clock();
    }
    let ratio = s_150k_z.output_volts() / s_zero_z.output_volts();
    assert!(
        (ratio - 0.5).abs() < 0.02,
        "150 kOhm source into 150 kOhm EXT IN must halve amplitude (ratio={ratio})"
    );
}

#[test]
fn stereo_console_constant_power_pan_linearity_and_soft_rail() {
    let mut c = StereoConsole::new();
    // Center parity: (1.0, 1.0)
    assert_eq!(c.channel_gains(0), (1.0, 1.0));
    for step in -20..=20 {
        let pan = step as f64 / 20.0;
        c.set_pan(0, pan);
        let (gl, gr) = c.channel_gains(0);
        let power = gl * gl + gr * gr;
        assert!(
            (power - 2.0).abs() < 1e-12,
            "pan={pan}: constant power g_L^2 + g_R^2 = {power} != 2.0"
        );
    }
    c.set_strip(0, ChannelStrip { pan: -1.0, gain: 1.0, mute: false });
    c.set_strip(1, ChannelStrip { pan: 1.0, gain: 1.0, mute: false });
    let [l, r] = c.mix_slice(&[1.0, -0.5]);
    assert!((l - core::f64::consts::SQRT_2).abs() < 1e-4);
    assert!((r + 0.5 * core::f64::consts::SQRT_2).abs() < 1e-4);

    // Linearity within normal +/-2 V studio headroom (< 0.01% error).
    let linear_v = c.opamp_bus(1.5);
    assert!((linear_v - 1.5).abs() / 1.5 < 1e-4);

    // Soft rail saturation under extreme +/-40 V multi-chip overload (bounded by +/-15 V rail).
    let sat_pos = c.opamp_bus(40.0);
    let sat_neg = c.opamp_bus(-40.0);
    assert!(sat_pos > 14.0 && sat_pos < 15.0, "soft rail sat={sat_pos}");
    assert!((sat_pos + sat_neg).abs() < 1e-12, "odd symmetry");
}
