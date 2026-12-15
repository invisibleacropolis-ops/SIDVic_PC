//! Render a register script to mono 16-bit audio.

use sidv_core::{ChipConfig, FilterModel, Sid};

use crate::script::{FilterChoice, Script, Variant};

/// The stock [`ChipConfig`] for a variant at the given clock and sample rate.
pub fn chip_config(variant: Variant, clock_hz: u32, rate: u32) -> ChipConfig {
    let mut cfg = ChipConfig::new(variant.model);
    cfg.filter_model = match variant.filter {
        FilterChoice::Ekv => FilterModel::Ekv,
        FilterChoice::Spline => FilterModel::Spline,
    };
    cfg.clock_freq = clock_hz;
    cfg.sample_freq = rate;
    cfg
}

/// Build a SID for a variant at the given clock and sample rate.
pub fn build_sid(variant: Variant, clock_hz: u32, rate: u32) -> Sid {
    Sid::from_chip_config(&chip_config(variant, clock_hz, rate))
}

/// Clock `sid` for `cycles` cycles, appending the produced samples to `out`.
fn advance(sid: &mut Sid, mut cycles: u32, out: &mut Vec<i16>) {
    let mut buf = [0i16; 4096];
    while cycles > 0 {
        let (n, remaining) = sid.sample(cycles, &mut buf, 1);
        out.extend_from_slice(&buf[..n]);
        cycles = remaining;
    }
}

/// Render `script`: mono at `script.rate`, exactly `round(duration_s * rate)` samples.
pub fn render(script: &Script) -> Vec<i16> {
    let mut sid = build_sid(script.variant, script.clock.hz(), script.rate);
    let target = (script.duration_s * script.rate as f64).round() as usize;
    let mut out = Vec::with_capacity(target + 1);
    let mut now: u64 = 0;
    for w in &script.writes {
        advance(&mut sid, (w.cycle - now) as u32, &mut out);
        now = w.cycle;
        sid.write(w.reg, w.value);
    }
    advance(&mut sid, (script.total_cycles() - now) as u32, &mut out);
    // Rounding of cycles-per-sample can leave us a sample short or long.
    while out.len() < target {
        advance(&mut sid, 64, &mut out);
    }
    out.truncate(target);
    out
}
