//! Explicit output boundaries. Internal reconstructed samples are jack volts.
//! The ideal buffered unity-gain summer does not change each board's load.

/// Fixed calibration: +/-2 V peak at the modeled jack/summer maps to host +/-1.
/// This is a declared output interface gain, not an inferred SID chip tolerance.
pub const HOST_FULL_SCALE_VOLTS: f64 = 2.0;

/// Convert physical volts to unclipped floating host units.
pub fn host_sample(volts: f64) -> f32 { (volts / HOST_FULL_SCALE_VOLTS) as f32 }
/// Quantize and hard clip once, for an explicitly requested PCM destination.
pub fn pcm16(volts: f64) -> i16 {
    (volts / HOST_FULL_SCALE_VOLTS * 32768.0).clamp(-32768.0, 32767.0) as i16
}

/// Selected by the destination buffer, at an explicit API/output boundary.
/// f64 is unbounded physical volts; i16 requests calibrated host PCM.
pub trait OutputSample: Copy {
    /// Whether this destination explicitly requests quantized/clipped PCM.
    const PCM_BOUNDARY: bool;
    /// Convert at the caller-selected destination boundary.
    fn from_volts(volts: f64) -> Self;
}
impl OutputSample for f64 {
    const PCM_BOUNDARY: bool = false;
    fn from_volts(volts:f64)->Self {volts}
}
impl OutputSample for i16 {
    const PCM_BOUNDARY: bool = true;
    fn from_volts(volts:f64)->Self {pcm16(volts)}
}

/// Saturating, allocation-free counters; observe unbounded voltage before PCM.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OutputDiagnostics {
    /// Reconstructed output samples observed.
    pub samples: u64,
    /// Raw voltages at or beyond the fixed host calibration range.
    pub above_host_range: u64,
    /// Above-range samples converted to an integer PCM destination.
    pub pcm_clipped: u64,
    /// Nonfinite samples; never mistaken for a valid bounded circuit output.
    pub nonfinite: u64,
    /// Largest finite absolute reconstructed voltage.
    pub peak_abs_volts: f64,
}
pub(crate) fn emit<T:OutputSample>(d:&mut OutputDiagnostics,volts:f64)->T {
    d.samples=d.samples.saturating_add(1);
    if !volts.is_finite() {d.nonfinite=d.nonfinite.saturating_add(1);}
    else {
        d.peak_abs_volts=d.peak_abs_volts.max(volts.abs());
        if volts.abs()>=HOST_FULL_SCALE_VOLTS {
            d.above_host_range=d.above_host_range.saturating_add(1);
            if T::PCM_BOUNDARY {d.pcm_clipped=d.pcm_clipped.saturating_add(1);}
        }
    }
    T::from_volts(volts)
}
