//! Sample-wise comparison of two renders.

use serde::Serialize;

use crate::wav::WavSpec;

/// Difference between two renders.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Diff {
    pub identical: bool,
    pub max_abs: i32,
    pub rms: f64,
    pub first_diff_sample: Option<usize>,
}

/// Compare two decoded WAVs. Different specs or lengths are an error, never a partial diff.
pub fn compare(a: &(WavSpec, Vec<i16>), b: &(WavSpec, Vec<i16>)) -> anyhow::Result<Diff> {
    let ((sa, xa), (sb, xb)) = (a, b);
    anyhow::ensure!(
        sa.sample_rate == sb.sample_rate && sa.channels == sb.channels,
        "format mismatch: {} Hz/{} ch vs {} Hz/{} ch",
        sa.sample_rate,
        sa.channels,
        sb.sample_rate,
        sb.channels
    );
    anyhow::ensure!(xa.len() == xb.len(), "length mismatch: {} vs {} samples", xa.len(), xb.len());
    let mut max_abs = 0;
    let mut sum_sq = 0f64;
    let mut first_diff_sample = None;
    for (i, (&p, &q)) in xa.iter().zip(xb).enumerate() {
        let d = (p as i32 - q as i32).abs();
        if d != 0 && first_diff_sample.is_none() {
            first_diff_sample = Some(i);
        }
        max_abs = max_abs.max(d);
        sum_sq += (d as f64) * (d as f64);
    }
    let rms = if xa.is_empty() { 0.0 } else { (sum_sq / xa.len() as f64).sqrt() };
    Ok(Diff { identical: max_abs == 0, max_abs, rms, first_diff_sample })
}
