//! Prepared fixed-time voltage reconstruction, independent of SID clock ratios.
use alloc::{boxed::Box, sync::Arc, vec};
use wide::f64x4;

/// Causal group delay in configured host output frames.
pub const DELAY_FRAMES: u32 = 64;
const MAX_RING: usize = 32768;

/// Explicit admission/backpressure result; no history is silently overwritten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconstructionError {
    /// Rates fall outside the prepared fixed-grid envelope.
    Rates,
    /// Required fixed history exceeds the supported capacity.
    Capacity,
    /// Drain due output before supplying more source samples.
    OutputBackpressure,
    /// A nonfinite source voltage was rejected without advancing time.
    InvalidVoltage,
    /// The source timeline counter has reached its representable endpoint.
    TimeOverflow,
    /// Segment endpoints must increase within the current source-grid interval.
    InvalidInterval,
    /// A live digital clock ratio must be finite.
    InvalidRatio,
}

/// Immutable floating FIR resources. Build/share off the audio thread.
pub struct ReconstructionKernel {
    source_hz: u32,
    output_hz: u32,
    taps: usize,
    phases: usize,
    ring: usize,
    coefficients: Box<[f64]>,
    acquired: bool,
}
impl ReconstructionKernel {
    /// Prepare a source grid independent of digital SID clocks. Source must be
    /// at least as fast as the requested output; direct slow-clock APIs must
    /// acquire intermediate analog voltages instead of inventing samples.
    pub fn prepare(source_hz: u32, output_hz: u32) -> Result<Arc<Self>, ReconstructionError> {
        Self::build(source_hz, output_hz, false)
    }
    /// Prepare reconstruction for CubicVoltageAcquisition output. Its two-grid-
    /// tick acquisition delay is included in the same total 64-host-frame delay.
    /// This path consumes integrated subinterval histories, not point samples.
    pub fn prepare_acquired(
        source_hz: u32,
        output_hz: u32,
    ) -> Result<Arc<Self>, ReconstructionError> {
        Self::build(source_hz, output_hz, true)
    }
    fn build(
        source_hz: u32,
        output_hz: u32,
        acquired: bool,
    ) -> Result<Arc<Self>, ReconstructionError> {
        if !(8_000..=384_000).contains(&output_hz) || source_hz < output_hz || source_hz > 2_000_000
        {
            return Err(ReconstructionError::Rates);
        }
        let total = f64::from(DELAY_FRAMES) * f64::from(source_hz) / f64::from(output_hz);
        let center = total - if acquired { 2.0 } else { 0.0 };
        // Five taps of margin per side accommodate the finite inverse cubic
        // filter without extending acquisition past the causal endpoint.
        let radius = total - if acquired { 7.0 } else { 0.0 };
        let taps = crate::math::ceil(2.0 * total) as usize + 2;
        let ring = (taps + 2).next_power_of_two();
        if ring > MAX_RING {
            return Err(ReconstructionError::Capacity);
        }
        crate::resource_audit::record(0, 1, 0);
        let pass = 20_000.0f64.min(f64::from(output_hz) * 0.45);
        let cutoff = (pass + f64::from(output_hz) * 0.5) * 0.5;
        let bandwidth = 2.0 * cutoff / f64::from(source_hz);
        let beta = 0.1102 * (96.0 - 8.7);
        let denominator = bessel_i0(beta);
        let inverse = aperture_inverse();
        // Wider output bands need finer phase interpolation to retain the same
        // raw-voltage budget. This changes prepared storage, not hot work count.
        let phases = if output_hz > 192_000 {
            128
        } else if output_hz > 96_000 {
            64
        } else {
            32
        };
        let mut coefficients = vec![0.0; (phases + 1) * taps];
        for phase in 0..=phases {
            let fraction = phase as f64 / phases as f64;
            let row = &mut coefficients[phase * taps..(phase + 1) * taps];
            for (j, weight) in row.iter_mut().enumerate() {
                let distance = fraction - center + (taps - 1 - j) as f64;
                let normalized = distance / radius;
                if normalized.abs() <= 1.0 {
                    let angle = core::f64::consts::PI * bandwidth * distance;
                    let sinc = if angle.abs() < 1e-12 {
                        1.0
                    } else {
                        crate::math::sin(angle) / angle
                    };
                    *weight = bandwidth
                        * sinc
                        * bessel_i0(beta * crate::math::sqrt(1.0 - normalized * normalized))
                        / denominator;
                }
            }
            if acquired {
                // Integration uses the continuous B3 aperture, whose response
                // is sinc(w/2)^4, not its sampled interpolation stencil. Expand
                // (asin(sqrt(z))/sqrt(z))^4 in z=sin(w/2)^2 through z^5.
                // z's discrete stencil is [ -1/4, 1/2, -1/4 ].
                let mut term = row.to_vec();
                for &coefficient in &inverse[1..] {
                    let next: alloc::vec::Vec<_> = (0..taps)
                        .map(|i| {
                            term[i] * 0.5
                                - 0.25
                                    * (if i > 0 { term[i - 1] } else { 0.0 }
                                        + if i + 1 < taps { term[i + 1] } else { 0.0 })
                        })
                        .collect();
                    for (value, correction) in row.iter_mut().zip(&next) {
                        *value += coefficient * correction;
                    }
                    term = next;
                }
            }
            let dc = row.iter().sum::<f64>();
            for weight in row {
                *weight /= dc;
            }
        }
        Ok(Arc::new(Self {
            source_hz,
            output_hz,
            taps,
            phases,
            ring,
            coefficients: coefficients.into_boxed_slice(),
            acquired,
        }))
    }
    /// Fixed input acquisition grid, hertz.
    pub const fn source_hz(&self) -> u32 {
        self.source_hz
    }
    /// Host frame rate, hertz.
    pub const fn output_hz(&self) -> u32 {
        self.output_hz
    }
    /// Declared signal delay in physical seconds, independent of SID clock.
    pub fn delay_seconds(&self) -> f64 {
        f64::from(DELAY_FRAMES) / f64::from(self.output_hz)
    }
}

/// Integrate actual piecewise-linear voltage segments before fixed-grid
/// reduction. Four exact interval moments project onto the cubic B-spline
/// aperture. Samples become available with a declared two-grid-tick delay.
/// No endpoint decimation, allocation, queue growth or future input is used.
#[derive(Clone, Copy, Debug, Default)]
pub struct CubicVoltageAcquisition {
    fraction: u64,
    previous_voltage: f64,
    moments: [f64; 4],
    pending: [f64; 4],
}
impl CubicVoltageAcquisition {
    /// Start at an actual initial voltage. Earlier, negative-time signal history
    /// remains zero; this only seeds the first forward interval's left endpoint.
    pub fn with_initial_voltage(volts: f64) -> Result<Self, ReconstructionError> {
        if !volts.is_finite() {
            return Err(ReconstructionError::InvalidVoltage);
        }
        Ok(Self {
            previous_voltage: volts,
            ..Self::default()
        })
    }

    /// End of one grid interval in Q32 fractional coordinates.
    pub const END: u64 = 1u64 << 32;
    /// Record an actual voltage endpoint. The starting endpoint is the previous
    /// call's voltage (zero at stream start). Fractions restart after END.
    /// Returns one acquired voltage only when the interval is complete.
    pub fn push_endpoint(
        &mut self,
        end: u64,
        volts: f64,
    ) -> Result<Option<f64>, ReconstructionError> {
        if !volts.is_finite() {
            return Err(ReconstructionError::InvalidVoltage);
        }
        if end <= self.fraction || end > Self::END {
            return Err(ReconstructionError::InvalidInterval);
        }
        let a = self.fraction as f64 / Self::END as f64;
        let h = (end - self.fraction) as f64 / Self::END as f64;
        let v = self.previous_voltage;
        // Expansion about the segment start avoids subtraction of nearly equal
        // powers when a valid Q32 segment is very short.
        let q0 = (v + volts) * 0.5;
        let q1 = (v + 2.0 * volts) / 6.0;
        let q2 = (v + 3.0 * volts) / 12.0;
        let q3 = (v + 4.0 * volts) / 20.0;
        self.moments[0] += h * q0;
        self.moments[1] += h * (a * q0 + h * q1);
        self.moments[2] += h * (a * a * q0 + 2.0 * a * h * q1 + h * h * q2);
        self.moments[3] +=
            h * (a * a * a * q0 + 3.0 * a * a * h * q1 + 3.0 * a * h * h * q2 + h * h * h * q3);
        self.previous_voltage = volts;
        self.fraction = end;
        if end != Self::END {
            return Ok(None);
        }
        let [m0, m1, m2, m3] = self.moments;
        let weights = [
            (m0 - 3.0 * m1 + 3.0 * m2 - m3) / 6.0,
            (4.0 * m0 - 6.0 * m2 + 3.0 * m3) / 6.0,
            (m0 + 3.0 * m1 + 3.0 * m2 - 3.0 * m3) / 6.0,
            m3 / 6.0,
        ];
        for (value, add) in self.pending.iter_mut().zip(weights) {
            *value += add;
        }
        let output = self.pending[0];
        self.pending = [self.pending[1], self.pending[2], self.pending[3], 0.0];
        self.moments = [0.0; 4];
        self.fraction = 0;
        Ok(Some(output))
    }
}

/// Fixed-capacity history and integer-ratio output timeline. Input sample zero
/// and all preceding samples are zero. Each successful push advances one grid tick.
#[derive(Clone)]
pub struct FixedReconstruction {
    kernel: Arc<ReconstructionKernel>,
    history: Box<[f64]>,
    tick: u64,
    next_frame: u64,
}
impl FixedReconstruction {
    /// Clear stream history and restart its epoch without replacing resources.
    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.tick = 0;
        self.next_frame = 1;
    }
    /// Allocate history off audio, sharing the immutable prepared kernel.
    pub fn new(kernel: Arc<ReconstructionKernel>) -> Self {
        Self {
            history: vec![0.0; kernel.ring * 2].into_boxed_slice(),
            kernel,
            tick: 0,
            next_frame: 1,
        }
    }
    /// Completed source-grid intervals.
    pub const fn input_ticks(&self) -> u64 {
        self.tick
    }
    /// Host frames already drained, excluding future/unread frames.
    pub const fn output_frames(&self) -> u64 {
        self.next_frame - 1
    }
    /// Add the voltage at the next source-grid boundary. Backpressure and invalid
    /// samples leave both voltage history and physical time unchanged.
    pub fn push_voltage(&mut self, volts: f64) -> Result<(), ReconstructionError> {
        if !volts.is_finite() {
            return Err(ReconstructionError::InvalidVoltage);
        }
        let next = self
            .tick
            .checked_add(1)
            .filter(|&n| n < u64::MAX)
            .ok_or(ReconstructionError::TimeOverflow)?;
        let floor = (u128::from(self.next_frame) * u128::from(self.kernel.source_hz)
            / u128::from(self.kernel.output_hz)) as u64;
        let oldest = floor.saturating_sub(self.kernel.taps as u64 - 1);
        if next.saturating_sub(oldest) >= self.kernel.ring as u64 {
            return Err(ReconstructionError::OutputBackpressure);
        }
        let index = (next & (self.kernel.ring as u64 - 1)) as usize;
        self.history[index] = volts;
        self.history[index + self.kernel.ring] = volts;
        self.tick = next;
        Ok(())
    }
    /// Drain the next due host voltage, with no allocation or future input.
    pub fn pop_voltage(&mut self) -> Option<f64> {
        let numerator = u128::from(self.next_frame) * u128::from(self.kernel.source_hz);
        let denominator = u128::from(self.kernel.output_hz);
        if numerator > u128::from(self.tick) * denominator {
            return None;
        }
        let floor = (numerator / denominator) as u64;
        let fraction = (numerator % denominator) as f64 / f64::from(self.kernel.output_hz);
        let phase = fraction * self.kernel.phases as f64;
        let low = phase as usize;
        let blend = phase - low as f64;
        let taps = self.kernel.taps;
        let start = (((floor & (self.kernel.ring as u64 - 1)) as usize) + self.kernel.ring + 1
            - taps)
            & (self.kernel.ring - 1);
        // A delayed first read may already have future positive-time data in
        // circular slots corresponding to negative time. Those remain zero.
        let leading = (taps as u64 - 1).saturating_sub(floor) as usize;
        let samples = &self.history[start + leading..start + taps];
        let a = &self.kernel.coefficients[low * taps + leading..(low + 1) * taps];
        let b = &self.kernel.coefficients[(low + 1) * taps + leading..(low + 2) * taps];
        let (one, two) = convolve(samples, a, b);
        self.next_frame += 1;
        Some(one + (two - one) * blend)
    }

    /// Exchange histories/timelines with a compatible prepared owner, without
    /// allocation or destruction. Incompatible grids retain both epochs intact.
    pub fn inherit_history_from(&mut self, retired: &mut Self) -> bool {
        if (
            self.kernel.source_hz,
            self.kernel.output_hz,
            self.kernel.acquired,
        ) != (
            retired.kernel.source_hz,
            retired.kernel.output_hz,
            retired.kernel.acquired,
        ) {
            return false;
        }
        core::mem::swap(&mut self.history, &mut retired.history);
        core::mem::swap(&mut self.tick, &mut retired.tick);
        core::mem::swap(&mut self.next_frame, &mut retired.next_frame);
        true
    }
}

#[inline]
fn convolve(samples: &[f64], a: &[f64], b: &[f64]) -> (f64, f64) {
    let len = samples.len();
    debug_assert_eq!(a.len(), len);
    debug_assert_eq!(b.len(), len);
    let a = &a[..len];
    let b = &b[..len];

    let mut one0 = f64x4::from(0.0);
    let mut one1 = f64x4::from(0.0);
    let mut two0 = f64x4::from(0.0);
    let mut two1 = f64x4::from(0.0);

    let s_chunks = samples.chunks_exact(8);
    let a_chunks = a.chunks_exact(8);
    let b_chunks = b.chunks_exact(8);
    let s_rem = s_chunks.remainder();
    let a_rem = a_chunks.remainder();
    let b_rem = b_chunks.remainder();

    for ((sc, ac), bc) in s_chunks.zip(a_chunks).zip(b_chunks) {
        let s0 = f64x4::from([sc[0], sc[1], sc[2], sc[3]]);
        let s1 = f64x4::from([sc[4], sc[5], sc[6], sc[7]]);
        let x0 = f64x4::from([ac[0], ac[1], ac[2], ac[3]]);
        let x1 = f64x4::from([ac[4], ac[5], ac[6], ac[7]]);
        let y0 = f64x4::from([bc[0], bc[1], bc[2], bc[3]]);
        let y1 = f64x4::from([bc[4], bc[5], bc[6], bc[7]]);
        one0 += s0 * x0;
        one1 += s1 * x1;
        two0 += s0 * y0;
        two1 += s1 * y1;
    }

    let mut one = (one0 + one1).reduce_add();
    let mut two = (two0 + two1).reduce_add();
    for ((&s, &x), &y) in s_rem.iter().zip(a_rem).zip(b_rem) {
        one += s * x;
        two += s * y;
    }
    (one, two)
}

// Prepared Kaiser-window evaluation; no call occurs while streaming.
fn bessel_i0(x: f64) -> f64 {
    let half = x / 2.0;
    let mut sum = 1.0;
    let mut term = 1.0;
    let mut n = 1;
    loop {
        let ratio = half / f64::from(n);
        n += 1;
        term *= ratio * ratio;
        sum += term;
        if term < 1e-6 * sum {
            return sum;
        }
    }
}

// Taylor coefficients for the inverse continuous cubic aperture. Derived by
// raising asin(sqrt(z))/sqrt(z) to the fourth power; no fitted sound parameters.
fn aperture_inverse() -> [f64; 6] {
    let mut arc = [0.0; 6];
    arc[0] = 1.0;
    for n in 1..6 {
        let k = n as f64;
        arc[n] = arc[n - 1] * crate::math::square(2.0 * k - 1.0) / (2.0 * k * (2.0 * k + 1.0));
    }
    let mut polynomial = [0.0; 6];
    polynomial[0] = 1.0;
    for _ in 0..4 {
        let mut next = [0.0; 6];
        for (i, &a) in polynomial.iter().enumerate() {
            for (j, &b) in arc.iter().take(6 - i).enumerate() {
                next[i + j] += a * b;
            }
        }
        polynomial = next;
    }
    polynomial
}
