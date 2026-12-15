//! The saved setup: MIDI inputs, clock source, cartridge, the patch layout, learned
//! controllers and the patches, as JSON in `%APPDATA%\SIDVicious\setup.json`
//! (`SIDV_SETUP` overrides the path). The firmware types stay serde-free: the file
//! has its own mirror types, and patches are stored as their parameters (through
//! the registry) plus table rows.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sidv_fw::midi::Source;
use sidv_fw::midi::cartridge::CartridgeType;
use sidv_fw::os::modulation::ModSource;
use sidv_fw::os::patch::Patch;
use sidv_fw::os::rack::{Binding, Layout, MAX_PATCHES, Slot};
use sidv_fw::param::{self, ParamId};
use sidv_fw::tracker::{Command, Note, ROWS, Row, Switch, WaveCell};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedInput {
    pub name: String,
    pub id: u8,
    pub enabled: bool,
    pub unlimited: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SavedClock {
    Internal(f32),
    /// MIDI clock from the input of this name.
    Input(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub inputs: Vec<SavedInput>,
    pub clock: SavedClock,
    /// Cartridge type, crystal (Hz), wide mode.
    pub cartridge: (CartridgeType, f64, bool),
    pub layout: Layout,
    pub bindings: Vec<Binding>,
    pub patches: Vec<Patch>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            inputs: Vec::new(),
            clock: SavedClock::Internal(120.0),
            cartridge: (CartridgeType::Sequential, CartridgeType::Sequential.stock_crystal_hz(), false),
            layout: Layout::default(),
            bindings: Vec::new(),
            patches: Vec::new(),
        }
    }
}

impl Setup {
    pub fn path() -> PathBuf {
        if let Some(p) = std::env::var_os("SIDV_SETUP") {
            return PathBuf::from(p);
        }
        let base = std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        base.join("SIDVicious").join("setup.json")
    }

    pub fn load() -> Option<Setup> {
        Self::load_from(&Self::path())
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&Self::path())
    }

    pub fn load_from(path: &Path) -> Option<Setup> {
        Self::try_load_from(path).ok()
    }

    pub fn try_load_from(path: &Path) -> Result<Setup, String> {
        let bytes = crate::input::read_file(path, 1024 * 1024)?;
        let file: File = serde_json::from_slice(&bytes).map_err(|e| format!("setup.json: {e}"))?;
        file.validate()?;
        Ok(file.into_setup())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        File::from_setup(self).validate().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(&File::from_setup(self)).map_err(std::io::Error::other)?;
        std::fs::write(path, text)
    }
}

// ---- the file's own types

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    inputs: Vec<SavedInput>,
    clock: SavedClock,
    cartridge: FileCartridge,
    layout: Vec<FileSlot>,
    bindings: Vec<FileBinding>,
    patches: Vec<FilePatch>,
}

#[derive(Serialize, Deserialize)]
struct FileCartridge {
    kind: String,
    crystal_hz: f64,
    wide: bool,
}

#[derive(Serialize, Deserialize)]
struct FileSlot {
    enabled: bool,
    channel: u8,
    chips: u8,
}

#[derive(Serialize, Deserialize)]
enum FileSource {
    Cc(u8),
    Nrpn(u16),
    Rpn(u16),
    PitchBend,
    ChannelPressure,
    PolyPressure(u8),
    NrpnStep(u16),
}

#[derive(Serialize, Deserialize)]
struct FileBinding {
    input: u8,
    channel: u8,
    source: FileSource,
    slot: u8,
    param: u16,
}

#[derive(Serialize, Deserialize)]
struct FilePatch {
    /// Every parameter: (id, value).
    params: Vec<(u16, i16)>,
    /// Per table, its non-empty rows: (row, row contents).
    tables: Vec<Vec<(u8, FileRow)>>,
    /// Destinations of Env 1-4 then LFO 1-4 (routing, not parameters).
    #[serde(default)]
    dests: Vec<Option<u16>>,
    /// The Mod Matrix slots in use (their Amount and Bias are in `params`).
    #[serde(default)]
    matrix: Vec<FileMatrixSlot>,
}

#[derive(Serialize, Deserialize)]
struct FileMatrixSlot {
    slot: u8,
    on: bool,
    /// Source codes (`ModSource::code`).
    source: Option<u8>,
    via: Option<u8>,
    dest: Option<u16>,
}

#[derive(Serialize, Deserialize)]
enum FileNote {
    Keep,
    Fixed(u8),
    Up(u8),
    Down(u8),
}

#[derive(Serialize, Deserialize)]
struct FileRow {
    note: FileNote,
    /// None = keep, Some(0) = off, else the waveform bits.
    wave: Option<u8>,
    /// -1 off, 0 keep, 1 on.
    sync: i8,
    ring: i8,
    gate: i8,
    pulse: Option<u16>,
    cutoff: Option<u8>,
    /// -2 none, -1 end, n = jump to row n.
    command: i16,
}

fn switch_code(s: Switch) -> i8 {
    match s {
        Switch::Keep => 0,
        Switch::On => 1,
        Switch::Off => -1,
    }
}

fn switch_of(c: i8) -> Switch {
    match c {
        1 => Switch::On,
        -1 => Switch::Off,
        _ => Switch::Keep,
    }
}

impl FileRow {
    fn from_row(r: &Row) -> Self {
        Self {
            note: match r.note {
                Note::Keep => FileNote::Keep,
                Note::Fixed(n) => FileNote::Fixed(n),
                Note::Up(n) => FileNote::Up(n),
                Note::Down(n) => FileNote::Down(n),
            },
            wave: match r.wave {
                WaveCell::Keep => None,
                WaveCell::Off => Some(0),
                WaveCell::Bits(b) => Some(b),
            },
            sync: switch_code(r.sync),
            ring: switch_code(r.ring),
            gate: switch_code(r.gate),
            pulse: r.pulse,
            cutoff: r.cutoff,
            command: match r.command {
                Command::None => -2,
                Command::End => -1,
                Command::Jump(n) => i16::from(n),
            },
        }
    }

    fn row(&self) -> Row {
        Row {
            note: match self.note {
                FileNote::Keep => Note::Keep,
                FileNote::Fixed(n) => Note::Fixed(n),
                FileNote::Up(n) => Note::Up(n),
                FileNote::Down(n) => Note::Down(n),
            },
            wave: match self.wave {
                None => WaveCell::Keep,
                Some(0) => WaveCell::Off,
                Some(b) => WaveCell::Bits(b),
            },
            sync: switch_of(self.sync),
            ring: switch_of(self.ring),
            gate: switch_of(self.gate),
            pulse: self.pulse,
            cutoff: self.cutoff,
            command: match self.command {
                -1 => Command::End,
                n if n >= 0 => Command::Jump(n.min(ROWS as i16 - 1) as u8),
                _ => Command::None,
            },
        }
    }
}

impl FilePatch {
    fn from_patch(p: &Patch) -> Self {
        Self {
            params: param::all().map(|i| (i.id.0, param::get(p, i.id))).collect(),
            tables: p.tables.iter().map(|t| t.rows.iter().enumerate().filter(|(_, r)| !r.is_empty()).map(|(i, r)| (i as u8, FileRow::from_row(r))).collect()).collect(),
            dests: p.env.iter().map(|e| e.dest).chain(p.lfo.iter().map(|l| l.dest)).map(|d| d.map(|d| d.0)).collect(),
            matrix: p
                .matrix
                .iter()
                .enumerate()
                .filter(|(_, m)| m.in_use())
                .map(|(k, m)| FileMatrixSlot { slot: k as u8, on: m.on, source: m.source.map(|s| s.code()), via: m.via.map(|s| s.code()), dest: m.dest.map(|d| d.0) })
                .collect(),
        }
    }

    fn patch(&self) -> Patch {
        let mut p = Patch::default();
        for &(id, v) in &self.params {
            param::set(&mut p, ParamId(id), v);
        }
        for (t, rows) in self.tables.iter().enumerate().take(3) {
            p.tables[t].rows = [Row::EMPTY; ROWS];
            for (i, r) in rows {
                if usize::from(*i) < ROWS {
                    p.tables[t].rows[usize::from(*i)] = r.row();
                }
            }
        }
        for (i, d) in self.dests.iter().enumerate() {
            let d = d.map(ParamId);
            match i {
                0..4 => p.env[i].dest = d,
                4..8 => p.lfo[i - 4].dest = d,
                _ => {}
            }
        }
        for m in &self.matrix {
            if let Some(s) = p.matrix.get_mut(usize::from(m.slot)) {
                s.on = m.on;
                s.source = m.source.and_then(ModSource::from_code);
                s.via = m.via.and_then(ModSource::from_code);
                s.dest = m.dest.map(ParamId).filter(|d| param::info(*d).is_some());
            }
        }
        p.clamp();
        p
    }
}

impl File {
    fn validate(&self) -> Result<(), String> {
        use sidv_fw::validation as v;
        let check = |ok, field| v::require(ok, field).map_err(|e| e.to_string());
        check(self.version == 1, "setup.version")?;
        check(self.inputs.len() <= 8, "setup.inputs.count")?;
        let mut ids = 0u16;
        for input in &self.inputs {
            check(input.id < 8, "setup.input.id")?;
            check(input.name.len() <= 256, "setup.input.name")?;
            check(ids & (1 << input.id) == 0, "setup.input.duplicate")?;
            ids |= 1 << input.id;
        }
        match &self.clock {
            SavedClock::Internal(bpm) => v::tempo(*bpm).map_err(|e| e.to_string())?,
            SavedClock::Input(name) => check(name.len() <= 256, "setup.clock.input")?,
        }
        check(CartridgeType::ALL.iter().any(|k| k.name() == self.cartridge.kind), "setup.cartridge.kind")?;
        v::crystal(self.cartridge.crystal_hz).map_err(|e| e.to_string())?;
        check(self.layout.len() <= MAX_PATCHES, "setup.layout.count")?;
        check(self.bindings.len() <= 128, "setup.bindings.count")?;
        check(self.patches.len() <= MAX_PATCHES, "setup.patches.count")?;
        for p in &self.patches {
            check(p.params.len() <= 1024 && p.tables.len() <= 3 && p.dests.len() <= 8 && p.matrix.len() <= 64, "setup.patch.count")?;
            for &(id, value) in &p.params {
                if let Some(info) = param::info(ParamId(id)) { check((info.min..=info.max).contains(&value), "setup.patch.parameter")?; }
            }
            for rows in &p.tables {
                check(rows.len() <= ROWS, "setup.table.rows")?;
                for (index, row) in rows {
                    check(usize::from(*index) < ROWS && (-2..ROWS as i16).contains(&row.command), "setup.table.index")?;
                    check(row.pulse.is_none_or(|n| n <= 4095) && row.cutoff.is_none_or(|n| n <= 127), "setup.table.value")?;
                    for s in [row.sync, row.ring, row.gate] { check((-1..=1).contains(&s), "setup.table.switch")?; }
                    match row.note { FileNote::Fixed(n) | FileNote::Up(n) | FileNote::Down(n) => check(n <= 95, "setup.table.note")?, FileNote::Keep => {} }
                }
            }
            for route in &p.matrix {
                check(route.slot < 64 && route.source.is_none_or(|n| ModSource::from_code(n).is_some()) && route.via.is_none_or(|n| ModSource::from_code(n).is_some()), "setup.matrix.source")?;
                check(route.dest.is_none_or(|n| param::info(ParamId(n)).is_some()), "setup.matrix.destination")?;
            }
            check(p.dests.iter().all(|d| d.is_none_or(|n| param::info(ParamId(n)).is_some())), "setup.destination")?;
            v::patch(&p.patch()).map_err(|e| e.to_string())?;
        }
        let mut layout = Layout::default();
        for (i, slot) in self.layout.iter().enumerate() { layout.slots[i] = Slot { enabled: slot.enabled, channel: slot.channel, chips: slot.chips }; }
        v::layout(&layout).map_err(|e| e.to_string())?;
        let bindings: Vec<_> = self.bindings.iter().map(|b| Binding { input: b.input, channel: b.channel, slot: b.slot, param: ParamId(b.param), source: match b.source { FileSource::Cc(n) => Source::Cc(n), FileSource::Nrpn(n) => Source::Nrpn(n), FileSource::Rpn(n) => Source::Rpn(n), FileSource::PitchBend => Source::PitchBend, FileSource::ChannelPressure => Source::ChannelPressure, FileSource::PolyPressure(n) => Source::PolyPressure(n), FileSource::NrpnStep(n) => Source::NrpnStep(n) } }).collect();
        v::bindings(&bindings).map_err(|e| e.to_string())
    }
    fn from_setup(s: &Setup) -> Self {
        let (kind, crystal_hz, wide) = s.cartridge;
        Self {
            version: 1,
            inputs: s.inputs.clone(),
            clock: s.clock.clone(),
            cartridge: FileCartridge { kind: kind.name().into(), crystal_hz, wide },
            layout: s.layout.slots.iter().map(|sl| FileSlot { enabled: sl.enabled, channel: sl.channel, chips: sl.chips }).collect(),
            bindings: s
                .bindings
                .iter()
                .map(|b| FileBinding {
                    input: b.input,
                    channel: b.channel,
                    source: match b.source {
                        Source::Cc(n) => FileSource::Cc(n),
                        Source::Nrpn(n) => FileSource::Nrpn(n),
                        Source::Rpn(n) => FileSource::Rpn(n),
                        Source::PitchBend => FileSource::PitchBend,
                        Source::ChannelPressure => FileSource::ChannelPressure,
                        Source::PolyPressure(n) => FileSource::PolyPressure(n),
                        Source::NrpnStep(n) => FileSource::NrpnStep(n),
                    },
                    slot: b.slot,
                    param: b.param.0,
                })
                .collect(),
            patches: s.patches.iter().map(FilePatch::from_patch).collect(),
        }
    }

    fn into_setup(self) -> Setup {
        let mut layout = Layout::default();
        for (i, sl) in self.layout.iter().enumerate().take(MAX_PATCHES) {
            layout.slots[i] = Slot { enabled: sl.enabled, channel: sl.channel, chips: sl.chips };
        }
        layout.validate();
        let kind = CartridgeType::ALL.into_iter().find(|k| k.name() == self.cartridge.kind).unwrap_or_default();
        Setup {
            inputs: self.inputs,
            clock: self.clock,
            cartridge: (kind, self.cartridge.crystal_hz, self.cartridge.wide),
            layout,
            bindings: self
                .bindings
                .into_iter()
                .map(|b| Binding {
                    input: b.input,
                    channel: b.channel,
                    source: match b.source {
                        FileSource::Cc(n) => Source::Cc(n),
                        FileSource::Nrpn(n) => Source::Nrpn(n),
                        FileSource::Rpn(n) => Source::Rpn(n),
                        FileSource::PitchBend => Source::PitchBend,
                        FileSource::ChannelPressure => Source::ChannelPressure,
                        FileSource::PolyPressure(n) => Source::PolyPressure(n),
                        FileSource::NrpnStep(n) => Source::NrpnStep(n),
                    },
                    slot: b.slot,
                    param: ParamId(b.param),
                })
                .collect(),
            patches: self.patches.iter().map(FilePatch::patch).collect(),
        }
    }
}
