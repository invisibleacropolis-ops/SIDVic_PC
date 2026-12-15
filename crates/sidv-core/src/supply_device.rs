//! Bounded static four-NMOS 6581 amplifier experiment.
//!
//! Circuit topology and EKV approximation follow the published libsidplayfp
//! opamp-model investigation (GPL-2.0-or-later, revision 2f8be9f). This model
//! is not calibrated across supply voltages and is not in the live synth path.
//! Root scans identify sign changes only; they do not prove uniqueness.

/// Number of evenly spaced output intervals searched for KCL roots.
pub const OUTPUT_INTERVALS: usize = 128;
/// Maximum roots returned without allocation.
pub const MAX_ROOTS: usize = 8;
const BISECTIONS: usize = 48;

/// Physical parameters for the declared four-NMOS approximation.
#[derive(Clone, Copy, Debug)]
pub struct Parameters {
    /// Analog supply voltage, V.
    pub supply_volts: f64,
    /// Zero-bias threshold, V.
    pub threshold_volts: f64,
    /// EKV slope factor, dimensionless.
    pub slope: f64,
    /// Process transconductance, A/V².
    pub mobility: f64,
    /// Absolute temperature, kelvin.
    pub temperature_kelvin: f64,
    /// W/L for input, feedback, load and output devices respectively.
    pub geometry: [f64; 4],
}

impl Parameters {
    /// Published experimental parameters; these are not a measured supply sweep.
    pub const fn published_6581() -> Self {
        Self {
            supply_volts: 12.18,
            threshold_volts: 0.7,
            slope: 1.10,
            mobility: 20e-6,
            temperature_kelvin: 328.15,
            geometry: [3.9, 1.4 / 3.1, 2.2, 32.6],
        }
    }
    fn valid(self) -> bool {
        self.supply_volts.is_finite()
            && self.supply_volts > 0.0
            && self.supply_volts <= 30.0
            && self.threshold_volts.is_finite()
            && self.threshold_volts >= 0.0
            && self.slope.is_finite()
            && self.slope > 0.0
            && self.mobility.is_finite()
            && self.mobility > 0.0
            && self.temperature_kelvin.is_finite()
            && self.temperature_kelvin > 0.0
            && self.geometry.iter().all(|x| x.is_finite() && *x > 0.0)
    }
}

/// Device currents at a solved operating point.
#[derive(Clone, Copy, Debug, Default)]
pub struct OperatingPoint {
    /// Internal node between input and feedback transistors, V.
    pub internal_volts: f64,
    /// Amplifier output node, V.
    pub output_volts: f64,
    /// Input, feedback, load and output transistor drain currents, A.
    pub device_amps: [f64; 4],
    /// Current drawn from this amplifier's ideal supply, A.
    pub supply_amps: f64,
    /// Largest absolute internal/output KCL residual, A.
    pub max_residual_amps: f64,
}

/// Root search output. Only the first `len` entries are populated.
#[derive(Clone, Copy, Debug)]
pub struct Roots {
    /// Roots found by the finite sign-change scan.
    pub points: [OperatingPoint; MAX_ROOTS],
    /// Number of populated entries.
    pub len: usize,
}
impl Roots {
    /// True when the scan found no root.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Invalid/non-finite parameters, no bracket, or too many detected roots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolveError {
    /// A parameter or input is outside the declared numerical domain.
    InvalidInput,
    /// A non-finite current or an internal-node bracket failure occurred.
    NumericalFailure,
    /// More roots were detected than the fixed output buffer can hold.
    TooManyRoots,
}

/// The declared amplifier at a fixed ideal supply.
#[derive(Clone, Copy, Debug)]
pub struct Amplifier6581 {
    params: Parameters,
}
impl Amplifier6581 {
    /// Reject invalid model parameters before evaluating the circuit.
    pub fn new(params: Parameters) -> Result<Self, SolveError> {
        if params.valid() {
            Ok(Self { params })
        } else {
            Err(SolveError::InvalidInput)
        }
    }
    fn softplus(x: f64) -> f64 {
        if x > 0.0 {
            x + crate::math::ln_1p(crate::math::exp(-x))
        } else {
            crate::math::ln_1p(crate::math::exp(x))
        }
    }
    fn current(&self, gate: f64, drain: f64, source: f64, geometry: f64) -> f64 {
        let p = self.params;
        let thermal = 1.380649e-23 * p.temperature_kelvin / 1.602176634e-19;
        let pinch = (gate - p.threshold_volts).max(0.0) / p.slope;
        let a = Self::softplus((pinch - source) / (2.0 * thermal));
        let b = Self::softplus((pinch - drain) / (2.0 * thermal));
        2.0 * p.slope * p.mobility * geometry * thermal * thermal * (a * a - b * b)
    }
    fn branches(&self, input: f64, internal: f64, output: f64) -> [f64; 4] {
        let p = self.params;
        [
            self.current(input, p.supply_volts, internal, p.geometry[0]),
            self.current(output, internal, 0.0, p.geometry[1]),
            self.current(p.supply_volts, p.supply_volts, output, p.geometry[2]),
            self.current(internal, output, 0.0, p.geometry[3]),
        ]
    }
    fn point_at_output(&self, input: f64, output: f64) -> Result<OperatingPoint, SolveError> {
        let (mut low, mut high) = (0.0, self.params.supply_volts);
        let mut currents = self.branches(input, low, output);
        let lo = currents[0] - currents[1];
        currents = self.branches(input, high, output);
        let hi = currents[0] - currents[1];
        if !lo.is_finite() || !hi.is_finite() || lo < 0.0 || hi > 0.0 {
            return Err(SolveError::NumericalFailure);
        }
        for _ in 0..BISECTIONS {
            let mid = (low + high) * 0.5;
            currents = self.branches(input, mid, output);
            let residual = currents[0] - currents[1];
            if !residual.is_finite() {
                return Err(SolveError::NumericalFailure);
            }
            if residual > 0.0 {
                low = mid;
            } else {
                high = mid;
            }
        }
        let internal = (low + high) * 0.5;
        currents = self.branches(input, internal, output);
        let supply = currents[0] + currents[2];
        let residual = (currents[0] - currents[1])
            .abs()
            .max((currents[2] - currents[3]).abs());
        if !supply.is_finite() || !residual.is_finite() {
            return Err(SolveError::NumericalFailure);
        }
        Ok(OperatingPoint {
            internal_volts: internal,
            output_volts: output,
            device_amps: currents,
            supply_amps: supply,
            max_residual_amps: residual,
        })
    }
    /// Scan and bisect output KCL sign changes, without allocating or guessing
    /// which branch is stable. A scan can miss a tangency or closely spaced roots.
    pub fn roots(&self, input: f64) -> Result<Roots, SolveError> {
        let supply = self.params.supply_volts;
        if !input.is_finite() || input < 0.0 || input > supply {
            return Err(SolveError::InvalidInput);
        }
        let mut roots = Roots {
            points: [OperatingPoint::default(); MAX_ROOTS],
            len: 0,
        };
        let mut left = 0.0;
        let mut lp = self.point_at_output(input, left)?;
        let mut lf = lp.device_amps[2] - lp.device_amps[3];
        for i in 1..=OUTPUT_INTERVALS {
            let right = supply * i as f64 / OUTPUT_INTERVALS as f64;
            let rp = self.point_at_output(input, right)?;
            let rf = rp.device_amps[2] - rp.device_amps[3];
            if lf == 0.0 || (lf > 0.0 && rf < 0.0) || (lf < 0.0 && rf > 0.0) {
                let (mut a, mut b, mut fa) = (left, right, lf);
                if fa != 0.0 {
                    for _ in 0..BISECTIONS {
                        let mid = (a + b) * 0.5;
                        let p = self.point_at_output(input, mid)?;
                        let f = p.device_amps[2] - p.device_amps[3];
                        if f == 0.0 {
                            a = mid;
                            b = mid;
                            break;
                        }
                        if (f > 0.0) == (fa > 0.0) {
                            a = mid;
                            fa = f;
                        } else {
                            b = mid;
                        }
                    }
                    lp = self.point_at_output(input, (a + b) * 0.5)?;
                }
                if roots.len == MAX_ROOTS {
                    return Err(SolveError::TooManyRoots);
                }
                roots.points[roots.len] = lp;
                roots.len += 1;
            }
            left = right;
            lp = rp;
            lf = rf;
        }
        if lf == 0.0 {
            if roots.len == MAX_ROOTS {
                return Err(SolveError::TooManyRoots);
            }
            roots.points[roots.len] = lp;
            roots.len += 1;
        }
        Ok(roots)
    }
}

/// Op-amp transfer and stage KCL mode for physical filters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpAmpMode {
    /// Vintage measured CAP1 op-amp spline tables with averaged-input stage LUTs
    /// and stepped `VddSteps` supply scaling. Preserves bit-level compatibility
    /// with historical `.sid` tune playback and libresidfp reference suites.
    #[default]
    Vintage,
    /// Continuous analytic supply-aware fantasy CMOS/NMOS op-amp circuit with
    /// exact per-branch nonlinear KCL (zero giant stage/supply LUT banks and
    /// instant continuous live `Vdd` modulation).
    Fantasy,
}

/// Smooth, strictly monotone, supply-aware analytic inverting op-amp model.
///
/// Uses an algebraic MOS differential-pair transfer curve:
/// `vo(vx) = center_y - half_span * u / sqrt(1 + u^2)` where `u = k * (vx - vx0)`.
/// All rails, quiescent unity-gain point `vo(v_mid) = v_mid`, and open-loop gain
/// `|dvo/dvx(v_mid)| = gain` are closed-form continuous functions of `Vdd` and `Vth`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FantasyOpAmp {
    /// Analog supply voltage `Vdd`, V.
    pub vdd: f64,
    /// NMOS threshold voltage `Vth`, V.
    pub vth: f64,
    /// Effective overdrive ceiling `Vdd - Vth`, V.
    pub vddt: f64,
    /// Lower output rail compliance voltage, V.
    pub v_low: f64,
    /// Upper output rail compliance voltage, V.
    pub v_high: f64,
    /// Quiescent unity-gain operating point `vo(v_mid) == v_mid`, V.
    pub v_mid: f64,
    /// Open-loop DC voltage gain magnitude at `v_mid`, V/V.
    pub gain: f64,
    k: f64,
    uq: f64,
    half_span: f64,
    center_y: f64,
    quiescent_amps: f64,
    class_a_conductance: f64,
}

impl FantasyOpAmp {
    /// Construct a validated analytic fantasy op-amp from explicit physical specs.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        vdd: f64,
        vth: f64,
        v_low: f64,
        v_high: f64,
        v_mid: f64,
        gain: f64,
        quiescent_amps: f64,
        class_a_conductance: f64,
    ) -> Option<Self> {
        let vddt = vdd - vth;
        if !vdd.is_finite()
            || !vth.is_finite()
            || !v_low.is_finite()
            || !v_high.is_finite()
            || !v_mid.is_finite()
            || !gain.is_finite()
            || !quiescent_amps.is_finite()
            || !class_a_conductance.is_finite()
            || vddt <= 0.1
            || v_high <= v_low + 0.05
            || v_mid <= v_low
            || v_mid >= v_high
            || gain <= 0.5
            || quiescent_amps < 0.0
            || class_a_conductance < 0.0
        {
            return None;
        }
        let span = v_high - v_low;
        let p = (v_mid - v_low) / span;
        let q = 1.0 - 2.0 * p;
        let one_minus_q2 = 1.0 - q * q;
        let sqrt_omq2 = crate::math::sqrt(one_minus_q2);
        let uq = q / sqrt_omq2;
        let k = (2.0 * gain) / (span * one_minus_q2 * sqrt_omq2);
        Some(Self {
            vdd,
            vth,
            vddt,
            v_low,
            v_high,
            v_mid,
            gain,
            k,
            uq,
            half_span: 0.5 * span,
            center_y: 0.5 * (v_high + v_low),
            quiescent_amps,
            class_a_conductance,
        })
    }

    /// Supply-aware fantasy op-amp calibrated to MOS 6581 character.
    ///
    /// At stock `Vdd = 12.18 V, Vth = 1.31 V`, rails are `0.81 V .. 10.31 V`,
    /// quiescent unity point is `4.54 V`, and open-loop gain is `6.0 V/V`.
    pub fn for_6581(vdd: f64, vth: f64) -> Self {
        let vdd = vdd.max(vth + 0.5);
        let vddt = vdd - vth;
        let v_low = (0.0665 * vdd).clamp(0.05, vddt * 0.25);
        let v_high = (vddt * 0.9485).max(v_low + 0.5);
        let v_mid = v_low + 0.39263 * (v_high - v_low);
        let ratio = (vddt / 10.87).max(0.05);
        let gain = (6.0 * crate::math::sqrt(ratio)).clamp(2.5, 25.0);
        let quiescent_amps = 3.8e-3 * ratio * ratio;
        Self::new(vdd, vth, v_low, v_high, v_mid, gain, quiescent_amps, 1.2e-3)
            .expect("clamped 6581 fantasy op-amp parameters are valid")
    }

    /// Supply-aware fantasy op-amp calibrated to CSG 8580 CMOS character.
    ///
    /// At stock `Vdd = 9.09 V, Vth = 0.80 V, Vref = 4.7975 V`, rails are
    /// `1.30 V .. 8.91 V`, quiescent unity point is `4.7975 V`, and open-loop
    /// gain is `320 V/V` with smooth soft-rail saturation.
    pub fn for_8580(vdd: f64, vth: f64, vref: f64) -> Self {
        let vdd = vdd.max(vth + 0.5);
        let vddt = vdd - vth;
        let v_low = (0.1430 * vdd).clamp(0.05, vdd * 0.35);
        let v_high = (vdd - 0.18).max(v_low + 0.5);
        let span = v_high - v_low;
        let s = vdd / crate::circuit::Circuit8580::STOCK.vdd;
        let v_mid = (vref * s).clamp(v_low + 0.15 * span, v_high - 0.15 * span);
        let ratio = (vddt / 8.29).max(0.05);
        let gain = (320.0 * crate::math::sqrt(ratio)).clamp(40.0, 800.0);
        let quiescent_amps = 2.0e-3 * ratio * ratio;
        Self::new(vdd, vth, v_low, v_high, v_mid, gain, quiescent_amps, 0.25e-3)
            .expect("clamped 8580 fantasy op-amp parameters are valid")
    }

    /// Evaluate `(vo, dvo_dvx)` at input voltage `vx` (SI volts).
    #[inline(always)]
    pub fn evaluate(&self, vx: f64) -> (f64, f64) {
        let u = self.k * (vx - self.v_mid) + self.uq;
        let inv_r = 1.0 / crate::math::sqrt(1.0 + u * u);
        let vo = self.center_y - self.half_span * (u * inv_r);
        let dvo = -self.half_span * self.k * inv_r * inv_r * inv_r;
        (vo, dvo)
    }

    /// Exact closed-form inverse `vx(vo)` for `vo` strictly inside `(v_low, v_high)`.
    #[inline(always)]
    fn inverse_vx(&self, vo: f64) -> f64 {
        let q = ((self.center_y - vo) / self.half_span).clamp(-0.999_999, 0.999_999);
        let u = q / crate::math::sqrt(1.0 - q * q);
        self.v_mid + (u - self.uq) / self.k
    }

    /// Solve integrator op-amp constraint `vx - vo(vx) = vc` for `(vx, vo)`.
    ///
    /// Because `d(vx - vo)/dvx = 1 - dvo >= 1` everywhere, the root is unique.
    /// Fast warm-started Newton converges in 1–2 iterations in the hot loop;
    /// falls back to guaranteed bracketed Newton on large cold jumps.
    #[inline(always)]
    pub fn reverse_node(&self, vc: f64, hint: f64) -> (f64, f64) {
        let mut vx = hint;
        for _ in 0..3 {
            let (vo, dvo) = self.evaluate(vx);
            let g = vx - vo - vc;
            if g.abs() <= 1e-12 {
                return (vx, vx - vc);
            }
            let step = g / (1.0 - dvo);
            vx -= step;
            if step.abs() <= 1e-7 {
                return (vx, vx - vc);
            }
        }
        self.reverse_node_bracketed(vc, vx)
    }

    #[cold]
    fn reverse_node_bracketed(&self, vc: f64, hint: f64) -> (f64, f64) {
        let mut lo = vc + self.v_low;
        let mut hi = vc + self.v_high;
        // Ideal-opamp closed-form inverse lands near the steep region on cold starts.
        let guess_vo = (self.v_mid - vc).clamp(self.v_low + 1e-4, self.v_high - 1e-4);
        let guess_vx = self.inverse_vx(guess_vo);
        let mut vx = if (hint - vc - self.evaluate(hint).0).abs()
            < (guess_vx - vc - self.evaluate(guess_vx).0).abs()
        {
            hint.clamp(lo, hi)
        } else {
            guess_vx.clamp(lo, hi)
        };
        for _ in 0..64 {
            let (vo, dvo) = self.evaluate(vx);
            let g = vx - vo - vc;
            if g.abs() <= 1e-13 {
                return (vx, vx - vc);
            }
            if g < 0.0 {
                lo = vx;
            } else {
                hi = vx;
            }
            let next = vx - g / (1.0 - dvo);
            vx = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
            if hi - lo <= 1e-15 * (1.0 + vx.abs()) {
                return (vx, vx - vc);
            }
        }
        (vx, vx - vc)
    }

    /// Solve exact per-branch inverting MOS-resistor stage KCL:
    ///
    /// `(W + 1) * (Vddt - vx)_+^2 - C - (Vddt - vo(vx))_+^2 = 0`
    ///
    /// where `W = sum_k w_k` and `C = sum_k w_k * (Vddt - v_k)_+^2`.
    /// Returns `(vx, vo)` in SI volts.
    #[inline(always)]
    pub fn solve_mos_stage(&self, total_weight: f64, branch_sum_sq: f64, hint: f64) -> (f64, f64) {
        if total_weight <= 0.0 {
            return (self.v_mid, self.v_mid);
        }
        let w1 = total_weight + 1.0;
        let vddt = self.vddt;
        let c = branch_sum_sq.max(0.0);
        // 1e-9 V^2 residual corresponds to < 1e-13 A MOS current residual.
        let tol = 1e-10 * (1.0 + c);
        let mut vx = hint.min(vddt);
        for _ in 0..3 {
            let (vo, dvo) = self.evaluate(vx);
            let a = (vddt - vx).max(0.0);
            let b = (vddt - vo).max(0.0);
            let f = w1 * a * a - c - b * b;
            if f.abs() <= tol {
                return (vx, vo);
            }
            let df = -2.0 * w1 * a + 2.0 * b * dvo;
            if df >= -1e-15 {
                break;
            }
            let step = f / df;
            let next = vx - step;
            if !next.is_finite() || next > vddt {
                break;
            }
            vx = next;
            if step.abs() <= 1e-7 {
                return (vx, (vo - dvo * step).clamp(self.v_low, self.v_high));
            }
        }
        self.solve_mos_stage_bracketed(w1, c, vx)
    }

    #[cold]
    fn solve_mos_stage_bracketed(&self, w1: f64, c: f64, hint: f64) -> (f64, f64) {
        let vddt = self.vddt;
        let max_fb = (vddt - self.v_low).max(0.0);
        let mut lo = vddt - crate::math::sqrt((c + max_fb * max_fb) / w1) - 1e-6;
        let mut hi = vddt;
        // Ideal-opamp closed-form estimate lands right on the steep transition.
        let a_mid = (vddt - self.v_mid).max(0.0);
        let b2 = (w1 * a_mid * a_mid - c).max(0.0);
        let vo_guess = (vddt - crate::math::sqrt(b2)).clamp(self.v_low + 1e-4, self.v_high - 1e-4);
        let vx_guess = self.inverse_vx(vo_guess).clamp(lo, hi);
        let eval_f = |x: f64| {
            let vo = self.evaluate(x).0;
            let a = (vddt - x).max(0.0);
            let b = (vddt - vo).max(0.0);
            (w1 * a * a - c - b * b).abs()
        };
        let mut vx = if eval_f(hint.clamp(lo, hi)) < eval_f(vx_guess) {
            hint.clamp(lo, hi)
        } else {
            vx_guess
        };
        let tol = 1e-12 * (1.0 + c + w1 * vddt);
        for _ in 0..48 {
            let (vo, dvo) = self.evaluate(vx);
            let a = (vddt - vx).max(0.0);
            let b = (vddt - vo).max(0.0);
            let f = w1 * a * a - c - b * b;
            if f.abs() <= tol {
                return (vx, vo);
            }
            if f > 0.0 {
                lo = vx;
            } else {
                hi = vx;
            }
            let df = -2.0 * w1 * a + 2.0 * b * dvo;
            let next = if df < -1e-18 {
                vx - f / df
            } else {
                0.5 * (lo + hi)
            };
            let prev = vx;
            vx = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
            if (vx - prev).abs() <= 1e-13 {
                return (vx, self.evaluate(vx).0);
            }
        }
        (vx, self.evaluate(vx).0)
    }

    /// Convenience solver taking individual branch input voltages and weights.
    #[inline]
    pub fn solve_branches(&self, inputs: &[f64], weights: &[f64], hint: f64) -> (f64, f64) {
        let mut w_sum = 0.0;
        let mut c_sum = 0.0;
        for (&v, &w) in inputs.iter().zip(weights.iter()) {
            if w > 0.0 {
                let d = (self.vddt - v).max(0.0);
                w_sum += w;
                c_sum += w * d * d;
            }
        }
        self.solve_mos_stage(w_sum, c_sum, hint)
    }

    /// Independent KCL residual in Amps for a solved per-branch MOS stage.
    pub fn stage_kcl_residual(
        &self,
        inputs: &[f64],
        weights: &[f64],
        vx: f64,
        vo: f64,
        k_transconductance: f64,
    ) -> f64 {
        let mut w_sum = 0.0;
        let mut c_sum = 0.0;
        for (&v, &w) in inputs.iter().zip(weights.iter()) {
            if w > 0.0 {
                let d = (self.vddt - v).max(0.0);
                w_sum += w;
                c_sum += w * d * d;
            }
        }
        let a = (self.vddt - vx).max(0.0);
        let b = (self.vddt - vo).max(0.0);
        k_transconductance * ((w_sum + 1.0) * a * a - c_sum - b * b)
    }

    /// Instantaneous supply current drawn from `Vdd` by one op-amp stage, A.
    #[inline(always)]
    pub fn stage_supply_amps(&self, vo: f64, load_amps: f64) -> f64 {
        self.quiescent_amps
            + self.class_a_conductance * (self.v_high - vo).max(0.0)
            + load_amps.abs()
    }
}
