//! Direct digital cycles on a fixed physical-time acquisition grid.
//! No coefficient banks, history relabeling, or per-cycle time rounding drift.
use super::fixed::{CubicVoltageAcquisition, ReconstructionError};

const ONE: u128 = 1u128 << 32;

/// One complete digital cycle, in Q32 fixed acquisition-grid coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CycleInterval {
    /// Physical time at the preceding digital edge.
    pub start: u128,
    /// Physical time at this digital edge.
    pub end: u128,
}
impl CycleInterval {
    /// Timestamp an actual analog endpoint without accumulating fractional
    /// subdivision error. The final endpoint is exactly this cycle's end.
    pub fn endpoint(self, part: u32, parts: u32) -> Result<u128, ReconstructionError> {
        if parts == 0 || part == 0 || part > parts {
            return Err(ReconstructionError::InvalidInterval);
        }
        let span = self
            .end
            .checked_sub(self.start)
            .ok_or(ReconstructionError::InvalidInterval)?;
        let offset = span
            .checked_mul(u128::from(part))
            .ok_or(ReconstructionError::TimeOverflow)?
            / u128::from(parts);
        self.start
            .checked_add(offset)
            .ok_or(ReconstructionError::TimeOverflow)
    }
}

/// Rational accumulation of the represented physical clock frequency. Binary
/// floating frequency is decomposed exactly; division remainder survives every
/// digital cycle. Q32 timestamps round by < one grid tick / 2^32 in total.
#[derive(Clone, Debug)]
pub struct CycleTimeline {
    source_hz: u32,
    clock_hz: u32,
    ratio: f64,
    numerator: u128,
    denominator: u128,
    remainder: u128,
    time: u128,
}
impl CycleTimeline {
    /// Prepare a fixed source grid and configured SID clock. Ratio admission
    /// matches live SID controls (1/128–8x); NaN/infinity are rejected.
    pub fn new(source_hz: u32, clock_hz: u32, ratio: f64) -> Result<Self, ReconstructionError> {
        if source_hz == 0 || source_hz > 2_000_000 || !(50_000..=64_000_000).contains(&clock_hz) {
            return Err(ReconstructionError::Rates);
        }
        let mut result = Self {
            source_hz,
            clock_hz,
            ratio: 1.0,
            numerator: 0,
            denominator: 1,
            remainder: 0,
            time: 0,
        };
        result.set_ratio(ratio)?;
        Ok(result)
    }

    /// Change only future cycle durations, preserving physical time and the
    /// fractional division remainder. No past samples acquire new timestamps.
    pub fn set_ratio(&mut self, ratio: f64) -> Result<(), ReconstructionError> {
        if !ratio.is_finite() {
            return Err(ReconstructionError::InvalidRatio);
        }
        let ratio = ratio.clamp(1.0 / 128.0, 8.0);
        let hz = f64::from(self.clock_hz) * ratio;
        let bits = hz.to_bits();
        let mantissa = (bits & ((1u64 << 52) - 1)) | (1u64 << 52);
        let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023 - 52;
        // Admitted clocks are 390.625 Hz..512 MHz: exponent -44..-24,
        // keeping the numerator below 2^98 and remainder products below 2^106.
        let denominator = u128::from(mantissa);
        self.remainder = self.remainder * denominator / self.denominator;
        self.denominator = denominator;
        self.numerator = u128::from(self.source_hz) << (32 - exponent) as u32;
        self.ratio = ratio;
        Ok(())
    }

    /// The admitted ratio used by the physical circuit clock.
    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Completed physical time, in Q32 source-grid coordinates.
    pub const fn time(&self) -> u128 {
        self.time
    }

    /// Reserve the next complete SID interval. Analog captures within that cycle
    /// use its integer subdivision coordinates, including across host calls.
    pub fn advance_cycle(&mut self) -> Result<CycleInterval, ReconstructionError> {
        let numerator = self.numerator + self.remainder;
        let duration = numerator / self.denominator;
        let end = self
            .time
            .checked_add(duration)
            .ok_or(ReconstructionError::TimeOverflow)?;
        let interval = CycleInterval {
            start: self.time,
            end,
        };
        self.remainder = numerator % self.denominator;
        self.time = end;
        Ok(interval)
    }
}

/// Integrate timestamped actual jack-voltage polylines onto the fixed grid.
/// Grid boundaries subdivide observations, never the SID's physical evolution.
#[derive(Clone, Debug)]
pub struct TimedVoltageAcquisition {
    acquisition: CubicVoltageAcquisition,
    time: u128,
    volts: f64,
}
impl TimedVoltageAcquisition {
    /// Seed the first interval from the real starting jack voltage.
    pub fn new(volts: f64) -> Result<Self, ReconstructionError> {
        Ok(Self {
            acquisition: CubicVoltageAcquisition::with_initial_voltage(volts)?,
            time: 0,
            volts,
        })
    }

    /// Physical time already consumed, in Q32 acquisition-grid coordinates.
    pub const fn time(&self) -> u128 {
        self.time
    }

    /// Consume one actual endpoint. Emit one aperture-integrated voltage per
    /// crossed grid boundary, with no queue, allocation, or lost grid intervals.
    /// Invalid endpoints leave all state unchanged.
    pub fn push_endpoint(
        &mut self,
        end: u128,
        volts: f64,
        mut emit: impl FnMut(f64),
    ) -> Result<(), ReconstructionError> {
        if !volts.is_finite() {
            return Err(ReconstructionError::InvalidVoltage);
        }
        if end <= self.time {
            return Err(ReconstructionError::InvalidInterval);
        }
        if end > u128::from(u64::MAX) * ONE {
            return Err(ReconstructionError::TimeOverflow);
        }
        // Larger than a complete slowest admitted SID cycle even on a 2 MHz
        // source grid. Reject unbounded caller work before modifying state.
        if end - self.time > 8192 * ONE {
            return Err(ReconstructionError::Capacity);
        }
        let start = self.time;
        let initial = self.volts;
        while self.time < end {
            let boundary = ((self.time / ONE) + 1)
                .checked_mul(ONE)
                .ok_or(ReconstructionError::TimeOverflow)?;
            let cut = end.min(boundary);
            let v = if cut == end {
                volts
            } else {
                initial + (volts - initial) * ((cut - start) as f64 / (end - start) as f64)
            };
            let fraction = if cut == boundary {
                ONE as u64
            } else {
                (cut % ONE) as u64
            };
            if let Some(sample) = self.acquisition.push_endpoint(fraction, v)? {
                emit(sample);
            }
            self.time = cut;
        }
        self.volts = volts;
        Ok(())
    }
}
