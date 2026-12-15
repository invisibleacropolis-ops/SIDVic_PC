//! Phase 5 (P11) verification: dedicated >= 2 kHz continuous analog circuit
//! modulation lane smoothly updates analog destinations between 50 Hz OS ticks.

use sidv_app::engine::{Engine, Rack};
use sidv_c64::VideoStandard;
use sidv_core::circuit::Circuit;
use sidv_core::{Board, ChipConfig, ChipModel, FilterModel};
use sidv_fw::os::modulation::{MatrixSlot, ModSource};
use sidv_fw::os::patch::{LfoShape, Patch};
use sidv_fw::os::rack::{Layout, Slot};
use sidv_fw::param::ParamId;

#[test]
fn high_rate_circuit_modulation_updates_faster_than_1khz_without_zipper_steps() {
    let mut cfg = ChipConfig::new(ChipModel::Mos6581);
    cfg.filter_model = FilterModel::Ekv;
    cfg.circuit = Circuit::FANTASY;
    cfg.ext_filter = Board::FANTASY_STUDIO;
    cfg.sample_freq = 48_000;

    let mut patch = Patch {
        speed: 50, // Slow 50 Hz OS update grid (only 5 updates per 100 ms!).
        ..Patch::default()
    };
    patch.lfo[0].shape = LfoShape::Triangle;
    patch.lfo[0].speed = 70;
    patch.lfo[0].depth = 127;
    // Route LFO 0 directly to Chip Voltage (ParamId 292).
    patch.matrix[0] = MatrixSlot {
        on: true,
        source: Some(ModSource::Lfo(0)),
        via: None,
        amount: 32,
        bias: 0,
        dest: Some(ParamId(292)),
    };
    patch.clamp();

    let mut layout = Layout::default();
    layout.slots[0] = Slot {
        enabled: true,
        channel: 0,
        chips: 1,
    };

    let mut engine = Engine::new(48_000);
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]).with_os(&[patch], layout));
    let telemetry = engine.telemetry();

    // Render 100 ms in 16-sample (~0.33 ms = 3 kHz) blocks and count distinct
    // continuously applied Vdd values! At 50 Hz OS rate without P11, only <= 6
    // distinct values would appear; with P11 >= 2 kHz, > 100 distinct values appear.
    let mut buf = [[0.0f32; 2]; 16];
    let mut distinct = 0usize;
    let mut last_vdd = f64::NAN;
    let mut max_step = 0.0f64;
    for i in 0..300 {
        let now_us = (i as u64 * 16 * 1_000_000) / 48_000;
        engine.fill_stereo_at(&mut buf, now_us);
        let vdd = telemetry.lock().unwrap().probes[0]
            .supply
            .applied_volts
            .unwrap();
        if last_vdd.is_finite() {
            let delta = (vdd - last_vdd).abs();
            if delta > 1e-6 {
                distinct += 1;
                // Skip cold-start LFO initialization step on the first OS tick.
                if i > 2 {
                    max_step = max_step.max(delta);
                }
            }
        }
        last_vdd = vdd;
    }

    assert!(
        distinct >= 100,
        "expected >= 100 distinct continuous Vdd updates over 100 ms (> 1 kHz P11 lane), got {distinct}"
    );
    assert!(
        max_step < 0.25,
        "high-rate Vdd modulation must avoid coarse zipper jumps (max_step={max_step} V)"
    );
}
