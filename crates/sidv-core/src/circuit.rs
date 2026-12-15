//! Component values of the physical filter models: what Phase 2 mods change.
//!
//! Every value starts at the stock part (libresidfp `FilterModelConfig6581`,
//! `FilterModelConfig8580`, `Filter8580`), and the stock values reproduce the
//! validated model exactly. They only affect the physical filters
//! ([`crate::FilterModel::Ekv`]); the spline filters are curve fits with no
//! components to change.

/// The 6581's filter circuit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circuit6581 {
    /// Supply voltage Vdd (V); stock 12 V, skewed 1.5% high like real power bricks.
    pub vdd: f64,
    /// NMOS threshold voltage (V).
    pub vth: f64,
    /// First integrator capacitor on the board (F). 470 pF stock; old boards
    /// used 2200 pF, Galway-style mods 330 pF.
    pub cap: f64,
    /// Second integrator capacitor, farads; independent of the first (`cap`).
    pub cap2: f64,
    /// Process transconductance uCox (A/V^2); `filter_curve` scales it.
    pub ucox: f64,
    /// W/L of the VCR transistors.
    pub wl_vcr: f64,
    /// W/L of the "snake" transistors.
    pub wl_snake: f64,
    /// Cutoff DAC zero voltage (V); `filter_bias` shifts it.
    pub dac_zero: f64,
    /// Cutoff DAC full-scale span (V).
    pub dac_scale: f64,
    /// Voice signal swing into the filter (V).
    pub voice_range: f64,
    /// Voice DC level at zero envelope (V).
    pub voice_dc: f64,
    /// Voice DC rise per unit of envelope DAC output (V).
    pub voice_dc_env: f64,
    /// Mixer voice input transistor ratio (unfiltered voices are this much louder).
    pub mixer_tr_ratio: f64,
    /// Mixer amplifier gain per input.
    pub mixer_ratio: f64,
    /// Volume amplifier gain divisor: gain = volume register / this.
    pub volume_div: f64,
    /// Resonance amplifier gain (1/Q with ideal op-amps) per resonance register
    /// value; stock `~res / 8`, from the die's 4-bit ladder.
    pub resonance: [f64; 16],
    /// EXT IN pin to input node coupling. Calibrated so the direct path (FILT EX
    /// off, volume 15) has the datasheet's unity gain from EXT IN to AUDIO OUT
    /// (libresidfp feeds EXT IN in as a voice and measures 0.626).
    pub ext_in_gain: f64,
    /// 11-bit filter cutoff R-2R DAC ladder parameters (stock 6581 is non-monotonic
    /// 2.20 unterminated; fantasy clean uses monotonic 2.00 terminated, 0 leakage).
    pub cutoff_dac: crate::config::DacParams,
}

/// Legacy extrapolation of a stock-voltage measured curve by `s` on both axes.
/// The supply dependence is assumed, not measured.
pub(crate) fn scaled_curve(curve: &[(f64, f64)], s: f64) -> alloc::vec::Vec<(f64, f64)> {
    curve.iter().map(|&(vi, vo)| (vi * s, vo * s)).collect()
}

/// Stock 6581 supply skew.
const SKEW_6581: f64 = 1.015;

impl Default for Circuit6581 {
    fn default() -> Self {
        Self::STOCK
    }
}

impl Circuit6581 {
    /// Supply relative to stock. The present model assumes proportional scaling
    /// of the op-amp curve, voice levels, and cutoff DAC; this supply response
    /// is not established by stock-voltage bias measurements.
    pub fn vdd_scale(&self) -> f64 {
        self.vdd / Self::STOCK.vdd
    }

    /// The stock part.
    pub const STOCK: Self = {
        let mut resonance = [0.0; 16];
        let mut n8 = 0;
        while n8 < 16 {
            resonance[n8] = ((!n8) & 0xf) as f64 / 8.0;
            n8 += 1;
        }
        Self {
            vdd: 12.0 * SKEW_6581,
            vth: 1.31,
            cap: 470e-12,
            cap2: 470e-12,
            ucox: 20e-6,
            wl_vcr: 9.0,
            wl_snake: 1.0 / 115.0,
            dac_zero: 7.15,
            dac_scale: 2.63,
            voice_range: 1.5,
            voice_dc: 5.0 * SKEW_6581,
            voice_dc_env: 0.2143,
            mixer_tr_ratio: 1.07,
            mixer_ratio: 8.0 / (6.0 * 1.07),
            volume_div: 12.0,
            resonance,
            ext_in_gain: 1.0 / 0.6260,
            cutoff_dac: crate::config::DacParams::for_model(crate::ChipModel::Mos6581),
        }
    };
}

/// The 8580's filter circuit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circuit8580 {
    /// Supply voltage Vdd (V); stock 9 V, skewed 1% high.
    pub vdd: f64,
    /// NMOS threshold voltage (V).
    pub vth: f64,
    /// Reference voltage from the Vcc divider (V); also the voices' DC level.
    pub vref: f64,
    /// First integrator capacitor on the board (F); 22 nF stock.
    pub cap: f64,
    /// Second integrator capacitor, farads; independent of the first (`cap`).
    pub cap2: f64,
    /// Process transconductance uCox (A/V^2).
    pub ucox: f64,
    /// W/L of cutoff DAC bit 0 (each higher bit doubles).
    pub dac_wl0: f64,
    /// Resonance feedback resistors relative to Ri: [Rf, R1, R2, R3]; bits 4-5 of
    /// $D417 switch R1..R3 in parallel with Rf.
    pub res_feedback: [f64; 4],
    /// Resonance input resistors relative to Ri: [Ri, R4, R8, RC]; bits 6-7 select one.
    pub res_input: [f64; 4],
    /// Voice signal swing into the filter (V). 0.474 V, libresidfp's theoretical
    /// value (its default 0.24 V is marked FIXME), puts AUDIO OUT inside the 6582
    /// datasheet's levels (one voice 0.68 V p-p, three in phase 2.11 V p-p).
    pub voice_range: f64,
    /// Mixer amplifier gain per input.
    pub mixer_ratio: f64,
    /// Volume amplifier gain divisor.
    pub volume_div: f64,
    /// EXT IN pin to input node coupling, calibrated to the 6582 datasheet's
    /// direct-path gain of 1.0 (libresidfp's model gives 1.460).
    pub ext_in_gain: f64,
}

/// Stock 8580 supply skew.
const SKEW_8580: f64 = 1.01;

impl Default for Circuit8580 {
    fn default() -> Self {
        Self::STOCK
    }
}

impl Circuit8580 {
    /// Supply relative to stock (see [`Circuit6581::vdd_scale`]; the 6582 datasheet
    /// puts AUDIO OUT and EXT IN at 4.75 V on 9 V).
    pub fn vdd_scale(&self) -> f64 {
        self.vdd / Self::STOCK.vdd
    }

    /// The stock part.
    pub const STOCK: Self = Self {
        vdd: 9.0 * SKEW_8580,
        vth: 0.80,
        vref: 4.75 * SKEW_8580,
        cap: 22e-9,
        cap2: 22e-9,
        ucox: 100e-6,
        dac_wl0: 0.00615,
        res_feedback: [1.4, 15.3, 7.3, 4.7],
        res_input: [1.0, 1.4, 2.0, 2.8],
        voice_range: 0.474,
        mixer_ratio: 8.0 / 5.0,
        volume_div: 16.0,
        ext_in_gain: 1.0 / 1.4602,
    };

    /// Resonance amplifier gain per resonance register value: feedback Rf (with
    /// R1..R3 in parallel per bits 4-5) over the input resistor selected by bits 6-7.
    pub fn resonance_gains(&self) -> [f64; 16] {
        let par = |a: f64, b: f64| (a * b) / (a + b);
        let rf = self.res_feedback[0];
        let fb = [
            rf,
            par(rf, self.res_feedback[1]),
            par(rf, self.res_feedback[2]),
            par(rf, self.res_feedback[3]),
        ];
        let mut g = [0.0; 16];
        for (i, g) in g.iter_mut().enumerate() {
            *g = fb[i & 3] / self.res_input[i >> 2];
        }
        g
    }
}

/// How the selected waveforms reach the waveform DAC.
///
/// On the real chip every waveform drives the same 12 bit lines into one DAC.
/// NMOS lines only pull low, so with several waveforms selected a 0 wins (a
/// wired AND, with neighbouring bits dragged down too: the combined waveforms).
/// On the 6581 the saw's top bit line is the oscillator accumulator's top bit, so
/// a combination that pulls that line low also clears the accumulator's MSB.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaveMixer {
    /// The real chip: wired AND (combined waveforms) and, on the 6581, the
    /// accumulator MSB pulled low by saw combinations (libresidfp's model).
    #[default]
    Stock,
    /// A 6581 whose pulse+saw does not pull the accumulator MSB down (some real
    /// chips; libresidfp's "strong P+S"). Other saw combinations still do.
    StrongPs,
    /// Mod: each selected waveform gets its own DAC and the outputs are summed, so
    /// waveforms stack (louder with each one); no combining, no MSB pull-down.
    /// The digital bus (OSC3) still sees the stock combination.
    Summed,
}

/// Where the `ext_feedback` loop taps its signal before feeding `EXT IN`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeedbackTap {
    /// Buffered pre-board tap directly from the on-die volume amplifier output.
    #[default]
    PreBoard,
    /// Post-board jack-to-EXT cable: taps the actual loaded board jack voltage
    /// (including on-die driver, nonlinear follower/buffer, and C13 coupling)
    /// and feeds it into EXT IN through the finite-impedance pot/coupling network.
    PostBoardJack,
}

/// Both chips' circuits; a chip uses the one for its model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Circuit {
    /// Waveform-to-DAC wiring (both models).
    pub wave_mixer: WaveMixer,
    /// ADSR envelope circuit mode (vintage 1982 counters vs clean fantasy logic).
    pub adsr_mode: crate::envelope::AdsrMode,
    /// Waveform bus floating/TEST leakage model (vintage cycles, physical-time RC,
    /// or fantasy zero-drift CMOS latch).
    pub bus_leakage: crate::wave::BusLeakage,
    /// DC-balanced multiplying DAC (centers 6581 wave zero at 0x800 and removes
    /// envelope-dependent DC feedthrough into the filter).
    pub dac_balanced: bool,
    /// Op-amp transfer and filter stage KCL mode (`Vintage` spline LUTs vs
    /// `Fantasy` continuous analytic supply-aware op-amps with per-branch KCL).
    pub opamp_mode: crate::supply_device::OpAmpMode,
    /// Feedback tap location (`PreBoard` buffered die output vs `PostBoardJack`).
    pub feedback_tap: FeedbackTap,
    /// Fantasy buffered pre-board tap: 100 Ohm/10 nF output, 500 kOhm series pot,
    /// 1 uF coupling and nominal 150 kOhm EXT load. Zero isolates both capacitor
    /// states; active control reduces pot resistance to zero. All states join
    /// the filter solve. This is not an unbuffered SID pin-driver model.
    pub ext_feedback: f64,
    /// Clock bend: the SID's phi2 as a multiple of the machine's bus clock (1.0 =
    /// stock). Oscillators, noise, envelopes and the waveform DAC run at the bent
    /// clock; the analog filter keeps its cutoff in Hz. Datasheets: the 6581 is
    /// rated for 50 kHz - 1 MHz (cycle time 1-20 us), the 6582 came in 1/2/3 MHz
    /// grades.
    pub clock_bend: f64,
    /// Fantasy current-feedback module sensing CAP1: balanced input coupling,
    /// matched transistor pair, output load/capacitor and physical injection
    /// resistor. Active control spans derived unity bias to 500 uA; zero isolates
    /// the module. No preset-equivalent or universal oscillation claim.
    pub res_drive: f64,
    /// Used by 6581 chips.
    pub mos6581: Circuit6581,
    /// Used by 8580 chips.
    pub mos8580: Circuit8580,
}

impl Default for Circuit {
    fn default() -> Self {
        Self {
            wave_mixer: WaveMixer::Stock,
            adsr_mode: crate::envelope::AdsrMode::Vintage,
            bus_leakage: crate::wave::BusLeakage::VintageCycles,
            dac_balanced: false,
            opamp_mode: crate::supply_device::OpAmpMode::Vintage,
            feedback_tap: FeedbackTap::PreBoard,
            ext_feedback: 0.0,
            clock_bend: 1.0,
            res_drive: 0.0,
            mos6581: Circuit6581::STOCK,
            mos8580: Circuit8580::STOCK,
        }
    }
}

impl Circuit {
    /// Clean modern-spec fantasy circuit defaults: defect-free ADSR, zero-drift
    /// CMOS waveform bus, DC-balanced multiplying DAC, and monotonic 11-bit 6581
    /// cutoff R-2R ladder.
    pub const FANTASY: Self = Self {
        wave_mixer: WaveMixer::Stock,
        adsr_mode: crate::envelope::AdsrMode::Fantasy,
        bus_leakage: crate::wave::BusLeakage::ZeroDrift,
        dac_balanced: true,
        opamp_mode: crate::supply_device::OpAmpMode::Fantasy,
        feedback_tap: FeedbackTap::PreBoard,
        ext_feedback: 0.0,
        clock_bend: 1.0,
        res_drive: 0.0,
        mos6581: Circuit6581 {
            cutoff_dac: crate::config::DacParams {
                r2r_ratio: 2.0,
                leakage: 0.0,
                terminated: true,
            },
            ..Circuit6581::STOCK
        },
        mos8580: Circuit8580::STOCK,
    };
    /// The SID's phi2 frequency for a bus clock of `bus_hz`.
    pub fn chip_clock(&self, bus_hz: u32) -> u32 {
        crate::math::round(f64::from(bus_hz) * self.clock_bend).max(1.0) as u32
    }

    /// Effective 6581 circuit parameters after applying `dac_balanced` (which
    /// removes parasitic envelope-dependent DC feedthrough into the filter).
    pub const fn effective_6581(&self) -> Circuit6581 {
        if self.dac_balanced {
            Circuit6581 {
                voice_dc_env: 0.0,
                ..self.mos6581
            }
        } else {
            self.mos6581
        }
    }
}

/// `f64` values as exact bit patterns, for table cache keys.
pub(crate) fn bits(values: &[f64]) -> alloc::vec::Vec<u64> {
    values.iter().map(|v| v.to_bits()).collect()
}
