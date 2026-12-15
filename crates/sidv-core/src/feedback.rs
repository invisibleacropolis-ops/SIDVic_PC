//! Differential-pair current cell for the fantasy resonance module.
//!
//! The active resonance module joins the physical SID capacitor solve.
//! The pair follows Iout = Iabc*tanh(Vdiff/(2*VT)). Finite transistor base current
//! loads the balanced differential input network. Complementary output branches
//! include finite supply rails and emitter resistors; unmodeled device parasitics
//! and the independent ideal supply remain explicit limitations.
//! Device-equation provenance: TI LM13700 SNOSBW2F, section 7.3.1.

/// Declared differential series resistance, ohms (two 475 kOhm branches).
pub const INPUT_SERIES_OHMS: f64 = 950_000.0;
/// Shunt resistor between the differential input pins, ohms.
pub const INPUT_SHUNT_OHMS: f64 = 50_000.0;
/// Fantasy regulated bias reference at maximum control, amperes.
pub const MAX_BIAS_AMPS: f64 = 500e-6;
/// Declared transistor current gain. Gives about 26 kOhm differential input
/// resistance at 500 uA, near the datasheet's nominal small-signal value.
pub const CURRENT_GAIN: f64 = 125.0;
/// Nominal physical temperature, kelvin.
pub const TEMPERATURE_KELVIN: f64 = 298.15;
/// Exact SI Boltzmann/elementary-charge thermal voltage at nominal temperature.
pub const THERMAL_VOLTS: f64 = 1.380649e-23 * TEMPERATURE_KELVIN / 1.602176634e-19;
/// Declared differential coupling capacitance (two 66 nF balanced branches).
pub const COUPLING_FARADS: f64 = 33e-9;
/// External transimpedance load, ohms.
pub const OUTPUT_LOAD_OHMS: f64 = 20_000.0;
/// Series resistor from amplifier output to the sensed capacitor port, ohms.
pub const INJECTION_8580_OHMS: f64 = 10_000.0;
/// 6581 adapter resistor; keeps nominal R*C loading comparable despite its
/// much smaller 470 pF capacitor. This is an explicit module component.
pub const INJECTION_6581_OHMS: f64 = 1_500_000.0;
/// Explicit amplifier-node capacitance, farads.
pub const OUTPUT_FARADS: f64 = 470e-12;
/// Manufacturer-context output domain on +/-15 V rails; extrapolation margin is
/// reported, not used as an arbitrary signal/state clamp.
pub const OUTPUT_COMPLIANCE_VOLTS: f64 = 12.0;
/// Fantasy amplifier's independent symmetric supply rails, volts.
pub const OUTPUT_RAIL_VOLTS: f64 = 15.0;
/// Emitter resistance in each complementary output-current branch, ohms.
pub const OUTPUT_EMITTER_OHMS: f64 = 5_000.0;

/// Declared fantasy buffered-tap series resistance, ohms; not SID pin impedance.
pub const EXT_BUFFER_OHMS: f64 = 100.0;
/// Buffered-tap output capacitor, farads (1 us unloaded R*C).
pub const EXT_BUFFER_FARADS: f64 = 10e-9;
/// Existing physical feedback coupling capacitor, farads.
pub const EXT_COUPLING_FARADS: f64 = 1e-6;
/// EXT IN's nominal shunt resistance, ohms.
pub const EXT_INPUT_OHMS: f64 = 150e3;
/// Series potentiometer's full resistance, ohms.
pub const EXT_POT_OHMS: f64 = 500e3;
/// Conservative explicit solve rate for the buffered EXT network.
pub const EXT_REQUIRED_RATE: f64 = 5.01 / (EXT_BUFFER_OHMS * EXT_BUFFER_FARADS);

/// Buffered pre-board feedback's two physical capacitor voltages.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExtState {
    /// Buffered output node to ground, volts.
    pub buffer_volts: f64,
    /// Series coupling capacitor voltage (buffer side minus EXT side).
    pub coupling_volts: f64,
}

/// Actual EXT branch current, voltage and capacitor derivatives.
#[derive(Clone, Copy, Debug)]
pub struct ExtPoint {
    /// Branch current toward the EXT load, amperes.
    pub branch_amps: f64,
    /// Current delivered by the ideal sensing buffer through its output resistor.
    pub source_amps: f64,
    /// EXT IN AC voltage contributed by the feedback branch.
    pub ext_volts: f64,
    /// Buffered-node capacitor dV/dt.
    pub buffer_volts_per_second: f64,
    /// Coupling-capacitor dV/dt.
    pub coupling_volts_per_second: f64,
}

/// Physical buffered EXT feedback state, load current and source power.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExtProbe {
    /// Current physical pot/switch control.
    pub amount: f64,
    /// Buffered-node voltage, volts.
    pub buffer_volts: f64,
    /// Series capacitor voltage, volts.
    pub coupling_volts: f64,
    /// Charge on the buffered-node capacitor, coulombs.
    pub buffer_charge_coulombs: f64,
    /// Charge on the series capacitor, coulombs.
    pub coupling_charge_coulombs: f64,
    /// Actual EXT branch voltage, volts.
    pub ext_volts: f64,
    /// Current through the pot, capacitor and EXT load, amperes.
    pub branch_amps: f64,
    /// Power delivered by the ideal sensing source through the output resistor.
    pub source_watts: f64,
}

/// Read actual state without advancing it or changing its charge.
pub fn ext_probe(state: ExtState, tap: f64, amount: f64) -> ExtProbe {
    let point = ext_point(state, tap, amount).expect("finite admitted EXT network");
    ExtProbe {
        amount,
        buffer_volts: state.buffer_volts,
        coupling_volts: state.coupling_volts,
        buffer_charge_coulombs: state.buffer_volts * EXT_BUFFER_FARADS,
        coupling_charge_coulombs: state.coupling_volts * EXT_COUPLING_FARADS,
        ext_volts: point.ext_volts,
        branch_amps: point.branch_amps,
        source_watts: tap * point.source_amps,
    }
}

/// Instantaneous passive return voltage; zero opens the complete module.
pub fn ext_voltage(state: ExtState, amount: f64) -> f64 {
    if amount == 0.0 {
        return 0.0;
    }
    (state.buffer_volts - state.coupling_volts) * EXT_INPUT_OHMS
        / (EXT_INPUT_OHMS + (1.0 - amount) * EXT_POT_OHMS)
}

/// KCL for an ideal high-impedance voltage-sensing buffer, an explicit output
/// R/C and the series pot/coupling capacitor/EXT load. The buffer's independent
/// ideal supply provides source power; this is not an unbuffered SID pin lead.
pub fn ext_point(
    state: ExtState,
    tap_volts: f64,
    amount: f64,
) -> Result<ExtPoint, CurrentCellError> {
    if !state.buffer_volts.is_finite()
        || !state.coupling_volts.is_finite()
        || !tap_volts.is_finite()
        || !amount.is_finite()
        || !(0.0..=1.0).contains(&amount)
    {
        return Err(CurrentCellError::Input);
    }
    if amount == 0.0 {
        return Ok(ExtPoint {
            branch_amps: 0.0,
            source_amps: 0.0,
            ext_volts: 0.0,
            buffer_volts_per_second: 0.0,
            coupling_volts_per_second: 0.0,
        });
    }
    let ext = ext_voltage(state, amount);
    let branch = ext / EXT_INPUT_OHMS;
    let source = (tap_volts - state.buffer_volts) / EXT_BUFFER_OHMS;
    Ok(ExtPoint {
        branch_amps: branch,
        source_amps: source,
        ext_volts: ext,
        buffer_volts_per_second: (source - branch) / EXT_BUFFER_FARADS,
        coupling_volts_per_second: branch / EXT_COUPLING_FARADS,
    })
}
/// Bias producing unity small-signal buffered-source voltage gain into the load,
/// derived from input resistors and base loading rather than an oscillation fit.
pub const UNITY_BIAS_AMPS: f64 = 2.0 * THERMAL_VOLTS * (1.0 + INPUT_SERIES_OHMS / INPUT_SHUNT_OHMS)
    / (OUTPUT_LOAD_OHMS - INPUT_SERIES_OHMS / (2.0 * CURRENT_GAIN));

/// Conservative substep admission from the fastest declared module pole and
/// port conductance, with a dimensionless maximum step of 0.2.
pub fn required_substeps_per_second(capacitor_farads: f64, injection_ohms: f64) -> f64 {
    let gm = MAX_BIAS_AMPS / (2.0 * THERMAL_VOLTS);
    let loaded = gm
        / (1.0
            + INPUT_SERIES_OHMS / INPUT_SHUNT_OHMS
            + INPUT_SERIES_OHMS * gm / (2.0 * CURRENT_GAIN));
    5.0 * (loaded / OUTPUT_FARADS)
        .max(
            (1.0 / OUTPUT_LOAD_OHMS + 1.0 / injection_ohms + 2.0 / OUTPUT_EMITTER_OHMS)
                / OUTPUT_FARADS,
        )
        .max(1.0 / (injection_ohms * capacitor_farads))
}

/// Invalid component input is explicit; no last-good or normalized fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurrentCellError {
    /// Nonfinite/out-of-domain control or source voltage.
    Input,
    /// Bounded nonlinear solve could not meet its electrical residual budget.
    Convergence,
    /// Standalone constant-source interval must be finite, 0..1 ms.
    Interval,
}

/// Physical auxiliary state to join a SID's capacitor solve.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ResonanceState {
    /// Differential coupling-capacitor voltage.
    pub coupling_volts: f64,
    /// Current-cell output/load-capacitor voltage.
    pub output_volts: f64,
}

/// Coupled module KCL, in SI units; no normalized summer-voltage injection.
#[derive(Clone, Copy, Debug)]
pub struct ResonancePoint {
    /// Current delivered through the resistor into the sensed SID capacitor.
    pub injection_amps: f64,
    /// Coupling capacitor dV/dt.
    pub coupling_volts_per_second: f64,
    /// Output-node capacitor dV/dt.
    pub output_volts_per_second: f64,
    /// Actual complementary output-branch current difference, amperes.
    pub transistor_amps: f64,
    /// Matched input-pair collector difference before output compliance.
    pub pair_amps: f64,
    /// Current supplied by the positive rail through its output transistor.
    pub positive_rail_amps: f64,
    /// Current drawn from the output toward the negative rail.
    pub negative_rail_amps: f64,
    /// Current drawn from the buffered sensing port.
    pub sense_amps: f64,
    /// Actual differential transistor input voltage.
    pub differential_volts: f64,
    /// Remaining +/-12 V manufacturer-context output margin; negative means
    /// the component's compliant-output approximation is outside that domain.
    pub compliance_margin_volts: f64,
}

/// Read-only physical resonance-module state and operating-point diagnostics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResonanceProbe {
    /// Applied current-reference control (zero disconnects the module).
    pub amount: f64,
    /// Differential input coupling-capacitor voltage and charge.
    pub coupling_volts: f64,
    /// Coupling-capacitor charge, coulombs.
    pub coupling_coulombs: f64,
    /// Output-node capacitor voltage and charge.
    pub output_volts: f64,
    /// Output-capacitor charge, coulombs.
    pub output_coulombs: f64,
    /// Physical current delivered to CAP1.
    pub injection_amps: f64,
    /// Actual output-branch current delivered to the output node.
    pub transistor_amps: f64,
    /// Differential-pair current before output compliance.
    pub pair_amps: f64,
    /// Positive and negative supply-branch currents, amperes.
    pub rail_currents_amps: [f64; 2],
    /// Actual differential transistor input, volts.
    pub differential_volts: f64,
    /// Manufacturer-context margins; negative values disclose extrapolation.
    pub output_margin_volts: f64,
    /// Margin to the manufacturer's differential-input context, volts.
    pub input_margin_volts: f64,
    /// Actual component profile, ohms.
    pub injection_ohms: f64,
}
pub(crate) fn probe(
    state: ResonanceState,
    port_volts: f64,
    amount: f64,
    injection_ohms: f64,
) -> ResonanceProbe {
    let point = resonance_point(state, port_volts, amount, injection_ohms)
        .expect("finite admitted resonance state");
    ResonanceProbe {
        amount,
        coupling_volts: state.coupling_volts,
        coupling_coulombs: state.coupling_volts * COUPLING_FARADS,
        output_volts: state.output_volts,
        output_coulombs: state.output_volts * OUTPUT_FARADS,
        injection_amps: point.injection_amps,
        transistor_amps: point.transistor_amps,
        pair_amps: point.pair_amps,
        rail_currents_amps: [point.positive_rail_amps, point.negative_rail_amps],
        differential_volts: point.differential_volts,
        output_margin_volts: point.compliance_margin_volts,
        input_margin_volts: 5.0 - point.differential_volts.abs(),
        injection_ohms,
    }
}

/// One complementary output transistor with a finite emitter resistance.
/// The reduced ideal-junction law is I = Iset*(1-exp(-(Vce-R*I)/Vt));
/// its monotonically increasing KCL residual has a unique bracketed root.
fn output_branch(target: f64, vce: f64) -> Result<f64, CurrentCellError> {
    if target == 0.0 {
        return Ok(0.0);
    }
    let r = OUTPUT_EMITTER_OHMS;
    if vce - r * target >= 40.0 * THERMAL_VOLTS {
        return Ok(target); // reverse junction term is below f64 precision
    }
    let (mut low, mut high) = if vce >= 0.0 {
        (0.0, target.min(vce / r))
    } else {
        let lo = vce / r;
        let upper = lo + THERMAL_VOLTS / r * crate::math::ln_1p(-lo / target);
        (lo, upper.min(target))
    };
    let mut value = (low + high) * 0.5;
    for _ in 0..48 {
        let exp = crate::math::exp(-(vce - r * value) / THERMAL_VOLTS);
        let residual = value - target * (1.0 - exp);
        if residual.abs() <= 1e-15_f64.max(f64::EPSILON * value.abs()) {
            return Ok(value);
        }
        if residual > 0.0 {
            high = value;
        } else {
            low = value;
        }
        let next = value - residual / (1.0 + target * r * exp / THERMAL_VOLTS);
        value = if next > low && next < high {
            next
        } else {
            (low + high) * 0.5
        };
    }
    Err(CurrentCellError::Convergence)
}

/// Evaluate an active floating module across a physical SID capacitor port.
/// 0 is a ganged ideal switch isolating input/output/load and preserving charge.
/// Above zero, bias spans unity small-signal gain to the 500 uA reference.
/// The buffer is an explicit ideal high-impedance differential sense adapter.
/// Both physical SID models include these branch currents at every RK stage.
pub fn resonance_point(
    state: ResonanceState,
    port_volts: f64,
    amount: f64,
    injection_ohms: f64,
) -> Result<ResonancePoint, CurrentCellError> {
    if !injection_ohms.is_finite()
        || !(1000.0..=10_000_000.0).contains(&injection_ohms)
        || !port_volts.is_finite()
        || !state.coupling_volts.is_finite()
        || !state.output_volts.is_finite()
        || !amount.is_finite()
        || !(0.0..=1.0).contains(&amount)
    {
        return Err(CurrentCellError::Input);
    }
    if amount == 0.0 {
        return Ok(ResonancePoint {
            injection_amps: 0.0,
            coupling_volts_per_second: 0.0,
            output_volts_per_second: 0.0,
            transistor_amps: 0.0,
            pair_amps: 0.0,
            positive_rail_amps: 0.0,
            negative_rail_amps: 0.0,
            sense_amps: 0.0,
            differential_volts: 0.0,
            compliance_margin_volts: OUTPUT_COMPLIANCE_VOLTS - state.output_volts.abs(),
        });
    }
    let bias = UNITY_BIAS_AMPS + amount * (MAX_BIAS_AMPS - UNITY_BIAS_AMPS);
    let cell = current_cell(port_volts - state.coupling_volts, bias / MAX_BIAS_AMPS)?;
    let positive = output_branch(
        (bias + cell.output_amps) * 0.5,
        OUTPUT_RAIL_VOLTS - state.output_volts,
    )?;
    let negative = output_branch(
        (bias - cell.output_amps) * 0.5,
        OUTPUT_RAIL_VOLTS + state.output_volts,
    )?;
    let output_current = positive - negative;
    let injection = (state.output_volts - port_volts) / injection_ohms;
    Ok(ResonancePoint {
        injection_amps: injection,
        coupling_volts_per_second: cell.source_amps / COUPLING_FARADS,
        output_volts_per_second: (output_current
            - state.output_volts / OUTPUT_LOAD_OHMS
            - injection)
            / OUTPUT_FARADS,
        transistor_amps: output_current,
        pair_amps: cell.output_amps,
        positive_rail_amps: positive,
        negative_rail_amps: negative,
        sense_amps: cell.source_amps,
        differential_volts: cell.differential_volts,
        compliance_margin_volts: OUTPUT_COMPLIANCE_VOLTS - state.output_volts.abs(),
    })
}

/// Physical charge state of the module's balanced input coupling capacitor.
/// A production SID owner must include this state in its simultaneous solve.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CouplingState {
    /// Differential capacitor voltage, retaining charge across control edits.
    pub capacitor_volts: f64,
}
impl CouplingState {
    /// Charge in coulombs; no normalized digital/filter coordinate.
    pub fn charge_coulombs(self) -> f64 {
        self.capacitor_volts * COUPLING_FARADS
    }

    /// Evaluate the actual input branch at a candidate simultaneous state.
    /// Returns its operating point and capacitor derivative in volts/second.
    pub fn derivative_at(
        capacitor_volts: f64,
        source_volts: f64,
        amount: f64,
    ) -> Result<(CurrentCellPoint, f64), CurrentCellError> {
        let point = current_cell(source_volts - capacitor_volts, amount)?;
        Ok((point, point.source_amps / COUPLING_FARADS))
    }

    /// Standalone electrical-network step with a constant external source. This
    /// is for component/reference operations; the future SID loop must use
    /// derivative_at with its own coupled states, not hold an old BP value here.
    pub fn advance_constant_source(
        &mut self,
        seconds: f64,
        source_volts: f64,
        amount: f64,
    ) -> Result<CurrentCellPoint, CurrentCellError> {
        if !seconds.is_finite() || !(0.0..=0.001).contains(&seconds) {
            return Err(CurrentCellError::Interval);
        }
        let y = self.capacitor_volts;
        let derivative = |v| Self::derivative_at(v, source_volts, amount).map(|(_, rate)| rate);
        let a = derivative(y)?;
        let b = derivative(y + seconds * a * 0.5)?;
        let c = derivative(y + seconds * b * 0.5)?;
        let d = derivative(y + seconds * c)?;
        let next = y + seconds * (a + 2.0 * b + 2.0 * c + d) / 6.0;
        let point = Self::derivative_at(next, source_volts, amount)?.0;
        self.capacitor_volts = next;
        Ok(point)
    }
}

/// The actual solved differential input node and physical branch currents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurrentCellPoint {
    /// Differential pin voltage after source/shunt/base-current loading.
    pub differential_volts: f64,
    /// Collector-current difference, amperes, assuming a compliant output port.
    pub output_amps: f64,
    /// Differential base-current loading, amperes.
    pub input_amps: f64,
    /// Current drawn from the balanced input source, amperes.
    pub source_amps: f64,
    /// Shunt-resistor current, amperes.
    pub shunt_amps: f64,
    /// Input KCL residual, amperes.
    pub residual_amps: f64,
    /// Newton/bisection iterations used, bounded by 32.
    pub iterations: u8,
}

/// Balanced, buffered differential source feeding the declared input divider.
/// The future coupling capacitor's series current is `source_amps`; a coupled
/// solver must use it rather than assigning a fixed high-pass pole independently.
/// No heap resource, integer voltage coordinate or arbitrary clipping curve.
#[inline]
pub fn current_cell(source_volts: f64, amount: f64) -> Result<CurrentCellPoint, CurrentCellError> {
    if !source_volts.is_finite() || !amount.is_finite() || !(0.0..=1.0).contains(&amount) {
        return Err(CurrentCellError::Input);
    }
    if source_volts == 0.0 {
        return Ok(CurrentCellPoint {
            differential_volts: 0.0,
            output_amps: 0.0,
            input_amps: 0.0,
            source_amps: 0.0,
            shunt_amps: 0.0,
            residual_amps: 0.0,
            iterations: 0,
        });
    }
    let bias = MAX_BIAS_AMPS * amount;
    let inv_series = 1.0 / INPUT_SERIES_OHMS;
    let inv_shunt = 1.0 / INPUT_SHUNT_OHMS;
    let inv_2vt = 1.0 / (2.0 * THERMAL_VOLTS);
    let inv_2beta = 1.0 / (2.0 * CURRENT_GAIN);
    let g = inv_series + inv_shunt;
    let passive = source_volts * (INPUT_SHUNT_OHMS / (INPUT_SERIES_OHMS + INPUT_SHUNT_OHMS));
    let (mut low, mut high) = (passive.min(0.0), passive.max(0.0));
    let gm = bias * inv_2vt;
    let mut node = (source_volts * inv_series) / (g + gm * inv_2beta);
    // For large inputs where the pair saturates, seed directly near the saturated
    // asymptote so Newton converges in 1-3 iterations instead of bisecting.
    if node.abs() > 4.0 * THERMAL_VOLTS {
        let sat = (source_volts * inv_series - source_volts.signum() * bias * inv_2beta) / g;
        if sat >= low && sat <= high {
            node = sat;
        }
    }
    for iteration in 0..32 {
        let pair = crate::math::tanh(node * inv_2vt);
        let output = bias * pair;
        let input = output * inv_2beta;
        let source = (source_volts - node) * inv_series;
        let shunt = node * inv_shunt;
        let residual = source - shunt - input;
        let tolerance = 1e-18f64.max(f64::EPSILON * (source.abs() + shunt.abs() + input.abs()));
        if residual.abs() <= tolerance {
            return Ok(CurrentCellPoint {
                differential_volts: node,
                output_amps: output,
                input_amps: input,
                source_amps: source,
                shunt_amps: shunt,
                residual_amps: residual,
                iterations: iteration + 1,
            });
        }
        if residual > 0.0 {
            low = node;
        } else {
            high = node;
        }
        let derivative = -g - gm * (1.0 - pair * pair) * inv_2beta;
        let next = node - residual / derivative;
        node = if next >= low && next <= high && next != node {
            next
        } else {
            (low + high) * 0.5
        };
    }
    Err(CurrentCellError::Convergence)
}
