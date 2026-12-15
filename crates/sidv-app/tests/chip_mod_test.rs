//! Chip knobs modulated on a running rack: the OS's offsets reach the chip live,
//! without table builds, and go back to the base when the route goes. In its own
//! binary: it counts table builds (process-wide).

use std::sync::Arc;

use sidv_app::engine::{Engine, EngineCommand, Rack};
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel, FilterModel, VddSteps};
use sidv_fw::midi::Event;
use sidv_fw::os::patch::{Lfo, LfoShape, Patch};
use sidv_fw::os::rack::Layout;
use sidv_fw::param::ParamId;

const RATE: u32 = 48_000;

fn config() -> ChipConfig {
    let mut c = ChipConfig::new(ChipModel::Mos6581);
    c.filter_model = FilterModel::Ekv;
    c.sample_freq = RATE;
    c
}

fn rig(patch: Patch) -> (Engine, sidv_app::engine::Controller) {
    let mut engine = Engine::new(RATE);
    let ctl = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![config()]).with_os(&[patch], Layout::default()));
    (engine, ctl)
}

fn pull(e: &mut Engine, n: usize) -> Vec<f32> {
    let mut out = vec![0f32; n];
    for chunk in out.chunks_mut(480) {
        e.fill(chunk);
    }
    out
}

fn bright(x: &[f32]) -> f32 {
    (x.windows(2).map(|w| (w[1] - w[0]).powi(2)).sum::<f32>() / x.len() as f32).sqrt()
}

/// A sawtooth through a closed low-pass: the Filter range is what you hear.
fn tone_patch() -> Patch {
    let mut p = sidv_app::synth::init_patch();
    p.osc[0].wave = sidv_fw::os::patch::Wave::Saw;
    p.osc[1].on = false;
    p.filter.cutoff = 20;
    p.filter.resonance = 0;
    p.filter.env_depth = 0;
    p
}

fn chip_mods(e: &Engine) -> [f32; 7] {
    e.telemetry().lock().unwrap().chip_mods[0]
}

#[test]
fn chip_modulation_on_a_rack() {
    sidv_core::prepare_tables(&config());
    // Full-depth Env range would request +7 octaves, above the bounded live
    // solver's capacity. Verify the running chip reports rejection explicitly.
    let mut excessive = tone_patch();
    excessive.env[0] = sidv_fw::os::patch::ModEnv {
        depth: 127, attack: 0, sustain: 127, dest: Some(ParamId(288)), ..Default::default()
    };
    let (mut rejected, mut rejected_control) = rig(excessive);
    rejected_control.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 48, vel: 100 })).unwrap();
    pull(&mut rejected, RATE as usize / 10);
    assert_eq!(rejected.telemetry().lock().unwrap().probes[0].solver.status,
        sidv_core::SolverStatus::CapacityExceeded);

    // Env 1 -> Filter range, about one octave up within the live solver budget.
    let mut routed = tone_patch();
    routed.env[0] = sidv_fw::os::patch::ModEnv { depth: 20, attack: 0, sustain: 127, dest: Some(ParamId(288)), ..Default::default() };
    let (mut plain, mut ctl_a) = rig(tone_patch());
    let (mut moved, mut ctl_b) = rig(routed);
    let builds = sidv_core::table_builds();
    for ctl in [&mut ctl_a, &mut ctl_b] {
        ctl.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 48, vel: 100 })).unwrap();
    }
    pull(&mut plain, RATE as usize / 10);
    pull(&mut moved, RATE as usize / 10);
    let (a, b) = (bright(&pull(&mut plain, RATE as usize / 5)), bright(&pull(&mut moved, RATE as usize / 5)));
    assert!(b > a * 1.3, "Filter range up: brightness {b} vs {a}");
    assert!((chip_mods(&moved)[0] - 70.0 * 20.0 / 127.0).abs() < 1.0, "offset {:?}", chip_mods(&moved));
    assert_eq!(sidv_core::table_builds(), builds, "no table builds for live Filter range");

    // The route goes: back to the base.
    let mut back = tone_patch();
    back.env[0].dest = None;
    ctl_b.push(EngineCommand::SetSlotPatch { slot: 0, patch: Box::new(back) }).unwrap();
    pull(&mut moved, RATE as usize / 10);
    assert_eq!(chip_mods(&moved), [0.0; 7], "chip returns to its base");

    // Every chip knob on a fast modulator at once (voltage steps prepared): runs.
    let mut wild = tone_patch();
    for (k, dest) in [288u16, 289, 290, 291].into_iter().enumerate() {
        wild.lfo[k] = Lfo { shape: LfoShape::Triangle, speed: 0, depth: 127, dest: Some(ParamId(dest)), amount: 127, ..Default::default() };
    }
    wild.env[0] = sidv_fw::os::patch::ModEnv { depth: 127, attack: 3, decay: 3, sustain: 0, dest: Some(ParamId(292)), ..Default::default() };
    wild.env[1] = sidv_fw::os::patch::ModEnv { depth: 127, attack: 5, decay: 5, sustain: 0, dest: Some(ParamId(293)), ..Default::default() };
    let (mut e, mut ctl) = rig(wild);
    let base = config();
    let steps = VddSteps::prepare(&base, base.circuit.mos6581.vdd - 6.0, base.circuit.mos6581.vdd + 6.0);
    ctl.push(EngineCommand::VddSteps { chip: 0, steps: Arc::clone(&steps) }).unwrap();
    preparation::settle(&mut e, &ctl);
    for n in 0..8 {
        ctl.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 40 + n, vel: 100 })).unwrap();
        let out = pull(&mut e, RATE as usize / 4);
        assert!(out.iter().all(|v| v.is_finite()));
        ctl.push(EngineCommand::Event(Event::NoteOff { ch: 0, note: 40 + n })).unwrap();
    }
}

#[path = "support/preparation.rs"]
mod preparation;
