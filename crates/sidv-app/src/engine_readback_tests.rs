//! Exercise production rack scheduling, firmware, chips and callback rendering.
//! Kept inside the engine module to seed absolute bus-cycle input timestamps and
//! use the existing machine write log without adding test-only public APIs.

use super::*;
use sidv_c64::LaneCommit;
use sidv_core::ChipModel;
use sidv_fw::os::modulation::{MatrixSlot, ModSource};
use sidv_fw::os::patch::Wave;

const RATE: u32 = 48_000;
const FRAMES: usize = 6000;

fn render(
    model: ChipModel,
    chips: usize,
    source: ModSource,
    partitions: &[usize],
) -> (Vec<f32>, Vec<LaneCommit>) {
    let mut patch = crate::synth::init_patch();
    patch.osc[2].on = true;
    patch.osc[2].wave = Wave::Saw;
    patch.filter.env_depth = 0;
    patch.matrix[0] = MatrixSlot {
        source: Some(source),
        amount: 80,
        dest: Some(ParamId(96)),
        ..MatrixSlot::EMPTY
    };
    let mut rack = Rack::new(VideoStandard::Pal, vec![ChipConfig::new(model); chips])
        .with_os(&[patch], Layout::default());
    let (_tx, rx) = crate::midi_io::midi_channel(256);
    rack.command(&mut EngineCommand::PreparedInput {
        input: 0,
        rx: Some(Box::new(rx)),
    });
    // This is the real input queue AFTER host timestamp conversion. Feed an
    // identical absolute-cycle schedule regardless of callback shape or wall
    // time. Host block-delay conversion itself is outside F01's contract.
    let input = &mut rack.inputs[0];
    for (at, on) in [(0, true), (24_576, false), (49_152, true)] {
        for chip in 0..chips {
            let note = 48 + chip as u8;
            let event = if on {
                Event::NoteOn {
                    ch: 0,
                    note,
                    vel: 100,
                }
            } else {
                Event::NoteOff { ch: 0, note }
            };
            input.pending.push_back((at, Pending::Event(event)));
        }
    }
    rack.machine.set_write_log(true);
    let mut engine = Engine::new(RATE);
    engine.start_rack(rack);
    let mut pcm = vec![0.0; FRAMES];
    let mut pos = 0;
    for &frames in partitions.iter().cycle() {
        let end = (pos + frames).min(pcm.len());
        engine.fill_at(&mut pcm[pos..end], pos as u64 * 1_000_000 / u64::from(RATE));
        pos = end;
        if pos == pcm.len() {
            break;
        }
    }
    assert!(pcm.iter().any(|&s| s != 0.0));
    let Source::Rack(rack) = &mut engine.source else {
        unreachable!()
    };
    assert!(
        rack.inputs[0].pending.is_empty(),
        "entire input schedule delivered"
    );
    // Different callback shapes may render different surplus FIFO samples.
    // Compare the register trace over their shared requested audio interval.
    let horizon = FRAMES as u64 * u64::from(VideoStandard::Pal.clock_hz()) / u64::from(RATE);
    let trace: Vec<_> = rack
        .machine
        .take_lane_log()
        .into_iter()
        .filter(|w| w.at.cycle < horizon)
        .collect();
    for chip in 0..chips {
        let gates: Vec<_> = trace
            .iter()
            .filter(|w| usize::from(w.sid) == chip && w.write.reg == 0x12)
            .collect();
        assert!(
            gates.iter().any(|w| w.write.requested_cycle == 0 && w.at.cycle > 0 && w.at.cycle <= 25 && w.write.value & 1 != 0),
            "chip {chip} starts"
        );
        assert!(
            gates.iter().any(|w| w.write.requested_cycle == 24_576 && w.at.cycle > 24_576 && w.at.cycle <= 24_601 && w.write.value & 1 == 0),
            "chip {chip} releases"
        );
        assert!(
            gates.iter().any(|w| w.write.requested_cycle == 49_152 && w.at.cycle > 49_152 && w.at.cycle <= 49_177 && w.write.value & 1 != 0),
            "chip {chip} retriggers"
        );
        let cutoff: Vec<_> = trace
            .iter()
            .filter(|w| usize::from(w.sid) == chip && w.write.reg == 0x16)
            .map(|w| w.write.value)
            .collect();
        assert!(
            cutoff.windows(2).any(|w| w[0] != w[1]),
            "{source:?} must actually modulate chip {chip}'s cutoff"
        );
    }
    (pcm, trace)
}

#[test]
fn timestamped_readback_routes_preserve_pcm_and_write_timing() {
    let partitions: &[&[usize]] = &[&[128], &[512], &[2048], &[1, 17, 441, 1024, 3, 960, 64]];
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for chips in [1, 8] {
            for source in [ModSource::Osc3, ModSource::Env3] {
                let (expected_pcm, expected_trace) = render(model, chips, source, &[64]);
                for &partition in partitions {
                    let (pcm, trace) = render(model, chips, source, partition);
                    let different = pcm
                        .iter()
                        .zip(&expected_pcm)
                        .filter(|(a, b)| a != b)
                        .count();
                    assert_eq!(
                        different, 0,
                        "{model:?}, {chips} chips, {source:?}, {partition:?}"
                    );
                    assert_eq!(
                        trace, expected_trace,
                        "register trace: {model:?}, {chips} chips, {source:?}, {partition:?}"
                    );
                }
            }
        }
    }
}
