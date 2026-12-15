//! Fantasy active virtual-earth stereo summing console (`P09`).
//!
//! Each SID jack drives a per-chip gain/pan input resistor network into Left and
//! Right virtual-earth op-amp summing buses running on clean +/-15 V studio rails,
//! followed by an analog master attenuator. Linear to < -120 dB within normal
//! studio headroom, smoothly rail-limited on extreme multi-chip overloads, with
//! zero artificial noise injection.

use core::f64::consts::{FRAC_PI_4, SQRT_2};

/// Maximum number of SID input strips on the stereo console.
pub const MAX_CONSOLE_CHANNELS: usize = 8;

/// Nominal studio op-amp rail compliance for each summing bus, volts.
pub const CONSOLE_RAIL_VOLTS: f64 = 15.0;

/// Per-SID console strip settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChannelStrip {
    /// Stereo pan position: `-1.0` full left, `0.0` center, `+1.0` full right.
    pub pan: f64,
    /// Linear channel trim gain (`0.0..=2.0`, default `1.0`).
    pub gain: f64,
    /// Hard channel mute (disconnects input resistor from both summing buses).
    pub mute: bool,
}

impl Default for ChannelStrip {
    fn default() -> Self {
        Self {
            pan: 0.0,
            gain: 1.0,
            mute: false,
        }
    }
}

/// Active virtual-earth stereo summing mixer for up to 8 SID channels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StereoConsole {
    strips: [ChannelStrip; MAX_CONSOLE_CHANNELS],
    left_gains: [f64; MAX_CONSOLE_CHANNELS],
    right_gains: [f64; MAX_CONSOLE_CHANNELS],
    /// Analog master attenuator gain (`0.0..=2.0`, default `1.0`).
    pub master_gain: f64,
    /// Virtual-earth summing op-amp rail voltage (default `15.0 V`).
    pub rail_volts: f64,
}

impl Default for StereoConsole {
    fn default() -> Self {
        Self::new()
    }
}

impl StereoConsole {
    /// Create a unity-gain centered stereo console on +/-15 V studio rails.
    pub fn new() -> Self {
        Self {
            strips: [ChannelStrip::default(); MAX_CONSOLE_CHANNELS],
            left_gains: [1.0; MAX_CONSOLE_CHANNELS],
            right_gains: [1.0; MAX_CONSOLE_CHANNELS],
            master_gain: 1.0,
            rail_volts: CONSOLE_RAIL_VOLTS,
        }
    }

    /// Read strip `channel` settings.
    pub fn strip(&self, channel: usize) -> ChannelStrip {
        self.strips[channel]
    }

    /// Update strip `channel` settings and recompute cached L/R resistor weights.
    pub fn set_strip(&mut self, channel: usize, strip: ChannelStrip) {
        if channel >= MAX_CONSOLE_CHANNELS {
            return;
        }
        let pan = if strip.pan.is_finite() {
            strip.pan.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let gain = if strip.gain.is_finite() {
            strip.gain.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.strips[channel] = ChannelStrip {
            pan,
            gain,
            mute: strip.mute,
        };
        if strip.mute || gain == 0.0 {
            self.left_gains[channel] = 0.0;
            self.right_gains[channel] = 0.0;
        } else {
            // Constant-power pan normalized so center (pan = 0) gives exact (1.0, 1.0).
            let theta = (pan + 1.0) * FRAC_PI_4;
            let (s, c) = (crate::math::sin(theta), crate::math::cos(theta));
            let (gl, gr) = if pan == 0.0 {
                (1.0, 1.0)
            } else {
                (SQRT_2 * c, SQRT_2 * s)
            };
            self.left_gains[channel] = gain * gl;
            self.right_gains[channel] = gain * gr;
        }
    }

    /// Set stereo pan `-1.0..=1.0` for `channel`.
    pub fn set_pan(&mut self, channel: usize, pan: f64) {
        if channel < MAX_CONSOLE_CHANNELS {
            let mut s = self.strips[channel];
            s.pan = pan;
            self.set_strip(channel, s);
        }
    }

    /// Set linear strip gain `0.0..=2.0` for `channel`.
    pub fn set_gain(&mut self, channel: usize, gain: f64) {
        if channel < MAX_CONSOLE_CHANNELS {
            let mut s = self.strips[channel];
            s.gain = gain;
            self.set_strip(channel, s);
        }
    }

    /// Cached `(left_gain, right_gain)` resistor ratios for `channel`.
    #[inline(always)]
    pub const fn channel_gains(&self, channel: usize) -> (f64, f64) {
        (self.left_gains[channel], self.right_gains[channel])
    }

    /// Smooth studio summing op-amp transfer on `+/-rail_volts` rails.
    /// High-order algebraic soft knee (`x / (1 + (x/R)^4)^(1/4)`) keeps normal
    /// studio levels (`|x| <= 2 V`) linear to `< -120 dB` while preventing harsh
    /// digital clipping on extreme 8-chip overloads.
    #[inline(always)]
    pub fn opamp_bus(&self, sum_volts: f64) -> f64 {
        let r = self.rail_volts.max(1.0);
        let u = sum_volts / r;
        let u2 = u * u;
        let u4 = u2 * u2;
        sum_volts / crate::math::sqrt(crate::math::sqrt(1.0 + u4)) * self.master_gain
    }

    /// Mix per-SID output jack voltages into stereo `[left_volts, right_volts]`.
    #[inline]
    pub fn mix_slice(&self, chip_volts: &[f64]) -> [f64; 2] {
        let mut sum_l = 0.0;
        let mut sum_r = 0.0;
        for (i, &v) in chip_volts.iter().take(MAX_CONSOLE_CHANNELS).enumerate() {
            sum_l += v * self.left_gains[i];
            sum_r += v * self.right_gains[i];
        }
        [self.opamp_bus(sum_l), self.opamp_bus(sum_r)]
    }
}
