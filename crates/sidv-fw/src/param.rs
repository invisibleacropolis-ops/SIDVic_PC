//! The parameter registry: every patch parameter as an id with a range, its NRPN
//! address and (oscillators and filter) its CC. MIDI, MIDI Learn and the panels all
//! address parameters through it.
//!
//! Ids: oscillator n (0-2) = `n * 32 + k`, filter = `96 + k`, LFO n (0-3) =
//! `128 + n * 32 + k`, play = `256 + k`, chip = `288 + k`, mod envelope n (0-3) =
//! `304 + n * 16 + k`. NRPN = group number << 7 | k, with groups oscillators 0-2,
//! filter 3, LFOs 4-7, play 8, chip 9, envelopes 10-13.
//!
//! Every parameter is also a modulation destination. The chip group's values live per
//! chip (the app's chip slots), not in the patch: `chip_get` / `chip_set` work on a
//! `ChipKnobs`.

use crate::os::Patch;
use crate::os::patch::{CtrlDest, CtrlSource, LfoShape, Wave};
use crate::os::sync::{DIVISION_NAMES, Division, SyncMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParamId(pub u16);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Osc(u8),
    Filter,
    Lfo(u8),
    Play,
    /// The chip knobs (Filter range, Res boost, ...): per chip, not per patch.
    Chip,
    /// Mod envelope 1-4.
    Env(u8),
    /// The Mod Matrix: k 0-63 slot k's Amount, k 64-127 slot k - 64's Bias.
    Matrix,
}

impl Group {
    /// The NRPN MSB.
    pub const fn number(self) -> u16 {
        match self {
            Group::Osc(n) => n as u16,
            Group::Filter => 3,
            Group::Lfo(n) => 4 + n as u16,
            Group::Play => 8,
            Group::Chip => 9,
            Group::Env(n) => 10 + n as u16,
            Group::Matrix => 14,
        }
    }

    const fn base(self) -> u16 {
        match self {
            Group::Osc(n) => n as u16 * 32,
            Group::Filter => 96,
            Group::Lfo(n) => 128 + n as u16 * 32,
            Group::Play => 256,
            Group::Chip => 288,
            Group::Env(n) => 304 + n as u16 * 16,
            Group::Matrix => 384,
        }
    }

    const fn defs(self) -> &'static [Def] {
        match self {
            Group::Osc(_) => &OSC,
            Group::Filter => &FILTER,
            Group::Lfo(_) => &LFO,
            Group::Play => &PLAY,
            Group::Chip => &CHIP,
            Group::Env(_) => &ENV,
            Group::Matrix => &MATRIX,
        }
    }
}

const GROUPS: [Group; 15] = [
    Group::Osc(0),
    Group::Osc(1),
    Group::Osc(2),
    Group::Filter,
    Group::Lfo(0),
    Group::Lfo(1),
    Group::Lfo(2),
    Group::Lfo(3),
    Group::Play,
    Group::Chip,
    Group::Env(0),
    Group::Env(1),
    Group::Env(2),
    Group::Env(3),
    Group::Matrix,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Knob,
    Switch,
    Choice(&'static [&'static str]),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParamInfo {
    pub id: ParamId,
    pub group: Group,
    pub name: &'static str,
    pub min: i16,
    pub max: i16,
    pub kind: Kind,
    pub cc: Option<u8>,
    pub nrpn: u16,
}

struct Def {
    name: &'static str,
    min: i16,
    max: i16,
    kind: Kind,
}

const fn knob(name: &'static str, min: i16, max: i16) -> Def {
    Def { name, min, max, kind: Kind::Knob }
}

const fn switch(name: &'static str) -> Def {
    Def { name, min: 0, max: 1, kind: Kind::Switch }
}

const fn choice(name: &'static str, options: &'static [&'static str]) -> Def {
    Def { name, min: 0, max: options.len() as i16 - 1, kind: Kind::Choice(options) }
}

const LFOS: &[&str] = &["LFO 1", "LFO 2", "LFO 3", "LFO 4"];
const WAVES: &[&str] = &["Tri", "Saw", "Pulse", "Mix", "Noise"];
const SHAPES: &[&str] = &["Tri", "Saw", "Ramp", "Square", "Random", "Flat"];
const SOURCES: &[&str] = &["Mod wheel", "Pitch bend", "Velocity", "Aftertouch", "Ctrl 1", "Ctrl 2", "Ctrl 3", "Ctrl 4", "LFO 1", "LFO 2", "LFO 3", "LFO 4"];
const DESTS: &[&str] = &["Off", "Depth", "Speed", "S&H", "Lace"];
const LACE_WITH: &[&str] = &["Zero", "LFO 1", "LFO 2", "LFO 3", "LFO 4"];
const SYNC: &[&str] = &["Off", "Free", "Transport"];

const OSC: [Def; 27] = [
    switch("On"),
    choice("Wave", WAVES),
    switch("Sync"),
    switch("Ring"),
    switch("Gate"),
    knob("Attack", 0, 15),
    knob("Decay", 0, 15),
    knob("Sustain", 0, 15),
    knob("Release", 0, 15),
    knob("Transpose", -24, 24),
    knob("Detune", -64, 63),
    knob("Glide", 0, 127),
    knob("Bend range", 0, 24),
    knob("Note", 0, 99),
    knob("Arp", 0, 127),
    knob("Delay", 0, 127),
    knob("Width", 0, 127),
    knob("Sweep", 0, 127),
    knob("PWM", 0, 127),
    choice("PWM LFO", LFOS),
    switch("PWM restart"),
    knob("Vibrato", 0, 127),
    knob("Vibrato wheel", 0, 127),
    choice("Vibrato LFO", LFOS),
    knob("Table speed", 0, 127),
    choice("Table sync", SYNC),
    choice("Table division", &DIVISION_NAMES),
];

const FILTER: [Def; 18] = [
    knob("Cutoff", 0, 127),
    knob("Resonance", 0, 15),
    switch("LP"),
    switch("BP"),
    switch("HP"),
    switch("Wrap"),
    switch("Route 1"),
    switch("Route 2"),
    switch("Route 3"),
    knob("Env depth", 0, 127),
    knob("Env attack", 0, 127),
    knob("Env decay", 0, 127),
    knob("Env sustain", 0, 127),
    knob("Env release", 0, 127),
    switch("Env invert"),
    choice("LFO", LFOS),
    knob("LFO depth", 0, 127),
    knob("LFO wheel", 0, 127),
];

const LFO: [Def; 19] = [
    choice("Shape", SHAPES),
    knob("Speed", 0, 127),
    knob("Depth", 0, 127),
    knob("S&H", 0, 127),
    knob("Fade in", 0, 127),
    switch("Above zero"),
    switch("Invert"),
    switch("Key sync"),
    switch("Off sync"),
    choice("Add LFO", LFOS),
    knob("Add depth", 0, 127),
    knob("Lace", 0, 127),
    choice("Lace with", LACE_WITH),
    choice("Ctrl source", SOURCES),
    choice("Ctrl dest", DESTS),
    knob("Ctrl value", 0, 127),
    choice("Sync", SYNC),
    choice("Division", &DIVISION_NAMES),
    knob("Amount", -127, 127),
];

const CHIP: [Def; 7] = [
    knob("Filter range", -30, 40),
    knob("Res boost", 0, 100),
    knob("Feedback", 0, 100),
    switch("Wave stack"),
    knob("Voltage", -60, 60),
    knob("Bit crush", 0, 400),
    // Signed semitones relative to the C64 bus clock; -84..36 maps to 1/128–8×.
    knob("SID clock", -84, 36),
];

const ENV: [Def; 6] = [knob("Depth", 0, 127), knob("Attack", 0, 127), knob("Decay", 0, 127), knob("Sustain", 0, 127), knob("Release", 0, 127), switch("Invert")];

/// Slot Amounts, then slot Biases (the UI names them by slot).
const MATRIX: [Def; 128] = {
    let mut d = [const { knob("Amount", -127, 127) }; 128];
    let mut k = 64;
    while k < 128 {
        d[k] = knob("Bias", -64, 64);
        k += 1;
    }
    d
};

const PLAY: [Def; 9] = [
    switch("Poly 3"),
    switch("Legato"),
    switch("Retrigger"),
    knob("Update", 50, 200),
    knob("Hard cut", 0, 15),
    knob("Ctrl 1", 0, 127),
    knob("Ctrl 2", 0, 127),
    knob("Ctrl 3", 0, 127),
    knob("Ctrl 4", 0, 127),
];

/// Oscillator `n`'s CC for its control `k`, filter's for `k`.
const fn cc_of(group: Group, k: u16) -> Option<u8> {
    let k = k as u8;
    match group {
        Group::Osc(0) if k < 25 => Some(39 + k),
        Group::Osc(1) if k < 25 => Some(70 + k),
        Group::Osc(2) if k < 20 => Some(12 + k),
        Group::Osc(2) if k < 24 => Some(34 + k - 20),
        Group::Osc(2) if k == 24 => Some(95),
        Group::Filter if k < 18 => Some(102 + k),
        _ => None,
    }
}

fn locate(id: ParamId) -> Option<(Group, u16)> {
    let i = id.0;
    let (group, k) = match i {
        0..96 => (Group::Osc((i / 32) as u8), i % 32),
        96..128 => (Group::Filter, i - 96),
        128..256 => (Group::Lfo(((i - 128) / 32) as u8), (i - 128) % 32),
        256..288 => (Group::Play, i - 256),
        288..304 => (Group::Chip, i - 288),
        304..368 => (Group::Env(((i - 304) / 16) as u8), (i - 304) % 16),
        384..512 => (Group::Matrix, i - 384),
        _ => return None,
    };
    (usize::from(k) < group.defs().len()).then_some((group, k))
}

fn make(group: Group, k: u16) -> ParamInfo {
    let d = &group.defs()[usize::from(k)];
    ParamInfo {
        id: ParamId(group.base() + k),
        group,
        name: d.name,
        min: d.min,
        max: d.max,
        kind: d.kind,
        cc: cc_of(group, k),
        nrpn: group.number() << 7 | k,
    }
}

pub fn info(id: ParamId) -> Option<ParamInfo> {
    locate(id).map(|(g, k)| make(g, k))
}

/// Every parameter, in id order.
pub fn all() -> impl Iterator<Item = ParamInfo> {
    GROUPS.into_iter().flat_map(|g| (0..g.defs().len() as u16).map(move |k| make(g, k)))
}

pub fn from_cc(cc: u8) -> Option<ParamId> {
    all().find(|i| i.cc == Some(cc)).map(|i| i.id)
}

pub fn from_nrpn(n: u16) -> Option<ParamId> {
    let (number, k) = (n >> 7, n & 0x7f);
    let group = *GROUPS.iter().find(|g| g.number() == number)?;
    (usize::from(k) < group.defs().len()).then(|| ParamId(group.base() + k))
}

/// A 32-bit normalised controller value (7-bit << 25, 14-bit << 18, MIDI 2.0 as is) on
/// the parameter's range: switches are on from the half way point, knobs and choices
/// split the range evenly.
pub fn scale(info: &ParamInfo, value: u32) -> i16 {
    if info.kind == Kind::Switch {
        return if value >= 0x8000_0000 { info.max } else { info.min };
    }
    let span = (i64::from(info.max) - i64::from(info.min) + 1) as u64;
    info.min + ((u64::from(value) * span) >> 32) as i16
}

const WAVE_LIST: [Wave; 5] = [Wave::Triangle, Wave::Saw, Wave::Pulse, Wave::Mixed, Wave::Noise];
const SHAPE_LIST: [LfoShape; 6] = [LfoShape::Triangle, LfoShape::Saw, LfoShape::Ramp, LfoShape::Pulse, LfoShape::Random, LfoShape::Flat];
const DEST_LIST: [CtrlDest; 5] = [CtrlDest::None, CtrlDest::Depth, CtrlDest::Speed, CtrlDest::SampleHold, CtrlDest::Lace];

fn index_of<T: PartialEq>(list: &[T], v: &T) -> i16 {
    list.iter().position(|x| x == v).unwrap_or(0) as i16
}

fn source_index(s: CtrlSource) -> i16 {
    match s {
        CtrlSource::ModWheel => 0,
        CtrlSource::PitchBend => 1,
        CtrlSource::Velocity => 2,
        CtrlSource::Aftertouch => 3,
        CtrlSource::Cc(n) => 4 + i16::from(n),
        CtrlSource::Lfo(n) => 8 + i16::from(n),
    }
}

fn source_at(i: i16) -> CtrlSource {
    match i {
        0 => CtrlSource::ModWheel,
        1 => CtrlSource::PitchBend,
        2 => CtrlSource::Velocity,
        3 => CtrlSource::Aftertouch,
        4..=7 => CtrlSource::Cc((i - 4) as u8),
        _ => CtrlSource::Lfo((i - 8) as u8),
    }
}

/// A parameter's value (0/1 for switches, the index for choices).
pub fn get(p: &Patch, id: ParamId) -> i16 {
    let Some((group, k)) = locate(id) else { return 0 };
    let b = |v: bool| i16::from(v);
    let u = i16::from;
    match group {
        Group::Osc(n) => {
            let o = &p.osc[usize::from(n)];
            match k {
                0 => b(o.on),
                1 => index_of(&WAVE_LIST, &o.wave),
                2 => b(o.sync),
                3 => b(o.ring),
                4 => b(o.gate),
                5 => u(o.attack),
                6 => u(o.decay),
                7 => u(o.sustain),
                8 => u(o.release),
                9 => i16::from(o.transpose),
                10 => i16::from(o.detune),
                11 => u(o.portamento),
                12 => u(o.bend_range),
                13 => u(o.track),
                14 => u(o.arp_speed),
                15 => u(o.delay),
                16 => u(o.pwm_start),
                17 => u(o.pwm_add),
                18 => u(o.pwm_depth),
                19 => u(o.pwm_lfo),
                20 => b(o.pwm_sync),
                21 => u(o.vibrato_depth),
                22 => u(o.vibrato_wheel),
                23 => u(o.vibrato_lfo),
                24 => u(o.table_speed),
                25 => index_of(&SyncMode::ALL, &o.table_sync),
                _ => i16::from(o.table_division.0),
            }
        }
        Group::Filter => {
            let f = &p.filter;
            match k {
                0 => u(f.cutoff),
                1 => u(f.resonance),
                2..=4 => b(f.ftype & (1 << (k - 2)) != 0),
                5 => b(f.wrap),
                6..=8 => b(f.route[usize::from(k - 6)]),
                9 => u(f.env_depth),
                10 => u(f.env_attack),
                11 => u(f.env_decay),
                12 => u(f.env_sustain),
                13 => u(f.env_release),
                14 => b(f.env_invert),
                15 => u(f.lfo),
                16 => u(f.lfo_depth),
                _ => u(f.lfo_wheel),
            }
        }
        Group::Lfo(n) => {
            let l = &p.lfo[usize::from(n)];
            match k {
                0 => index_of(&SHAPE_LIST, &l.shape),
                1 => u(l.speed),
                2 => u(l.depth),
                3 => u(l.sample_hold),
                4 => u(l.fade_in),
                5 => b(l.above_zero),
                6 => b(l.invert),
                7 => b(l.sync_note_on),
                8 => b(l.sync_note_off),
                9 => u(l.add),
                10 => u(l.add_depth),
                11 => u(l.lace),
                12 => u(l.lace_with),
                13 => source_index(l.ctrl_source),
                14 => index_of(&DEST_LIST, &l.ctrl_dest),
                15 => u(l.ctrl_value),
                16 => index_of(&SyncMode::ALL, &l.sync),
                17 => i16::from(l.division.0),
                _ => i16::from(l.amount),
            }
        }
        Group::Chip => 0,
        Group::Env(n) => {
            let e = &p.env[usize::from(n)];
            match k {
                0 => u(e.depth),
                1 => u(e.attack),
                2 => u(e.decay),
                3 => u(e.sustain),
                4 => u(e.release),
                _ => b(e.invert),
            }
        }
        Group::Matrix => {
            let m = &p.matrix[usize::from(k % 64)];
            i16::from(if k < 64 { m.amount } else { m.bias })
        }
        Group::Play => match k {
            0 => b(p.poly),
            1 => b(p.legato),
            2 => b(p.reinit),
            3 => u(p.speed),
            4 => u(p.hcut),
            _ => u(p.ctrl[usize::from(k - 5)]),
        },
    }
}

/// Set a parameter, clamped to its range.
pub fn set(p: &mut Patch, id: ParamId, v: i16) {
    let Some((group, k)) = locate(id) else { return };
    let info = make(group, k);
    let v = v.clamp(info.min, info.max);
    let on = v != 0;
    let u = v as u8;
    match group {
        Group::Osc(n) => {
            let o = &mut p.osc[usize::from(n)];
            match k {
                0 => o.on = on,
                1 => o.wave = WAVE_LIST[v as usize],
                2 => o.sync = on,
                3 => o.ring = on,
                4 => o.gate = on,
                5 => o.attack = u,
                6 => o.decay = u,
                7 => o.sustain = u,
                8 => o.release = u,
                9 => o.transpose = v as i8,
                10 => o.detune = v as i8,
                11 => o.portamento = u,
                12 => o.bend_range = u,
                13 => o.track = u,
                14 => o.arp_speed = u,
                15 => o.delay = u,
                16 => o.pwm_start = u,
                17 => o.pwm_add = u,
                18 => o.pwm_depth = u,
                19 => o.pwm_lfo = u,
                20 => o.pwm_sync = on,
                21 => o.vibrato_depth = u,
                22 => o.vibrato_wheel = u,
                23 => o.vibrato_lfo = u,
                24 => o.table_speed = u,
                25 => o.table_sync = SyncMode::ALL[v as usize],
                _ => o.table_division = Division(u),
            }
        }
        Group::Filter => {
            let f = &mut p.filter;
            match k {
                0 => f.cutoff = u,
                1 => f.resonance = u,
                2..=4 => {
                    let bit = 1 << (k - 2);
                    f.ftype = if on { f.ftype | bit } else { f.ftype & !bit };
                }
                5 => f.wrap = on,
                6..=8 => f.route[usize::from(k - 6)] = on,
                9 => f.env_depth = u,
                10 => f.env_attack = u,
                11 => f.env_decay = u,
                12 => f.env_sustain = u,
                13 => f.env_release = u,
                14 => f.env_invert = on,
                15 => f.lfo = u,
                16 => f.lfo_depth = u,
                _ => f.lfo_wheel = u,
            }
        }
        Group::Lfo(n) => {
            let l = &mut p.lfo[usize::from(n)];
            match k {
                0 => l.shape = SHAPE_LIST[v as usize],
                1 => l.speed = u,
                2 => l.depth = u,
                3 => l.sample_hold = u,
                4 => l.fade_in = u,
                5 => l.above_zero = on,
                6 => l.invert = on,
                7 => l.sync_note_on = on,
                8 => l.sync_note_off = on,
                9 => l.add = u,
                10 => l.add_depth = u,
                11 => l.lace = u,
                12 => l.lace_with = u,
                13 => l.ctrl_source = source_at(v),
                14 => l.ctrl_dest = DEST_LIST[v as usize],
                15 => l.ctrl_value = u,
                16 => l.sync = SyncMode::ALL[v as usize],
                17 => l.division = Division(u),
                _ => l.amount = v as i8,
            }
        }
        Group::Chip => {}
        Group::Env(n) => {
            let e = &mut p.env[usize::from(n)];
            match k {
                0 => e.depth = u,
                1 => e.attack = u,
                2 => e.decay = u,
                3 => e.sustain = u,
                4 => e.release = u,
                _ => e.invert = on,
            }
        }
        Group::Matrix => {
            let m = &mut p.matrix[usize::from(k % 64)];
            if k < 64 {
                m.amount = v as i8;
            } else {
                m.bias = v as i8;
            }
        }
        Group::Play => match k {
            0 => p.poly = on,
            1 => p.legato = on,
            2 => p.reinit = on,
            3 => p.speed = u,
            4 => p.hcut = u,
            _ => p.ctrl[usize::from(k - 5)] = u,
        },
    }
}

/// A chip's knobs in registry units (see the chip group); the app maps them to the
/// chip's circuit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChipKnobs {
    /// Tenths of an octave.
    pub range: i16,
    /// Percent.
    pub res_boost: i16,
    pub feedback: i16,
    pub wave_stack: bool,
    /// Tenths of a volt from the model's stock supply.
    pub voltage: i16,
    /// R2R ratio x 100 (0 = the chip's own DAC).
    pub crush: i16,
    /// Semitones relative to the bus clock. The app keeps the exact ratio when idle.
    pub clock: i16,
}

/// A Matrix slot's Amount or Bias.
pub fn is_matrix(id: ParamId) -> bool {
    matches!(locate(id), Some((Group::Matrix, _)))
}

/// Slot `slot`'s Amount (or Bias).
pub fn matrix_id(slot: usize, bias: bool) -> ParamId {
    ParamId(384 + (slot as u16 & 63) + if bias { 64 } else { 0 })
}

/// (slot, is the Bias) of a Matrix parameter.
pub fn matrix_slot(id: ParamId) -> Option<(usize, bool)> {
    is_matrix(id).then(|| (usize::from((id.0 - 384) % 64), id.0 >= 448))
}

pub fn is_chip(id: ParamId) -> bool {
    matches!(locate(id), Some((Group::Chip, _)))
}

pub fn chip_get(c: &ChipKnobs, id: ParamId) -> i16 {
    match locate(id) {
        Some((Group::Chip, k)) => match k {
            0 => c.range,
            1 => c.res_boost,
            2 => c.feedback,
            3 => i16::from(c.wave_stack),
            4 => c.voltage,
            5 => c.crush,
            _ => c.clock,
        },
        _ => 0,
    }
}

pub fn chip_set(c: &mut ChipKnobs, id: ParamId, v: i16) {
    let Some((Group::Chip, k)) = locate(id) else { return };
    let info = make(Group::Chip, k);
    let v = v.clamp(info.min, info.max);
    match k {
        0 => c.range = v,
        1 => c.res_boost = v,
        2 => c.feedback = v,
        3 => c.wave_stack = v != 0,
        4 => c.voltage = v,
        5 => c.crush = v,
        _ => c.clock = v,
    }
}

/// Everything a modulation can target: every parameter.
pub fn destinations() -> impl Iterator<Item = ParamInfo> {
    all()
}
