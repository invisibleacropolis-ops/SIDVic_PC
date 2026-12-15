//! The clock pot, in its own test binary: it asserts that no lookup tables are
//! built, and the build counter is process-wide, so no other test may run beside it.

use sidv_app::engine::Engine;

fn pull(engine: &mut Engine, total: usize) -> Vec<f32> {
    let sizes = [441usize, 1024, 17, 512, 960, 1];
    let mut out = Vec::new();
    let mut i = 0;
    while out.len() < total {
        let n = sizes[i % sizes.len()].min(total - out.len());
        let mut buf = vec![0f32; n];
        engine.fill(&mut buf);
        out.extend_from_slice(&buf);
        i += 1;
    }
    out
}

/// The clock pot: `SetClock` moves a rack chip's clock live (the pitch follows,
/// the output rate does not) without building any tables.
#[test]
fn the_clock_pot_is_live() {
    use sidv_app::engine::{EngineCommand, Rack};
    use sidv_c64::VideoStandard;
    use sidv_control::command::Command;
    let rate = 48_000;
    let mut cfg = sidv_core::ChipConfig::new(sidv_core::ChipModel::Mos8580);
    cfg.sample_freq = rate;
    sidv_core::prepare_reconstruction(&cfg);
    let mut engine = Engine::new(rate);
    let mut ctl = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]));
    // A sustained triangle at ~500 Hz.
    for (reg, value) in [(0x18, 0x0f), (0x05, 0x00), (0x06, 0xf0), (0x00, 0x8e), (0x01, 0x21), (0x04, 0x11)] {
        ctl.push(Command::WriteReg { sid: 0, reg, value }.into()).unwrap();
    }
    let crossings = |x: &[f32]| {
        let m = x.iter().sum::<f32>() / x.len() as f32;
        x.windows(2).filter(|w| w[0] < m && w[1] >= m).count() as f32
    };
    pull(&mut engine, rate as usize / 5);
    let before = crossings(&pull(&mut engine, rate as usize / 2));
    let builds = sidv_core::table_builds();
    ctl.push(EngineCommand::SetClock { sid: 0, bend: 2.0 }).unwrap();
    pull(&mut engine, rate as usize / 20);
    let after = crossings(&pull(&mut engine, rate as usize / 2));
    assert!((after / before - 2.0).abs() < 0.03, "pitch x{:.3} for a 2x clock", after / before);
    assert_eq!(sidv_core::table_builds(), builds, "the clock pot built tables");
}
