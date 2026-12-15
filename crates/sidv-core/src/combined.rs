//! Combined waveforms: what the shared 12-bit waveform bus carries when several
//! waveforms are selected.
//!
//! Ported from libresidfp `WaveformCalculator.cpp` (GPL-2.0-or-later). Every
//! selected waveform drives the same bit lines; NMOS lines only pull low, so the
//! base value is the AND of the selected waveforms, and each low line also drags
//! its neighbours down with a strength falling off with distance. The model's
//! parameters were fitted (Monte Carlo) to bit-exact samples of real chips taken
//! with Dag Lem's sampling program: 6581 R3 0486S (by Trurl) and 8580 R5 1088 (by
//! reFX-Mike), libresidfp's "average" chips.
//!
//! It replaces reSID's 2004 sampled tables: on the 6581 those were taken while the
//! saw combination pulled the accumulator MSB low, so the upper half of the saw was
//! never sampled (the tables repeat the lower half there). The model computes it
//! from the same bit physics; it is heard with [`crate::circuit::WaveMixer::StrongPs`].

use alloc::boxed::Box;
use alloc::sync::Arc;

use crate::ChipModel;

#[derive(Clone, Copy)]
enum Distance {
    Exponential,
    Linear,
    Quadratic,
}

/// One combination's fitted parameters.
#[derive(Clone, Copy)]
struct Config {
    dist: Distance,
    threshold: f32,
    topbit: f32,
    pulsestrength: f32,
    distance1: f32,
    distance2: f32,
}

const fn c(dist: Distance, threshold: f32, topbit: f32, pulsestrength: f32, distance1: f32, distance2: f32) -> Config {
    Config { dist, threshold, topbit, pulsestrength, distance1, distance2 }
}

use Distance::{Exponential as E, Linear as L, Quadratic as Q};

/// libresidfp `configAverage`: [TS, PT, PS, PTS, NP] per model (digits as published).
#[allow(clippy::excessive_precision)]
const AVERAGE_6581: [Config; 5] = [
    c(E, 0.79111582, 1.06053483, 0.0, 1.97922957, 2.67848182),
    c(L, 0.941692829, 1.0, 1.80072665, 0.033124879, 0.232303441),
    c(L, 1.09394681, 1.42332006, 3.44251633, 0.0797301158, 0.102444135),
    c(L, 1.53609717, 0.0391017497, 1.67601228, 1.44580793, 1.42448807),
    c(E, 0.96, 1.0, 2.5, 1.1, 1.2),
];
#[allow(clippy::excessive_precision)]
const AVERAGE_8580: [Config; 5] = [
    c(E, 0.853578329, 1.09615636, 0.0, 1.8819375, 6.80794907),
    c(E, 0.929835618, 1.0, 1.12836814, 1.10453653, 1.48065746),
    c(Q, 0.911938608, 0.996440411, 1.2278074, 0.000117214302, 0.18948476),
    c(E, 0.938004673, 1.04827631, 1.21178246, 0.915959001, 1.42698038),
    c(E, 0.95, 1.0, 1.15, 1.0, 1.45),
];

fn distance(d: Distance, distance: f32, i: i32) -> f32 {
    match d {
        // C++ std::pow(float, int) computes in double.
        Distance::Exponential => crate::math::pow(f64::from(distance), f64::from(-i)) as f32,
        Distance::Linear => 1.0 / (1.0 + i as f32 * distance),
        Distance::Quadratic => 1.0 / (1.0 + (i * i) as f32 * distance),
    }
}

/// libresidfp `calculatePulldown`: the bus value for `wave` after pull-down.
fn pulldown(table: &[f32; 25], topbit: f32, pulsestrength: f32, threshold: f32, wave: u16) -> u16 {
    let mut bit = [0f32; 12];
    for (i, b) in bit.iter_mut().enumerate() {
        *b = if wave & (1 << i) != 0 { 1.0 } else { 0.0 };
    }
    bit[11] *= topbit;
    let mut pd = [0f32; 12];
    for (sb, p) in pd.iter_mut().enumerate() {
        let mut avg = 0f32;
        let mut n = 0f32;
        for (cb, &b) in bit.iter().enumerate() {
            if cb == sb {
                continue;
            }
            let weight = table[(sb as i32 - cb as i32 + 12) as usize];
            avg += (1.0 - b) * weight;
            n += weight;
        }
        avg -= pulsestrength;
        *p = avg / n;
    }
    let mut value = 0u16;
    for i in 0..12 {
        let v = if bit[i] > 0.0 { 1.0 - pd[i] } else { 0.0 };
        if v > threshold {
            value |= 1 << i;
        }
    }
    value
}

/// Pull-down tables for one model: [TS, PT, PS, PTS, NP], 4096 entries each.
pub(crate) type Tables = [[u16; 4096]; 5];

fn build(model: ChipModel) -> Box<Tables> {
    let configs = match model {
        ChipModel::Mos6581 => &AVERAGE_6581,
        ChipModel::Mos8580 => &AVERAGE_8580,
    };
    let mut out: Box<Tables> = Box::new([[0; 4096]; 5]);
    for (w, cfg) in configs.iter().enumerate() {
        let mut table = [0f32; 25];
        table[12] = 1.0;
        for i in (1..=12).rev() {
            table[12 - i as usize] = distance(cfg.dist, cfg.distance1, i);
            table[12 + i as usize] = distance(cfg.dist, cfg.distance2, i);
        }
        for idx in 0..4096u16 {
            out[w][usize::from(idx)] = pulldown(&table, cfg.topbit, cfg.pulsestrength, cfg.threshold, idx);
        }
    }
    out
}

/// The model's tables (built once per process with `std`).
pub(crate) fn tables(model: ChipModel) -> Arc<Tables> {
    crate::resource_audit::record(1, 0, 0);
    #[cfg(feature = "std")]
    {
        static T6581: std::sync::OnceLock<Arc<Tables>> = std::sync::OnceLock::new();
        static T8580: std::sync::OnceLock<Arc<Tables>> = std::sync::OnceLock::new();
        let cell = match model {
            ChipModel::Mos6581 => &T6581,
            ChipModel::Mos8580 => &T8580,
        };
        Arc::clone(cell.get_or_init(|| Arc::from(build(model))))
    }
    #[cfg(not(feature = "std"))]
    {
        Arc::from(build(model))
    }
}

/// Which pull-down table applies to waveform bits `waveform` (libresidfp
/// `setPulldown`): TS 0, PT 1, PS 2, PTS 3, noise+pulse 4.
pub(crate) const fn table_index(waveform: u8) -> Option<usize> {
    match waveform & 0x7 {
        3 => Some(0),
        4 if waveform & 0x8 != 0 => Some(4),
        5 => Some(1),
        6 => Some(2),
        7 => Some(3),
        _ => None,
    }
}
