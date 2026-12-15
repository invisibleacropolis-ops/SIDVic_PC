//! An OS sound: every parameter of a patch, with its range. Values are kept in the
//! OS's own units (0-127 and so on); the engine converts them (see `curves`).

use super::sync::{DIVISIONS, Division, SyncMode};
use crate::param::ParamId;

/// Oscillator waveform (the nibble is the SID's waveform
/// bits 4-7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wave {
    Triangle,
    Saw,
    #[default]
    Pulse,
    /// Triangle + pulse ("Mixed").
    Mixed,
    Noise,
}

impl Wave {
    /// SID control register waveform bits.
    pub const fn bits(self) -> u8 {
        match self {
            Self::Triangle => 0x10,
            Self::Saw => 0x20,
            Self::Pulse => 0x40,
            Self::Mixed => 0x50,
            Self::Noise => 0x80,
        }
    }
}

/// One oscillator (single mode: each of the three; poly mode: oscillator 1 for all).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Osc {
    pub on: bool,
    pub wave: Wave,
    pub sync: bool,
    pub ring: bool,
    /// Software gate instead of the SID envelope (at the sustain level).
    pub gate: bool,
    /// SID envelope 0-15.
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    /// Delay the oscillator's note on/off by this many updates (0-127).
    pub delay: u8,
    /// 0 = follow the keyboard, 1-99 = fixed note.
    pub track: u8,
    /// -24 .. +24 semitones.
    pub transpose: i8,
    /// -64 .. +63 (+-1 semitone).
    pub detune: i8,
    /// Pitch bend range 0-24 semitones.
    pub bend_range: u8,
    /// Portamento 0-127 (0 = off); the same time between any two notes.
    pub portamento: u8,
    /// Arpeggiator speed 0-127 (0 = off): one step every N updates.
    pub arp_speed: u8,
    pub vibrato_lfo: u8,
    pub vibrato_depth: u8,
    pub vibrato_wheel: u8,
    /// Pulse width start 0-127 (1 = sharpest, 64 = square).
    pub pwm_start: u8,
    /// Pulse width sweep per update 0-127.
    pub pwm_add: u8,
    /// Restart the sweep from `pwm_start` on every note.
    pub pwm_sync: bool,
    pub pwm_lfo: u8,
    pub pwm_depth: u8,
    /// Table speed 0-127 (0 = off): one step every N updates.
    pub table_speed: u8,
    /// Table sync: off (the speed), free (the tempo) or transport (the song position),
    /// a row per `table_division`.
    pub table_sync: SyncMode,
    pub table_division: Division,
}

impl Default for Osc {
    fn default() -> Self {
        Self {
            on: true,
            wave: Wave::Pulse,
            sync: false,
            ring: false,
            gate: false,
            attack: 0,
            decay: 9,
            sustain: 10,
            release: 6,
            delay: 0,
            track: 0,
            transpose: 0,
            detune: 0,
            bend_range: 2,
            portamento: 0,
            arp_speed: 0,
            vibrato_lfo: 0,
            vibrato_depth: 0,
            vibrato_wheel: 0,
            pwm_start: 64,
            pwm_add: 0,
            pwm_sync: false,
            pwm_lfo: 0,
            pwm_depth: 0,
            table_speed: 0,
            table_sync: SyncMode::Off,
            table_division: Division::SIXTEENTH,
        }
    }
}

/// The filter: one per SID, shared by the oscillators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filter {
    /// Cutoff 0-127.
    pub cutoff: u8,
    /// Resonance 0-15.
    pub resonance: u8,
    /// Type 0-7: bit 0 low pass, bit 1 band pass, bit 2 high pass.
    pub ftype: u8,
    /// Oscillators routed through the filter.
    pub route: [bool; 3],
    /// Past 127 the cutoff wraps to 0 instead of clamping.
    pub wrap: bool,
    pub env_depth: u8,
    pub env_attack: u8,
    pub env_decay: u8,
    pub env_sustain: u8,
    pub env_release: u8,
    /// Subtract the envelope instead of adding it.
    pub env_invert: bool,
    pub lfo: u8,
    pub lfo_depth: u8,
    pub lfo_wheel: u8,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            cutoff: 64,
            resonance: 8,
            ftype: 1,
            route: [true; 3],
            wrap: false,
            env_depth: 0,
            env_attack: 0,
            env_decay: 40,
            env_sustain: 64,
            env_release: 40,
            env_invert: false,
            lfo: 0,
            lfo_depth: 0,
            lfo_wheel: 0,
        }
    }
}

/// LFO waveform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LfoShape {
    #[default]
    Triangle,
    Saw,
    /// Falling ramp; always restarts on note-on.
    Ramp,
    Pulse,
    Random,
    /// Steady maximum (a base for controller modulation).
    Flat,
}

/// CTRL sources (manual order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CtrlSource {
    #[default]
    ModWheel,
    PitchBend,
    Velocity,
    Aftertouch,
    /// Ctrl 1-4 (`Patch::ctrl`).
    Cc(u8),
    Lfo(u8),
}

/// What a CTRL source modulates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CtrlDest {
    #[default]
    None,
    Depth,
    Speed,
    SampleHold,
    Lace,
}

/// One of the four LFOs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lfo {
    pub shape: LfoShape,
    /// Speed 0-127: a divisor of the update rate (higher = slower).
    pub speed: u8,
    pub depth: u8,
    /// Add LFO 0-3 (may be itself) at `add_depth` (0 = nothing added).
    pub add: u8,
    pub add_depth: u8,
    /// Fold the output above zero.
    pub above_zero: bool,
    pub invert: bool,
    /// Sample and hold 0-127 (0 = off): hold for N updates.
    pub sample_hold: u8,
    /// Interlace 0-127 (0 = off): switch to `lace_with` every N updates.
    pub lace: u8,
    /// 0 = zero, 1-4 = LFO 1-4.
    pub lace_with: u8,
    pub ctrl_source: CtrlSource,
    pub ctrl_dest: CtrlDest,
    /// The value the controller moves the destination to at full controller.
    pub ctrl_value: u8,
    pub sync_note_on: bool,
    pub sync_note_off: bool,
    /// Fade-in 0-127 (0 = off).
    pub fade_in: u8,
    /// Sync: off (the speed), free (the tempo) or transport (the song position), a
    /// cycle per `division`.
    pub sync: SyncMode,
    pub division: Division,
    /// A free destination (any parameter) and how much of its range the LFO sweeps.
    pub dest: Option<ParamId>,
    pub amount: i8,
}

/// A mod envelope: the filter envelope's controls and a free destination. Its route
/// amount is its depth (negative when inverted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModEnv {
    pub depth: u8,
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    pub invert: bool,
    pub dest: Option<ParamId>,
}

impl Default for ModEnv {
    fn default() -> Self {
        Self { depth: 0, attack: 0, decay: 40, sustain: 64, release: 40, invert: false, dest: None }
    }
}

impl Default for Lfo {
    fn default() -> Self {
        Self {
            shape: LfoShape::Triangle,
            speed: 20,
            depth: 64,
            add: 0,
            add_depth: 0,
            above_zero: false,
            invert: false,
            sample_hold: 0,
            lace: 0,
            lace_with: 0,
            ctrl_source: CtrlSource::ModWheel,
            ctrl_dest: CtrlDest::None,
            ctrl_value: 0,
            sync_note_on: false,
            sync_note_off: false,
            fade_in: 0,
            sync: SyncMode::Off,
            division: Division::QUARTER,
            dest: None,
            amount: 0,
        }
    }
}

/// A whole sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Patch {
    pub osc: [Osc; 3],
    /// Poly mode: three voices with oscillator 1's settings.
    pub poly: bool,
    /// Portamento only between notes played legato.
    pub legato: bool,
    /// Retrigger envelopes, LFOs and tables on every note.
    pub reinit: bool,
    pub filter: Filter,
    pub lfo: [Lfo; 4],
    /// One tracker table per oscillator (`crate::tracker`).
    pub tables: [crate::tracker::Table; 3],
    /// Update speed 50-200 Hz.
    pub speed: u8,
    /// Hard cut 0-15: silence for `hcut / speed` s after note-on.
    pub hcut: u8,
    /// Ctrl 1-4 (0-127): assignable controllers, a CTRL source for the LFOs.
    pub ctrl: [u8; 4],
    /// Mod envelopes 1-4.
    pub env: [ModEnv; 4],
    /// The Mod Matrix.
    pub matrix: [super::modulation::MatrixSlot; super::modulation::MATRIX_SLOTS],
}

impl Default for Patch {
    fn default() -> Self {
        Self {
            osc: [Osc::default(); 3],
            poly: false,
            legato: false,
            reinit: false,
            filter: Filter::default(),
            lfo: [Lfo::default(); 4],
            tables: [crate::tracker::Table::default(); 3],
            speed: 100,
            hcut: 0,
            ctrl: [0; 4],
            env: [ModEnv::default(); 4],
            matrix: [super::modulation::MatrixSlot::EMPTY; super::modulation::MATRIX_SLOTS],
        }
    }
}

impl Patch {
    /// Bring every parameter into its range.
    pub fn clamp(&mut self) {
        for m in &mut self.matrix {
            m.amount = m.amount.max(-127);
            m.bias = m.bias.clamp(-64, 64);
        }
        for o in &mut self.osc {
            o.attack = o.attack.min(15);
            o.decay = o.decay.min(15);
            o.sustain = o.sustain.min(15);
            o.release = o.release.min(15);
            o.delay = o.delay.min(127);
            o.track = o.track.min(99);
            o.transpose = o.transpose.clamp(-24, 24);
            o.detune = o.detune.clamp(-64, 63);
            o.bend_range = o.bend_range.min(24);
            o.portamento = o.portamento.min(127);
            o.arp_speed = o.arp_speed.min(127);
            o.vibrato_lfo = o.vibrato_lfo.min(3);
            o.vibrato_depth = o.vibrato_depth.min(127);
            o.vibrato_wheel = o.vibrato_wheel.min(127);
            o.pwm_start = o.pwm_start.min(127);
            o.pwm_add = o.pwm_add.min(127);
            o.pwm_lfo = o.pwm_lfo.min(3);
            o.pwm_depth = o.pwm_depth.min(127);
            o.table_speed = o.table_speed.min(127);
            o.table_division.0 = o.table_division.0.min(DIVISIONS.len() as u8 - 1);
        }
        for c in &mut self.ctrl {
            *c = (*c).min(127);
        }
        for e in &mut self.env {
            for v in [&mut e.depth, &mut e.attack, &mut e.decay, &mut e.sustain, &mut e.release] {
                *v = (*v).min(127);
            }
            e.dest = e.dest.filter(|d| crate::param::info(*d).is_some());
        }
        let f = &mut self.filter;
        f.cutoff = f.cutoff.min(127);
        f.resonance = f.resonance.min(15);
        f.ftype = f.ftype.min(7);
        for v in [&mut f.env_depth, &mut f.env_attack, &mut f.env_decay, &mut f.env_sustain, &mut f.env_release, &mut f.lfo_depth, &mut f.lfo_wheel] {
            *v = (*v).min(127);
        }
        f.lfo = f.lfo.min(3);
        for l in &mut self.lfo {
            for v in [&mut l.speed, &mut l.depth, &mut l.add_depth, &mut l.sample_hold, &mut l.lace, &mut l.ctrl_value, &mut l.fade_in] {
                *v = (*v).min(127);
            }
            l.add = l.add.min(3);
            l.division.0 = l.division.0.min(DIVISIONS.len() as u8 - 1);
            l.amount = l.amount.max(-127);
            l.dest = l.dest.filter(|d| crate::param::info(*d).is_some());
            l.lace_with = l.lace_with.min(4);
            l.ctrl_source = match l.ctrl_source {
                CtrlSource::Cc(n) => CtrlSource::Cc(n.min(3)),
                CtrlSource::Lfo(n) => CtrlSource::Lfo(n.min(3)),
                s => s,
            };
        }
        for t in &mut self.tables {
            for r in &mut t.rows {
                use crate::tracker::{Command, Note};
                r.note = match r.note {
                    Note::Fixed(n) => Note::Fixed(n.min(95)),
                    Note::Up(n) => Note::Up(n.min(95)),
                    Note::Down(n) => Note::Down(n.min(95)),
                    n => n,
                };
                r.pulse = r.pulse.map(|p| p.min(4095));
                r.cutoff = r.cutoff.map(|c| c.min(127));
                if let Command::Jump(to) = r.command {
                    r.command = Command::Jump(to.min(crate::tracker::ROWS as u8 - 1));
                }
            }
        }
        self.speed = self.speed.clamp(50, 200);
        self.hcut = self.hcut.min(15);
    }
}
