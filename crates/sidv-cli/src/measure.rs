//! Summary measurements of a render: level, DC and spectral peaks.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

/// Largest FFT used for the spectrum (2^17 samples).
const MAX_FFT: usize = 1 << 17;
/// Number of spectral peaks reported.
const MAX_PEAKS: usize = 8;
/// Minimum distance between reported peaks, in bins.
const MIN_PEAK_SEPARATION: usize = 3;

/// One spectral peak.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Peak {
    /// Frequency in Hz (parabolically interpolated between bins).
    pub hz: f64,
    /// Level in dB relative to a full-scale sine.
    pub db: f64,
}

/// Summary of a mono render.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Measurement {
    pub sample_rate: u32,
    pub samples: usize,
    /// Largest absolute sample value (saturated to 32767).
    pub peak: i16,
    /// RMS with the DC component removed.
    pub rms: f64,
    /// Mean sample value.
    pub dc: f64,
    /// Strongest spectral peaks, loudest first.
    pub peaks: Vec<Peak>,
}

/// Measure `samples` at `rate` Hz.
///
/// The spectrum is a Hann-windowed FFT of the largest power-of-two prefix (at most
/// 2^17 samples) with DC removed.
pub fn measure(rate: u32, samples: &[i16]) -> Measurement {
    let n = samples.len();
    let dc = if n == 0 { 0.0 } else { samples.iter().map(|&s| s as f64).sum::<f64>() / n as f64 };
    let rms = if n == 0 {
        0.0
    } else {
        (samples.iter().map(|&s| (s as f64 - dc).powi(2)).sum::<f64>() / n as f64).sqrt()
    };
    let peak = samples.iter().map(|&s| (s as i32).abs()).max().unwrap_or(0).min(i16::MAX as i32) as i16;
    Measurement { sample_rate: rate, samples: n, peak, rms, dc, peaks: spectral_peaks(rate, samples) }
}

fn spectral_peaks(rate: u32, samples: &[i16]) -> Vec<Peak> {
    if samples.len() < 8 {
        return Vec::new();
    }
    let len = (samples.len().min(MAX_FFT) as u64 + 1).next_power_of_two() as usize / 2;
    let x = &samples[..len];
    let mean = x.iter().map(|&s| s as f64).sum::<f64>() / len as f64;
    let mut buf: Vec<Complex<f64>> = x
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / len as f64).cos();
            Complex::new((s as f64 - mean) * w, 0.0)
        })
        .collect();
    FftPlanner::new().plan_fft_forward(len).process(&mut buf);
    let half = len / 2;
    // Hann coherent gain is 0.5: a sine of amplitude A peaks at A * len / 4.
    let full_scale = len as f64 / 4.0 * 32768.0;
    let mag: Vec<f64> = buf[..half].iter().map(|c| c.norm().max(1e-12)).collect();
    let db = |m: f64| 20.0 * (m / full_scale).log10();

    let mut maxima: Vec<usize> = (1..half - 1).filter(|&k| mag[k] > mag[k - 1] && mag[k] >= mag[k + 1]).collect();
    maxima.sort_by(|&a, &b| mag[b].total_cmp(&mag[a]));
    let mut chosen: Vec<usize> = Vec::new();
    for k in maxima {
        if chosen.iter().all(|&c| c.abs_diff(k) >= MIN_PEAK_SEPARATION) {
            chosen.push(k);
            if chosen.len() == MAX_PEAKS {
                break;
            }
        }
    }
    let bin_hz = rate as f64 / len as f64;
    chosen
        .into_iter()
        .map(|k| {
            // Parabolic interpolation on log magnitude.
            let (a, b, c) = (mag[k - 1].ln(), mag[k].ln(), mag[k + 1].ln());
            let denom = a - 2.0 * b + c;
            let p = if denom.abs() > 1e-12 { 0.5 * (a - c) / denom } else { 0.0 };
            let peak_ln = b - 0.25 * (a - c) * p;
            Peak { hz: (k as f64 + p) * bin_hz, db: db(peak_ln.exp()) }
        })
        .collect()
}
