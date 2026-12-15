//! SID parameters and their mapping onto the 25 write-only SID registers.
//!
//! Every SID register is write-only and most hold several fields, so a knob change
//! needs a shadow copy of what was last written: [`Registers`] keeps that copy and
//! turns one parameter change into the one or two register writes that realise it.

use alloc::format;
use alloc::string::String;

/// One SID parameter. Voice indices are 0..=2.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidParam {
    Freq(u8),
    PulseWidth(u8),
    Triangle(u8),
    Saw(u8),
    Pulse(u8),
    Noise(u8),
    Test(u8),
    Ring(u8),
    Sync(u8),
    Gate(u8),
    Attack(u8),
    Decay(u8),
    Sustain(u8),
    Release(u8),
    Cutoff,
    Resonance,
    FilterVoice(u8),
    FilterExt,
    LowPass,
    BandPass,
    HighPass,
    Voice3Off,
    Volume,
}

/// Where a parameter lives: `bits` wide at `shift` in register `reg`, optionally
/// continuing in a second register (`hi`: register, width).
#[derive(Clone, Copy)]
struct Field {
    reg: u8,
    shift: u8,
    bits: u8,
    hi: Option<(u8, u8)>,
}

const fn bit(reg: u8, shift: u8) -> Field {
    Field { reg, shift, bits: 1, hi: None }
}

const fn nibble(reg: u8, shift: u8) -> Field {
    Field { reg, shift, bits: 4, hi: None }
}

/// Attack times (ms) per rate, from the 6581 datasheet.
const ATTACK_MS: [u32; 16] = [2, 8, 16, 24, 38, 56, 68, 80, 100, 250, 500, 800, 1000, 3000, 5000, 8000];

impl SidParam {
    fn field(self) -> Field {
        use SidParam::*;
        let v = |n: u8| 7 * n.min(2);
        match self {
            Freq(n) => Field { reg: v(n), shift: 0, bits: 8, hi: Some((v(n) + 1, 8)) },
            PulseWidth(n) => Field { reg: v(n) + 2, shift: 0, bits: 8, hi: Some((v(n) + 3, 4)) },
            Gate(n) => bit(v(n) + 4, 0),
            Sync(n) => bit(v(n) + 4, 1),
            Ring(n) => bit(v(n) + 4, 2),
            Test(n) => bit(v(n) + 4, 3),
            Triangle(n) => bit(v(n) + 4, 4),
            Saw(n) => bit(v(n) + 4, 5),
            Pulse(n) => bit(v(n) + 4, 6),
            Noise(n) => bit(v(n) + 4, 7),
            Attack(n) => nibble(v(n) + 5, 4),
            Decay(n) => nibble(v(n) + 5, 0),
            Sustain(n) => nibble(v(n) + 6, 4),
            Release(n) => nibble(v(n) + 6, 0),
            Cutoff => Field { reg: 0x15, shift: 0, bits: 3, hi: Some((0x16, 8)) },
            Resonance => nibble(0x17, 4),
            FilterVoice(n) => bit(0x17, n.min(2)),
            FilterExt => bit(0x17, 3),
            Volume => nibble(0x18, 0),
            LowPass => bit(0x18, 4),
            BandPass => bit(0x18, 5),
            HighPass => bit(0x18, 6),
            Voice3Off => bit(0x18, 7),
        }
    }

    /// Largest value the parameter takes (0 is always the smallest).
    pub fn max(self) -> u32 {
        let f = self.field();
        let width = f.bits + f.hi.map_or(0, |(_, b)| b);
        (1u32 << width) - 1
    }

    /// Whether the parameter is an on/off switch.
    pub fn is_switch(self) -> bool {
        self.max() == 1
    }

    /// Short name for knobs and labels.
    pub fn name(self) -> &'static str {
        use SidParam::*;
        match self {
            Freq(_) => "Freq",
            PulseWidth(_) => "Pulse width",
            Triangle(_) => "Tri",
            Saw(_) => "Saw",
            Pulse(_) => "Pulse",
            Noise(_) => "Noise",
            Test(_) => "Test",
            Ring(_) => "Ring",
            Sync(_) => "Sync",
            Gate(_) => "Gate",
            Attack(_) => "Attack",
            Decay(_) => "Decay",
            Sustain(_) => "Sustain",
            Release(_) => "Release",
            Cutoff => "Cutoff",
            Resonance => "Resonance",
            FilterVoice(0) => "Filter V1",
            FilterVoice(1) => "Filter V2",
            FilterVoice(_) => "Filter V3",
            FilterExt => "Filter Ext",
            LowPass => "LP",
            BandPass => "BP",
            HighPass => "HP",
            Voice3Off => "3 Off",
            Volume => "Volume",
        }
    }

    /// Every parameter of one SID: the 14 per-voice ones for voices 1-3, then the
    /// filter and volume.
    pub fn all() -> alloc::vec::Vec<SidParam> {
        use SidParam::*;
        let mut v = alloc::vec::Vec::new();
        for n in 0..3 {
            v.extend([
                Freq(n), PulseWidth(n), Triangle(n), Saw(n), Pulse(n), Noise(n), Test(n), Ring(n), Sync(n), Gate(n),
                Attack(n), Decay(n), Sustain(n), Release(n),
            ]);
        }
        v.extend([Cutoff, Resonance, FilterVoice(0), FilterVoice(1), FilterVoice(2), FilterExt, LowPass, BandPass, HighPass, Voice3Off, Volume]);
        v
    }
}

/// The register writes realising one parameter change (one or two, in order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Writes {
    buf: [(u8, u8); 2],
    len: usize,
}

impl Writes {
    fn push(&mut self, w: (u8, u8)) {
        self.buf[self.len] = w;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[(u8, u8)] {
        &self.buf[..self.len]
    }
}

/// Shadow copy of the 25 writable SID registers ($00-$18).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Registers {
    raw: [u8; 25],
}

impl Registers {
    pub fn from_raw(raw: [u8; 25]) -> Self {
        Self { raw }
    }

    pub fn raw(&self) -> &[u8; 25] {
        &self.raw
    }

    /// Current value of `p`.
    pub fn get(&self, p: SidParam) -> u32 {
        let f = p.field();
        let lo_mask = (1u32 << f.bits) - 1;
        let lo = (u32::from(self.raw[usize::from(f.reg)]) >> f.shift) & lo_mask;
        match f.hi {
            None => lo,
            Some((reg, bits)) => lo | ((u32::from(self.raw[usize::from(reg)]) & ((1 << bits) - 1)) << f.bits),
        }
    }

    /// Set `p` to `value` (clamped to its range) and return the register writes,
    /// low register first.
    pub fn set(&mut self, p: SidParam, value: u32) -> Writes {
        let f = p.field();
        let value = value.min(p.max());
        let mut out = Writes::default();
        let lo_mask = ((1u32 << f.bits) - 1) as u8;
        let r = usize::from(f.reg);
        self.raw[r] = (self.raw[r] & !(lo_mask << f.shift)) | (((value as u8) & lo_mask) << f.shift);
        out.push((f.reg, self.raw[r]));
        if let Some((reg, bits)) = f.hi {
            let hi_mask = ((1u32 << bits) - 1) as u8;
            let h = usize::from(reg);
            self.raw[h] = (self.raw[h] & !hi_mask) | (((value >> f.bits) as u8) & hi_mask);
            out.push((reg, self.raw[h]));
        }
        out
    }
}

fn ms(t: u32) -> String {
    if t >= 1000 {
        if t.is_multiple_of(1000) { format!("{} s", t / 1000) } else { format!("{:.1} s", f64::from(t) / 1000.0) }
    } else {
        format!("{t} ms")
    }
}

/// `value` of `p` in musical units (Hz, %, envelope times) at system clock `clock_hz`.
pub fn display(p: SidParam, value: u32, clock_hz: u32) -> String {
    use SidParam::*;
    match p {
        Freq(_) => format!("{:.1} Hz", f64::from(value) * f64::from(clock_hz) / 16_777_216.0),
        PulseWidth(_) => format!("{:.1} %", f64::from(value) * 100.0 / 4096.0),
        Attack(_) => ms(ATTACK_MS[value.min(15) as usize]),
        Decay(_) | Release(_) => ms(ATTACK_MS[value.min(15) as usize] * 3),
        _ if p.is_switch() => String::from(if value != 0 { "on" } else { "off" }),
        _ => format!("{value}"),
    }
}
