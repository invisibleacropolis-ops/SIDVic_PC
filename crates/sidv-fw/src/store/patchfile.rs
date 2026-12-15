//! The patch file: everything one patch slot is, in as few bytes as possible.
//!
//! `SVP`, a version byte, then chunks `tag | length (varint) | payload`, ending with
//! the END chunk (a file without it is truncated). Unknown tags are skipped, so files
//! from newer builds load; a missing chunk leaves its part at the defaults.
//! Parameters are stored by their registry id and only when they differ from the
//! defaults, so a new parameter is saved with no change here.

use super::varint::{Reader, Writer};
use crate::drive::DriveError;
use crate::os::patch::Patch;
use crate::os::rack::MAX_CHIPS;
use crate::param::{self, ParamId};
use crate::os::modulation::{MATRIX_SLOTS, MatrixSlot, ModSource};
use crate::tracker::{Command, Note, ROWS, Row, Switch, WaveCell};

const MAGIC: &[u8; 3] = b"SVP";
// V2 preserves the complete chip mixer encoding. V1 files remain readable; V1
// readers reject new saves rather than silently discarding the new mixer field.
const VERSION: u8 = 2;
pub const MAX_PATCH_BYTES: usize = 64 * 1024;

const END: u8 = 0;
const NAME: u8 = 1;
const PARAMS: u8 = 2;
const ROUTES: u8 = 3;
const TABLE: u8 = 4;
const CHIPS: u8 = 5;
/// The Mod Matrix: slot count, then per slot in use `index | record length | field
/// mask | fields` (bit 0 on (written when off), 1 source, 2 via, 3 dest, 4 amount,
/// 5 bias). The record length lets a build skip fields it does not know.
const MATRIX: u8 = 6;

pub const MAX_CHIP_VALUES: usize = 96;

/// One chip's setup as the app describes it: its model and (field id, value) pairs
/// (the app's ids, typically only what differs from the model's stock).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChipSetup {
    pub model: u8,
    pub physical: bool,
    pub values: [(u8, f64); MAX_CHIP_VALUES],
    pub count: usize,
}

impl Default for ChipSetup {
    fn default() -> Self {
        Self { model: 0, physical: true, values: [(0, 0.0); MAX_CHIP_VALUES], count: 0 }
    }
}

impl ChipSetup {
    /// Add a value (ignored when full).
    pub fn push(&mut self, id: u8, v: f64) {
        if self.count < MAX_CHIP_VALUES {
            self.values[self.count] = (id, v);
            self.count += 1;
        }
    }

    pub fn values(&self) -> &[(u8, f64)] {
        &self.values[..self.count]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatchFile {
    pub patch: Patch,
    pub chips: [ChipSetup; MAX_CHIPS],
    pub chip_count: usize,
    pub name: [u8; 24],
}

impl Default for PatchFile {
    fn default() -> Self {
        Self { patch: Patch::default(), chips: [ChipSetup::default(); MAX_CHIPS], chip_count: 0, name: [0; 24] }
    }
}

fn row_mask(r: &Row) -> u8 {
    let bits = [
        r.note != Note::Keep,
        r.wave != WaveCell::Keep,
        r.sync != Switch::Keep,
        r.ring != Switch::Keep,
        r.gate != Switch::Keep,
        r.pulse.is_some(),
        r.cutoff.is_some(),
        r.command != Command::None,
    ];
    bits.iter().enumerate().fold(0, |m, (i, &b)| m | (u8::from(b) << i))
}

fn switch_code(s: Switch) -> u8 {
    if s == Switch::On { 1 } else { 2 }
}

fn switch_of(c: u8) -> Result<Switch, DriveError> {
    match c {
        1 => Ok(Switch::On),
        2 => Ok(Switch::Off),
        _ => Err(DriveError::Corrupt),
    }
}

/// Write `f` into `out`; returns the bytes used.
pub fn encode(f: &PatchFile, out: &mut [u8]) -> Result<usize, DriveError> {
    crate::validation::patch(&f.patch).map_err(|e| DriveError::InvalidField(e.field))?;
    if f.chip_count > MAX_CHIPS { return Err(DriveError::InvalidField("chips.count")); }
    for chip in &f.chips[..f.chip_count] {
        if chip.count > MAX_CHIP_VALUES { return Err(DriveError::InvalidField("chip.fields.count")); }
        if chip.values().iter().any(|(_, v)| !v.is_finite()) { return Err(DriveError::InvalidField("chip.value.finite")); }
    }
    let mut w = Writer { buf: out, at: 0 };
    w.bytes(MAGIC)?;
    w.u8(VERSION)?;
    let name_len = f.name.iter().position(|&b| b == 0).unwrap_or(f.name.len());
    w.chunk(NAME, |w| w.bytes(&f.name[..name_len]))?;
    // Parameters that differ from the defaults.
    let base = Patch::default();
    let changed = || param::all().filter(|i| !param::is_chip(i.id) && !param::is_matrix(i.id)).filter(|i| param::get(&f.patch, i.id) != param::get(&base, i.id));
    if changed().next().is_some() {
        w.chunk(PARAMS, |w| {
            w.var(changed().count() as u32)?;
            for i in changed() {
                w.var(u32::from(i.id.0))?;
                w.signed(i32::from(param::get(&f.patch, i.id)))?;
            }
            Ok(())
        })?;
    }
    // Destinations: Env 1-4 are routes 0-3, LFO 1-4 routes 4-7.
    let dests = f.patch.env.iter().map(|e| e.dest).chain(f.patch.lfo.iter().map(|l| l.dest));
    if dests.clone().any(|d| d.is_some()) {
        w.chunk(ROUTES, |w| {
            for (k, d) in dests.enumerate() {
                if let Some(d) = d {
                    w.u8(k as u8)?;
                    w.var(u32::from(d.0))?;
                }
            }
            Ok(())
        })?;
    }
    for (t, table) in f.patch.tables.iter().enumerate() {
        if table == &crate::tracker::Table::default() {
            continue;
        }
        w.chunk(TABLE, |w| {
            w.u8(t as u8)?;
            w.var(table.rows.iter().filter(|r| !r.is_empty()).count() as u32)?;
            for (i, r) in table.rows.iter().enumerate().filter(|(_, r)| !r.is_empty()) {
                let m = row_mask(r);
                w.u8(i as u8)?;
                w.u8(m)?;
                match r.note {
                    Note::Keep => {}
                    Note::Fixed(n) => w.bytes(&[1, n])?,
                    Note::Up(n) => w.bytes(&[2, n])?,
                    Note::Down(n) => w.bytes(&[3, n])?,
                }
                match r.wave {
                    WaveCell::Keep => {}
                    WaveCell::Off => w.u8(0)?,
                    WaveCell::Bits(b) => w.u8(b.max(1))?,
                }
                for s in [r.sync, r.ring, r.gate] {
                    if s != Switch::Keep {
                        w.u8(switch_code(s))?;
                    }
                }
                if let Some(p) = r.pulse {
                    w.var(u32::from(p))?;
                }
                if let Some(c) = r.cutoff {
                    w.u8(c)?;
                }
                match r.command {
                    Command::None => {}
                    Command::End => w.u8(1)?,
                    Command::Jump(to) => w.bytes(&[2, to])?,
                }
            }
            Ok(())
        })?;
    }
    if f.chip_count > 0 {
        w.chunk(CHIPS, |w| {
            w.u8(f.chip_count.min(MAX_CHIPS) as u8)?;
            for c in &f.chips[..f.chip_count.min(MAX_CHIPS)] {
                w.bytes(&[c.model, u8::from(c.physical), c.count as u8])?;
                for &(id, v) in c.values() {
                    w.u8(id)?;
                    w.bytes(&v.to_le_bytes())?;
                }
            }
            Ok(())
        })?;
    }
    let used = || f.patch.matrix.iter().enumerate().filter(|(_, m)| m.in_use());
    if used().next().is_some() {
        w.chunk(MATRIX, |w| {
            w.var(used().count() as u32)?;
            for (k, m) in used() {
                let mut rec = [0u8; 24];
                let mut r = Writer { buf: &mut rec, at: 0 };
                let mask = u8::from(!m.on) | u8::from(m.source.is_some()) << 1 | u8::from(m.via.is_some()) << 2 | u8::from(m.dest.is_some()) << 3 | u8::from(m.amount != 0) << 4 | u8::from(m.bias != 0) << 5;
                r.u8(mask)?;
                if !m.on {
                    r.u8(0)?;
                }
                if let Some(s) = m.source {
                    r.u8(s.code())?;
                }
                if let Some(s) = m.via {
                    r.u8(s.code())?;
                }
                if let Some(d) = m.dest {
                    r.var(u32::from(d.0))?;
                }
                if m.amount != 0 {
                    r.signed(i32::from(m.amount))?;
                }
                if m.bias != 0 {
                    r.signed(i32::from(m.bias))?;
                }
                let n = r.at;
                w.u8(k as u8)?;
                w.var(n as u32)?;
                w.bytes(&rec[..n])?;
            }
            Ok(())
        })?;
    }
    w.bytes(&[END, 0])?;
    Ok(w.at)
}

/// Read a patch file.
pub fn decode(bytes: &[u8]) -> Result<PatchFile, DriveError> {
    if bytes.len() > MAX_PATCH_BYTES { return Err(DriveError::InvalidField("patch.bytes")); }
    let mut r = Reader { buf: bytes, at: 0 };
    if r.bytes(3)? != MAGIC {
        return Err(DriveError::Corrupt);
    }
    if !matches!(r.u8()?, 1..=VERSION) {
        return Err(DriveError::Corrupt);
    }
    let mut f = PatchFile::default();
    loop {
        let tag = r.u8()?;
        let len = r.var()? as usize;
        let body = r.bytes(len)?;
        let mut c = Reader { buf: body, at: 0 };
        match tag {
            END => {
                if len != 0 || !r.done() { return Err(DriveError::Corrupt); }
                break;
            },
            NAME => {
                let n = len.min(24);
                f.name = [0; 24];
                f.name[..n].copy_from_slice(&body[..n]);
            }
            PARAMS => {
                let count = c.var()?;
                if count > 1024 { return Err(DriveError::InvalidField("parameters.count")); }
                for _ in 0..count {
                    let id = ParamId(u16::try_from(c.var()?).map_err(|_| DriveError::Corrupt)?);
                    let v = c.signed()?;
                    // An id this build does not know (a newer parameter) is skipped.
                    if param::info(id).is_some() && !param::is_chip(id) {
                        let info = param::info(id).unwrap();
                        if !(i32::from(info.min)..=i32::from(info.max)).contains(&v) { return Err(DriveError::InvalidField("parameter.value")); }
                        param::set(&mut f.patch, id, v as i16);
                    }
                }
            }
            ROUTES => {
                while !c.done() {
                    let k = usize::from(c.u8()?);
                    let d = ParamId(u16::try_from(c.var()?).map_err(|_| DriveError::Corrupt)?);
                    let d = param::info(d).is_some().then_some(d);
                    match k {
                        0..4 => f.patch.env[k].dest = d,
                        4..8 => f.patch.lfo[k - 4].dest = d,
                        _ => {}
                    }
                }
            }
            TABLE => {
                let t = usize::from(c.u8()?);
                let n = c.var()?;
                if t >= 3 || n > ROWS as u32 { return Err(DriveError::InvalidField("table.rows")); }
                let mut table = crate::tracker::Table::default();
                table.rows[0] = Row::EMPTY;
                for _ in 0..n {
                    let i = usize::from(c.u8()?);
                    if i >= ROWS { return Err(DriveError::InvalidField("table.row")); }
                    let m = c.u8()?;
                    let mut row = Row::EMPTY;
                    if m & 1 != 0 {
                        let (k, v) = (c.u8()?, c.u8()?);
                        row.note = match k {
                            1 => Note::Fixed(v),
                            2 => Note::Up(v),
                            3 => Note::Down(v),
                            _ => return Err(DriveError::Corrupt),
                        };
                    }
                    if m & 2 != 0 {
                        row.wave = match c.u8()? {
                            0 => WaveCell::Off,
                            b => WaveCell::Bits(b),
                        };
                    }
                    if m & 4 != 0 {
                        row.sync = switch_of(c.u8()?)?;
                    }
                    if m & 8 != 0 {
                        row.ring = switch_of(c.u8()?)?;
                    }
                    if m & 16 != 0 {
                        row.gate = switch_of(c.u8()?)?;
                    }
                    if m & 32 != 0 {
                        row.pulse = Some(u16::try_from(c.var()?).map_err(|_| DriveError::Corrupt)?);
                    }
                    if m & 64 != 0 {
                        row.cutoff = Some(c.u8()?);
                    }
                    if m & 128 != 0 {
                        row.command = match c.u8()? {
                            1 => Command::End,
                            2 => {
                                let target = c.u8()?;
                                if usize::from(target) >= ROWS { return Err(DriveError::InvalidField("table.jump")); }
                                Command::Jump(target)
                            },
                            _ => return Err(DriveError::Corrupt),
                        };
                    }
                    let note_valid = match row.note { Note::Fixed(n) | Note::Up(n) | Note::Down(n) => n <= 95, Note::Keep => true };
                    if !note_valid || row.pulse.is_some_and(|p| p > 4095) || row.cutoff.is_some_and(|v| v > 127) { return Err(DriveError::InvalidField("table.value")); }
                    if i < ROWS {
                        table.rows[i] = row;
                    }
                }
                if t < 3 {
                    f.patch.tables[t] = table;
                }
            }
            CHIPS => {
                let n = usize::from(c.u8()?);
                if n > MAX_CHIPS { return Err(DriveError::InvalidField("chips.count")); }
                for k in 0..n {
                    let (model, flag, count) = (c.u8()?, c.u8()?, usize::from(c.u8()?));
                    if flag > 1 { return Err(DriveError::InvalidField("chip.physical")); }
                    let physical = flag != 0;
                    let mut s = ChipSetup { model, physical, ..ChipSetup::default() };
                    if count > MAX_CHIP_VALUES { return Err(DriveError::InvalidField("chip.fields.count")); }
                    for _ in 0..count {
                        let id = c.u8()?;
                        let b = c.bytes(8)?;
                        let value = f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                        if !value.is_finite() { return Err(DriveError::InvalidField("chip.value.finite")); }
                        s.push(id, value);
                    }
                    f.chips[k] = s;
                }
                f.chip_count = n;
            }
            MATRIX => {
                let count = c.var()?;
                if count > MATRIX_SLOTS as u32 { return Err(DriveError::InvalidField("matrix.count")); }
                for _ in 0..count {
                    let k = usize::from(c.u8()?);
                    if k >= MATRIX_SLOTS { return Err(DriveError::InvalidField("matrix.slot")); }
                    let len = c.var()? as usize;
                    let mut r = Reader { buf: c.bytes(len)?, at: 0 };
                    let mut m = MatrixSlot::EMPTY;
                    let mask = r.u8()?;
                    let id = |v: u32| u16::try_from(v).ok().map(ParamId).filter(|d| param::info(*d).is_some());
                    if mask & 1 != 0 {
                        let flag = r.u8()?;
                        if flag > 1 { return Err(DriveError::InvalidField("matrix.on")); }
                        m.on = flag != 0;
                    }
                    if mask & 2 != 0 {
                        m.source = ModSource::from_code(r.u8()?);
                    }
                    if mask & 4 != 0 {
                        m.via = ModSource::from_code(r.u8()?);
                    }
                    if mask & 8 != 0 {
                        m.dest = id(r.var()?);
                    }
                    if mask & 16 != 0 {
                        let value = r.signed()?;
                        if !(-127..=127).contains(&value) { return Err(DriveError::InvalidField("matrix.amount")); }
                        m.amount = value as i8;
                    }
                    if mask & 32 != 0 {
                        let value = r.signed()?;
                        if !(-64..=64).contains(&value) { return Err(DriveError::InvalidField("matrix.bias")); }
                        m.bias = value as i8;
                    }
                    if k < MATRIX_SLOTS {
                        f.patch.matrix[k] = m;
                    }
                }
            }
            _ => {}
        }
    }
    f.patch.clamp();
    Ok(f)
}
