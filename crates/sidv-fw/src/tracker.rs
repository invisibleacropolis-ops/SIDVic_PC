//! Tracker tables: the basis of SIDVicious's own tracker, played per oscillator.
//!
//! A table is a list of rows stepped at the oscillator's table speed. A row sets any
//! of: the note, the waveform, sync / ring / gate, the pulse width, the filter cutoff
//! (each column may be left empty = unchanged), or is a command row (End, Jump) that
//! takes no time. The SidStation's tables are the subset note + waveform + sync +
//! ring + Loop/End; the other columns and commands are where our tracker grows
//! (more commands come here: repeat, retrigger, register writes, sample playback).

/// Rows in a table.
pub const ROWS: usize = 64;

/// A row's note column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Note {
    /// Unchanged.
    #[default]
    Keep,
    /// A fixed note counted from C-0 (0 = C-0, 45 = A-3 at 220 Hz; MIDI - 12).
    Fixed(u8),
    /// Semitones up from the played note.
    Up(u8),
    /// Semitones down from the played note.
    Down(u8),
}

/// A row's waveform column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaveCell {
    /// The oscillator's own waveform.
    #[default]
    Keep,
    /// No waveform (silent).
    Off,
    /// SID waveform bits 4-7 (0x10 tri, 0x20 saw, 0x40 pulse, 0x80 noise; any mix).
    Bits(u8),
}

/// A three-way switch column: unchanged, on, off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Switch {
    #[default]
    Keep,
    On,
    Off,
}

impl Switch {
    /// Apply to `v`.
    pub const fn apply(self, v: bool) -> bool {
        match self {
            Self::Keep => v,
            Self::On => true,
            Self::Off => false,
        }
    }
}

/// A row's command column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Command {
    /// A playing row.
    #[default]
    None,
    /// Stop the table here (the oscillator's own settings again). Takes no time.
    End,
    /// Continue at row n. Takes no time.
    Jump(u8),
}

/// One row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub note: Note,
    pub wave: WaveCell,
    pub sync: Switch,
    pub ring: Switch,
    pub gate: Switch,
    /// Pulse width (12-bit), unchanged when `None`.
    pub pulse: Option<u16>,
    /// Filter cutoff (0-127), unchanged when `None`.
    pub cutoff: Option<u8>,
    pub command: Command,
}

impl Row {
    /// An empty playing row (everything unchanged).
    pub const EMPTY: Self = Self {
        note: Note::Keep,
        wave: WaveCell::Keep,
        sync: Switch::Keep,
        ring: Switch::Keep,
        gate: Switch::Keep,
        pulse: None,
        cutoff: None,
        command: Command::None,
    };
    /// An End row.
    pub const END: Self = Self { command: Command::End, ..Self::EMPTY };

    /// True when the row does nothing but take time.
    pub fn is_empty(&self) -> bool {
        *self == Self::EMPTY
    }
}

/// A table: `ROWS` rows; playback starts at row 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Table {
    pub rows: [Row; ROWS],
}

impl Default for Table {
    /// An empty table: End at row 0.
    fn default() -> Self {
        let mut rows = [Row::EMPTY; ROWS];
        rows[0] = Row::END;
        Self { rows }
    }
}

impl Table {
    /// The playing row at or after `pos`, following commands (at most `ROWS` of them,
    /// so a jump loop with no playing row ends the table): (row index, row), or
    /// `None` once the table ends.
    pub fn resolve(&self, mut pos: usize) -> Option<(usize, Row)> {
        for _ in 0..ROWS {
            let row = *self.rows.get(pos)?;
            match row.command {
                Command::None => return Some((pos, row)),
                Command::End => return None,
                Command::Jump(to) => pos = usize::from(to),
            }
        }
        None
    }

    /// Rows up to and including the last row that is not empty.
    pub fn used_rows(&self) -> usize {
        self.rows.iter().rposition(|r| !r.is_empty()).map_or(0, |i| i + 1)
    }
}

/// A table's play state.
#[derive(Clone, Copy, Debug, Default)]
pub struct Player {
    pos: usize,
    count: u32,
    running: bool,
    /// The last step seen by `update_step`.
    last: Option<u64>,
}

impl Player {
    pub fn start(&mut self) {
        (self.pos, self.count, self.running, self.last) = (0, 0, true, None);
    }

    /// The row index playing, if any.
    pub fn position(&self) -> Option<usize> {
        self.running.then_some(self.pos)
    }

    /// Resolve the current row without consuming a timed update or sync step.
    /// A newly started table can therefore affect immediate note output.
    pub fn current(&mut self, table: &Table) -> Option<Row> {
        if !self.running {
            return None;
        }
        match table.resolve(self.pos) {
            Some((pos, row)) => {
                self.pos = pos;
                Some(row)
            }
            None => {
                self.running = false;
                None
            }
        }
    }

    /// One update of a table stepped from outside (sync): a row forward each time
    /// `step` increases (several if it jumped); the first call after `start` plays row 0.
    pub fn update_step(&mut self, table: &Table, step: u64) -> Option<Row> {
        if !self.running {
            return None;
        }
        match self.last {
            Some(last) if step > last => {
                for _ in 0..(step - last).min(ROWS as u64) {
                    match table.resolve(self.pos + 1) {
                        Some((pos, _)) => self.pos = pos,
                        None => {
                            self.running = false;
                            return None;
                        }
                    }
                }
                self.last = Some(step);
            }
            Some(_) => {}
            None => self.last = Some(step),
        }
        self.current(table)
    }

    /// One update at `speed` updates per row (0 = table off): the row in effect.
    pub fn update(&mut self, table: &Table, speed: u8) -> Option<Row> {
        if !self.running || speed == 0 {
            return None;
        }
        self.count += 1;
        if self.count > u32::from(speed) {
            self.count = 1;
            self.pos += 1;
        }
        self.current(table)
    }
}
