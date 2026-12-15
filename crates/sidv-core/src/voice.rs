// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

#![allow(clippy::cast_lossless)]

use super::ChipModel;
use super::envelope::EnvelopeGenerator;
use super::wave::{Syncable, WaveformGenerator};
use crate::circuit::WaveMixer;

/// The waveform output range is 0x000 to 0xfff, so the "zero"
/// level should ideally have been 0x800. In the measured chip, the
/// waveform output "zero" level was found to be 0x380 (i.e. $d41b
/// = 0x38) at 5.94V.
const WAVE_ZERO: i32 = 0x0380;

/// The envelope multiplying D/A converter introduces another DC
/// offset. This is isolated by the following measurements:
///
/// * The "zero" output level of the mixer at full volume is 5.44V.
/// * Routing one voice to the mixer at full volume yields
///   6.75V at maximum voice output (wave = 0xfff, sustain = 0xf)
///   5.94V at "zero" voice output  (wave = any,   sustain = 0x0)
///   5.70V at minimum voice output (wave = 0x000, sustain = 0xf)
/// * The DC offset of one voice is (5.94V - 5.44V) = 0.50V
/// * The dynamic range of one voice is |6.75V - 5.70V| = 1.05V
/// * The DC offset is thus 0.50V/1.05V ~ 1/2 of the dynamic range.
///
/// Note that by removing the DC offset, we get the following ranges for
/// one voice:
///     y > 0: (6.75V - 5.44V) - 0.50V =  0.81V
///     y < 0: (5.70V - 5.44V) - 0.50V = -0.24V
/// The scaling of the voice amplitude is not symmetric about y = 0;
/// this follows from the DC level in the waveform output.
const VOICE_DC: i32 = 0x800 * 0xff;

/// A single SID voice combining waveform and envelope generators.
#[derive(Clone)]
pub struct Voice {
    // Configuration
    chip_model: ChipModel,
    dac_balanced: bool,
    wave_zero: i32,
    voice_dc: i32,
    // Generators
    pub(crate) envelope: EnvelopeGenerator,
    pub(crate) wave: WaveformGenerator,
}

impl Voice {
    /// Create a voice for the given chip model.
    pub fn new(chip_model: ChipModel) -> Self {
        match chip_model {
            ChipModel::Mos6581 => Self {
                chip_model,
                dac_balanced: false,
                wave_zero: WAVE_ZERO,
                voice_dc: VOICE_DC,
                envelope: EnvelopeGenerator::default(),
                wave: WaveformGenerator::new(chip_model),
            },
            ChipModel::Mos8580 => Self {
                // No DC offsets in the MOS8580.
                chip_model,
                dac_balanced: false,
                wave_zero: 0x800,
                voice_dc: 0,
                envelope: EnvelopeGenerator::default(),
                wave: WaveformGenerator::new(chip_model),
            },
        }
    }

    /// Enable or disable DC-balanced multiplying DAC (centers 6581 wave zero
    /// at 0x800 and removes fixed voice DC offset).
    pub(crate) fn set_dac_balanced(&mut self, balanced: bool) {
        self.dac_balanced = balanced;
        if balanced || self.chip_model == ChipModel::Mos8580 {
            self.wave_zero = 0x800;
            self.voice_dc = 0;
        } else {
            self.wave_zero = WAVE_ZERO;
            self.voice_dc = VOICE_DC;
        }
        self.wave.set_zero_code(self.wave_zero as u16);
    }

    /// Switch chip model (DC offsets, waveform tables), keeping all generator state.
    pub(crate) fn set_chip_model(&mut self, chip_model: ChipModel) {
        self.chip_model = chip_model;
        self.wave.set_chip_model(chip_model);
        self.set_dac_balanced(self.dac_balanced);
    }

    /// Update envelope and waveform control registers.
    pub fn set_control(&mut self, value: u8) {
        self.envelope.set_control(value);
        self.wave.set_control(value);
    }

    /// Amplitude modulated waveform output using DAC nonlinearity model.
    /// The waveform and envelope values are looked up in DAC tables to
    /// emulate R-2R ladder imperfections (6581) or linear response (8580).
    #[inline]
    pub fn output_dac(
        &self,
        wav_dac: &[f32],
        env_dac: &[f32],
    ) -> i32 {
        let env = self.envelope.output() as usize;
        // DAC tables are normalized to [0, 1], scale to voice output range
        // Range: approximately [-2048*255, 2047*255] centered around voice_dc
        let wav_analog = self.wave_analog(wav_dac);
        let env_analog = env_dac[env];
        // Scale to 20-bit range and add DC offset
        let output = wav_analog * env_analog * (4096.0 * 256.0);
        output as i32 + self.voice_dc
    }

    /// Analog voice output as libresidfp's filter wants it: `(wave DAC x envelope
    /// DAC, normalized envelope DAC voltage)`, with the wave DAC centred on the chip's zero level.
    pub(crate) fn analog(&self, wav_dac: &[f32], env_dac: &[f32]) -> (f32, f32) {
        let env = self.envelope.output();
        let e = env_dac[usize::from(env)];
        (self.wave_analog(wav_dac) * e, e)
    }

    /// Continuous interpolated live-DAC analog output (smooth Bit Crush).
    #[inline]
    pub(crate) fn analog_blended(
        &self,
        wav_a: &[f32],
        wav_b: &[f32],
        blend: f32,
        env_dac: &[f32],
    ) -> (f32, f32) {
        let env = self.envelope.output();
        let e = env_dac[usize::from(env)];
        let a = self.wave_analog(wav_a);
        let b = self.wave_analog(wav_b);
        ((a + (b - a) * blend) * e, e)
    }

    /// Continuous interpolated live-DAC spline output (smooth Bit Crush).
    #[inline]
    pub(crate) fn output_dac_blended(
        &self,
        wav_a: &[f32],
        wav_b: &[f32],
        blend: f32,
        env_dac: &[f32],
    ) -> i32 {
        let env = self.envelope.output() as usize;
        let a = self.wave_analog(wav_a);
        let b = self.wave_analog(wav_b);
        let wav_analog = a + (b - a) * blend;
        let output = wav_analog * env_dac[env] * (4096.0 * 256.0);
        output as i32 + self.voice_dc
    }

    /// Waveform DAC output relative to the chip's zero level. With the summed
    /// mixer mod, two or more selected waveforms each go through their own DAC
    /// and add up; otherwise the (combined) bus value goes through one DAC.
    #[inline]
    fn wave_analog(&self, wav_dac: &[f32]) -> f32 {
        let wav = self.wave.output() as usize;
        let zero = wav_dac[self.wave_zero as usize];
        if self.wave.mixer() == WaveMixer::Summed {
            let mut parts = [0u16; 4];
            let n = self.wave.components(&mut parts);
            if n > 1 {
                return parts[..n].iter().map(|&p| wav_dac[usize::from(p)] - zero).sum();
            }
        }
        wav_dac[wav] - zero
    }

    /// DAC-modelled output computed from the cached waveform value, without
    /// touching any state (for inspection).
    pub(crate) fn probe_output_dac(&self, wav_dac: &[f32], env_dac: &[f32]) -> i32 {
        let wav = self.wave.cached_output() as usize;
        let env = self.envelope.output() as usize;
        let wav_analog = wav_dac[wav] - wav_dac[self.wave_zero as usize];
        let output = wav_analog * env_dac[env] * (4096.0 * 256.0);
        output as i32 + self.voice_dc
    }

    /// Amplitude modulated 20-bit waveform output (legacy linear model).
    /// Range [-2048*255, 2047*255].
    #[inline]
    pub fn output(&self) -> i32 {
        // Multiply oscillator output with envelope output.
        (self.wave.output() as i32 - self.wave_zero) * self.envelope.output() as i32
            + self.voice_dc
    }

    /// Reset waveform and envelope state.
    pub fn reset(&mut self) {
        self.envelope.reset();
        self.wave.reset();
    }
}

impl Syncable<&'_ Voice> {
    /// See [`Voice::analog`].
    pub fn analog(&self, wav_dac: &[f32], env_dac: &[f32]) -> (f32, f32) {
        self.main.analog(wav_dac, env_dac)
    }

    /// See [`Voice::analog_blended`].
    pub fn analog_blended(
        &self,
        wav_a: &[f32],
        wav_b: &[f32],
        blend: f32,
        env_dac: &[f32],
    ) -> (f32, f32) {
        self.main.analog_blended(wav_a, wav_b, blend, env_dac)
    }

    /// Output mixed waveform*envelope for the main voice with sync applied.
    pub fn output(&self) -> i32 {
        self.main.output()
    }

    /// Output using DAC lookup tables for nonlinearity modeling.
    pub fn output_dac(&self, wav_dac: &[f32], env_dac: &[f32]) -> i32 {
        self.main
            .output_dac(wav_dac, env_dac)
    }

    /// See [`Voice::output_dac_blended`].
    pub fn output_dac_blended(
        &self,
        wav_a: &[f32],
        wav_b: &[f32],
        blend: f32,
        env_dac: &[f32],
    ) -> i32 {
        self.main
            .output_dac_blended(wav_a, wav_b, blend, env_dac)
    }
}

impl<'a> Syncable<&'a Voice> {
    /// Access waveform generators for sync relationships (immutable).
    pub const fn wave(self) -> Syncable<&'a WaveformGenerator> {
        Syncable {
            main: &self.main.wave,
            sync_dest: &self.sync_dest.wave,
            sync_source: &self.sync_source.wave,
        }
    }
}

impl<'a> Syncable<&'a mut Voice> {
    /// Access waveform generators for sync relationships (mutable).
    pub const fn wave(self) -> Syncable<&'a mut WaveformGenerator> {
        Syncable {
            main: &mut self.main.wave,
            sync_dest: &mut self.sync_dest.wave,
            sync_source: &mut self.sync_source.wave,
        }
    }
}
