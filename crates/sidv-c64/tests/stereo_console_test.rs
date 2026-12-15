//! Phase 4 Machine stereo console reconstruction integration tests.

use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard};
use sidv_core::circuit::Circuit;
use sidv_core::{Board, ChipConfig, ChipModel, FilterModel, SamplingMethod};

fn stereo_machine() -> Machine {
    let mut chip = ChipConfig::new(ChipModel::Mos8580);
    chip.filter_model = FilterModel::Ekv;
    chip.circuit = Circuit::FANTASY;
    chip.ext_filter = Board::FANTASY_STUDIO;
    chip.sampling_method = SamplingMethod::Resample;
    chip.sample_freq = 48_000;
    let sids = vec![
        SidSlot { base: 0xd400, chip },
        SidSlot { base: 0xd420, chip },
    ];
    let mut m = Machine::new(&MachineConfig {
        video: VideoStandard::Pal,
        sids,
    });
    m.prepare_audio_storage(4096);
    m
}

#[test]
fn machine_stereo_console_isolates_hard_left_and_right_chips() {
    let mut m = stereo_machine();
    m.set_sid_pan(0, -1.0); // Hard Left
    m.set_sid_pan(1, 1.0); // Hard Right

    // Drive ONLY SID 0 (hard left).
    m.write_sid(0, 0x01, 0x16);
    m.write_sid(0, 0x05, 0x00);
    m.write_sid(0, 0x06, 0xf0);
    m.write_sid(0, 0x04, 0x21);
    m.write_sid(0, 0x18, 0x0f);

    let mut stereo = [[0.0f64; 2]; 1024];
    let mut peak_l = 0.0f64;
    let mut peak_r = 0.0f64;
    for _ in 0..40 {
        m.run(500);
        let n = m.drain_stereo_into(&mut stereo).unwrap();
        for &[l, r] in &stereo[..n] {
            peak_l = peak_l.max(l.abs());
            peak_r = peak_r.max(r.abs());
        }
    }
    assert!(peak_l > 0.1, "hard-left SID 0 must appear on Left bus (peak_l={peak_l})");
    assert!(
        peak_r < 1e-12,
        "hard-left SID 0 must not bleed onto Right bus (peak_r={peak_r:e})"
    );
}
