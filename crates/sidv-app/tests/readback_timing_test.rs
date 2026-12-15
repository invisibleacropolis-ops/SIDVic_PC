//! Reproduction of audit A01 through the real app engine, firmware and SID.

use sidv_app::engine::{Engine, EngineCommand, Rack};
use sidv_c64::VideoStandard;
use sidv_core::{ChipConfig, ChipModel};
use sidv_fw::midi::Event;
use sidv_fw::os::modulation::{MatrixSlot, ModSource};
use sidv_fw::os::patch::Wave;
use sidv_fw::os::rack::Layout;
use sidv_fw::param::ParamId;

fn render(chunk: usize, routed: bool) -> Vec<f32> {
    let mut patch = sidv_app::synth::init_patch();
    patch.osc[2].on = true;
    patch.osc[2].wave = Wave::Saw;
    patch.filter.env_depth = 0;
    if routed {
        patch.matrix[0] = MatrixSlot {
            source: Some(ModSource::Osc3),
            amount: 80,
            dest: Some(ParamId(96)), // filter cutoff
            ..MatrixSlot::EMPTY
        };
    }
    let mut engine = Engine::new(48_000);
    let mut controller = engine.take_controller().unwrap();
    engine.start_rack(
        Rack::new(
            VideoStandard::Pal,
            vec![ChipConfig::new(ChipModel::Mos8580)],
        )
        .with_os(&[patch], Layout::default()),
    );
    // The entire input schedule: note-on at machine cycle zero, then one second
    // held. No MIDI callback timestamps or subsequent command arrival ambiguity.
    controller
        .push(EngineCommand::Event(Event::NoteOn {
            ch: 0,
            note: 60,
            vel: 100,
        }))
        .unwrap();
    let mut pcm = vec![0.0; 48_000];
    for (i, block) in pcm.chunks_mut(chunk).enumerate() {
        engine.fill_at(block, (i * chunk) as u64 * 1_000_000 / 48_000);
    }
    assert!(
        pcm.iter().any(|&s| s != 0.0),
        "real rendered audio must be audible"
    );
    pcm
}

#[test]
fn osc3_route_is_independent_of_callback_size() {
    let unrouted = render(64, false);
    assert_eq!(unrouted, render(2048, false), "unrouted control case");
    let small = render(64, true);
    let large = render(2048, true);
    assert_ne!(small, unrouted, "OSC3 route must actually affect the audio");
    let different = small.iter().zip(&large).filter(|(a, b)| a != b).count();
    assert_eq!(
        different, 0,
        "{different}/48000 samples depend on callback size"
    );
}
