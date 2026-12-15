//! Real production OS timing: note response must not manufacture elapsed time.

use sidv_fw::RegWrite;
use sidv_fw::midi::{Event, Source};
use sidv_fw::os::Engine;
use sidv_fw::os::modulation::ModSource;
use sidv_fw::os::patch::{LfoShape, Patch};
use sidv_fw::os::rack::{MAX_CHIPS, Os};
use sidv_fw::os::sync::{Beat, SyncMode};
use sidv_fw::param::ParamId;
use sidv_fw::tracker::{Command, Note, Row};

const TICKS: usize = 30_000;
const CLOCK: f32 = 985_248.0;

fn patch() -> Patch {
    let mut p = Patch {
        speed: 100,
        ..Patch::default()
    };
    p.lfo[0].shape = LfoShape::Saw;
    p.lfo[0].depth = 127;
    p.lfo[0].speed = 40;
    p
}

#[test]
fn repeated_notes_do_not_add_elapsed_time_updates() {
    let mut idle = Engine::new(patch(), TICKS as f32, CLOCK);
    let mut busy = idle;
    busy.note_on(60, 100);
    let mut out = [RegWrite::default(); 25];
    for tick in 0..TICKS {
        if tick % 150 == 0 {
            busy.note_on(60, 100);
        }
        idle.tick(&mut out);
        busy.tick(&mut out);
    }
    assert_eq!(idle.updates(), 100);
    assert_eq!(
        busy.updates(),
        idle.updates(),
        "notes every 5 ms must not add time steps"
    );
    assert_eq!(
        busy.lfo_out(0),
        idle.lfo_out(0),
        "free-running phase follows elapsed time"
    );
}

#[test]
fn explicit_lfo_note_sync_refreshes_output_without_a_time_step() {
    for note_off in [false, true] {
        let mut p = patch();
        p.reinit = true;
        p.lfo[0].sync_note_on = !note_off;
        p.lfo[0].sync_note_off = note_off;
        p.lfo[0].dest = Some(ParamId(96));
        p.lfo[0].amount = 40;
        let mut engine = Engine::new(p, TICKS as f32, CLOCK);
        let mut out = [RegWrite::default(); 25];
        engine.note_on(60, 100);
        for _ in 0..151 {
            engine.tick(&mut out);
        }
        assert_ne!(
            engine.lfo_out(0),
            -1.0,
            "saw has advanced before the note event"
        );
        let updates = engine.updates();
        if note_off {
            engine.note_off(60);
        } else {
            engine.note_on(64, 100);
        }
        engine.tick(&mut out);
        assert_eq!(
            engine.updates(),
            updates,
            "sync is an event, not elapsed time"
        );
        assert_eq!(
            engine.lfo_out(0),
            -1.0,
            "note sync resets to phase zero immediately"
        );
        assert_eq!(
            engine.effective().filter.cutoff,
            24,
            "the reset reaches its modulation destination on this tick"
        );
    }
}

#[test]
fn transport_phase_stays_anchored_when_notes_request_a_reset() {
    let mut p = patch();
    p.reinit = true;
    p.lfo[0].sync = SyncMode::Transport;
    p.lfo[0].sync_note_on = true;
    let mut engine = Engine::new(p, TICKS as f32, CLOCK);
    engine.set_beat(Beat {
        position: 0.5,
        tempo: 2.0,
        running: true,
    });
    let mut out = [RegWrite::default(); 25];
    engine.note_on(60, 100);
    for _ in 0..151 {
        engine.tick(&mut out);
    }
    assert_eq!(
        engine.lfo_out(0),
        0.0,
        "saw is halfway through the transport beat"
    );
    engine.note_on(64, 100);
    engine.tick(&mut out);
    assert_eq!(engine.updates(), 1);
    assert_eq!(
        engine.lfo_out(0),
        0.0,
        "transport position takes precedence over a local phase reset"
    );
}

// Capture the actual firmware's register output; this is a log, not a SID model.
fn capture(engine: &mut Engine, registers: &mut [u8; 25]) {
    let mut out = [RegWrite::default(); 25];
    let n = engine.tick(&mut out);
    for write in &out[..n] {
        registers[usize::from(write.reg)] = write.value;
    }
}

#[test]
fn note_events_preserve_every_fractional_update_boundary() {
    for tick_hz in [30_000.0, 31_250.0, 30_789.0, 1_022_727.0 / 32.0] {
        for speed in [50, 73, 100, 127, 200] {
            let p = Patch { speed, ..patch() };
            let mut idle = Engine::new(p, tick_hz, CLOCK);
            let mut busy = idle;
            let mut out = [RegWrite::default(); 25];
            for tick in 0..tick_hz as usize {
                // Deliberately miss both the control and update interval ratios.
                if tick % 149 == 0 {
                    busy.note_on(60, 100);
                }
                if tick % 197 == 0 {
                    busy.note_off(99);
                }
                idle.tick(&mut out);
                busy.tick(&mut out);
                assert_eq!(
                    busy.updates(),
                    idle.updates(),
                    "{tick_hz} Hz, speed {speed}, tick {tick}"
                );
                assert_eq!(busy.lfo_out(0), idle.lfo_out(0));
            }
            assert_eq!(idle.updates(), u64::from(speed));
        }
    }
}

#[test]
fn immediate_renders_do_not_step_tables_pwm_arps_or_envelopes() {
    let mut p = patch();
    p.osc[0].pwm_add = 17;
    p.osc[1].table_speed = 3;
    p.osc[2].arp_speed = 7;
    for (row, note) in p.tables[1].rows.iter_mut().zip([0, 3, 7, 12]) {
        *row = Row {
            note: Note::Up(note),
            ..Row::EMPTY
        };
    }
    p.tables[1].rows[4] = Row {
        command: Command::Jump(0),
        ..Row::EMPTY
    };
    p.filter.env_attack = 35;
    p.env[0].attack = 40;
    // Also cover sample/hold, lace and self-add: extra output evaluations must
    // not clock these counters or turn algebraic self-add into extra feedback.
    p.lfo[1].depth = 127;
    p.lfo[1].sample_hold = 3;
    p.lfo[1].lace = 7;
    p.lfo[1].add = 1;
    p.lfo[1].add_depth = 20;
    let mut reference = Engine::new(p, TICKS as f32, CLOCK);
    reference.note_on(60, 100);
    reference.note_on(64, 100);
    let mut busy = reference;
    let mut a = [0; 25];
    let mut b = [0; 25];
    let mut table_changes = 0;
    let mut arp_changes = 0;
    for tick in 0..TICKS {
        if tick % 150 == 0 {
            busy.note_on(64, 100);
        }
        let previous_row = reference.table_position(1);
        let previous_freq = [a[14], a[15]];
        capture(&mut reference, &mut a);
        capture(&mut busy, &mut b);
        table_changes += usize::from(reference.table_position(1) != previous_row);
        arp_changes += usize::from([a[14], a[15]] != previous_freq);
        assert_eq!(
            busy.table_position(1),
            reference.table_position(1),
            "table at {tick}"
        );
        assert_eq!(&b[2..4], &a[2..4], "PWM sweep at {tick}");
        assert_eq!(&b[14..16], &a[14..16], "arpeggiator at {tick}");
        for source in [
            ModSource::FilterEnv,
            ModSource::Env(0),
            ModSource::Lfo(0),
            ModSource::Lfo(1),
        ] {
            assert_eq!(
                busy.source(source),
                reference.source(source),
                "{source:?} at {tick}"
            );
        }
    }
    assert!(
        table_changes > 20 && arp_changes > 10,
        "both sequencers actually ran"
    );
    assert_ne!(a[2..4], [0, 0], "actual PWM output");
    assert!(reference.source(ModSource::Env(0)) > 0.0);
}

#[test]
fn rack_note_off_legato_and_sustain_do_not_change_free_running_time() {
    for scenario in 0..5 {
        let mut p = patch();
        p.poly = scenario == 3;
        p.legato = scenario == 3;
        let mut idle = Box::new(Os::new(1, TICKS as f32, CLOCK));
        idle.set_patch(0, p);
        let mut busy = Box::new(Os::new(1, TICKS as f32, CLOCK));
        busy.set_patch(0, p);
        let mut out = [[RegWrite::default(); 25]; MAX_CHIPS];
        let mut counts = [0; MAX_CHIPS];
        busy.event(
            0,
            Event::NoteOn {
                ch: 0,
                note: 60,
                vel: 100,
            },
        );
        for tick in 0..TICKS {
            if tick % 150 == 0 {
                let step = tick / 150;
                match scenario {
                    0 => {} // one held note
                    1 => busy.event(
                        0,
                        Event::NoteOn {
                            ch: 0,
                            note: 60,
                            vel: 100,
                        },
                    ),
                    2 => busy.event(
                        0,
                        if step % 2 == 0 {
                            Event::NoteOff { ch: 0, note: 60 }
                        } else {
                            Event::NoteOn {
                                ch: 0,
                                note: 60,
                                vel: 100,
                            }
                        },
                    ),
                    3 => busy.event(
                        0,
                        if step % 2 == 0 {
                            Event::NoteOn {
                                ch: 0,
                                note: 64,
                                vel: 100,
                            }
                        } else {
                            Event::NoteOff { ch: 0, note: 64 }
                        },
                    ),
                    _ => match step % 4 {
                        0 => busy.event(
                            0,
                            Event::Control {
                                ch: 0,
                                source: Source::Cc(64),
                                value: u32::MAX,
                            },
                        ),
                        1 => busy.event(0, Event::NoteOff { ch: 0, note: 60 }),
                        2 => busy.event(
                            0,
                            Event::Control {
                                ch: 0,
                                source: Source::Cc(64),
                                value: 0,
                            },
                        ),
                        _ => busy.event(
                            0,
                            Event::NoteOn {
                                ch: 0,
                                note: 60,
                                vel: 100,
                            },
                        ),
                    },
                }
            }
            idle.tick(&mut out, &mut counts);
            busy.tick(&mut out, &mut counts);
            assert_eq!(
                busy.engine(0).updates(),
                idle.engine(0).updates(),
                "scenario {scenario}, tick {tick}"
            );
            assert_eq!(
                busy.engine(0).lfo_out(0),
                idle.engine(0).lfo_out(0),
                "scenario {scenario}, tick {tick}"
            );
        }
        assert_eq!(busy.engine(0).updates(), 100);
    }
}

#[test]
fn immediate_note_renders_do_not_shorten_hard_cut_or_gate_delay() {
    for delayed in [false, true] {
        let mut p = patch();
        if delayed {
            p.osc[0].delay = 2;
        } else {
            p.hcut = 2;
        }
        let mut reference = Engine::new(p, TICKS as f32, CLOCK);
        reference.note_on(60, 100);
        let mut busy = reference;
        let mut a = [0; 25];
        let mut b = [0; 25];
        for tick in 0..=600 {
            if tick == 351 {
                busy.note_on(64, 100);
            }
            capture(&mut reference, &mut a);
            capture(&mut busy, &mut b);
            assert_eq!(b[4] & 1, a[4] & 1, "delay={delayed}, tick {tick}");
            assert_eq!(
                a[4] & 1 != 0,
                tick == 600,
                "hold until the scheduled boundary"
            );
        }
    }
}

#[test]
fn reinit_restarts_requested_state_without_advancing_it() {
    let mut p = patch();
    p.reinit = true;
    p.osc[0].pwm_add = 17;
    p.osc[0].pwm_sync = true;
    p.filter.env_attack = 0;
    p.env[0].attack = 0;
    p.lfo[0].shape = LfoShape::Ramp; // implicit note sync
    let mut reference = Engine::new(p, TICKS as f32, CLOCK);
    reference.note_on(60, 100);
    let mut a = [0; 25];
    for _ in 0..451 {
        capture(&mut reference, &mut a);
    }
    let mut busy = reference;
    let mut b = a;
    busy.note_on(64, 100);
    capture(&mut reference, &mut a);
    capture(&mut busy, &mut b);
    assert_eq!(busy.updates(), 2);
    assert_eq!(busy.lfo_out(0), 1.0, "ramp restarts at phase zero");
    assert_ne!(
        &a[2..4],
        &b[2..4],
        "requested PWM reset is audible in register output"
    );
    for source in [ModSource::FilterEnv, ModSource::Env(0)] {
        assert_eq!(
            busy.source(source),
            reference.source(source),
            "trigger changes stage, not elapsed level"
        );
    }
    for _ in 452..=600 {
        capture(&mut reference, &mut a);
        capture(&mut busy, &mut b);
    }
    assert_eq!(busy.updates(), 3);
    for source in [ModSource::FilterEnv, ModSource::Env(0)] {
        assert_eq!(
            busy.source(source),
            1.0,
            "retrigger attacks at the next timed update"
        );
        assert!(reference.source(source) < busy.source(source));
    }
}

#[test]
fn initial_table_row_renders_without_consuming_an_update() {
    let mut p = patch();
    p.osc[0].table_speed = 1;
    p.tables[0].rows[0] = Row {
        command: Command::Jump(2),
        ..Row::EMPTY
    };
    p.tables[0].rows[2] = Row {
        note: Note::Fixed(57),
        ..Row::EMPTY
    };
    p.tables[0].rows[3] = Row {
        note: Note::Fixed(69),
        ..Row::EMPTY
    };
    p.tables[0].rows[4] = Row::END;
    let mut engine = Engine::new(p, TICKS as f32, CLOCK);
    let mut registers = [0; 25];
    for _ in 0..151 {
        capture(&mut engine, &mut registers);
    }
    engine.note_on(60, 100);
    capture(&mut engine, &mut registers);
    assert_eq!(engine.updates(), 1);
    assert_eq!(engine.table_position(0), Some(2));
    assert_ne!(
        registers[4] & 1,
        0,
        "initial table row is emitted on the next control tick"
    );
    let first = registers[0..2].to_vec();
    for _ in 152..=300 {
        capture(&mut engine, &mut registers);
    }
    assert_eq!(engine.table_position(0), Some(2));
    assert_eq!(&registers[0..2], first);
    for _ in 301..=600 {
        capture(&mut engine, &mut registers);
    }
    assert_eq!(engine.table_position(0), Some(3));
    assert_ne!(&registers[0..2], first);
}
