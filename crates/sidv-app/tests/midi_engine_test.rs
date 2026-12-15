//! MIDI through the app engine: bytes from an input go through the emulated
//! cartridge onto the bus, with constant latency.

use sidv_app::engine::{Engine, EngineCommand, Rack};
use sidv_app::midi_io::MidiBytes;
use sidv_c64::VideoStandard;
use sidv_fw::os::patch::Patch;
use sidv_fw::os::rack::{ClockSource, Layout};
use sidv_fw::param::ParamId;

const RATE: u32 = 48_000;
const BLOCK: usize = 480;
const BLOCK_US: u64 = 10_000;

/// An engine on a one-chip 8580 rack with the OS, input 0 attached; time is simulated.
struct Rig {
    engine: Engine,
    ctl: sidv_app::engine::Controller,
    midi: sidv_app::midi_io::MidiSender,
    now_us: u64,
    audio: Vec<f32>,
}

impl Rig {
    fn new(patch: Patch) -> Self {
        let mut cfg = sidv_core::ChipConfig::new(sidv_core::ChipModel::Mos8580);
        cfg.sample_freq = RATE;
        let mut engine = Engine::new(RATE);
        let mut ctl = engine.take_controller().unwrap();
        engine.start_rack(Rack::new(VideoStandard::Pal, vec![cfg]).with_os(&[patch], Layout::default()));
        let (midi, rx) = sidv_app::midi_io::midi_channel(4096);
        ctl.push(EngineCommand::AttachInput { input: 0, rx: Box::new(rx) }).unwrap();
        let mut r = Self { engine, ctl, midi, now_us: 1_000_000, audio: Vec::new() };
        r.block();
        r
    }

    fn block(&mut self) {
        let mut buf = vec![0f32; BLOCK];
        self.now_us += BLOCK_US;
        self.engine.fill_at(&mut buf, self.now_us);
        self.audio.extend_from_slice(&buf);
    }

    /// Bytes stamped `after_us` into the coming block.
    fn send(&mut self, after_us: u64, bytes: &[u8]) {
        let mut data = [0; 3];
        data[..bytes.len()].copy_from_slice(bytes);
        self.midi.push(MidiBytes { input: 0, at_us: self.now_us + after_us, len: bytes.len() as u8, data, event: None }).unwrap();
    }

    fn snapshot(&self) -> sidv_app::engine::Snapshot {
        self.engine.telemetry().lock().unwrap().clone()
    }
}

/// AC level (the power-on volume write leaves a decaying DC step).
fn rms(x: &[f32]) -> f32 {
    let m = x.iter().sum::<f32>() / x.len() as f32;
    (x.iter().map(|v| (v - m) * (v - m)).sum::<f32>() / x.len() as f32).sqrt()
}

#[test]
fn bytes_play_through_the_cartridge() {
    let mut r = Rig::new(sidv_app::synth::init_patch());
    for _ in 0..10 {
        r.block();
    }
    let quiet = rms(&r.audio[r.audio.len() - BLOCK..]);
    r.send(100, &[0x90, 0x3C, 0x64]);
    // The init patch opens in ~30 ms (attack and filter envelope).
    for _ in 0..6 {
        r.block();
    }
    let loud = rms(&r.audio[r.audio.len() - BLOCK..]);
    assert!(loud > 10.0 * quiet.max(1e-4), "rms {loud} after the note vs {quiet}");
    assert!(r.snapshot().input_activity[0] >= 3);
}

/// The output sample where the sound first moves after `from`.
fn onset(x: &[f32], from: usize) -> usize {
    let base = x[from];
    from + x[from..].iter().position(|v| (v - base).abs() > 0.02).expect("no onset")
}

#[test]
fn latency_is_constant() {
    let mut p = Patch::default();
    p.osc[0].attack = 0;
    p.osc[0].release = 0;
    p.osc[0].sustain = 15;
    p.osc[1].on = false;
    p.osc[2].on = false;
    // A constant waveform (pulse width 0 = always high), no filter: the onset follows
    // the envelope alone, not where the oscillator happens to be.
    p.osc[0].pwm_start = 0;
    p.filter.route = [false; 3];
    let mut r = Rig::new(p);
    let mut lags = Vec::new();
    let mut seed = 12345u32;
    for _ in 0..20 {
        for _ in 0..30 {
            r.block();
        }
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let after = u64::from(seed >> 8) % BLOCK_US;
        let stamp_sample = r.audio.len() as f64 + after as f64 * f64::from(RATE) / 1e6;
        let from = r.audio.len();
        r.send(after, &[0x90, 0x3C, 0x7F]);
        // The stamp lies in the coming block's time; send it as the device would,
        // during that block, and play on.
        for _ in 0..4 {
            r.block();
        }
        let at = onset(&r.audio, from);
        lags.push(at as f64 - stamp_sample);
        r.send(0, &[0x80, 0x3C, 0x00]);
        for _ in 0..30 {
            r.block();
        }
    }
    let (lo, hi) = lags.iter().fold((f64::MAX, f64::MIN), |(a, b), &l| (a.min(l), b.max(l)));
    // 64 us = 3 samples at 48 kHz.
    assert!(hi - lo < 3.1, "lag spread {:.1} samples: {lags:?}", hi - lo);
}

#[test]
fn clock_from_input_drives_beat() {
    let mut r = Rig::new(Patch::default());
    r.ctl.push(EngineCommand::ClockSource(ClockSource::Input(0))).unwrap();
    let period_us = 1_000_000.0 / 48.0;
    let mut next = 0.0f64;
    for _ in 0..300 {
        while next < BLOCK_US as f64 {
            r.send(next as u64, &[0xF8]);
            next += period_us;
        }
        next -= BLOCK_US as f64;
        r.block();
    }
    let s = r.snapshot();
    assert!((s.beat.tempo - 2.0).abs() < 0.01, "tempo {}", s.beat.tempo);
    assert!(s.clock_locked);
}

#[test]
fn disabled_bridge_clock_restores_internal_tempo_in_the_real_firmware() {
    let mut r = Rig::new(Patch::default());
    r.ctl.push(EngineCommand::ClockSource(ClockSource::Internal(95.0))).unwrap();
    r.block();
    assert!((r.snapshot().beat.tempo * 60.0 - 95.0).abs() < 0.01);
    let source = sidv_app::midi_bar::clock_source(
        &sidv_app::setup::SavedClock::Input("SIDVicious".into()),
        &sidv_app::midi_io::MidiInputs::new(),
        &sidv_app::virtual_port::PortStatus::Off,
    );
    r.ctl.push(EngineCommand::ClockSource(source)).unwrap();
    r.block();
    assert!((r.snapshot().beat.tempo * 60.0 - 120.0).abs() < 0.01);
    assert!(r.snapshot().clock_locked, "the firmware treats its internal clock as locked");
}

#[test]
fn midi_cc_change_reaches_snapshot() {
    let mut r = Rig::new(Patch::default());
    r.send(10, &[0xB0, 102, 127]);
    for _ in 0..3 {
        r.block();
    }
    let s = r.snapshot();
    assert!(s.changes.contains(&(0, ParamId(96), 127)), "changes {:?}", s.changes);
}

#[test]
fn computer_keys_are_events() {
    use sidv_fw::midi::Event;
    let mut r = Rig::new(sidv_app::synth::init_patch());
    for _ in 0..10 {
        r.block();
    }
    let quiet = rms(&r.audio[r.audio.len() - BLOCK..]);
    r.ctl.push(EngineCommand::Event(Event::NoteOn { ch: 0, note: 60, vel: 100 })).unwrap();
    // The init patch opens in ~30 ms (attack and filter envelope).
    for _ in 0..6 {
        r.block();
    }
    let loud = rms(&r.audio[r.audio.len() - BLOCK..]);
    assert!(loud > 10.0 * quiet.max(1e-4), "rms {loud} after the key vs {quiet}");
}

#[test]
fn wide_events_skip_the_line() {
    use sidv_fw::midi::{Event, Source};
    let mut r = Rig::new(Patch::default());
    let event = Event::Control { ch: 0, source: Source::Cc(102), value: u32::MAX };
    r.midi.push(MidiBytes { input: 0, at_us: r.now_us + 10, len: 0, data: [0; 3], event: Some(event) }).unwrap();
    r.block();
    r.block();
    let s = r.snapshot();
    assert!(s.changes.contains(&(0, ParamId(96), 127)), "changes {:?}", s.changes);
}
