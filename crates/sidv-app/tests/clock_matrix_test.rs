//! Real production OS route to the running physical SID clock.
use sidv_app::engine::{Engine, EngineCommand, Rack};
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel};
use sidv_fw::midi::Event;
use sidv_fw::os::patch::ModEnv;
use sidv_fw::os::rack::Layout;
use sidv_fw::param::{self, ParamId};

fn running(route: bool) -> (Engine, sidv_app::engine::Controller) {
    let mut patch = sidv_app::synth::init_patch();
    patch.osc[1].on = false;
    patch.osc[2].on = false;
    patch.filter.env_depth = 0;
    if route {
        patch.env[0] = ModEnv {
            depth: 127,
            attack: 0,
            sustain: 127,
            dest: Some(ParamId(294)),
            ..Default::default()
        };
    }
    let mut config = ChipConfig::new(ChipModel::Mos8580);
    config.sample_freq = 48_000;
    let mut engine = Engine::new(48_000);
    let controller = engine.take_controller().unwrap();
    engine.start_rack(Rack::new(VideoStandard::Pal, vec![config]).with_os(&[patch], Layout::default()));
    (engine, controller)
}

fn audio(engine: &mut Engine, frames: usize) -> Vec<f32> {
    let mut result = vec![0.0; frames];
    for block in result.chunks_mut(480) {
        engine.fill(block);
    }
    result
}

fn crossings(samples: &[f32]) -> usize {
    let mean = samples.iter().sum::<f32>() / samples.len() as f32;
    samples.windows(2).filter(|w| w[0] < mean && w[1] >= mean).count()
}

#[test]
fn matrix_destination_changes_the_actual_sid_clock_and_pitch() {
    let clock = param::info(ParamId(294)).unwrap();
    assert_eq!(clock.nrpn, (9 << 7) | 6);
    assert_eq!((clock.min, clock.max), (-84, 36));
    assert_eq!(param::from_nrpn(clock.nrpn), Some(ParamId(294)));

    let (mut plain, mut plain_control) = running(false);
    let (mut routed, mut routed_control) = running(true);
    for control in [&mut plain_control, &mut routed_control] {
        control.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 36, vel: 127 })).unwrap();
    }
    audio(&mut plain, 4_800);
    audio(&mut routed, 4_800);
    let plain_audio = audio(&mut plain, 24_000);
    let routed_audio = audio(&mut routed, 24_000);
    let slow = crossings(&plain_audio);
    let fast = crossings(&routed_audio);
    assert!(slow > 20, "actual sustained oscillator crosses the output mean");
    let ratio = fast as f64 / slow as f64;
    assert!((ratio - 8.0).abs() < 0.4, "the physical SID clock should reach 8x, measured {ratio:.3}x");
    let offsets = routed.telemetry().lock().unwrap().chip_mods[0];
    assert!((offsets[6] - 120.0).abs() < 1.0, "live Matrix offset {offsets:?}");
}
