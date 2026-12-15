//! Clock bend: the SID's phi2 runs at `clock_bend` x the bus clock. Digital rates
//! (pitch, envelopes, noise) follow it; the analog filter keeps its cutoff in Hz.

use sidv_c64::{Machine, MachineConfig, SidSlot, VideoStandard, mix_mono};
use sidv_core::{ChipConfig, ChipModel};

const RATE: u32 = 48_000;

/// One second of mono audio from a PAL machine whose SID runs at `bend` x phi2,
/// after `writes`.
fn render(model: ChipModel, bend: f64, writes: &[(u8, u8)]) -> Vec<f64> {
    let mut chip = ChipConfig::new(model);
    chip.sample_freq = RATE;
    chip.circuit.clock_bend = bend;
    let mut m = Machine::new(&MachineConfig { video: VideoStandard::Pal, sids: vec![SidSlot { base: 0xd400, chip }] });
    for &(r, v) in writes {
        m.write_sid(0, r, v);
    }
    let mut out = Vec::new();
    let clock = u64::from(VideoStandard::Pal.clock_hz());
    for _ in 0..10 {
        m.run(clock / 10);
        out.extend(mix_mono(&m.take_audio()));
    }
    out
}

/// Voice 1 triangle at frequency register `freq`, full envelope, volume 15; the
/// filter routed as given.
fn tone(freq: u16, res_filt: u8, mode_vol: u8, cutoff: u16) -> Vec<(u8, u8)> {
    vec![
        (0x00, freq as u8),
        (0x01, (freq >> 8) as u8),
        (0x05, 0x00),
        (0x06, 0xf0),
        (0x15, (cutoff & 7) as u8),
        (0x16, (cutoff >> 3) as u8),
        (0x17, res_filt),
        (0x18, mode_vol),
        (0x04, 0x11),
    ]
}

/// Fundamental from upward zero crossings of the AC signal (second half).
fn pitch(x: &[f64]) -> f64 {
    let x = &x[x.len() / 2..];
    let m = x.iter().sum::<f64>() / x.len() as f64;
    let ups = x.windows(2).filter(|w| w[0] - m < 0.0 && w[1] - m >= 0.0).count();
    ups as f64 / (x.len() as f64 / f64::from(RATE))
}

fn rms(x: &[f64]) -> f64 {
    let x = &x[x.len() / 2..];
    let m = x.iter().sum::<f64>() / x.len() as f64;
    (x.iter().map(|v| (v - m).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}

/// Frequency register for `hz` on a chip clocked at `clock` Hz.
fn reg(hz: f64, clock: f64) -> u16 {
    (hz * 16_777_216.0 / clock).round() as u16
}

#[test]
fn bent_clock_transposes_pitch_and_keeps_the_audio_rate() {
    let pal = f64::from(VideoStandard::Pal.clock_hz());
    let writes = tone(reg(1000.0, pal), 0, 0x0f, 0);
    for (bend, want) in [(1.0, 1000.0), (0.5, 500.0), (2.0, 2000.0)] {
        let x = render(ChipModel::Mos8580, bend, &writes);
        assert!((x.len() as i64 - RATE as i64).abs() <= 2, "bend {bend}: {} samples for 1 s", x.len());
        let f = pitch(&x);
        assert!((f / want - 1.0).abs() < 0.02, "bend {bend}: {f:.1} Hz, want {want}");
    }
}

#[test]
fn bent_clock_keeps_the_filter_cutoff_in_hz() {
    // A 1.6 kHz tone above an 8580 low-pass at cutoff $080 (well below it), the
    // frequency register retuned so the tone is 1.6 kHz at every clock.
    let pal = f64::from(VideoStandard::Pal.clock_hz());
    let level = |bend: f64| {
        let w = tone(reg(1600.0, pal * bend), 0x01, 0x1f, 0x080);
        rms(&render(ChipModel::Mos8580, bend, &w))
    };
    let stock = level(1.0);
    // The measurement resolves a 2x cutoff error (what an unscaled filter would
    // make at half clock): halving the cutoff register moves it a lot.
    let half_cutoff = rms(&render(ChipModel::Mos8580, 1.0, &tone(reg(1600.0, pal), 0x01, 0x1f, 0x040)));
    let sens = 20.0 * (half_cutoff / stock).log10();
    assert!(sens < -3.0, "measurement not sensitive to the cutoff: {sens:.1} dB");
    for bend in [0.5, 2.0] {
        let db = 20.0 * (level(bend) / stock).log10();
        assert!(db.abs() < 1.5, "bend {bend}: filtered level moved {db:.1} dB (cutoff not fixed in Hz)");
    }
}
