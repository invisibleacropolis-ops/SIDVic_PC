//! The MIDI clock: tempo lock from 24 ppqn, transport, internal master.

use sidv_fw::midi::Event;
use sidv_fw::midi::clock::Clock;

const TICK_HZ: f32 = 30_789.0;

/// Drives a clock with F8s at given times (seconds), one control tick at a time.
struct Rig {
    clock: Clock,
    tick: u64,
    rng: u32,
    /// F8s sent so far (an index into the times passed to `run`).
    next: usize,
}

impl Rig {
    fn new() -> Self {
        Self { clock: Clock::new(TICK_HZ), tick: 0, rng: 0x9E37_79B9, next: 0 }
    }

    fn now(&self) -> f64 {
        self.tick as f64 / f64::from(TICK_HZ)
    }

    fn jitter(&mut self, max_s: f64) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (f64::from(self.rng) / f64::from(u32::MAX) * 2.0 - 1.0) * max_s
    }

    /// Run until `until` s, sending an F8 at each of `times` as it passes; calls
    /// `each` after every tick.
    fn run(&mut self, times: &[f64], until: f64, mut each: impl FnMut(&Clock)) {
        while self.now() < until {
            while self.next < times.len() && times[self.next] <= self.now() {
                self.clock.event(&Event::Clock);
                self.next += 1;
            }
            self.clock.tick();
            self.tick += 1;
            each(&self.clock);
        }
    }

    /// F8 times at `bpm` from `from` s for `beats` beats, with uniform jitter.
    fn clocks(&mut self, bpm: f64, from: f64, beats: f64, jitter: f64) -> Vec<f64> {
        let period = 60.0 / bpm / 24.0;
        (0..(beats * 24.0) as usize).map(|i| from + i as f64 * period + self.jitter(jitter)).collect()
    }
}

#[test]
fn locks_to_120_bpm_with_jitter() {
    let mut r = Rig::new();
    let t = r.clocks(120.0, 0.001, 6.0, 0.0005);
    r.run(&t, 2.0, |_| {});
    let tempo = r.clock.beat().tempo;
    assert!((tempo - 2.0).abs() < 0.004, "tempo {tempo}");
    assert!(r.clock.locked());
}

#[test]
fn phase_moves_smoothly_between_ticks() {
    let mut r = Rig::new();
    r.clock.event(&Event::Start);
    let t = r.clocks(120.0, 0.001, 8.0, 0.0005);
    r.run(&t, 2.0, |_| {});
    let mut last = r.clock.beat().position;
    let mut worst = 0.0f64;
    r.run(&t, 3.9, |c| {
        let b = c.beat();
        let step = b.position - last;
        assert!(step >= 0.0, "position went back by {step}");
        worst = worst.max(step / (f64::from(b.tempo) / f64::from(TICK_HZ)));
        last = b.position;
    });
    assert!(worst <= 2.0, "a tick moved {worst} ticks' worth");
}

#[test]
fn tempo_jump_relocks_smoothly() {
    let mut r = Rig::new();
    r.clock.event(&Event::Start);
    let mut t = r.clocks(120.0, 0.001, 4.0, 0.0);
    let end = t.last().unwrap() + 60.0 / 120.0 / 24.0;
    t.extend(r.clocks(140.0, end, 6.0, 0.0));
    let mut last = 0.0;
    let mut worst = 0.0f64;
    r.run(&t, end + 2.0 * 60.0 / 140.0, |c| {
        let p = c.beat().position;
        worst = worst.max(p - last);
        last = p;
    });
    let tempo = r.clock.beat().tempo;
    assert!((tempo - 140.0 / 60.0).abs() < 0.01, "tempo {tempo}");
    assert!(worst < 1.0 / 96.0, "a step of {worst} beats");
}

#[test]
fn ticks_stopping_holds_last_tempo() {
    let mut r = Rig::new();
    let t = r.clocks(100.0, 0.001, 4.0, 0.0);
    let end = *t.last().unwrap();
    r.run(&t, end + 0.01, |_| {});
    assert!(r.clock.locked());
    r.run(&t, end + 8.0 * 0.6, |c| {
        let tempo = c.beat().tempo;
        assert!((tempo - 100.0 / 60.0).abs() < 100.0 / 60.0 * 0.005, "tempo drifted to {tempo}");
    });
    assert!(!r.clock.locked());
}

#[test]
fn transport() {
    let mut r = Rig::new();
    let t = r.clocks(120.0, 0.0, 12.0, 0.0);
    r.run(&t, 0.5, |_| {});
    let b = r.clock.beat();
    assert!(!b.running);
    assert_eq!(b.position, 0.0, "nothing moves before Start");
    // Start just before an F8: that F8 is beat 0.
    let start = r.now();
    r.clock.event(&Event::Start);
    assert_eq!(r.clock.beat().position, 0.0);
    r.run(&t, start + 1.0, |_| {});
    let b = r.clock.beat();
    assert!(b.running);
    assert!((b.position - 2.0).abs() < 0.03, "position {}", b.position);
    r.clock.event(&Event::Stop);
    let held = r.clock.beat().position;
    r.run(&t, r.now() + 0.2, |c| assert_eq!(c.beat().position, held));
    assert!(!r.clock.beat().running);
    r.clock.event(&Event::SongPosition(16));
    assert_eq!(r.clock.beat().position, 4.0);
    r.clock.event(&Event::Continue);
    r.run(&t, r.now() + 0.5, |_| {});
    let b = r.clock.beat();
    assert!(b.running);
    assert!((b.position - 5.0).abs() < 0.06, "position {}", b.position);
}

#[test]
fn internal_master() {
    let mut c = Clock::new(TICK_HZ);
    c.set_internal(Some(90.0));
    let b = c.beat();
    assert_eq!(b.tempo, 1.5);
    assert!(b.running);
    for _ in 0..TICK_HZ as usize {
        c.tick();
    }
    assert!((c.beat().position - 1.5).abs() < 0.001);
    // MIDI clock is ignored while internal.
    c.event(&Event::Stop);
    assert!(c.beat().running);
}

#[test]
fn leaving_internal_waits_for_start() {
    let mut c = Clock::new(TICK_HZ);
    c.set_internal(Some(120.0));
    c.set_internal(None);
    assert!(!c.beat().running);
}
