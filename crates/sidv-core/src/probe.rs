//! Read-only inspection of every internal value of a [`Sid`](crate::Sid).

use crate::filter::FilterBehavior;
use crate::sid::Sid;

pub use crate::envelope::State as EnvState;

/// SI coordinates of the current table-based filter, including numerical limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicalFilterProbe {
    /// HP, BP, LP node voltages, including bias.
    pub nodes_volts: [f64; 3],
    /// Summing-node minus output voltage across each integrating capacitor.
    pub capacitor_volts: [f64; 2],
    /// Charge in the requested components, coulombs.
    pub charge_coulombs: [f64; 2],
    /// Current implied by the last substep charge increment, amperes.
    pub last_step_current_amps: [f64; 2],
    /// Measured-curve voltage-constraint residual at each integrating op-amp.
    pub opamp_constraint_residual_volts: [f64; 2],
    /// Actual substep duration, seconds.
    pub step_seconds: f64,
    /// Requested physical capacitances, farads.
    pub requested_capacitance_farads: [f64; 2],
    /// Effective capacitances implied by the active step plan.
    pub applied_capacitance_farads: [f64; 2],
    /// Lookup-domain/current-coefficient limits; numerical, not silicon rails.
    pub numerical_domain_limits: u64,
    /// Volume output lies on a normalized measured-curve endpoint.
    pub volume_curve_endpoint: bool,
    /// Physical volts per normalized coordinate step.
    pub volts_per_coordinate: f64,
}

/// Result of the most recent valid live supply request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupplyStatus {
    /// The requested supply is applied (possibly quantized to a prepared step).
    Applied,
    /// Compatible prepared resources have not arrived; hold the applied supply.
    Pending,
    /// The requested circuit exceeds the bounded live analog work envelope.
    CapacityExceeded,
    /// This filter has no physical live-supply model.
    Unsupported,
    /// The prepared bank does not cover the request; hold the applied supply.
    OutOfRange,
    /// A non-finite request was rejected; keep the last valid request and supply.
    InvalidRequest,
}

/// Scope of available supply evidence for the actually applied physical model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SupplyEvidence {
    /// The stock model operating point; this does not certify a particular chip.
    StockModel,
    /// Supply dependence outside the stock point is a fantasy-model extrapolation.
    Extrapolated,
    /// The active filter has no physical supply model.
    Unavailable,
}
impl SupplyEvidence {
    /// Short label suitable for UI and diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::StockModel => "stock model; supply response unmeasured",
            Self::Extrapolated => "extrapolated supply response",
            Self::Unavailable => "no physical supply model",
        }
    }
}

/// Fixed-size supply telemetry. Applied voltage comes from the active physical
/// filter's circuit, not the requested/base configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupplyState {
    /// Last finite request, volts.
    pub requested_volts: f64,
    /// Actual physical model supply, or None for a spline filter.
    pub applied_volts: Option<f64>,
    /// A table-compatible supply bank is installed (coverage is a separate test).
    pub prepared: bool,
    /// Request/apply readiness.
    pub status: SupplyStatus,
    /// Evidence classification of the applied voltage, never the pending request.
    pub evidence: SupplyEvidence,
}

/// One voice's oscillator, waveform, envelope and output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceProbe {
    /// Combined waveform bus code decoded by the active waveform ladder, fraction.
    pub waveform_dac_fraction: f64,
    /// Envelope counter decoded by its independent active ladder, fraction.
    pub envelope_dac_fraction: f64,
    /// Frequency register (16-bit).
    pub freq: u16,
    /// Pulse width register (12-bit).
    pub pw: u16,
    /// Control register.
    pub control: u8,
    /// Oscillator accumulator (24-bit).
    pub acc: u32,
    /// Noise shift register (23-bit).
    pub shift: u32,
    /// 12-bit waveform generator output.
    pub waveform_out: u16,
    /// Envelope phase.
    pub env_state: EnvState,
    /// Envelope level (0-255).
    pub env_counter: u8,
    /// Envelope rate counter.
    pub rate_counter: u16,
    /// Envelope rate counter period.
    pub rate_period: u16,
    /// Exponential decay counter.
    pub exp_counter: u8,
    /// Exponential decay period.
    pub exp_period: u8,
    /// Envelope held at zero.
    pub hold_zero: bool,
    /// DAC-modelled voice output fed to the filter.
    pub output: i32,
}

/// Internal filter registers and node values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterProbe {
    /// Cutoff register (11-bit).
    pub fc: u16,
    /// Computed cutoff control value for `fc`: the spline filter's w0 coefficient
    /// (2*pi*f0 * 1.048576), or the EKV filter's cutoff DAC output (Vw voltage code).
    /// Units differ between the two filter models; compare only within one.
    pub cutoff_dac: i32,
    /// Resonance (4-bit).
    pub res: u8,
    /// Routing bits (voice 1-3, ext).
    pub filt: u8,
    /// Mode bits: 1 = LP, 2 = BP, 4 = HP, 8 = voice 3 off.
    pub mode: u8,
    /// Master volume (4-bit).
    pub vol: u8,
    /// High-pass node.
    pub vhp: i32,
    /// Band-pass node.
    pub vbp: i32,
    /// Low-pass node.
    pub vlp: i32,
    /// Non-filtered mix.
    pub vnf: i32,
    /// Filter + volume output (input of the board output stage).
    pub output: i32,
}

/// Board output stage (external filter) state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtFilterProbe {
    /// Whether the modeled board is active (false = diagnostic bypass).
    pub enabled: bool,
    /// Follower base node, volts.
    pub base_volts: f64,
    /// Voltage across the output coupling capacitor, volts.
    pub coupling_volts: f64,
    /// Modeled jack voltage, volts (state is held during diagnostic bypass).
    pub output_volts: f64,
    /// Output (before 16-bit scaling).
    pub output: i32,
}

/// Snapshot of the whole chip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Probe {
    /// Requested/applied physical range and solver work admission.
    pub solver: crate::SolverState,
    /// Cycles clocked since construction.
    pub cycle: u64,
    /// The three voices.
    pub voices: [VoiceProbe; 3],
    /// The internal filter.
    pub filter: FilterProbe,
    /// Physical filters report SI quantities; spline filters return None.
    pub physical_filter: Option<PhysicalFilterProbe>,
    /// Physical resonance-module charge/current and extrapolation margins.
    pub resonance: Option<crate::feedback::ResonanceProbe>,
    /// Buffered pre-board EXT network capacitor state, currents and source power.
    pub ext_feedback: Option<crate::feedback::ExtProbe>,
    /// The board output stage.
    pub ext: ExtFilterProbe,
    /// Requested/applied physical supply and resource readiness.
    pub supply: SupplyState,
    /// Current 16-bit output sample.
    pub sample: i16,
    /// Physical unquantized jack voltage, before reconstruction/host conversion.
    pub sample_volts: f64,
    /// Reconstructed voltage and explicitly requested PCM boundary counters.
    pub output_diagnostics: crate::output::OutputDiagnostics,
}

impl Sid {
    /// Snapshot every internal value. Never changes chip state.
    pub fn probe(&self) -> Probe {
        let synth = self.synth();
        let voices = core::array::from_fn(|i| {
            let v = &synth.voices[i];
            let (w, e) = (&v.wave, &v.envelope);
            VoiceProbe {
                waveform_dac_fraction: f64::from(synth.dac.wav[usize::from(w.cached_output())]),
                envelope_dac_fraction: f64::from(synth.dac.env[usize::from(e.envelope_counter)]),
                freq: w.get_frequency(),
                pw: w.get_pulse_width(),
                control: w.get_control() | e.get_control(),
                acc: w.get_acc(),
                shift: w.get_shift(),
                waveform_out: w.cached_output(),
                env_state: e.state,
                env_counter: e.envelope_counter,
                rate_counter: e.rate_counter,
                rate_period: e.rate_counter_period,
                exp_counter: e.exponential_counter,
                exp_period: e.exponential_counter_period,
                hold_zero: e.hold_zero,
                output: v.probe_output_dac(&synth.dac.wav, &synth.dac.env),
            }
        });
        let f = &synth.filter_impl;
        let [vhp, vbp, vlp, vnf] = synth.filter_nodes();
        let mode_vol = f.get_mode_vol();
        let res_filt = f.get_res_filt();
        let (base_volts, coupling_volts, output_volts) = synth.ext_filter.voltages();
        Probe {
            physical_filter: synth.physical_filter_probe(),
            resonance: synth.resonance_probe(),
            ext_feedback: synth.ext_feedback_probe(),
            supply: self.supply_state(),
            solver: self.solver_state(),
            cycle: self.cycle(),
            voices,
            filter: FilterProbe {
                fc: ((f.get_fc_hi() as u16) << 3) | (f.get_fc_lo() as u16 & 7),
                cutoff_dac: synth.filter_cutoff_dac(),
                res: res_filt >> 4,
                filt: res_filt & 0x0f,
                mode: mode_vol >> 4,
                vol: mode_vol & 0x0f,
                vhp,
                vbp,
                vlp,
                vnf,
                output: f.output(),
            },
            ext: ExtFilterProbe {
                enabled: synth.ext_filter.is_enabled(),
                base_volts,
                coupling_volts,
                output_volts,
                output: synth.ext_filter.output(),
            },
            sample: self.output(),
            sample_volts: self.output_volts(),
            output_diagnostics: self.output_diagnostics(),
        }
    }
}
