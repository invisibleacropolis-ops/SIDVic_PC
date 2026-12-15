//! Register scripts: cycle-stamped SID register writes in a small text format.
//!
//! ```text
//! model 6581|8580                       # required, before any event
//! filter ekv|spline                     # optional, default ekv (ignored on 8580)
//! clock pal|ntsc                        # optional, default pal
//! rate <hz>                             # optional, default 48000
//! duration <seconds>                    # required
//! @<cycle> w <reg> <val>                # absolute SID cycle; reg 00-1f, val 00-ff
//! +<cycles> w <reg> <val>               # relative to the previous event's time
//! @<cycle>|+<cycles> ramp <target> <from> <to> <over> <every>
//! ```
//!
//! Ramp targets: `freq1..3` (16-bit, lo then hi), `pw1..3` (12-bit),
//! `cutoff` (11-bit: FCLO = low 3 bits, FCHI = high 8 bits). A ramp writes a
//! linearly interpolated value every `<every>` cycles for `<over>` cycles and
//! ends exactly on `<to>`. A following `+` line is relative to the ramp's start.

use core::fmt;

use sidv_core::ChipModel;

/// C64 system clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    Pal,
    Ntsc,
}

impl Clock {
    /// Clock frequency in Hz.
    pub fn hz(self) -> u32 {
        match self {
            Self::Pal => sidv_core::clock::PAL,
            Self::Ntsc => sidv_core::clock::NTSC,
        }
    }
}

/// 6581 filter implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterChoice {
    Ekv,
    Spline,
}

/// Chip model plus filter implementation. `filter` is ignored for the 8580.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variant {
    pub model: ChipModel,
    pub filter: FilterChoice,
}

impl Variant {
    /// Parse a variant tag: `6581-ekv`, `6581-spline` or `8580`.
    pub fn parse(s: &str) -> Option<Self> {
        let (model, filter) = match s {
            "6581-ekv" => (ChipModel::Mos6581, FilterChoice::Ekv),
            "6581-spline" => (ChipModel::Mos6581, FilterChoice::Spline),
            "8580" => (ChipModel::Mos8580, FilterChoice::Ekv),
            _ => return None,
        };
        Some(Self { model, filter })
    }

    /// The variant's tag, as accepted by [`Variant::parse`].
    pub fn tag(&self) -> &'static str {
        match (self.model, self.filter) {
            (ChipModel::Mos6581, FilterChoice::Ekv) => "6581-ekv",
            (ChipModel::Mos6581, FilterChoice::Spline) => "6581-spline",
            (ChipModel::Mos8580, _) => "8580",
        }
    }
}

/// One register write at an absolute SID cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Write {
    pub cycle: u64,
    pub reg: u8,
    pub value: u8,
}

/// A parsed register script.
#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    pub variant: Variant,
    pub clock: Clock,
    pub rate: u32,
    pub duration_s: f64,
    /// Sorted by cycle; file order is kept within a cycle.
    pub writes: Vec<Write>,
}

impl Script {
    /// Total length of the script in SID cycles.
    pub fn total_cycles(&self) -> u64 {
        (self.duration_s * self.clock.hz() as f64).round() as u64
    }
}

/// A parse error. `line` is 1-based; 0 means the whole file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            write!(f, "script: {}", self.message)
        } else {
            write!(f, "script line {}: {}", self.line, self.message)
        }
    }
}

impl std::error::Error for ScriptError {}

fn err<T>(line: usize, message: impl Into<String>) -> Result<T, ScriptError> {
    Err(ScriptError {
        line,
        message: message.into(),
    })
}

fn hex(line: usize, s: &str, max: u32, what: &str) -> Result<u32, ScriptError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return err(line, format!("{what} {s:?} is not hex"));
    }
    match u32::from_str_radix(s, 16) {
        Ok(v) if v <= max => Ok(v),
        Ok(_) => err(line, format!("{what} {s} out of range (max {max:x})")),
        Err(_) => err(line, format!("{what} {s:?} is not hex")),
    }
}

fn dec(line: usize, s: &str, what: &str) -> Result<u64, ScriptError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return err(line, format!("{what} {s:?} is not a decimal number"));
    }
    s.parse()
        .or_else(|_| err(line, format!("{what} {s:?} is not a decimal number")))
}

/// Register pair written by a ramp target: (low register, high register, bit width).
fn ramp_target(line: usize, name: &str) -> Result<(u8, u8, u32), ScriptError> {
    Ok(match name {
        "freq1" => (0x00, 0x01, 16),
        "freq2" => (0x07, 0x08, 16),
        "freq3" => (0x0e, 0x0f, 16),
        "pw1" => (0x02, 0x03, 12),
        "pw2" => (0x09, 0x0a, 12),
        "pw3" => (0x10, 0x11, 12),
        "cutoff" => (0x15, 0x16, 11),
        _ => return err(line, format!("unknown ramp target {name:?}")),
    })
}

/// Split a value into its (low, high) register bytes for a ramp target.
fn split(lo_reg: u8, value: u32) -> (u8, u8) {
    if lo_reg == 0x15 {
        ((value & 0x07) as u8, (value >> 3) as u8)
    } else {
        ((value & 0xff) as u8, (value >> 8) as u8)
    }
}

/// Supported output sample rates (Hz).
pub const MAX_SCRIPT_BYTES: usize = 16 * 1024 * 1024;
/// Read a host script within the parser's finite input budget.
pub fn read(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut text = String::new();
    file.take(MAX_SCRIPT_BYTES as u64 + 1).read_to_string(&mut text)?;
    if text.len() > MAX_SCRIPT_BYTES { return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "script.bytes exceeds 16 MiB")); }
    Ok(text)
}
/// Supported output sample rates (Hz).
pub const RATE_RANGE: core::ops::RangeInclusive<u64> = 8_000..=192_000;
/// Longest script duration (seconds).
pub const MAX_DURATION_S: f64 = 3600.0;
/// Most register writes a script may expand to (ramps included).
pub const MAX_WRITES: u64 = 10_000_000;

/// A ramp, kept unexpanded until the script's length is known.
struct Ramp {
    line: usize,
    at: u64,
    lo_reg: u8,
    hi_reg: u8,
    from: i64,
    to: i64,
    over: u64,
    every: u64,
}

impl Ramp {
    /// Number of value steps the ramp writes (each step writes two registers).
    fn steps(&self) -> u64 {
        self.over / self.every + 1 + u64::from(!self.over.is_multiple_of(self.every))
    }

    fn expand(&self, out: &mut Vec<(usize, Write)>) {
        let mut t = 0;
        loop {
            let t_clamped = t.min(self.over);
            // over <= script length, so (to - from) * t fits easily in i64.
            let value = if self.over == 0 {
                self.to
            } else {
                self.from + (self.to - self.from) * t_clamped as i64 / self.over as i64
            } as u32;
            let (lo, hi) = split(self.lo_reg, value);
            let cycle = self.at + t_clamped;
            out.push((self.line, Write { cycle, reg: self.lo_reg, value: lo }));
            out.push((self.line, Write { cycle, reg: self.hi_reg, value: hi }));
            if t_clamped == self.over {
                break;
            }
            t += self.every;
        }
    }
}

/// Parse a register script.
pub fn parse(src: &str) -> Result<Script, ScriptError> {
    if src.len() > MAX_SCRIPT_BYTES { return err(0, "script.bytes exceeds 16 MiB"); }
    let mut model = None;
    let mut filter = FilterChoice::Ekv;
    let mut clock = Clock::Pal;
    let mut rate = 48_000;
    let mut duration_s = None;
    // (line, write) so the duration check can name the offending line.
    let mut writes: Vec<(usize, Write)> = Vec::new();
    let mut ramps: Vec<Ramp> = Vec::new();
    let mut prev_time: u64 = 0;
    // Header statements already given (each may appear once).
    let mut seen: Vec<&str> = Vec::new();

    for (idx, raw) in src.lines().enumerate() {
        let line = idx + 1;
        let text = raw.split('#').next().unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let tok: Vec<&str> = text.split_whitespace().collect();
        let first = tok[0];

        if let Some(time) = first.strip_prefix('@').map(|t| (t, false)).or(first.strip_prefix('+').map(|t| (t, true))) {
            if model.is_none() {
                return err(line, "event before the `model` line");
            }
            let (num, relative) = time;
            let n = dec(line, num, "time")?;
            let at = if relative {
                prev_time.checked_add(n).ok_or(()).or_else(|_| err(line, "time overflows"))?
            } else {
                n
            };
            if at < prev_time {
                return err(line, format!("time {at} is earlier than the previous event ({prev_time})"));
            }
            match tok.get(1).copied() {
                Some("w") => {
                    if tok.len() != 4 {
                        return err(line, "expected `w <reg> <val>`");
                    }
                    let reg = hex(line, tok[2], 0x1f, "register")? as u8;
                    let value = hex(line, tok[3], 0xff, "value")? as u8;
                    writes.push((line, Write { cycle: at, reg, value }));
                }
                Some("ramp") => {
                    if tok.len() != 7 {
                        return err(line, "expected `ramp <target> <from> <to> <over> <every>`");
                    }
                    let (lo_reg, hi_reg, bits) = ramp_target(line, tok[2])?;
                    let max = (1u32 << bits) - 1;
                    let from = hex(line, tok[3], max, "ramp start")? as i64;
                    let to = hex(line, tok[4], max, "ramp end")? as i64;
                    let over = dec(line, tok[5], "ramp length")?;
                    let every = dec(line, tok[6], "ramp interval")?;
                    if every == 0 {
                        return err(line, "ramp interval must be > 0");
                    }
                    if at.checked_add(over).is_none() {
                        return err(line, "ramp end overflows");
                    }
                    ramps.push(Ramp { line, at, lo_reg, hi_reg, from, to, over, every });
                }
                Some(other) => return err(line, format!("unknown event keyword {other:?}")),
                None => return err(line, "missing event keyword"),
            }
            prev_time = at;
            continue;
        }

        let arg = |i: usize| tok.get(i).copied().ok_or(()).or_else(|_| err(line, format!("`{first}` needs a value")));
        if let Some(extra) = tok.get(2) {
            return err(line, format!("unexpected {extra:?} after `{first} {}`", tok[1]));
        }
        if seen.contains(&first) {
            return err(line, format!("`{first}` given twice"));
        }
        seen.push(first);
        match first {
            "model" => {
                model = Some(match arg(1)? {
                    "6581" => ChipModel::Mos6581,
                    "8580" => ChipModel::Mos8580,
                    m => return err(line, format!("unknown model {m:?}")),
                })
            }
            "filter" => {
                filter = match arg(1)? {
                    "ekv" => FilterChoice::Ekv,
                    "spline" => FilterChoice::Spline,
                    f => return err(line, format!("unknown filter {f:?}")),
                }
            }
            "clock" => {
                clock = match arg(1)? {
                    "pal" => Clock::Pal,
                    "ntsc" => Clock::Ntsc,
                    c => return err(line, format!("unknown clock {c:?}")),
                }
            }
            "rate" => {
                let r = dec(line, arg(1)?, "rate")?;
                if !RATE_RANGE.contains(&r) {
                    return err(line, format!("rate {r} out of range {}..={}", RATE_RANGE.start(), RATE_RANGE.end()));
                }
                rate = r as u32;
            }
            "duration" => {
                let d: f64 = arg(1)?
                    .parse()
                    .or_else(|_| err(line, "duration is not a number"))?;
                if !(d > 0.0 && d <= MAX_DURATION_S) {
                    return err(line, format!("duration must be > 0 and <= {MAX_DURATION_S} s"));
                }
                duration_s = Some(d);
            }
            other => return err(line, format!("unknown statement {other:?}")),
        }
    }

    let Some(model) = model else {
        return err(0, "missing `model` line");
    };
    let Some(duration_s) = duration_s else {
        return err(0, "missing `duration` line");
    };
    let script = Script {
        variant: Variant { model, filter },
        clock,
        rate,
        duration_s,
        writes: Vec::new(),
    };
    let total = script.total_cycles();
    // Validate everything before expanding any ramp.
    let mut count = writes.len() as u64;
    for r in &ramps {
        if r.at + r.over > total {
            return err(r.line, format!("ramp ends at cycle {} past the end ({total} cycles)", r.at + r.over));
        }
        count = count.saturating_add(2 * r.steps());
        if count > MAX_WRITES {
            return err(r.line, format!("script expands to more than {MAX_WRITES} writes"));
        }
    }
    if let Some((line, w)) = writes.iter().find(|(_, w)| w.cycle > total) {
        return err(*line, format!("event at cycle {} is past the end ({total} cycles)", w.cycle));
    }
    for r in &ramps {
        r.expand(&mut writes);
    }
    // A stable sort by cycle keeps file order within a cycle.
    writes.sort_by_key(|(_, w)| w.cycle);
    Ok(Script {
        writes: writes.into_iter().map(|(_, w)| w).collect(),
        ..script
    })
}
