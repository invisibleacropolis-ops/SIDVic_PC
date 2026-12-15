//! Playing notes on the rack: note-to-frequency conversion and a polyphonic voice
//! allocator over every voice of every chip (3 voices per SID, so up to 24 voices
//! on an 8-SID rack).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// SID frequency register value for MIDI note `note` (A4 = 69 = 440 Hz) at system
/// clock `clock_hz`, rounded, clamped to 16 bits.
pub fn note_freq_reg(note: u8, clock_hz: u32) -> u16 {
    let hz = 440.0 * libm::pow(2.0, (f64::from(note) - 69.0) / 12.0);
    let reg = libm::round(hz * 16_777_216.0 / f64::from(clock_hz));
    reg.clamp(0.0, 65_535.0) as u16
}

/// Note name such as `C4` or `A#4` (MIDI 60 = C4).
pub fn note_name(note: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[usize::from(note % 12)], i32::from(note) / 12 - 1)
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    note: Option<u8>,
    age: u64,
}

/// Polyphonic allocator over `chips × voices` voices, as `(chip, voice)` pairs.
///
/// New notes go to the next free voice in round-robin order (so a voice's release
/// tail is left alone as long as possible); when every voice is held, the oldest
/// note is stolen. Pressing a note that already sounds retriggers its voice.
#[derive(Clone, Debug)]
pub struct Allocator {
    voices_per_chip: usize,
    slots: Vec<Slot>,
    next: usize,
    clock: u64,
}

impl Allocator {
    pub fn new(chips: usize, voices_per_chip: usize) -> Self {
        let n = (chips * voices_per_chip).max(1);
        Self { voices_per_chip: voices_per_chip.max(1), slots: alloc::vec![Slot { note: None, age: 0 }; n], next: 0, clock: 0 }
    }

    fn pair(&self, i: usize) -> (usize, usize) {
        (i / self.voices_per_chip, i % self.voices_per_chip)
    }

    /// Notes currently held.
    pub fn held(&self) -> usize {
        self.slots.iter().filter(|s| s.note.is_some()).count()
    }

    /// Start `note`; returns the voice to play it on.
    pub fn note_on(&mut self, note: u8) -> (usize, usize) {
        self.clock += 1;
        let n = self.slots.len();
        let i = if let Some(i) = self.slots.iter().position(|s| s.note == Some(note)) {
            i
        } else if let Some(k) = (0..n).map(|k| (self.next + k) % n).find(|&i| self.slots[i].note.is_none()) {
            self.next = (k + 1) % n;
            k
        } else {
            let oldest = (0..n).min_by_key(|&i| self.slots[i].age).unwrap_or(0);
            self.next = (oldest + 1) % n;
            oldest
        };
        self.slots[i] = Slot { note: Some(note), age: self.clock };
        self.pair(i)
    }

    /// Release `note`; returns its voice if it was still sounding.
    pub fn note_off(&mut self, note: u8) -> Option<(usize, usize)> {
        let i = self.slots.iter().position(|s| s.note == Some(note))?;
        self.slots[i].note = None;
        Some(self.pair(i))
    }

    /// Release every held note; returns their voices.
    pub fn release_all(&mut self) -> Vec<(usize, usize)> {
        let held: Vec<usize> = (0..self.slots.len()).filter(|&i| self.slots[i].note.is_some()).collect();
        for &i in &held {
            self.slots[i].note = None;
        }
        held.into_iter().map(|i| self.pair(i)).collect()
    }
}
