//! The SIDVicious OS engine for one SID: notes and controllers in, register writes out.
//!
//! Time-dependent state runs on the update tick (`Patch::speed` 50-200 Hz), derived
//! from the control tick with a fractional accumulator. Notes can render register
//! changes on the next control tick without advancing that elapsed-time grid.

use super::curves;
use super::env::Envelope;
use super::modulation::{ChipMod, MATRIX_SLOTS, ModSource, RouteOrigin, assigned_routes};
use super::patch::{CtrlDest, CtrlSource, LfoShape, Patch};
use super::sync::{Beat, SyncMode};
use crate::tracker::{self, Note, WaveCell};
use crate::RegWrite;

/// Most notes remembered as held (arpeggiator order, last-note priority).
const HELD: usize = 16;

#[derive(Clone, Copy, Debug, Default)]
struct LfoRt {
    phase: f32,
    /// An explicit note sync/fade reset needs output evaluation, not advancement.
    refresh: bool,
    random: f32,
    held: f32,
    hold_count: u32,
    lace_count: u32,
    laced: bool,
    fade: f32,
    fade_step: f32,
    out: f32,
}

/// One oscillator's (single mode) or voice's (poly mode) running state.
#[derive(Clone, Copy, Debug, Default)]
struct Voice {
    /// Played note (MIDI), sounding pitch and glide.
    note: u8,
    pitch: f32,
    glide: f32,
    glide_left: u32,
    started: bool,
    /// The SID gate as wanted, and pending delayed gate changes (updates left, on).
    gate: bool,
    pending: Option<(u32, bool)>,
    /// Hard-cut updates left (gate held off, envelope zeroed).
    hcut: u32,
    /// Hard cut currently holds the output; immediate renders retain this state.
    cutting: bool,
    pw: f32,
    arp_index: usize,
    arp_count: u32,
    table: tracker::Player,
    /// Free table sync: beats since the table started.
    table_beats: f64,
    /// Transport table sync: the step the note started in (the table starts on the
    /// next one).
    table_wait: Option<i64>,
    /// Transport table sync: the step of row 0.
    table_base: i64,
}

/// Route offsets summed per destination (fixed: Env / LFO routes plus every slot).
struct Sums {
    v: [(crate::param::ParamId, f32); 8 + MATRIX_SLOTS],
    n: usize,
}

impl Default for Sums {
    fn default() -> Self {
        Self { v: [(crate::param::ParamId(0), 0.0); 8 + MATRIX_SLOTS], n: 0 }
    }
}

impl Sums {
    fn add(&mut self, dest: crate::param::ParamId, x: f32) {
        let cap = self.v.len();
        match self.v[..self.n].iter_mut().find(|(d, _)| *d == dest) {
            Some((_, s)) => *s += x,
            None if self.n < cap => {
                self.v[self.n] = (dest, x);
                self.n += 1;
            }
            None => {}
        }
    }

    fn iter(&self) -> core::slice::Iter<'_, (crate::param::ParamId, f32)> {
        self.v[..self.n].iter()
    }
}

/// `to`'s parameter `id` = `base`'s value + `s` x its span, rounded and clamped.
fn apply(base: &Patch, to: &mut Patch, id: crate::param::ParamId, s: f32) {
    let Some(info) = crate::param::info(id) else { return };
    let v = f32::from(crate::param::get(base, id)) + s * f32::from(info.max - info.min);
    crate::param::set(to, id, libm::roundf(v).clamp(f32::from(info.min), f32::from(info.max)) as i16);
}

/// One SID's OS engine.
#[derive(Clone, Copy, Debug)]
pub struct Engine {
    pub patch: Patch,
    clock_hz: f32,
    /// Update tick accumulator in milli-updates: + speed x 1000 per control tick, an
    /// update each time it passes the control rate x 1000 (exact for integer rates).
    update_acc: u64,
    tick_milli: u64,
    /// Note/gate changes need a render, independently of elapsed-time updates.
    render_pending: bool,
    voices: [Voice; 3],
    lfo: [LfoRt; 4],
    fenv: Envelope,
    /// Mod envelopes 1-4 (triggered and released with the filter envelope).
    menv: [Envelope; 4],
    /// The last rendered patch (base + routes), and the chip knob offsets.
    effective: Patch,
    chip_mod: ChipMod,
    held: [u8; HELD],
    held_len: usize,
    /// Controllers: mod wheel, aftertouch (0..1), pitch bend (-1..1), last
    /// velocity (0..1).
    pub mod_wheel: f32,
    pub aftertouch: f32,
    /// SID master volume 0-15 (the patch level).
    level: u8,
    pub pitch_bend: f32,
    velocity: f32,
    /// The latest note (0..1), the random value drawn at its note-on (0..1), and voice
    /// 3 read back from the chip.
    note_pos: f32,
    note_random: f32,
    osc3: u8,
    env3: u8,
    rng: u32,
    shadow: [Option<u8>; 25],
    /// Next voice to take in poly mode.
    next_voice: usize,
    updates: u64,
    beat: Beat,
}

impl Engine {
    /// An engine whose control tick runs at `tick_hz`, for a SID clocked at `clock_hz`.
    pub fn new(mut patch: Patch, tick_hz: f32, clock_hz: f32) -> Self {
        patch.clamp();
        Self {
            patch,
            clock_hz,
            // One initial update at tick zero, then the periodic grid. Notes do
            // not change this accumulator or its fractional remainder.
            update_acc: libm::round(f64::from(tick_hz) * 1000.0) as u64,
            tick_milli: libm::round(f64::from(tick_hz) * 1000.0) as u64,
            render_pending: false,
            voices: [Voice::default(); 3],
            lfo: [LfoRt { fade: 1.0, ..LfoRt::default() }; 4],
            fenv: Envelope::default(),
            menv: [Envelope::default(); 4],
            effective: patch,
            chip_mod: ChipMod::default(),
            held: [0; HELD],
            held_len: 0,
            mod_wheel: 0.0,
            aftertouch: 0.0,
            level: 15,
            pitch_bend: 0.0,
            velocity: 0.0,
            note_pos: 0.0,
            note_random: 0.5,
            osc3: 0,
            env3: 0,
            rng: 0x1234_5678,
            shadow: [None; 25],
            next_voice: 0,
            updates: 0,
            beat: Beat::default(),
        }
    }

    /// The patch level 0..1 (the SID's 4-bit master volume).
    pub fn set_level(&mut self, level: f32) {
        self.level = libm::roundf(level.clamp(0.0, 1.0) * 15.0) as u8;
    }

    /// The beat for synced LFOs and tables (set before each `tick`).
    pub fn set_beat(&mut self, beat: Beat) {
        self.beat = beat;
    }

    /// Update ticks per second (the patch's speed).
    pub fn update_hz(&self) -> f32 {
        f32::from(self.patch.speed)
    }

    /// Scheduled updates run so far, including the initial update at tick zero.
    /// Immediate note renders do not count or alter the periodic remainder.
    pub fn updates(&self) -> u64 {
        self.updates
    }

    /// LFO `k`'s current output (-1..1 x depth), including explicit note resets.
    pub fn lfo_out(&self, k: usize) -> f32 {
        self.lfo[k].out
    }

    /// The row oscillator / voice `i`'s table is playing, if it is.
    pub fn table_position(&self, i: usize) -> Option<usize> {
        self.voices[i].table.position()
    }

    /// The notes held, oldest first.
    pub fn held(&self) -> &[u8] {
        &self.held[..self.held_len]
    }

    // ---- notes

    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.render_pending = true;
        let was_held = self.held_len > 0;
        if let Some(i) = self.held().iter().position(|&n| n == note) {
            self.remove_held(i);
        }
        if self.held_len == HELD {
            self.remove_held(0);
        }
        self.held[self.held_len] = note;
        self.held_len += 1;
        self.velocity = f32::from(velocity.min(127)) / 127.0;
        self.note_pos = f32::from(note.min(127)) / 127.0;
        self.note_random = (self.next_random() + 1.0) / 2.0;
        let p = self.patch;
        if p.poly {
            // A free voice, else the oldest taken.
            let i = (0..3).map(|k| (self.next_voice + k) % 3).find(|&i| !self.voices[i].gate).unwrap_or(self.next_voice);
            self.next_voice = (i + 1) % 3;
            let legato = was_held;
            self.start_voice(i, note, legato, true);
            if p.reinit {
                for k in 0..3 {
                    if k != i && self.voices[k].gate {
                        let n = self.voices[k].note;
                        self.start_voice(k, n, true, true);
                    }
                }
            }
        } else {
            // One sound: a new note retriggers from silence, or always with ReIn.
            let retrigger = !was_held || p.reinit;
            for i in 0..3 {
                self.start_voice(i, note, was_held, retrigger);
            }
        }
        if !was_held || p.reinit {
            self.fenv.trigger();
            for e in &mut self.menv {
                e.trigger();
            }
            for k in 0..4 {
                self.lfo_note_on(k);
            }
        }
    }

    pub fn note_off(&mut self, note: u8) {
        self.render_pending = true;
        if let Some(i) = self.held().iter().position(|&n| n == note) {
            self.remove_held(i);
        }
        if self.patch.poly {
            for i in 0..3 {
                if self.voices[i].gate && self.voices[i].note == note {
                    self.set_gate(i, false);
                }
            }
        } else if let Some(&last) = self.held().last() {
            // Back to the last note still held (no retrigger).
            for i in 0..3 {
                self.start_voice(i, last, true, false);
            }
            return;
        } else {
            for i in 0..3 {
                self.set_gate(i, false);
            }
        }
        if self.held_len == 0 {
            self.fenv.release();
            for e in &mut self.menv {
                e.release();
            }
            for k in 0..4 {
                if self.patch.lfo[k].sync_note_off {
                    self.lfo[k].phase = 0.0;
                    self.lfo[k].refresh = true;
                }
            }
        }
    }

    /// Release every held note.
    pub fn all_notes_off(&mut self) {
        self.render_pending = true;
        while let Some(&n) = self.held().last() {
            self.note_off(n);
        }
        for i in 0..3 {
            if self.voices[i].gate {
                self.set_gate(i, false);
            }
        }
    }

    fn remove_held(&mut self, i: usize) {
        self.held.copy_within(i + 1..self.held_len, i);
        self.held_len -= 1;
    }

    /// The oscillator settings voice `i` plays with.
    fn osc_of(&self, i: usize) -> super::patch::Osc {
        if self.patch.poly { self.patch.osc[0] } else { self.patch.osc[i] }
    }

    /// Point voice `i` at `note`; `legato` = another note was held; `trigger` restarts
    /// the gate (with hard cut), PWM sweep and table.
    fn start_voice(&mut self, i: usize, note: u8, legato: bool, trigger: bool) {
        let o = self.osc_of(i);
        let p = self.patch;
        let v = &mut self.voices[i];
        v.note = note;
        let target = Self::base_pitch(&o, note);
        let glide = o.portamento > 0 && v.started && (legato || !p.legato);
        if glide {
            let n = curves::portamento_updates(o.portamento).max(1.0);
            v.glide = (target - v.pitch) / n;
            v.glide_left = n as u32;
        } else {
            v.pitch = target;
            v.glide_left = 0;
        }
        v.started = true;
        if trigger {
            if o.pwm_sync || v.pw == 0.0 {
                v.pw = curves::pwm_start(o.pwm_start);
            }
            v.arp_index = 0;
            v.arp_count = 0;
            v.table_beats = 0.0;
            v.table_wait = None;
            match o.table_sync {
                SyncMode::Transport => {
                    v.table = tracker::Player::default();
                    v.table_wait = Some(libm::floor(self.beat.position / o.table_division.beats()) as i64);
                }
                _ => v.table.start(),
            }
            v.hcut = u32::from(p.hcut);
            v.cutting = p.hcut > 0;
            self.set_gate(i, true);
        }
    }

    /// Ask for gate `on`, after the oscillator's delay.
    fn set_gate(&mut self, i: usize, on: bool) {
        let delay = u32::from(self.osc_of(i).delay);
        let v = &mut self.voices[i];
        if delay == 0 {
            v.gate = on;
        } else {
            v.pending = Some((delay, on));
        }
    }

    /// Played note -> pitch (MIDI semitones) before modulation.
    fn base_pitch(o: &super::patch::Osc, note: u8) -> f32 {
        // Fixed notes count from C-0: note index n = MIDI n + 12 (index 45 = A-3,
        // 220 Hz).
        let n = if o.track == 0 { f32::from(note) } else { f32::from(o.track) + 12.0 };
        n + f32::from(o.transpose) + f32::from(o.detune) / 64.0
    }

    fn lfo_note_on(&mut self, k: usize) {
        let l = self.patch.lfo[k];
        let r = &mut self.lfo[k];
        if l.sync_note_on || l.shape == LfoShape::Ramp {
            r.phase = 0.0;
            r.refresh = true;
        }
        if l.fade_in > 0 {
            r.fade = 0.0;
            r.fade_step = 1.0 / curves::fade_in_updates(l.fade_in).max(1.0);
            r.refresh = true;
        } else {
            r.fade = 1.0;
        }
    }

    // ---- the update tick

    /// Whether the next `tick()` will consume OSC3/ENV3 readback or emit writes.
    pub const fn will_tick(&self) -> bool {
        self.render_pending
            || self.update_acc >= self.tick_milli
            || self.update_acc + (self.patch.speed as u64) * 1000 >= self.tick_milli
    }

    /// One control tick: advance timed state only when an update is due. Pending
    /// notes render immediately without consuming time. Only changed registers
    /// are returned. `updates()` counts scheduled updates, not immediate renders.
    pub fn tick(&mut self, out: &mut [RegWrite; 25]) -> usize {
        if self.update_acc < self.tick_milli {
            self.update_acc += u64::from(self.patch.speed) * 1000;
        }
        let advance = self.update_acc >= self.tick_milli;
        if advance {
            self.update_acc -= self.tick_milli;
            self.updates += 1;
        }
        if !advance && !self.render_pending {
            return 0;
        }
        self.render_pending = false;
        self.render_registers(out, advance)
    }

    fn next_random(&mut self) -> f32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x as f32 * (2.0 / 4_294_967_296.0)) - 1.0
    }

    fn update_lfos(&mut self, advance: bool) {
        let prev = [self.lfo[0].out, self.lfo[1].out, self.lfo[2].out, self.lfo[3].out];
        for k in 0..4 {
            if !advance && !self.lfo[k].refresh {
                continue;
            }
            let l = self.patch.lfo[k];
            let c = match l.ctrl_source {
                CtrlSource::ModWheel => self.mod_wheel,
                CtrlSource::PitchBend => self.pitch_bend * 0.5 + 0.5,
                CtrlSource::Velocity => self.velocity,
                CtrlSource::Aftertouch => self.aftertouch,
                CtrlSource::Cc(n) => f32::from(self.patch.ctrl[usize::from(n)]) / 127.0,
                CtrlSource::Lfo(n) => prev[usize::from(n)] * 0.5 + 0.5,
            };
            // CTRL moves its destination from the set value towards `ctrl_value`.
            let to = f32::from(l.ctrl_value);
            let ctl = |v: u8, dest: CtrlDest| -> f32 {
                let v = f32::from(v);
                if l.ctrl_dest == dest { v + (to - v) * c } else { v }
            };
            let (speed, depth, hold, lace) =
                (ctl(l.speed, CtrlDest::Speed), ctl(l.depth, CtrlDest::Depth), ctl(l.sample_hold, CtrlDest::SampleHold), ctl(l.lace, CtrlDest::Lace));
            let mut r = self.lfo[k];
            let before = r.phase;
            // Transport always refers to absolute song position, including a
            // note-triggered refresh. Local note sync cannot move that clock.
            if advance || l.sync == SyncMode::Transport {
                match l.sync {
                    SyncMode::Off => r.phase += 1.0 / curves::lfo_cycle_updates(speed),
                    SyncMode::Free => r.phase += (f64::from(self.beat.tempo) / f64::from(self.patch.speed) / l.division.beats()) as f32,
                    SyncMode::Transport => r.phase = libm::fmod(self.beat.position / l.division.beats(), 1.0) as f32,
                }
            }
            if advance && (r.phase >= 1.0 || r.phase < before) {
                r.phase -= libm::floorf(r.phase);
                if l.shape == LfoShape::Random {
                    r.random = self.next_random();
                }
            }
            let u = r.phase;
            let mut v = match l.shape {
                LfoShape::Triangle => 1.0 - 4.0 * libm::fabsf(u - 0.5),
                LfoShape::Saw => 2.0 * u - 1.0,
                LfoShape::Ramp => 1.0 - 2.0 * u,
                LfoShape::Pulse => {
                    if u < 0.5 {
                        1.0
                    } else {
                        -1.0
                    }
                }
                LfoShape::Random => r.random,
                LfoShape::Flat => 1.0,
            };
            if l.add_depth > 0 {
                v += prev[usize::from(l.add)] * f32::from(l.add_depth) / 127.0;
            }
            if l.above_zero {
                v = libm::fabsf(v);
            }
            if l.invert {
                v = -v;
            }
            if hold >= 1.0 {
                if advance {
                    r.hold_count += 1;
                }
                if advance && r.hold_count as f32 >= hold {
                    r.hold_count = 0;
                    r.held = v;
                }
                v = r.held;
            }
            v *= depth / 127.0;
            if r.fade < 1.0 {
                if advance {
                    r.fade = (r.fade + r.fade_step).min(1.0);
                }
                v *= r.fade;
            }
            // Lace: a clocked switch to another source every `lace` updates.
            if lace >= 1.0 {
                if advance {
                    r.lace_count += 1;
                }
                if advance && r.lace_count as f32 >= lace {
                    r.lace_count = 0;
                    r.laced = !r.laced;
                }
                if r.laced {
                    v = match l.lace_with {
                        0 => 0.0,
                        n => prev[usize::from(n - 1)],
                    };
                }
            }
            r.out = v;
            r.refresh = false;
            self.lfo[k] = r;
        }
    }

    fn update_filter_env(&mut self) {
        let f = self.patch.filter;
        self.fenv.update(f.env_attack, f.env_decay, f.env_sustain, f.env_release);
        for k in 0..4 {
            let e = self.patch.env[k];
            self.menv[k].update(e.attack, e.decay, e.sustain, e.release);
        }
    }

    /// A modulation source's value now: LFOs -1..1 (with their depth), envelopes and
    /// controllers 0..1, pitch bend -1..1.
    pub fn source(&self, s: ModSource) -> f32 {
        match s {
            ModSource::Lfo(n) => self.lfo[usize::from(n & 3)].out,
            ModSource::Env(n) => self.menv[usize::from(n & 3)].level(),
            ModSource::FilterEnv => self.fenv.level(),
            ModSource::Velocity => self.velocity,
            ModSource::ModWheel => self.mod_wheel,
            ModSource::PitchBend => self.pitch_bend,
            ModSource::Aftertouch => self.aftertouch,
            ModSource::Ctrl(n) => f32::from(self.patch.ctrl[usize::from(n & 3)]) / 127.0,
            ModSource::Note => self.note_pos,
            ModSource::Random => self.note_random,
            ModSource::Osc3 => f32::from(self.osc3) / 255.0,
            ModSource::Env3 => f32::from(self.env3) / 255.0,
        }
    }

    /// A source's position 0..1 (bipolar sources: `(s + 1) / 2`).
    pub fn source_position(&self, s: ModSource) -> f32 {
        s.position(self.source(s))
    }

    /// Voice 3's oscillator and envelope as the chip reads them back ($D41B, $D41C).
    pub fn set_readback(&mut self, osc3: u8, env3: u8) {
        self.osc3 = osc3;
        self.env3 = env3;
    }

    /// The last rendered patch: the base plus every route.
    pub fn effective(&self) -> &Patch {
        &self.effective
    }

    /// The chip knob offsets the routes asked for (registry units).
    pub fn chip_mod(&self) -> ChipMod {
        self.chip_mod
    }

    /// True when at least one active modulation route targets an analog chip destination.
    pub fn has_chip_mod_routes(&self) -> bool {
        assigned_routes(&self.patch).any(|r| crate::param::is_chip(r.dest))
    }

    /// Evaluate continuous high-rate (`>= 2 kHz`) analog circuit modulation offsets
    /// at the current sub-tick fractional phase between 50–200 Hz OS update ticks,
    /// without disturbing the tracker/register update grid (`P11`).
    pub fn eval_high_rate_chip_mod(&self) -> ChipMod {
        if !self.has_chip_mod_routes() {
            return self.chip_mod;
        }
        let sub_frac = if self.tick_milli > 0 {
            (self.update_acc as f32 / self.tick_milli as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut lfo_hr = [0.0f32; 4];
        for (k, out_slot) in lfo_hr.iter_mut().enumerate() {
            let l = self.patch.lfo[k];
            let r = self.lfo[k];
            // Stepped sample-and-hold / laced LFOs keep their held value between updates.
            if l.sample_hold >= 1 || l.lace >= 1 || l.shape == LfoShape::Random {
                *out_slot = r.out;
                continue;
            }
            let c = match l.ctrl_source {
                CtrlSource::ModWheel => self.mod_wheel,
                CtrlSource::PitchBend => self.pitch_bend * 0.5 + 0.5,
                CtrlSource::Velocity => self.velocity,
                CtrlSource::Aftertouch => self.aftertouch,
                CtrlSource::Cc(n) => f32::from(self.patch.ctrl[usize::from(n)]) / 127.0,
                CtrlSource::Lfo(n) => self.lfo[usize::from(n)].out * 0.5 + 0.5,
            };
            let to = f32::from(l.ctrl_value);
            let ctl = |v: u8, dest: CtrlDest| -> f32 {
                let v = f32::from(v);
                if l.ctrl_dest == dest { v + (to - v) * c } else { v }
            };
            let speed = ctl(l.speed, CtrlDest::Speed);
            let depth = ctl(l.depth, CtrlDest::Depth);
            let dphase = match l.sync {
                SyncMode::Off => 1.0 / curves::lfo_cycle_updates(speed),
                SyncMode::Free => {
                    (f64::from(self.beat.tempo) / f64::from(self.patch.speed) / l.division.beats())
                        as f32
                }
                SyncMode::Transport => 0.0,
            };
            // `self.chip_mod` at the last OS tick used `phase - dphase`, while the
            // next OS tick will use `phase`. Interpolating `phase - (1 - sub_frac) * dphase`
            // is C0-continuous across every OS update boundary (zero boundary jump).
            let mut u = r.phase - (1.0 - sub_frac) * dphase;
            u -= libm::floorf(u);
            let mut v = match l.shape {
                LfoShape::Triangle => 1.0 - 4.0 * libm::fabsf(u - 0.5),
                LfoShape::Saw => 2.0 * u - 1.0,
                LfoShape::Ramp => 1.0 - 2.0 * u,
                LfoShape::Pulse => if u < 0.5 { 1.0 } else { -1.0 },
                LfoShape::Random => r.random,
                LfoShape::Flat => 1.0,
            };
            if l.add_depth > 0 {
                v += self.lfo[usize::from(l.add)].out * f32::from(l.add_depth) / 127.0;
            }
            if l.above_zero {
                v = libm::fabsf(v);
            }
            if l.invert {
                v = -v;
            }
            v *= depth / 127.0;
            if r.fade < 1.0 {
                v *= (r.fade + sub_frac * r.fade_step).min(1.0);
            }
            *out_slot = v;
        }
        let hr_source = |s: ModSource| -> f32 {
            match s {
                ModSource::Lfo(n) => lfo_hr[usize::from(n & 3)],
                other => self.source(other),
            }
        };
        let base = self.patch;
        let mut chip = ChipMod::default();
        for r in assigned_routes(&base).filter(|r| crate::param::is_chip(r.dest)) {
            let s = r.offset(hr_source);
            if let Some(info) = crate::param::info(r.dest) {
                chip.offsets[usize::from(r.dest.0 - 288)] += s * f32::from(info.max - info.min);
            }
        }
        chip
    }

    /// Base + routes: the effective patch and the chip offsets. The Env / LFO routes
    /// use their own scaling; Matrix slots `matrix_offset`. Slots aimed at another
    /// slot's Amount or Bias run first, on the base values (one level: no chains).
    fn modulate(&mut self) -> Patch {
        let base = self.patch;
        let mut sums = Sums::default();
        for r in assigned_routes(&base).filter(|r| !matches!(r.origin, RouteOrigin::Matrix(_))) {
            sums.add(r.dest, r.offset(|s| self.source(s)));
        }
        // Pass 1: slot-on-slot, into a working copy of the matrix.
        let mut slot_sums = Sums::default();
        for r in assigned_routes(&base).filter(|r| matches!(r.origin, RouteOrigin::Matrix(_)) && crate::param::is_matrix(r.dest)) {
            slot_sums.add(r.dest, r.offset(|s| self.source(s)));
        }
        let mut work = base;
        for &(id, s) in slot_sums.iter() {
            apply(&base, &mut work, id, s);
        }
        // Pass 2: every other slot, on the working amounts.
        for mut r in assigned_routes(&base).filter(|r| !crate::param::is_matrix(r.dest)) {
            let RouteOrigin::Matrix(k) = r.origin else { continue };
            let w = work.matrix[usize::from(k)];
            r.amount = w.amount;
            r.bias = w.bias;
            sums.add(r.dest, r.offset(|s| self.source(s)));
        }
        let mut eff = base;
        eff.matrix = work.matrix;
        let mut chip = ChipMod::default();
        for &(id, s) in sums.iter() {
            if crate::param::is_chip(id) {
                if let Some(info) = crate::param::info(id) {
                    chip.offsets[usize::from(id.0 - 288)] += s * f32::from(info.max - info.min);
                }
            } else {
                apply(&base, &mut eff, id, s);
            }
        }
        self.chip_mod = chip;
        eff
    }

    fn put(&mut self, out: &mut [RegWrite; 25], n: &mut usize, reg: u8, value: u8) {
        let slot = &mut self.shadow[usize::from(reg)];
        if *slot != Some(value) {
            *slot = Some(value);
            out[*n] = RegWrite { reg, value };
            *n += 1;
        }
    }

    fn render_registers(&mut self, out: &mut [RegWrite; 25], advance: bool) -> usize {
        // Explicit note resets must reach routes on this render, without an
        // extra phase/counter step. Ordinary free-running LFOs are untouched.
        self.update_lfos(false);
        // Every code path below reads `self.patch`: run it on the effective patch.
        let base = self.patch;
        self.patch = self.modulate();
        let n = self.render_inner(out, advance);
        self.effective = self.patch;
        self.patch = base;
        n
    }

    fn render_inner(&mut self, out: &mut [RegWrite; 25], advance: bool) -> usize {
        if advance {
            self.update_lfos(true);
            self.update_filter_env();
        }
        let p = self.patch;
        let mut n = 0;
        let mut cutoff_row = None;
        let held = self.held;
        let held_len = self.held_len;
        for i in 0..3 {
            let o = self.osc_of(i);
            let on = if p.poly { p.osc[0].on } else { o.on };
            // Delayed gate changes.
            if advance
                && let Some((left, g)) = self.voices[i].pending
            {
                if left == 0 {
                    self.voices[i].gate = g;
                    self.voices[i].pending = None;
                } else {
                    self.voices[i].pending = Some((left - 1, g));
                }
            }
            // Arpeggiator (single mode): the held notes in the order pressed.
            if !p.poly && o.arp_speed > 0 && held_len > 1 {
                let v = &mut self.voices[i];
                if advance {
                    v.arp_count += 1;
                }
                if advance && v.arp_count >= u32::from(o.arp_speed) {
                    v.arp_count = 0;
                    v.arp_index = (v.arp_index + 1) % held_len;
                }
                let note = held[v.arp_index.min(held_len - 1)];
                if note != v.note {
                    v.note = note;
                    v.pitch = Self::base_pitch(&o, note);
                    v.glide_left = 0;
                }
            }
            let table = self.patch.tables[if p.poly { 0 } else { i }];
            let (beat, update_hz) = (self.beat, f64::from(p.speed));
            let v = &mut self.voices[i];
            let div = o.table_division.beats();
            let row = if !advance {
                if o.table_sync == SyncMode::Off && o.table_speed == 0 {
                    None
                } else {
                    v.table.current(&table)
                }
            } else {
                match o.table_sync {
                    SyncMode::Off => v.table.update(&table, o.table_speed),
                    SyncMode::Free => {
                        let step = libm::floor(v.table_beats / div) as u64;
                        v.table_beats += f64::from(beat.tempo) / update_hz;
                        v.table.update_step(&table, step)
                    }
                    SyncMode::Transport => {
                        let now = libm::floor(beat.position / div) as i64;
                        if let Some(start) = v.table_wait
                            && now > start
                        {
                            v.table_wait = None;
                            v.table_base = start + 1;
                            v.table.start();
                        }
                        if v.table_wait.is_none() && v.table.position().is_some() {
                            v.table.update_step(&table, (now - v.table_base).max(0) as u64)
                        } else {
                            None
                        }
                    }
                }
            };
            let lfo = [self.lfo[0].out, self.lfo[1].out, self.lfo[2].out, self.lfo[3].out];
            let v = &mut self.voices[i];
            if advance && v.glide_left > 0 {
                v.pitch += v.glide;
                v.glide_left -= 1;
            }
            let (mut wave, mut sync, mut ring) = (o.wave.bits(), o.sync, o.ring);
            let mut pitch = v.pitch;
            let mut gate = v.gate;
            let mut pw_row = None;
            if let Some(r) = row {
                match r.wave {
                    WaveCell::Keep => {}
                    WaveCell::Off => wave = 0,
                    WaveCell::Bits(b) => wave = b & 0xf0,
                }
                sync = r.sync.apply(sync);
                ring = r.ring.apply(ring);
                gate = r.gate.apply(gate);
                pitch = match r.note {
                    Note::Keep => pitch,
                    Note::Fixed(f) => f32::from(f) + 12.0 + f32::from(o.transpose) + f32::from(o.detune) / 64.0,
                    Note::Up(d) => pitch + f32::from(d),
                    Note::Down(d) => pitch - f32::from(d),
                };
                pw_row = r.pulse;
                if r.cutoff.is_some() {
                    cutoff_row = r.cutoff;
                }
            }
            let vib_depth = f32::from(o.vibrato_depth) + self.mod_wheel * f32::from(o.vibrato_wheel);
            pitch += lfo[usize::from(o.vibrato_lfo)] * curves::vibrato_semitones(vib_depth.min(127.0));
            pitch += self.pitch_bend * f32::from(o.bend_range);
            let hz = 440.0 * libm::exp2f((pitch - 69.0) / 12.0);
            let freq = (hz * (16_777_216.0 / self.clock_hz)).clamp(0.0, 65_535.0) as u16;
            if advance {
                v.pw += curves::pwm_add(o.pwm_add);
                if v.pw >= 4096.0 {
                    v.pw -= 4096.0;
                }
            }
            let pw_base = pw_row.map_or(v.pw, f32::from);
            let pw = (pw_base + lfo[usize::from(o.pwm_lfo)] * curves::pwm_lfo(f32::from(o.pwm_depth))).clamp(0.0, 4095.0) as u16;
            let (mut ad, mut sr) = if o.gate {
                (0x00, o.sustain << 4)
            } else {
                ((o.attack << 4) | o.decay, (o.sustain << 4) | o.release)
            };
            if advance {
                v.cutting = v.hcut > 0;
                if v.cutting {
                    v.hcut -= 1;
                }
            }
            if v.cutting {
                // Hold the gate and envelope state until the next timed update.
                gate = false;
                (ad, sr) = (0, 0);
            }
            if !on {
                (wave, gate) = (0, false);
            }
            let ctl = wave | (u8::from(ring) << 2) | (u8::from(sync) << 1) | u8::from(gate);
            let base = (i * 7) as u8;
            self.put(out, &mut n, base, freq as u8);
            self.put(out, &mut n, base + 1, (freq >> 8) as u8);
            self.put(out, &mut n, base + 2, pw as u8);
            self.put(out, &mut n, base + 3, (pw >> 8) as u8);
            self.put(out, &mut n, base + 5, ad);
            self.put(out, &mut n, base + 6, sr);
            self.put(out, &mut n, base + 4, ctl);
        }
        let f = p.filter;
        let env = self.fenv.level() * f32::from(f.env_depth);
        let lfo = self.lfo[usize::from(f.lfo)].out;
        let lfo_depth = (f32::from(f.lfo_depth) + self.mod_wheel * f32::from(f.lfo_wheel)).min(127.0);
        let base = f32::from(cutoff_row.unwrap_or(f.cutoff));
        let mut cut = base + if f.env_invert { -env } else { env } + lfo * lfo_depth;
        cut = if f.wrap { cut - 128.0 * libm::floorf(cut / 128.0) } else { cut.clamp(0.0, 127.0) };
        let fc = curves::cutoff_register(cut);
        let route = f.route.iter().enumerate().fold(0u8, |m, (i, &r)| m | (u8::from(r) << i));
        self.put(out, &mut n, 0x15, (fc & 7) as u8);
        self.put(out, &mut n, 0x16, (fc >> 3) as u8);
        self.put(out, &mut n, 0x17, (f.resonance << 4) | route);
        self.put(out, &mut n, 0x18, (f.ftype << 4) | self.level);
        n
    }
}
