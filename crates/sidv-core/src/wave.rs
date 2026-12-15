// This file is part of resid-rs.
// Copyright (c) 2017-2019 Sebastian Jastrzebski <sebby2k@gmail.com>. All rights reserved.
// Portions (c) 2004 Dag Lem <resid@nimrod.no>
// Waveform phases ported from libresidfp c1791383 (GPL-2.0-or-later):
// Copyright 2011-2025 Leandro Nini, 2007-2010 Antti Lankila,
// 2004,2010 Dag Lem. Source hashes and license: docs/reference/waveform/.
// Licensed under the GPLv3. See LICENSE file in the project root for full license text.

#![allow(clippy::cast_lossless)]

use crate::circuit::WaveMixer;

use bit_field::BitField;

use super::ChipModel;
use super::combined;
use alloc::sync::Arc;

const ACC_MASK: u32 = 0x00ff_ffff;
const ACC_BIT19_MASK: u32 = 0x0008_0000;
const ACC_MSB_MASK: u32 = 0x0080_0000;
const SHIFT_MASK: u32 = 0x007f_ffff;
// Pinned libresidfp c1791383: register shifts right, feedback enters bit 22.
// The chip's reset-release shift turns all ones into this initial state.
const SHIFT_REGISTER_RESET: u32 = 0x003f_ffff;
const SHIFT_OUTPUT_MASK: u32 =
    (1 << 2) | (1 << 4) | (1 << 8) | (1 << 11) | (1 << 13) | (1 << 17) | (1 << 20) | (1 << 22);
const OUTPUT_MASK: u16 = 0x0fff;

// Floating DAC output TTL constants.
// When no waveform is selected, the DAC input floats and the last output
// value is held by parasitic capacitance, then slowly fades to zero.
// Default profiles follow upstream's warm 6581R3 and 8580R5 counters.
// Times vary with temperature and chip, these represent typical behavior.
// VICE #290 discusses variability. Upstream's #1128 link concerns ADSR,
// not a floating-output measurement; see the provenance notes.
const FLOATING_OUTPUT_TTL_6581: u32 = 54000; // initial hold, chip cycles
const FLOATING_OUTPUT_FADE_6581: u32 = 1400; // interval between fade steps
const FLOATING_OUTPUT_TTL_8580: u32 = 800000; // initial hold, chip cycles
const FLOATING_OUTPUT_FADE_8580: u32 = 50000; // interval between fade steps
// Typical warm 6581R3 / 8580R5 counters, not universal leakage constants.
const SHIFT_RESET_6581: u32 = 50_000;
const SHIFT_FADE_6581: u32 = 15_000;
const SHIFT_RESET_8580: u32 = 986_000;
const SHIFT_FADE_8580: u32 = 314_300;

/// How the shared 12-bit waveform bus and noise SRAM decay when floating or under TEST.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BusLeakage {
    /// Authentic chip-cycle counters (libresidfp 6581R3 / 8580R5).
    #[default]
    VintageCycles,
    /// Physical-time RC discharge in real seconds (invariant under live clock bend).
    PhysicalTime,
    /// Fantasy actively-latched CMOS bus: drives cleanly to the DAC zero point when
    /// no waveform is active (no floating bit-rot or DC thump) and holds SRAM cleanly
    /// during TEST without leakage noise.
    ZeroDrift,
}

/// Latched waveform-phase state used by the SID's in-memory state interface.
/// Register values, accumulator and LFSR are carried separately by `Sid::DigitalState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WavePipeline {
    /// Noise SRAM latch at phase one.
    pub shift_latch: u32,
    /// Cycles remaining in the bit-19 shift pipeline.
    pub shift_pipeline: u8,
    /// TEST/reset level sampled for the feedback XOR.
    pub test_or_reset: bool,
    /// Accumulator MSB rising flag after bus pulldown.
    pub msb_rising: bool,
    /// Current physical waveform bus output.
    pub waveform_output: u16,
    /// Independent waveform DAC inputs, for the Summed wiring mod.
    pub components: [u16; 4],
    /// 8580 tri/saw phase latch.
    pub tri_saw_pipeline: u16,
    /// Latched OSC3 value, including the 8580 delay.
    pub osc3: u16,
    /// Delayed pulse comparator output.
    pub pulse_output: u16,
    /// Noise output bus, including phase-one bus drive.
    pub noise_output: u16,
    /// Cycles remaining until the next TEST-driven SRAM fade step.
    pub shift_register_reset: u32,
    /// Cycles remaining until the next floating bus fade step.
    pub floating_output_ttl: u32,
}

/// SID voice waveform generator and noise LFSR.
///
/// Uses a 24-bit accumulator incremented by FREQ each cycle. TEST bit clears
/// the accumulator. Noise comes from a 23-bit shift register clocked by
/// accumulator bit 19.
#[derive(Clone)]
pub struct WaveformGenerator {
    // Configuration
    chip_model: ChipModel,
    frequency: u16,
    pulse_width: u16,
    // Control
    waveform: u8,
    ring: bool,
    sync: bool,
    test: bool,
    // Runtime State
    /// Oscillator accumulator (24-bit).
    pub acc: u32,
    /// Noise shift register (23-bit).
    pub shift: u32,
    /// Latched shift register value during pipeline phase 1
    shift_latch: u32,
    /// Pipeline state: 2=detect, 1=phase1 (latch), 0=phase2 (shift)
    shift_pipeline: u8,
    /// Latched test bit for noise XOR in shift phase 2
    test_or_reset: bool,
    msb_rising: bool,
    /// Waveform phase runs exactly once per cycle; all inspection is read-only.
    waveform_output: u16,
    components: [u16; 4],
    tri_saw_pipeline: u16,
    osc3: u16,
    pulse_output: u16,
    noise_output: u16,
    shift_register_reset: u32,
    /// Time-to-live counter for floating DAC output fade
    floating_output_ttl: u32,
    /// Physical-time leakage model and elapsed-second timers (used when
    /// `leakage == BusLeakage::PhysicalTime`).
    leakage: BusLeakage,
    floating_timer_s: f64,
    shift_timer_s: f64,
    cycle_seconds: f64,
    zero_code: u16,
    // Static Data
    /// Combined-waveform pull-down tables of the chip model.
    combined: Arc<combined::Tables>,
    /// Waveform-to-DAC wiring (MSB pull-down, summed DACs).
    mixer: WaveMixer,
}

/// Wrapper carrying a voice with its sync source/destination references.
pub struct Syncable<T> {
    /// Primary item being observed/clocked.
    pub main: T,
    /// Source that can sync-reset `main`.
    pub sync_source: T,
    /// Destination that can be reset by `main`.
    pub sync_dest: T,
}

// Transitions measured by the VICE noise-writeback tests. Kept explicit rather
// than reduced to a universal AND: the first/second shift phases differ.
fn phase2_writeback(old: u8, new: u8, model: ChipModel) -> bool {
    old > 8
        && new >= 8
        && (new != 8 || old == 15)
        && !(model == ChipModel::Mos6581 && matches!((old & 3, new & 3), (1, 2) | (2, 1)))
        && old != 12
        && new != 12
}

fn noise_writeback(output: u16) -> u32 {
    let value = u32::from(output);
    ((value & (1 << 11)) >> 9)
        | ((value & (1 << 10)) >> 6)
        | ((value & (1 << 9)) >> 1)
        | ((value & (1 << 8)) << 3)
        | ((value & (1 << 7)) << 6)
        | ((value & (1 << 6)) << 11)
        | ((value & (1 << 5)) << 15)
        | ((value & (1 << 4)) << 18)
}

impl WaveformGenerator {
    /// Create a waveform generator for the specified chip model.
    pub fn new(chip_model: ChipModel) -> Self {
        let mut waveform = Self {
            chip_model,
            frequency: 0,
            pulse_width: 0,
            waveform: 0,
            ring: false,
            sync: false,
            test: false,
            acc: 0,
            shift: 0,
            shift_latch: 0,
            shift_pipeline: 0,
            test_or_reset: false,
            msb_rising: false,
            waveform_output: 0,
            components: [0; 4],
            tri_saw_pipeline: 0,
            osc3: 0,
            pulse_output: 0xfff,
            noise_output: 0,
            shift_register_reset: 0,
            floating_output_ttl: 0,
            leakage: BusLeakage::VintageCycles,
            floating_timer_s: 0.0,
            shift_timer_s: 0.0,
            cycle_seconds: 1e-6,
            zero_code: match chip_model {
                ChipModel::Mos6581 => 0x380,
                ChipModel::Mos8580 => 0x800,
            },
            combined: combined::tables(chip_model),
            mixer: WaveMixer::Stock,
        };
        waveform.reset();
        waveform
    }

    /// Configure waveform bus leakage / latch circuit behavior.
    pub(crate) fn set_leakage(&mut self, leakage: BusLeakage) {
        self.leakage = leakage;
        if matches!(leakage, BusLeakage::ZeroDrift) && self.waveform == 0 {
            self.waveform_output = self.zero_code;
            self.osc3 = self.zero_code;
        }
    }

    /// Update the physical duration (seconds) of one digital oscillator cycle.
    pub(crate) fn set_cycle_seconds(&mut self, seconds: f64) {
        if seconds.is_finite() && seconds > 0.0 {
            self.cycle_seconds = seconds;
        }
    }

    /// Set the 12-bit DAC zero code used by `BusLeakage::ZeroDrift`.
    pub(crate) fn set_zero_code(&mut self, code: u16) {
        self.zero_code = code & OUTPUT_MASK;
        if matches!(self.leakage, BusLeakage::ZeroDrift) && self.waveform == 0 {
            self.waveform_output = self.zero_code;
            self.osc3 = self.zero_code;
        }
    }

    /// Switch chip model (combined-waveform tables, floating-output timing),
    /// keeping all oscillator state.
    pub(crate) fn set_chip_model(&mut self, chip_model: ChipModel) {
        let fresh = Self::new(chip_model);
        self.chip_model = chip_model;
        self.combined = fresh.combined;
        self.zero_code = fresh.zero_code;
    }

    /// Last computed 12-bit waveform output (read-only; does not recompute).
    pub(crate) fn cached_output(&self) -> u16 {
        self.waveform_output
    }

    /// Current pulse width register value (12-bit).
    pub(crate) const fn get_pulse_width(&self) -> u16 {
        self.pulse_width
    }

    /// Current accumulator value (24-bit).
    pub const fn get_acc(&self) -> u32 {
        self.acc
    }

    /// Current control register value (waveform/sync/ring/test bits).
    pub fn get_control(&self) -> u8 {
        let mut value = 0u8;
        value.set_bit(1, self.sync);
        value.set_bit(2, self.ring);
        value.set_bit(3, self.test);
        value | (self.waveform << 4)
    }

    /// Current oscillator frequency.
    pub const fn get_frequency(&self) -> u16 {
        self.frequency
    }

    /// High byte of oscillator frequency.
    pub const fn get_frequency_hi(&self) -> u8 {
        (self.frequency >> 8) as u8
    }

    /// Low byte of oscillator frequency.
    pub const fn get_frequency_lo(&self) -> u8 {
        (self.frequency & 0x00ff) as u8
    }

    /// High byte of pulse width.
    pub const fn get_pulse_width_hi(&self) -> u8 {
        (self.pulse_width >> 8) as u8
    }

    /// Low byte of pulse width.
    pub const fn get_pulse_width_lo(&self) -> u8 {
        (self.pulse_width & 0x00ff) as u8
    }

    /// Current noise shift register contents.
    pub const fn get_shift(&self) -> u32 {
        self.shift
    }

    /// Returns true if sync is enabled.
    pub const fn get_sync(&self) -> bool {
        self.sync
    }

    /// Returns true if the accumulator MSB is rising this cycle.
    pub const fn is_msb_rising(&self) -> bool {
        self.msb_rising
    }

    /// Set accumulator to an absolute value (used when restoring state).
    /// Set accumulator to an absolute value (used when restoring state).
    pub const fn set_acc(&mut self, value: u32) {
        self.acc = value;
    }

    /// Update control register bits (waveform, sync, ring, test).
    /// Update control register bits (waveform, sync, ring, test).
    pub fn set_control(&mut self, value: u8) {
        let waveform_prev = self.waveform;
        self.waveform = (value >> 4) & 0x0f;
        self.sync = value.get_bit(1);
        self.ring = value.get_bit(2);
        let test = value.get_bit(3);
        let test_prev = self.test;

        // Track waveform changes for floating DAC behavior
        if self.waveform != waveform_prev && self.waveform == 0 {
            match self.leakage {
                BusLeakage::VintageCycles => {
                    self.floating_output_ttl = match self.chip_model {
                        ChipModel::Mos6581 => FLOATING_OUTPUT_TTL_6581,
                        ChipModel::Mos8580 => FLOATING_OUTPUT_TTL_8580,
                    };
                }
                BusLeakage::PhysicalTime => {
                    self.floating_timer_s = match self.chip_model {
                        ChipModel::Mos6581 => f64::from(FLOATING_OUTPUT_TTL_6581) * 1e-6,
                        ChipModel::Mos8580 => f64::from(FLOATING_OUTPUT_TTL_8580) * 1e-6,
                    };
                }
                BusLeakage::ZeroDrift => {
                    self.floating_output_ttl = 0;
                    self.floating_timer_s = 0.0;
                    self.waveform_output = self.zero_code;
                    self.osc3 = self.zero_code;
                }
            }
        }

        if test != test_prev {
            if test {
                self.acc = 0;
                self.msb_rising = false;
                self.shift_pipeline = 0;
                self.shift_latch = self.shift;
                match self.leakage {
                    BusLeakage::VintageCycles => {
                        self.shift_register_reset = match self.chip_model {
                            ChipModel::Mos6581 => SHIFT_RESET_6581,
                            ChipModel::Mos8580 => SHIFT_RESET_8580,
                        };
                    }
                    BusLeakage::PhysicalTime => {
                        self.shift_timer_s = match self.chip_model {
                            ChipModel::Mos6581 => f64::from(SHIFT_RESET_6581) * 1e-6,
                            ChipModel::Mos8580 => f64::from(SHIFT_RESET_8580) * 1e-6,
                        };
                    }
                    BusLeakage::ZeroDrift => {
                        self.shift_register_reset = 0;
                        self.shift_timer_s = 0.0;
                    }
                }
            } else {
                self.shift_phase2(waveform_prev, self.waveform);
            }
        }
        self.test = test;
    }

    /// Set high byte of oscillator frequency.
    /// Set high byte of oscillator frequency.
    pub const fn set_frequency_hi(&mut self, value: u8) {
        let result = (((value as u16) << 8) & 0xff00) | (self.frequency & 0x00ff);
        self.frequency = result;
    }

    /// Set low byte of oscillator frequency.
    pub const fn set_frequency_lo(&mut self, value: u8) {
        let result = (self.frequency & 0xff00) | ((value as u16) & 0x00ff);
        self.frequency = result;
    }

    /// Set high byte of pulse width (12-bit value).
    pub const fn set_pulse_width_hi(&mut self, value: u8) {
        let result = (((value as u16) << 8) & 0x0f00) | (self.pulse_width & 0x00ff);
        self.pulse_width = result;
    }

    /// Set low byte of pulse width (12-bit value).
    pub const fn set_pulse_width_lo(&mut self, value: u8) {
        let result = (self.pulse_width & 0x0f00) | ((value as u16) & 0x00ff);
        self.pulse_width = result;
    }

    /// Enable/disable hard sync.
    pub const fn set_sync(&mut self, value: bool) {
        self.sync = value;
    }

    /// Enable/disable ring modulation.
    pub const fn set_ring(&mut self, value: bool) {
        self.ring = value;
    }

    /// Change TEST through the same control-register transition as a chip write.
    pub fn set_test(&mut self, value: bool) {
        let control = (self.get_control() & !0x08) | (u8::from(value) << 3);
        self.set_control(control);
    }

    /// Clock one standalone generator with a low ring source.
    /// A SID clocks all accumulators before latching waveform outputs.
    pub fn clock(&mut self) {
        self.clock_accumulator();
        self.clock_output(0);
    }

    /// Clock one generator using an already-clocked ring source accumulator.
    pub fn clock_with_source(&mut self, source: &Self) {
        self.clock_accumulator();
        self.clock_output(source.acc);
    }

    pub(crate) fn clock_accumulator(&mut self) {
        if self.test {
            match self.leakage {
                BusLeakage::VintageCycles => {
                    if self.shift_register_reset > 0 {
                        self.shift_register_reset -= 1;
                        if self.shift_register_reset == 0 {
                            self.shift |= (self.shift >> 1) | 0x400000;
                            if self.shift != SHIFT_MASK {
                                self.shift_register_reset = match self.chip_model {
                                    ChipModel::Mos6581 => SHIFT_FADE_6581,
                                    ChipModel::Mos8580 => SHIFT_FADE_8580,
                                };
                            }
                            self.shift_latch = self.shift;
                            self.refresh_noise();
                        }
                    }
                }
                BusLeakage::PhysicalTime => {
                    if self.shift_timer_s > 0.0 {
                        self.shift_timer_s -= self.cycle_seconds;
                        let fade_s = match self.chip_model {
                            ChipModel::Mos6581 => f64::from(SHIFT_FADE_6581) * 1e-6,
                            ChipModel::Mos8580 => f64::from(SHIFT_FADE_8580) * 1e-6,
                        };
                        while self.shift_timer_s <= 0.0 && self.shift != SHIFT_MASK {
                            self.shift |= (self.shift >> 1) | 0x400000;
                            self.shift_latch = self.shift;
                            self.refresh_noise();
                            if self.shift == SHIFT_MASK {
                                self.shift_timer_s = 0.0;
                                break;
                            }
                            self.shift_timer_s += fade_s;
                        }
                    }
                }
                BusLeakage::ZeroDrift => {}
            }
            self.test_or_reset = true;
            self.pulse_output = OUTPUT_MASK;
        } else {
            let previous = self.acc;
            self.acc = (self.acc + u32::from(self.frequency)) & ACC_MASK;
            let rising = !previous & self.acc;
            self.msb_rising = rising & ACC_MSB_MASK != 0;
            if rising & ACC_BIT19_MASK != 0 {
                self.shift_pipeline = 2;
            } else if self.shift_pipeline != 0 {
                self.shift_pipeline -= 1;
                if self.shift_pipeline == 0 {
                    self.shift_phase2(self.waveform, self.waveform);
                } else {
                    self.test_or_reset = false;
                    self.shift_latch = self.shift;
                }
            }
        }
    }

    /// Complete the waveform phase once, before filter/DAC reads. Reads never
    /// perform writeback, pulse comparison, fading or readback-pipeline updates.
    pub(crate) fn clock_output(&mut self, source_acc: u32) {
        let saw = (self.acc >> 12) as u16;
        let triangle_acc = if self.ring && self.waveform & 2 == 0 {
            self.acc ^ (!source_acc & ACC_MSB_MASK)
        } else {
            self.acc
        };
        let triangle = if triangle_acc & ACC_MSB_MASK != 0 {
            !self.acc
        } else {
            self.acc
        };
        let triangle = ((triangle >> 11) as u16) & 0xffe;
        self.components = [triangle, saw, self.pulse_output, self.noise_output];
        if self.waveform != 0 {
            let base = match self.waveform & 3 {
                1 => triangle,
                2 => saw,
                3 => saw & (saw << 1) & OUTPUT_MASK,
                _ => OUTPUT_MASK,
            };
            self.waveform_output = self.combined_bus(base);
            self.osc3 = if self.chip_model == ChipModel::Mos8580 && self.waveform & 3 != 0 {
                let delayed = self.combined_bus(self.tri_saw_pipeline);
                self.tri_saw_pipeline = base;
                delayed
            } else {
                self.waveform_output
            };
            self.apply_msb_pulldown();
            // Summed wiring gives each source its own DAC, isolating the analog
            // combining bus from oscillator/noise feedback. OSC3 stays diagnostic.
            if self.waveform > 8 && self.mixer != WaveMixer::Summed {
                if self.shift_pipeline != 1 && !self.test {
                    self.shift &= !SHIFT_OUTPUT_MASK | noise_writeback(self.waveform_output);
                    self.noise_output &= self.waveform_output;
                } else {
                    self.noise_output = self.waveform_output;
                }
            }
        } else {
            match self.leakage {
                BusLeakage::VintageCycles => {
                    if self.floating_output_ttl > 0 {
                        self.floating_output_ttl -= 1;
                        if self.floating_output_ttl == 0 {
                            self.waveform_output &= self.waveform_output >> 1;
                            self.osc3 = self.waveform_output;
                            if self.waveform_output != 0 {
                                self.floating_output_ttl = match self.chip_model {
                                    ChipModel::Mos6581 => FLOATING_OUTPUT_FADE_6581,
                                    ChipModel::Mos8580 => FLOATING_OUTPUT_FADE_8580,
                                };
                            }
                        }
                    }
                }
                BusLeakage::PhysicalTime => {
                    if self.floating_timer_s > 0.0 {
                        self.floating_timer_s -= self.cycle_seconds;
                        let fade_s = match self.chip_model {
                            ChipModel::Mos6581 => f64::from(FLOATING_OUTPUT_FADE_6581) * 1e-6,
                            ChipModel::Mos8580 => f64::from(FLOATING_OUTPUT_FADE_8580) * 1e-6,
                        };
                        while self.floating_timer_s <= 0.0 && self.waveform_output != 0 {
                            self.waveform_output &= self.waveform_output >> 1;
                            self.osc3 = self.waveform_output;
                            if self.waveform_output == 0 {
                                self.floating_timer_s = 0.0;
                                break;
                            }
                            self.floating_timer_s += fade_s;
                        }
                    }
                }
                BusLeakage::ZeroDrift => {
                    self.waveform_output = self.zero_code;
                    self.osc3 = self.zero_code;
                }
            }
        }
        self.pulse_output = if self.acc >> 12 >= u32::from(self.pulse_width) {
            OUTPUT_MASK
        } else {
            0
        };
    }

    fn combined_bus(&self, base: u16) -> u16 {
        let pulse = if self.waveform & 4 != 0 {
            self.pulse_output
        } else {
            OUTPUT_MASK
        };
        let noise = if self.waveform & 8 != 0 {
            self.noise_output
        } else {
            OUTPUT_MASK
        };
        let bus = base & pulse & noise;
        match combined::table_index(self.waveform) {
            Some(table) => self.combined[table][usize::from(bus)],
            None => bus,
        }
    }

    fn shift_phase2(&mut self, old: u8, new: u8) {
        if self.mixer != WaveMixer::Summed && phase2_writeback(old, new, self.chip_model) {
            self.shift_latch =
                (self.shift & !SHIFT_OUTPUT_MASK) | noise_writeback(self.waveform_output);
        }
        let bit0 =
            ((u32::from(self.test_or_reset) | self.shift_latch) ^ (self.shift_latch >> 5)) & 1;
        self.shift = (self.shift_latch >> 1) | (bit0 << 22);
        self.refresh_noise();
    }

    fn refresh_noise(&mut self) {
        self.noise_output = (((self.shift & (1 << 2)) << 9)
            | ((self.shift & (1 << 4)) << 6)
            | ((self.shift & (1 << 8)) << 1)
            | ((self.shift & (1 << 11)) >> 3)
            | ((self.shift & (1 << 13)) >> 6)
            | ((self.shift & (1 << 17)) >> 11)
            | ((self.shift & (1 << 20)) >> 15)
            | ((self.shift & (1 << 22)) >> 18)) as u16;
    }

    /// Advance by actual scalar cycles, preserving output and noise pipelines.
    pub fn clock_delta(&mut self, delta: u32) {
        for _ in 0..delta {
            self.clock();
        }
    }

    /// Last physical 12-bit DAC input; inspection never advances the waveform.
    pub const fn output(&self) -> u16 {
        self.waveform_output
    }

    /// Latched OSC3 byte; includes the 8580 tri/saw delay.
    pub const fn read_osc(&self) -> u8 {
        (self.osc3 >> 4) as u8
    }

    /// Copy all cycle-phase latches without advancing the generator.
    pub const fn pipeline_state(&self) -> WavePipeline {
        WavePipeline {
            shift_latch: self.shift_latch,
            shift_pipeline: self.shift_pipeline,
            test_or_reset: self.test_or_reset,
            msb_rising: self.msb_rising,
            waveform_output: self.waveform_output,
            components: self.components,
            tri_saw_pipeline: self.tri_saw_pipeline,
            osc3: self.osc3,
            pulse_output: self.pulse_output,
            noise_output: self.noise_output,
            shift_register_reset: self.shift_register_reset,
            floating_output_ttl: self.floating_output_ttl,
        }
    }

    /// Restore latches captured alongside this generator's registers/accumulator.
    pub(crate) fn restore_pipeline(&mut self, state: WavePipeline) {
        self.shift_latch = state.shift_latch;
        self.shift_pipeline = state.shift_pipeline;
        self.test_or_reset = state.test_or_reset;
        self.msb_rising = state.msb_rising;
        self.waveform_output = state.waveform_output;
        self.components = state.components;
        self.tri_saw_pipeline = state.tri_saw_pipeline;
        self.osc3 = state.osc3;
        self.pulse_output = state.pulse_output;
        self.noise_output = state.noise_output;
        self.shift_register_reset = state.shift_register_reset;
        self.floating_output_ttl = state.floating_output_ttl;
    }

    /// Reset oscillator state to power-on defaults.
    /// Reset oscillator state and floating DAC TTL.
    /// Reset oscillator state and floating DAC TTL.
    pub fn reset(&mut self) {
        self.frequency = 0;
        self.pulse_width = 0;
        self.waveform = 0; // NOTE this is not in orig resid
        self.ring = false;
        self.sync = false;
        self.test = false;
        self.acc = 0;
        self.shift = SHIFT_REGISTER_RESET;
        self.shift_latch = SHIFT_MASK;
        self.shift_pipeline = 0;
        self.test_or_reset = true;
        self.msb_rising = false;
        self.waveform_output = 0;
        self.components = [0; 4];
        self.tri_saw_pipeline = 0;
        self.osc3 = 0;
        self.pulse_output = OUTPUT_MASK;
        self.shift_register_reset = 0;
        self.shift_timer_s = 0.0;
        self.refresh_noise();
        self.floating_output_ttl = 0;
        self.floating_timer_s = 0.0;
        if matches!(self.leakage, BusLeakage::ZeroDrift) {
            self.waveform_output = self.zero_code;
            self.osc3 = self.zero_code;
        }
    }

    /// Set the waveform-to-DAC wiring.
    pub(crate) fn set_mixer(&mut self, mixer: WaveMixer) {
        self.mixer = mixer;
    }

    /// The waveform-to-DAC wiring.
    pub(crate) const fn mixer(&self) -> WaveMixer {
        self.mixer
    }

    /// Whether this cycle's output can pull the accumulator MSB down: a 6581 with
    /// the saw selected (wired to the accumulator), unless the mixer isolates it.
    const fn msb_pulldown(&self) -> bool {
        matches!(self.chip_model, ChipModel::Mos6581)
            && self.waveform & 0x2 != 0
            && match self.mixer {
                WaveMixer::Stock => true,
                WaveMixer::StrongPs => self.waveform != 0x6,
                WaveMixer::Summed => false,
            }
    }

    /// After this cycle's output was computed (libresidfp
    /// `WaveformGenerator::output`): a saw combination whose output bit 11 is low
    /// drags the accumulator MSB low.
    #[inline]
    pub(crate) fn apply_msb_pulldown(&mut self) {
        if self.msb_pulldown() && self.waveform_output & 0x800 == 0 {
            self.msb_rising = false;
            self.acc &= 0x7f_ffff;
        }
    }

    /// The selected waveforms' individual outputs (tri, saw, pulse, noise order),
    /// for [`WaveMixer::Summed`]; returns how many are set.
    pub(crate) fn components(&self, out: &mut [u16; 4]) -> usize {
        let mut n = 0;
        for (bit, value) in self.components.iter().enumerate() {
            if self.waveform & (1 << bit) != 0 {
                out[n] = *value;
                n += 1;
            }
        }
        n
    }
}

impl Syncable<&'_ WaveformGenerator> {
    /// Read combined OSC3 register value (MSB of accumulator).
    pub fn read_osc(&self) -> u8 {
        self.main.read_osc()
    }
}

impl Syncable<&'_ mut WaveformGenerator> {
    /// Synchronize oscillators.
    /// This must be done after all the oscillators have been clock()'ed since the
    /// oscillators operate in parallel.
    /// Note that the oscillators must be clocked exactly on the cycle when the
    /// MSB is set high for hard sync to operate correctly. See SID::clock().
    #[inline]
    pub const fn synchronize(&mut self) {
        // A special case occurs when a sync source is synced itself on the same
        // cycle as when its MSB is set high. In this case the destination will
        // not be synced. This has been verified by sampling OSC3.
        if self.main.is_msb_rising()
            && self.sync_dest.sync
            && !(self.main.sync && self.sync_source.is_msb_rising())
        {
            self.sync_dest.set_acc(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_wave() -> WaveformGenerator {
        let mut wave = WaveformGenerator::new(ChipModel::Mos6581);
        wave.reset();
        wave
    }

    fn clock_n(wave: &mut WaveformGenerator, n: u32) {
        for _ in 0..n {
            wave.clock();
        }
    }

    #[test]
    fn shift_register_init_value() {
        let wave = new_wave();
        assert_eq!(wave.get_shift(), 0x003f_ffff);
    }

    #[test]
    fn noise_output() {
        let mut wave = new_wave();
        wave.shift = 0x35555f;
        wave.set_control(0x80);
        wave.clock();
        assert!(wave.output() > 0, "Noise should produce non-zero output");
    }

    #[test]
    fn short_test_holds_register_then_completes_a_real_shift() {
        let mut wave = new_wave();
        wave.set_frequency_lo(0xff);
        wave.set_frequency_hi(0xff);
        clock_n(&mut wave, 1000);

        let previous = wave.get_shift();
        wave.set_control(0x08);
        wave.clock();
        assert_eq!(wave.get_shift(), previous);

        wave.set_control(0x00);
        wave.clock();
        assert_ne!(wave.get_shift(), SHIFT_REGISTER_RESET);
    }

    #[test]
    fn test_bit_clears_accumulator() {
        let mut wave = new_wave();
        wave.set_frequency_lo(0xff);
        wave.set_frequency_hi(0xff);
        clock_n(&mut wave, 100);

        assert!(wave.get_acc() != 0);

        wave.set_control(0x08);
        assert_eq!(wave.get_acc(), 0);
    }

    #[test]
    fn accumulator_increment() {
        let mut wave = new_wave();
        wave.set_frequency_lo(0x01);
        wave.set_frequency_hi(0x00);

        wave.clock();
        assert_eq!(wave.get_acc(), 1);
        wave.clock();
        assert_eq!(wave.get_acc(), 2);

        wave.set_frequency_lo(0x00);
        wave.set_frequency_hi(0x01);
        let before = wave.get_acc();
        wave.clock();
        assert_eq!(wave.get_acc(), before + 256);
    }

    #[test]
    fn accumulator_wrap() {
        let mut wave = new_wave();
        wave.set_acc(0x00ff_fffe);
        wave.set_frequency_lo(0x10);
        wave.clock();
        assert_eq!(wave.get_acc() & 0x00ff_ffff, 0x00_000e);
    }

    #[test]
    fn shift_register_clock_on_bit19() {
        let mut wave = new_wave();
        let initial = wave.get_shift();

        wave.set_acc(0x0007_fff0);
        wave.set_frequency_lo(0x20);
        wave.clock();

        assert_eq!(
            wave.get_shift(),
            initial,
            "LFSR should not shift immediately"
        );

        wave.clock();
        assert_eq!(
            wave.get_shift(),
            initial,
            "LFSR should not shift yet (pipeline phase 1)"
        );

        wave.clock();
        assert_ne!(
            wave.get_shift(),
            initial,
            "LFSR should clock after 2-cycle pipeline delay"
        );
    }

    #[test]
    fn sync_bit() {
        let mut wave = new_wave();
        assert!(!wave.get_sync());
        wave.set_control(0x02);
        assert!(wave.get_sync());
        wave.set_control(0x00);
        assert!(!wave.get_sync());
    }

    #[test]
    fn msb_rising() {
        let mut wave = new_wave();
        wave.set_acc(0x007f_fff0);
        wave.set_frequency_lo(0x20);
        wave.clock();
        assert!(wave.is_msb_rising(), "Should detect bit 23 transition 0->1");
        wave.clock();
        assert!(!wave.is_msb_rising(), "Flag clears after one cycle");
    }

    macro_rules! test_waveform {
        ($name:ident, $waveform:expr, $check:expr) => {
            #[test]
            fn $name() {
                let mut wave = new_wave();
                wave.set_frequency_hi(0x10);
                wave.set_pulse_width_hi(0x08);
                wave.set_control($waveform << 4);
                clock_n(&mut wave, 100);
                let out = wave.output();
                let check: fn(u16) -> bool = $check;
                assert!(check(out), "Waveform {} output {} invalid", $waveform, out);
            }
        };
    }

    test_waveform!(waveform_triangle, 1, |o| o > 0 && o < 0x0fff);
    test_waveform!(waveform_sawtooth, 2, |o| o > 0 && o <= 0x0fff);
    test_waveform!(waveform_pulse, 4, |o| o == 0 || o == 0x0fff);
    test_waveform!(waveform_noise, 8, |_| true);

    #[test]
    fn floating_dac_holds_last_value() {
        let mut wave = new_wave();
        wave.set_frequency_hi(0x10);
        wave.set_control(0x20);
        clock_n(&mut wave, 1000);

        let last_output = wave.output();
        assert!(last_output > 0);

        wave.set_control(0x00);
        wave.clock();
        assert_eq!(
            wave.output(),
            last_output,
            "Floating DAC should hold last value"
        );
    }

    #[test]
    fn floating_dac_fades_to_zero() {
        let mut wave = new_wave();
        wave.set_frequency_hi(0x10);
        wave.set_control(0x20);
        clock_n(&mut wave, 1000);

        let last_output = wave.output();
        assert!(last_output > 0);

        wave.set_control(0x00);
        clock_n(&mut wave, 80000);
        assert_eq!(wave.output(), 0, "Floating DAC should fade to zero");
    }

    #[test]
    fn floating_dac_fade_pattern() {
        let mut wave = new_wave();
        wave.set_frequency_hi(0x08);
        wave.set_pulse_width_hi(0x00);
        wave.set_pulse_width_lo(0x01);
        wave.set_control(0x40);
        clock_n(&mut wave, 100);

        let initial = wave.output();
        assert_eq!(initial, 0x0fff);

        wave.set_control(0x00);
        clock_n(&mut wave, 54001);

        let after_fade = wave.output();
        assert_eq!(after_fade, 0x07ff, "First fade: 0x0fff & 0x07ff = 0x07ff");
    }

    #[test]
    fn floating_dac_8580_longer_ttl() {
        let mut wave_6581 = WaveformGenerator::new(ChipModel::Mos6581);
        let mut wave_8580 = WaveformGenerator::new(ChipModel::Mos8580);

        for wave in [&mut wave_6581, &mut wave_8580] {
            wave.set_frequency_hi(0x10);
            wave.set_control(0x20);
        }
        clock_n(&mut wave_6581, 1000);
        clock_n(&mut wave_8580, 1000);

        let out_6581 = wave_6581.output();
        let out_8580 = wave_8580.output();

        wave_6581.set_control(0x00);
        wave_8580.set_control(0x00);

        clock_n(&mut wave_6581, 60000);
        clock_n(&mut wave_8580, 60000);

        assert!(
            wave_6581.output() < out_6581,
            "6581 should have faded after 60k cycles"
        );
        assert_eq!(
            wave_8580.output(),
            out_8580,
            "8580 should still hold value after 60k cycles"
        );
    }

    #[test]
    fn noise_write_back() {
        let mut wave = new_wave();
        wave.set_control(0x80);
        wave.set_control(0x88);
        wave.clock();
        let _ = wave.output();
        wave.set_control(0x90);
        wave.clock();
        let _ = wave.output();

        let damaged = wave.get_shift();
        assert_ne!(
            damaged, SHIFT_REGISTER_RESET,
            "combined bus must change SRAM"
        );
        for _ in 0..8 {
            wave.set_control(0x88);
            wave.clock();
            let _ = wave.output();
            wave.set_control(0x80);
            wave.clock();
            // Exact values are checked by the pinned C++ traces, replacing the
            // old eight-byte sequence that had no recorded provenance.
            assert_eq!(wave.output() >> 4, u16::from(wave.read_osc()));
        }
    }
}
