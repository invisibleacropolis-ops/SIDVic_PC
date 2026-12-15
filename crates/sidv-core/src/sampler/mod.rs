//! Fixed-time physical-voltage output and explicit raw digital-edge diagnostics.
//! All reconstruction resources are prepared before streaming.
pub mod fixed;
pub mod timeline;

use crate::output::{OutputDiagnostics, OutputSample, emit};
use crate::{SamplingError, synth::Synth};
use alloc::{boxed::Box, sync::Arc};
use fixed::{FixedReconstruction, ReconstructionKernel};
use timeline::{CycleInterval, CycleTimeline, TimedVoltageAcquisition};

const SOURCE_HZ: u32 = 1_000_000;
// At 50 kHz / 128 and 384 kHz output, one complete SID cycle yields at
// most ceil(384000 * 128 / 50000) = 984 frames. Drain before advancing again.
const QUEUE_FRAMES: usize = 1024;

/// Output policy. Replaced nearest/linear/clock-bank algorithms are retired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SamplingMethod {
    /// One diagnostic output per complete SID digital edge; not a host stream.
    None,
    /// Fixed-time acquired-voltage FIR, with 64 host frames of causal delay.
    #[default]
    Resample,
}

/// Share prepared coefficients off audio; streaming never consults this cache.
pub(crate) fn prepared_kernel(rate: u32) -> Result<Arc<ReconstructionKernel>, SamplingError> {
    #[cfg(feature = "std")]
    {
        use std::sync::{Mutex, OnceLock};
        type Cache = alloc::vec::Vec<(u32, Arc<ReconstructionKernel>)>;
        static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
        crate::resource_audit::record(1, 0, 0);
        let mut cache = CACHE
            .get_or_init(|| Mutex::new(alloc::vec::Vec::new()))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, kernel)) = cache.iter().find(|(r, _)| *r == rate) {
            return Ok(Arc::clone(kernel));
        }
        let kernel = ReconstructionKernel::prepare_acquired(SOURCE_HZ, rate)
            .map_err(|_| SamplingError::UnsupportedRates)?;
        if cache.len() == 8 {
            cache.remove(0);
        }
        cache.push((rate, Arc::clone(&kernel)));
        Ok(kernel)
    }
    #[cfg(not(feature = "std"))]
    ReconstructionKernel::prepare_acquired(SOURCE_HZ, rate)
        .map_err(|_| SamplingError::UnsupportedRates)
}

#[derive(Clone)]
struct DirectOutput {
    fixed: FixedReconstruction,
    timeline: CycleTimeline,
    acquisition: TimedVoltageAcquisition,
    queue: Box<[f64]>,
    head: usize,
    len: usize,
    started: bool,
}
impl DirectOutput {
    fn new(clock: u32, rate: u32) -> Result<Self, SamplingError> {
        Ok(Self {
            fixed: FixedReconstruction::new(prepared_kernel(rate)?),
            timeline: CycleTimeline::new(SOURCE_HZ, clock, 1.0)
                .map_err(|_| SamplingError::UnsupportedRates)?,
            acquisition: TimedVoltageAcquisition::new(0.0).expect("finite voltage"),
            queue: alloc::vec![0.0; QUEUE_FRAMES].into_boxed_slice(),
            head: 0,
            len: 0,
            started: false,
        })
    }
    fn begin_cycle(&mut self, volts: f64) -> CycleInterval {
        if !self.started {
            self.acquisition = TimedVoltageAcquisition::new(volts).expect("finite physical output");
            self.started = true;
        }
        self.timeline
            .advance_cycle()
            .expect("direct stream timeline exhausted")
    }
    fn capture(&mut self, interval: CycleInterval, part: u32, parts: u32, volts: f64) {
        let end = interval
            .endpoint(part, parts)
            .expect("actual analog subdivision");
        let fixed = &mut self.fixed;
        let queue = &mut self.queue;
        let head = self.head;
        let len = &mut self.len;
        self.acquisition
            .push_endpoint(end, volts, |v| {
                fixed
                    .push_voltage(v)
                    .expect("drain after each acquisition tick");
                while let Some(v) = fixed.pop_voltage() {
                    assert!(
                        *len < QUEUE_FRAMES,
                        "admitted complete-cycle output capacity"
                    );
                    queue[(head + *len) % QUEUE_FRAMES] = v;
                    *len += 1;
                }
            })
            .expect("actual finite analog endpoint");
    }
    fn pop(&mut self) -> Option<f64> {
        if self.len == 0 {
            return None;
        }
        let v = self.queue[self.head];
        self.head = (self.head + 1) % QUEUE_FRAMES;
        self.len -= 1;
        Some(v)
    }
    fn reset(&mut self, clock: u32, ratio: f64) {
        self.fixed.reset();
        self.timeline = CycleTimeline::new(SOURCE_HZ, clock, ratio).expect("admitted clock");
        self.acquisition = TimedVoltageAcquisition::new(0.0).expect("finite voltage");
        self.head = 0;
        self.len = 0;
        self.started = false;
    }
}

/// Owns actual synth state and a prepared, bounded direct output stream.
#[derive(Clone)]
pub struct Sampler {
    /// The underlying physical SID model.
    pub synth: Synth,
    sampling_method: SamplingMethod,
    clock_freq: u32,
    sample_freq: u32,
    live_ratio: f64,
    output: Option<DirectOutput>,
    /// Diagnostics at the explicit destination conversion boundary.
    pub diagnostics: OutputDiagnostics,
}
impl Sampler {
    /// Construct an unconfigured sampler. Set parameters off audio before use.
    pub fn new(synth: Synth) -> Self {
        Self {
            synth,
            sampling_method: SamplingMethod::Resample,
            clock_freq: 0,
            sample_freq: 0,
            live_ratio: 1.0,
            output: None,
            diagnostics: OutputDiagnostics::default(),
        }
    }
    /// Prepare a new output epoch off audio. Raw output ignores the requested
    /// host rate. Host output accepts 8–384 kHz and SID bases 50 kHz–64 MHz.
    /// Invalid parameters preserve the current stream.
    pub fn set_parameters(
        &mut self,
        method: SamplingMethod,
        clock_freq: u32,
        sample_freq: u32,
    ) -> Result<(), SamplingError> {
        if clock_freq == 0 {
            return Err(SamplingError::ZeroClockFreq);
        }
        if sample_freq == 0 {
            return Err(SamplingError::ZeroSampleFreq);
        }
        if !(50_000..=64_000_000).contains(&clock_freq) {
            return Err(SamplingError::UnsupportedRates);
        }
        let output = if method == SamplingMethod::Resample {
            Some(DirectOutput::new(clock_freq, sample_freq)?)
        } else {
            None
        };
        self.output = output;
        self.sampling_method = method;
        self.clock_freq = clock_freq;
        self.sample_freq = sample_freq;
        self.live_ratio = 1.0;
        Ok(())
    }
    /// Change future cycle durations with no cache access, allocation or history
    /// reinterpretation. Already generated frames retain their original times.
    pub fn set_live_ratio(&mut self, ratio: f64) {
        if !ratio.is_finite() {
            return;
        }
        let ratio = ratio.clamp(1.0 / 128.0, 8.0);
        if let Some(output) = &mut self.output {
            output.timeline.set_ratio(ratio).expect("finite live clock");
        }
        self.live_ratio = ratio;
    }
    /// Current chip clock relative to its configured base.
    pub const fn live_ratio(&self) -> f64 {
        self.live_ratio
    }

    pub(crate) fn inherit_history(&mut self, old: &mut Self) {
        if (self.clock_freq, self.sample_freq, self.sampling_method)
            == (old.clock_freq, old.sample_freq, old.sampling_method)
        {
            // Move all history/queue owners, leaving every retired allocation in
            // the payload. No last Arc/Box is destroyed on the audio thread.
            core::mem::swap(&mut self.output, &mut old.output);
            self.live_ratio = old.live_ratio;
            self.diagnostics = old.diagnostics;
        }
        self.synth
            .set_analog_clock(f64::from(self.clock_freq) * self.live_ratio);
    }
    /// Reset the stream and physical state without rebuilding resources.
    pub fn reset(&mut self) {
        self.synth.reset();
        self.diagnostics = OutputDiagnostics::default();
        if let Some(output) = &mut self.output {
            output.reset(self.clock_freq, self.live_ratio);
        }
    }
    /// Consume complete SID cycles, returning (frames, cycles remaining). A slow
    /// completed cycle can leave queued frames; zero-cycle calls drain them.
    /// Zero stride/no complete destination frame leaves all state unchanged.
    pub fn clock<T: OutputSample>(
        &mut self,
        mut delta: u32,
        buffer: &mut [T],
        interleave: usize,
    ) -> (usize, u32) {
        if interleave == 0 || buffer.len() < interleave {
            return (0, delta);
        }
        let capacity = buffer.len() / interleave;
        let mut written = 0;
        if self.sampling_method == SamplingMethod::None {
            while delta > 0 && written < capacity {
                self.synth.clock();
                buffer[written * interleave] =
                    emit(&mut self.diagnostics, self.synth.output_volts());
                written += 1;
                delta -= 1;
            }
        } else if let Some(output) = &mut self.output {
            loop {
                while written < capacity {
                    let Some(volts) = output.pop() else {
                        break;
                    };
                    buffer[written * interleave] = emit(&mut self.diagnostics, volts);
                    written += 1;
                }
                if written == capacity || delta == 0 {
                    break;
                }
                let interval = output.begin_cycle(self.synth.output_volts());
                self.synth
                    .clock_with_capture(|part, parts, v| output.capture(interval, part, parts, v));
                delta -= 1;
            }
        }
        (written, delta)
    }
}
