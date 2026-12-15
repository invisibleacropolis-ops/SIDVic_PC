//! The OS engine. Its first feature set followed the Elektron SidStation OS 1.1
//! manual, and these tests pin the behaviour taken from it.

use sidv_fw::RegWrite;
use sidv_fw::os::Engine;
use sidv_fw::os::patch::{CtrlDest, CtrlSource, LfoShape, Patch, Wave};
use sidv_fw::tracker::{Command, Note, Row, Switch, WaveCell};

const TICK: f32 = 31_250.0;
const CLOCK: f32 = 985_248.0;

/// The SID register file as the engine has written it, tick by tick.
struct Sid {
    e: Engine,
    regs: [u8; 25],
    ticks: u64,
}

impl Sid {
    fn new(patch: Patch) -> Self {
        Self { e: Engine::new(patch, TICK, CLOCK), regs: [0; 25], ticks: 0 }
    }

    fn tick(&mut self) {
        let mut out = [RegWrite::default(); 25];
        let n = self.e.tick(&mut out);
        for w in &out[..n] {
            self.regs[usize::from(w.reg)] = w.value;
        }
        self.ticks += 1;
    }

    /// Run `seconds`, calling `each` after every tick.
    fn run(&mut self, seconds: f32, mut each: impl FnMut(&Self)) {
        for _ in 0..(seconds * TICK) as usize {
            self.tick();
            each(self);
        }
    }

    fn freq(&self, osc: usize) -> u16 {
        u16::from(self.regs[osc * 7]) | (u16::from(self.regs[osc * 7 + 1]) << 8)
    }

    fn gate(&self, osc: usize) -> bool {
        self.regs[osc * 7 + 4] & 1 != 0
    }

    fn cutoff(&self) -> u16 {
        u16::from(self.regs[0x15] & 7) | (u16::from(self.regs[0x16]) << 3)
    }
}

/// The frequency register for MIDI note `n` on a PAL SID.
fn reg_for(n: f32) -> f32 {
    440.0 * 2f32.powf((n - 69.0) / 12.0) * 16_777_216.0 / CLOCK
}

fn single_osc() -> Patch {
    let mut p = Patch::default();
    p.osc[1].on = false;
    p.osc[2].on = false;
    p
}

/// Retains the useful register-delta/pitch scenario from the retired spike engine.
#[test]
fn static_production_patch_writes_only_changed_registers_at_correct_pitch() {
    let mut e = Engine::new(single_osc(), TICK, CLOCK);
    e.note_on(60, 100);
    let mut out = [RegWrite::default(); 25];
    let n = e.tick(&mut out);
    assert_eq!(n, 25);
    let mut registers = [0u8; 25];
    for write in &out[..n] { registers[usize::from(write.reg)] = write.value; }
    let frequency = u16::from_le_bytes([registers[0], registers[1]]);
    assert!((f32::from(frequency) - reg_for(60.0)).abs() <= 1.0);
    for _ in 0..TICK as usize / 10 {
        assert_eq!(e.tick(&mut out), 0, "a static OS patch must not rewrite registers");
    }
}

#[test]
fn the_update_speed_is_exact() {
    for speed in [50, 100, 200] {
        let mut s = Sid::new(Patch { speed, ..Patch::default() });
        s.run(1.0, |_| {});
        assert_eq!(s.e.updates(), u64::from(speed), "speed {speed}");
    }
}

/// Manual: "an arpeggiator speed value of 20 would mean that the arpeggiator is
/// updated 5 times per second" (at 100 Hz), in the order the notes were pressed.
#[test]
fn the_arpeggiator_steps_at_speed_over_the_notes_in_pressed_order() {
    let mut p = single_osc();
    p.osc[0].arp_speed = 20;
    let mut s = Sid::new(p);
    for n in [64, 60, 67] {
        s.e.note_on(n, 100);
    }
    let mut seq = Vec::new();
    s.run(1.0, |s| {
        let f = s.freq(0);
        if seq.last() != Some(&f) {
            seq.push(f);
        }
    });
    assert!((5..=7).contains(&seq.len()), "{} arpeggio steps in 1 s", seq.len());
    let note = |f: u16| [64, 60, 67].into_iter().find(|&n| (reg_for(n as f32) - f32::from(f)).abs() < 2.0).unwrap();
    let order: Vec<u8> = seq.iter().map(|&f| note(f)).collect();
    for w in order.windows(2) {
        let next = match w[0] {
            64 => 60,
            60 => 67,
            _ => 64,
        };
        assert_eq!(w[1], next, "order {order:?}");
    }
}

/// Manual: HCut time = HCut / speed ("HCut = 2 at Speed = 100 Hz" ~ 20 ms): the gate
/// stays off that long after note-on, with the envelope zeroed (a hard restart).
#[test]
fn hard_cut_keeps_the_gate_off_for_hcut_updates() {
    let mut s = Sid::new(Patch { hcut: 2, ..single_osc() });
    s.e.note_on(60, 100);
    let mut on_at = None;
    s.run(0.1, |s| {
        if on_at.is_none() && s.gate(0) {
            on_at = Some(s.ticks);
        }
    });
    let ms = on_at.unwrap() as f32 / TICK * 1000.0;
    assert!((ms - 30.0).abs() <= 10.0, "gate after {ms:.1} ms");
    let mut s = Sid::new(single_osc());
    s.e.note_on(60, 100);
    s.tick();
    let mut first = 0;
    while !s.gate(0) {
        s.tick();
        first += 1;
    }
    assert!(first <= (TICK / 100.0) as i32 + 1, "without hard cut the gate comes on the next update");
}

/// Manual: detune -63..+64, "the maximum settings move the pitch one half note".
#[test]
fn detune_spans_a_semitone() {
    let mut p = single_osc();
    p.osc[0].detune = 63;
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    s.run(0.05, |_| {});
    let want = reg_for(60.0 + 63.0 / 64.0);
    assert!((f32::from(s.freq(0)) - want).abs() < 2.0, "{} vs {want}", s.freq(0));
}

/// Manual: the oscillator delay delays its output by a number of update cycles.
#[test]
fn delay_postpones_the_gate_by_updates() {
    let mut p = Patch::default();
    p.osc[1].delay = 10;
    p.osc[2].on = false;
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    let (mut a, mut b) = (None, None);
    s.run(0.3, |s| {
        if a.is_none() && s.gate(0) {
            a = Some(s.e.updates());
        }
        if b.is_none() && s.gate(1) {
            b = Some(s.e.updates());
        }
    });
    assert_eq!(b.unwrap() - a.unwrap(), 10);
}

/// Manual: with legato on, portamento only between notes played legato; with legato
/// off, always. The glide takes the same time between any two notes.
#[test]
fn portamento_and_legato() {
    let glides = |legato: bool, overlap: bool| {
        let mut p = single_osc();
        p.osc[0].portamento = 50;
        p.legato = legato;
        let mut s = Sid::new(p);
        s.e.note_on(48, 100);
        s.run(0.7, |_| {});
        if !overlap {
            s.e.note_off(48);
        }
        s.e.note_on(72, 100);
        s.run(0.05, |_| {});
        (f32::from(s.freq(0)) - reg_for(72.0)).abs() > 10.0
    };
    assert!(glides(false, false) && glides(false, true), "legato off: always glide");
    assert!(glides(true, true) && !glides(true, false), "legato on: only overlapping notes glide");
}

/// Tables: rows every N updates, waveform / fixed note / transpose per row, a jump
/// back to an earlier row, and the oscillator's own sound after End.
#[test]
fn tables_play_loop_and_end() {
    let mut p = single_osc();
    p.osc[0].table_speed = 2;
    let t = &mut p.tables[0];
    t.rows[0] = Row { wave: WaveCell::Bits(0x80), note: Note::Fixed(45), ..Row::EMPTY };
    t.rows[1] = Row { wave: WaveCell::Bits(0x20), ring: Switch::On, note: Note::Up(12), ..Row::EMPTY };
    t.rows[2] = Row { command: Command::Jump(1), ..Row::EMPTY };
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    let mut seen = Vec::new();
    s.run(0.2, |s| {
        let v = (s.regs[4] & 0xf4, s.freq(0));
        if seen.last() != Some(&v) {
            seen.push(v);
        }
    });
    // Noise at A-3 (220 Hz) first, then the saw an octave up with ring mod, held there.
    assert_eq!(seen[0].0, 0x80);
    assert!((f32::from(seen[0].1) - reg_for(57.0)).abs() < 2.0);
    assert_eq!(seen[1].0, 0x24);
    assert!((f32::from(seen[1].1) - reg_for(72.0)).abs() < 2.0);
    assert_eq!(seen.len(), 2, "the jump holds row 1: {seen:?}");
    assert_eq!(s.e.table_position(0), Some(1));
    // End: back to the oscillator's own waveform and note.
    let mut p = single_osc();
    p.osc[0].table_speed = 1;
    p.tables[0].rows[0] = Row { wave: WaveCell::Off, ..Row::EMPTY };
    p.tables[0].rows[1] = Row::END;
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    s.run(0.1, |_| {});
    assert_eq!(s.regs[4] & 0xf0, 0x40, "after End the oscillator's pulse plays again");
    assert_eq!(s.e.table_position(0), None);
}

/// Our tracker's columns beyond the SidStation: pulse width, filter cutoff and gate.
#[test]
fn tracker_rows_set_pulse_cutoff_and_gate() {
    let mut p = single_osc();
    p.osc[0].table_speed = 1;
    p.tables[0].rows[0] = Row { pulse: Some(0x123), cutoff: Some(127), gate: Switch::Off, ..Row::EMPTY };
    p.tables[0].rows[1] = Row { command: Command::Jump(0), ..Row::EMPTY };
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    s.run(0.05, |_| {});
    let pw = u16::from(s.regs[2]) | (u16::from(s.regs[3] & 0x0f) << 8);
    assert_eq!(pw, 0x123);
    assert_eq!(s.cutoff(), 2047);
    assert!(!s.gate(0), "the row's gate off wins over the held note");
}

/// Manual figure: "A laced with B" switches between the two every lace period;
/// laced with Zero the LFO is chopped on and off.
#[test]
fn lace_switches_every_n_updates() {
    let mut p = single_osc();
    p.lfo[0].shape = LfoShape::Flat;
    p.lfo[0].depth = 127;
    p.lfo[0].lace = 10;
    p.lfo[0].lace_with = 0;
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    let mut outs = Vec::new();
    let mut last = 0;
    s.run(1.0, |s| {
        if s.e.updates() != last {
            last = s.e.updates();
            outs.push(s.e.lfo_out(0));
        }
    });
    let zeros = outs.iter().filter(|v| **v == 0.0).count();
    assert!((zeros as i32 - 50).abs() <= 10, "{zeros} of 100 updates laced to zero");
    let switches = outs.windows(2).filter(|w| (w[0] == 0.0) != (w[1] == 0.0)).count();
    assert!((switches as i32 - 10).abs() <= 1, "{switches} switches in 100 updates");
}

/// Manual example: CTRL = ModWh, Dest = Spd, Val = 0, Spd = 127 — the wheel takes the
/// speed from 127 (slow) at rest to 0 (fast) at full.
#[test]
fn ctrl_moves_its_destination_to_the_value() {
    let rate = |wheel: f32| {
        let mut p = single_osc();
        p.lfo[0] = sidv_fw::os::patch::Lfo { shape: LfoShape::Pulse, speed: 127, depth: 127, ctrl_source: CtrlSource::ModWheel, ctrl_dest: CtrlDest::Speed, ctrl_value: 0, ..Default::default() };
        let mut s = Sid::new(p);
        s.e.mod_wheel = wheel;
        s.e.note_on(60, 100);
        let (mut flips, mut prev, mut last) = (0, 0.0, 0);
        s.run(2.0, |s| {
            if s.e.updates() != last {
                last = s.e.updates();
                let v = s.e.lfo_out(0);
                if v != prev {
                    flips += 1;
                }
                prev = v;
            }
        });
        flips
    };
    let (slow, fast) = (rate(0.0), rate(1.0));
    assert!(fast > slow * 20, "wheel at rest {slow} flips, full {fast}");
}

/// Manual: "An EnvDpth value of 127 and setting the Cut parameter to 0 makes the
/// envelope span all over the cut-off range"; Invert subtracts it.
#[test]
fn the_filter_envelope_spans_the_cutoff_range() {
    let mut p = single_osc();
    p.filter.cutoff = 0;
    p.filter.env_depth = 127;
    p.filter.env_attack = 0;
    p.filter.env_sustain = 127;
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    s.run(0.5, |_| {});
    assert_eq!(s.cutoff(), 2047);
    s.e.note_off(60);
    s.run(10.0, |_| {});
    assert_eq!(s.cutoff(), 0, "released to the base cutoff");
    p.filter.cutoff = 127;
    p.filter.env_invert = true;
    let mut s = Sid::new(p);
    s.e.note_on(60, 100);
    s.run(0.5, |_| {});
    assert_eq!(s.cutoff(), 0, "inverted: the envelope closes the filter");
}

/// Poly mode: three notes on three voices with oscillator 1's sound; a fourth takes
/// the oldest.
#[test]
fn poly_mode_plays_three_voices() {
    let mut p = Patch { poly: true, ..Patch::default() };
    p.osc[0].wave = Wave::Saw;
    let mut s = Sid::new(p);
    for n in [60, 64, 67] {
        s.e.note_on(n, 100);
    }
    s.run(0.05, |_| {});
    let mut notes: Vec<f32> = (0..3).map(|i| f32::from(s.freq(i))).collect();
    notes.sort_by(f32::total_cmp);
    for (f, n) in notes.iter().zip([60.0, 64.0, 67.0]) {
        assert!((f - reg_for(n)).abs() < 2.0);
    }
    assert!((0..3).all(|i| s.regs[i * 7 + 4] & 0xf0 == 0x20 && s.gate(i)));
    s.e.note_on(72, 100);
    s.run(0.05, |_| {});
    assert!((0..3).any(|i| (f32::from(s.freq(i)) - reg_for(72.0)).abs() < 2.0));
    assert!(!(0..3).any(|i| (f32::from(s.freq(i)) - reg_for(60.0)).abs() < 2.0), "the oldest voice was taken");
}

/// A note starts on the next control tick wherever it falls between updates (no
/// wobble from the update grid).
#[test]
fn a_note_gates_on_the_next_tick() {
    for offset in [1usize, 77, 150, 299] {
        let mut s = Sid::new(single_osc());
        s.run(0.05, |_| {});
        for _ in 0..offset {
            s.tick();
        }
        s.e.note_on(60, 100);
        s.tick();
        assert!(s.gate(0), "offset {offset}: gate on the next tick");
    }
}
