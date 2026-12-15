//! F02 through the actual rack, OS, C64 machine and physical SID backends.

use super::*;
use sidv_core::ChipModel;
use sidv_fw::os::patch::LfoShape;

#[test]
fn note_traffic_preserves_rack_time_and_requests_gates_before_finite_commits() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for chips in [1, 8] {
            let mut patch = os::Patch::default();
            patch.lfo[0].shape = LfoShape::Saw;
            patch.lfo[0].depth = 127;
            let make = || {
                Rack::new(VideoStandard::Pal, vec![ChipConfig::new(model); chips])
                    .with_os(&[patch], Layout::default())
            };
            let mut idle = make();
            let mut busy = make();
            let (_tx, rx) = crate::midi_io::midi_channel(4096);
            busy.command(&mut EngineCommand::PreparedInput {
                input: 0,
                rx: Some(Box::new(rx)),
            });
            let input = &mut busy.inputs[0];
            // Actual pending events after host timestamp conversion, including
            // arrivals between control ticks. No hardware or emulator is mocked.
            for (at, on) in [(0, true), (545, false), (581, true)] {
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
            let clock = u64::from(VideoStandard::Pal.clock_hz());
            for at in (2061..clock).step_by(4928) {
                for chip in 0..chips {
                    input.pending.push_back((
                        at,
                        Pending::Event(Event::NoteOn {
                            ch: 0,
                            note: 48 + chip as u8,
                            vel: 100,
                        }),
                    ));
                }
            }
            busy.machine.set_write_log(true);
            let mut audio = vec![Vec::new(); chips];
            for _ in 0..clock / CONTROL_CYCLES {
                idle.run(CONTROL_CYCLES, &mut StorageStats::default());
                busy.run(CONTROL_CYCLES, &mut StorageStats::default());
                if busy.cycle % RENDER_BUS_CYCLES == 0 {
                    idle.machine.drain_mono_into(&mut [0.0; AUDIO_STORAGE]).unwrap();
                    for (saved, block) in audio.iter_mut().zip(busy.machine.take_audio()) { saved.extend(block); }
                }
                let a = idle.os.as_ref().unwrap();
                let b = busy.os.as_ref().unwrap();
                for chip in 0..chips {
                    assert_eq!(b.engine(chip).updates(), a.engine(chip).updates());
                    assert_eq!(b.engine(chip).lfo_out(0), a.engine(chip).lfo_out(0));
                }
            }
            assert_eq!(busy.cycle, clock);
            assert_eq!(busy.os.as_ref().unwrap().engine(0).updates(), 100);
            assert!(busy.inputs[0].pending.is_empty());
            for (saved, block) in audio.iter_mut().zip(busy.machine.take_audio()) { saved.extend(block); }
            let trace = busy.machine.take_lane_log();
            for chip in 0..chips {
                for (at, on) in [(545u64, false), (581, true)] {
                    let due = at.div_ceil(CONTROL_CYCLES) * CONTROL_CYCLES;
                    assert!(due - at < CONTROL_CYCLES);
                    assert!(
                        trace.iter().any(|w| usize::from(w.sid) == chip
                            && w.write.reg == 4
                            && w.write.requested_cycle == due
                            && w.at.cycle > due && w.at.cycle <= due + 25
                            && (w.write.value & 1 != 0) == on),
                        "{model:?} chip {chip}: gate {on} at {due}"
                    );
                }
            }
            assert_eq!(audio.len(), chips);
            for samples in audio {
                assert!(samples.len() >= 47_999);
                assert!(
                    samples.iter().any(|&sample| sample != 0.0),
                    "actual SID audio"
                );
            }
        }
    }
}
