// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Mikael Lund
// Derived from crabsid (https://github.com/mlund/crabsid, src/audio.rs, commit 87fe93c).
// F11: prepared callback storage and explicit oversized-device-buffer handling.

//! Audio output via cpal. The default device's preferred sample rate and
//! channel layout are used so the player's resampler matches the device exactly.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SampleRate, SizedSample, Stream, StreamConfig};
use std::error::Error;

pub const MAX_DEVICE_FRAMES: usize = 65_536;

/// Prepared host-format conversion storage, also usable by the headless benchmark.
pub struct OutputBuffer {
    mono: Box<[f32]>,
    stereo: Box<[[f32; 2]]>,
    pub rejected_callbacks: u64,
    pub clipped_frames: u64,
    pub nonfinite_frames: u64,
}
impl Default for OutputBuffer {
    fn default() -> Self {
        Self {
            mono: vec![0.0; MAX_DEVICE_FRAMES].into_boxed_slice(),
            stereo: vec![[0.0; 2]; MAX_DEVICE_FRAMES].into_boxed_slice(),
            rejected_callbacks: 0,
            clipped_frames: 0,
            nonfinite_frames: 0,
        }
    }
}
impl OutputBuffer {
    /// Reject malformed/oversized device buffers with silence, without advancing
    /// the instrument. Returns false and counts the rejection; never grows storage.
    pub fn render<T: SizedSample + FromSample<f32>>(
        &mut self,
        output: &mut [T],
        channels: usize,
        fill: &mut impl FnMut(&mut [f32]),
    ) -> bool {
        if channels == 0
            || !output.len().is_multiple_of(channels)
            || output.len() / channels > self.mono.len()
        {
            self.rejected_callbacks += 1;
            output.fill(T::from_sample(0.0));
            return false;
        }
        let mono = &mut self.mono[..output.len() / channels];
        fill(mono);
        for (value, frame) in mono.iter().zip(output.chunks_mut(channels)) {
            let sample = if value.is_finite() {
                if value.abs() > 1.0 { self.clipped_frames=self.clipped_frames.saturating_add(1); }
                value.clamp(-1.0, 1.0)
            } else {
                self.nonfinite_frames=self.nonfinite_frames.saturating_add(1);
                0.0
            };
            frame.fill(T::from_sample(sample));
        }
        true
    }

    /// Render true stereo L/R frames into interleaved device output (`channels >= 1`).
    /// For mono devices (`channels == 1`), downmixes `0.5 * (L + R)`; for 2+
    /// channels, maps `L` to even and `R` to odd channels.
    pub fn render_stereo<T: SizedSample + FromSample<f32>>(
        &mut self,
        output: &mut [T],
        channels: usize,
        fill: &mut impl FnMut(&mut [[f32; 2]]),
    ) -> bool {
        if channels == 0
            || !output.len().is_multiple_of(channels)
            || output.len() / channels > self.stereo.len()
        {
            self.rejected_callbacks += 1;
            output.fill(T::from_sample(0.0));
            return false;
        }
        let stereo = &mut self.stereo[..output.len() / channels];
        fill(stereo);
        let mut clamp_one = |value: f32| -> T {
            let sample = if value.is_finite() {
                if value.abs() > 1.0 {
                    self.clipped_frames = self.clipped_frames.saturating_add(1);
                }
                value.clamp(-1.0, 1.0)
            } else {
                self.nonfinite_frames = self.nonfinite_frames.saturating_add(1);
                0.0
            };
            T::from_sample(sample)
        };
        if channels == 1 {
            for (&[l, r], out) in stereo.iter().zip(output.iter_mut()) {
                *out = clamp_one(0.5 * (l + r));
            }
        } else {
            for (&[l, r], frame) in stereo.iter().zip(output.chunks_mut(channels)) {
                let sl = clamp_one(l);
                let sr = clamp_one(r);
                for (ch, slot) in frame.iter_mut().enumerate() {
                    *slot = if ch % 2 == 0 { sl } else { sr };
                }
            }
        }
        true
    }
}

/// Configuration probed from the default output device, used to construct
/// the player at the right sample rate before the audio stream is started.
pub struct AudioOutput {
    device: cpal::Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    /// Device-native sample rate; pass to `Player::new`.
    pub sample_rate: u32,
}

impl AudioOutput {
    /// Probes the system default output device.
    pub fn probe() -> Result<Self, Box<dyn Error>> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("no default audio output device")?;
        let supported = device.default_output_config()?;
        let sample_rate: SampleRate = supported.sample_rate();
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(format!("unsupported audio.sample_rate: {sample_rate}; expected 8000..192000").into());
        }
        let config = StreamConfig {
            channels: supported.channels(),
            sample_rate,
            // Default lets the platform pick a buffer size it actually supports
            // (CoreAudio in particular dislikes Fixed sizes).
            buffer_size: cpal::BufferSize::Default,
        };
        Ok(Self {
            device,
            config,
            sample_format: supported.sample_format(),
            sample_rate,
        })
    }

    /// Starts the audio stream. The callback fills a mono `&mut [f32]` buffer;
    /// samples are duplicated across channels for the device.
    pub fn start<F>(self, fill: F) -> Result<Stream, Box<dyn Error>>
    where
        F: FnMut(&mut [f32]) + Send + 'static,
    {
        let stream = match self.sample_format {
            SampleFormat::F32 => build_stream::<f32, _>(&self.device, &self.config, fill)?,
            SampleFormat::I16 => build_stream::<i16, _>(&self.device, &self.config, fill)?,
            SampleFormat::U16 => build_stream::<u16, _>(&self.device, &self.config, fill)?,
            other => return Err(format!("unsupported audio sample format: {other:?}").into()),
        };
        stream.play()?;
        Ok(stream)
    }
    /// Starts the audio stream in true stereo L/R mode (`&mut [[f32; 2]]`).
    pub fn start_stereo<F>(self, fill: F) -> Result<Stream, Box<dyn Error>>
    where
        F: FnMut(&mut [[f32; 2]]) + Send + 'static,
    {
        let stream = match self.sample_format {
            SampleFormat::F32 => build_stream_stereo::<f32, _>(&self.device, &self.config, fill)?,
            SampleFormat::I16 => build_stream_stereo::<i16, _>(&self.device, &self.config, fill)?,
            SampleFormat::U16 => build_stream_stereo::<u16, _>(&self.device, &self.config, fill)?,
            other => return Err(format!("unsupported audio sample format: {other:?}").into()),
        };
        stream.play()?;
        Ok(stream)
    }
}

fn build_stream_stereo<T, F>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut fill: F,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
    F: FnMut(&mut [[f32; 2]]) + Send + 'static,
{
    let channels = config.channels as usize;
    let mut buffer = OutputBuffer::default();
    device.build_output_stream(
        config,
        move |output: &mut [T], _: &cpal::OutputCallbackInfo| {
            buffer.render_stereo(output, channels, &mut fill);
        },
        |err| eprintln!("audio stream error: {err}"),
        None,
    )
}

fn build_stream<T, F>(
    device: &cpal::Device,
    config: &StreamConfig,
    mut fill: F,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
    F: FnMut(&mut [f32]) + Send + 'static,
{
    let channels = config.channels as usize;
    let mut buffer = OutputBuffer::default();
    device.build_output_stream(
        config,
        move |output: &mut [T], _: &cpal::OutputCallbackInfo| {
            buffer.render(output, channels, &mut fill);
        },
        |err| eprintln!("audio stream error: {err}"),
        None,
    )
}
