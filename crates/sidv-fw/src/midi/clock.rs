//! MIDI clock in, a smooth beat out. The tempo comes from the spacing of the last
//! `WINDOW` clocks (24 per beat), so jitter on single clocks averages out; the
//! position runs on that tempo every control tick and is steered towards each clock's
//! position a little at a time, so it never steps or runs backwards.

use crate::midi::Event;
use crate::os::sync::Beat;

/// Clock intervals the tempo is measured over (1.5 beats).
const WINDOW: usize = 36;
/// Fraction of the position error corrected per tick.
const GAIN: f64 = 0.004;
/// A position error past this (beats) is a jump (SPP, Start), not drift.
const SNAP: f64 = 0.25;

pub struct Clock {
    tick_hz: f64,
    ticks: u64,
    /// Tick stamps of the last clocks (ring).
    stamps: [u64; WINDOW + 1],
    stamps_len: usize,
    stamps_head: usize,
    tempo: f64,
    position: f64,
    running: bool,
    /// Waiting for the first clock after Start / Continue (it is the beat at `base`).
    waiting: bool,
    base: f64,
    count: u64,
    /// Position error still to be steered out.
    pending: f64,
    internal: Option<f64>,
}

impl Clock {
    pub fn new(tick_hz: f32) -> Self {
        Self {
            tick_hz: f64::from(tick_hz),
            ticks: 0,
            stamps: [0; WINDOW + 1],
            stamps_len: 0,
            stamps_head: 0,
            tempo: 2.0,
            position: 0.0,
            running: false,
            waiting: false,
            base: 0.0,
            count: 0,
            pending: 0.0,
            internal: None,
        }
    }

    /// `Some(bpm)`: the clock is its own master; `None`: follow MIDI clock.
    pub fn set_internal(&mut self, bpm: Option<f32>) {
        self.internal = bpm.map(|b| f64::from(b.clamp(20.0, 999.0)) / 60.0);
        match self.internal {
            Some(t) => {
                self.tempo = t;
                self.running = true;
            }
            // Following MIDI: stopped until the master sends Start or Continue.
            None => self.running = false,
        }
        self.waiting = false;
        self.pending = 0.0;
    }

    /// Clocks arrived within the last two beats.
    pub fn locked(&self) -> bool {
        self.internal.is_some() || (self.stamps_len > 1 && (self.ticks - self.last_stamp()) as f64 / self.tick_hz < 2.0 / self.tempo)
    }

    fn last_stamp(&self) -> u64 {
        self.stamps[(self.stamps_head + WINDOW) % (WINDOW + 1)]
    }

    pub fn beat(&self) -> Beat {
        Beat { position: self.position, tempo: self.tempo as f32, running: self.running }
    }

    /// One control tick.
    pub fn tick(&mut self) {
        self.ticks += 1;
        if !self.running || self.waiting {
            return;
        }
        let step = self.tempo / self.tick_hz;
        let corr = (self.pending * GAIN).clamp(-0.5 * step, 0.5 * step);
        self.pending -= corr;
        self.position += step + corr;
    }

    pub fn event(&mut self, e: &Event) {
        if self.internal.is_some() {
            return;
        }
        match *e {
            Event::Clock => self.clock(),
            Event::Start => {
                (self.base, self.position) = (0.0, 0.0);
                self.start();
            }
            Event::Continue => {
                self.base = self.position;
                self.start();
            }
            Event::Stop => {
                self.running = false;
                self.pending = 0.0;
            }
            Event::SongPosition(spp) => {
                self.position = f64::from(spp) / 4.0;
                self.base = self.position;
                self.waiting = self.running;
                self.pending = 0.0;
            }
            _ => {}
        }
    }

    fn start(&mut self) {
        self.running = true;
        self.waiting = true;
        self.pending = 0.0;
    }

    fn clock(&mut self) {
        // Tempo from the stamps window.
        self.stamps_head = (self.stamps_head + 1) % (WINDOW + 1);
        self.stamps[(self.stamps_head + WINDOW) % (WINDOW + 1)] = self.ticks;
        self.stamps_len = (self.stamps_len + 1).min(WINDOW + 1);
        if self.stamps_len > 1 {
            let first = self.stamps[(self.stamps_head + 2 * (WINDOW + 1) - self.stamps_len) % (WINDOW + 1)];
            let span = (self.ticks - first) as f64 / self.tick_hz;
            let gap = (self.ticks - self.stamps[(self.stamps_head + WINDOW - 1) % (WINDOW + 1)]) as f64 / self.tick_hz;
            // A long gap (the clock was away) restarts the window.
            if gap > 2.0 / self.tempo {
                self.stamps_len = 1;
            } else if span > 0.0 {
                self.tempo = (self.stamps_len - 1) as f64 / 24.0 / span;
            }
        }
        if !self.running {
            return;
        }
        let target = if self.waiting {
            self.waiting = false;
            self.count = 0;
            self.base
        } else {
            self.count += 1;
            self.base + self.count as f64 / 24.0
        };
        let err = target - self.position;
        if err.abs() > SNAP {
            self.position = target;
            self.pending = 0.0;
        } else {
            self.pending = err;
        }
    }
}
