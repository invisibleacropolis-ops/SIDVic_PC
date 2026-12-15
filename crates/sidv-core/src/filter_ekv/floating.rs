//! Floating capacitor states and bounded, simultaneous RK4 integration.
#[inline(always)]
pub(super) fn interpolate(table: &[f64], x: f64) -> f64 {
    let i = (x as usize).min(table.len() - 1);
    let next = (i + 1).min(table.len() - 1);
    table[i] + (x - i as f64) * (table[next] - table[i])
}
#[inline(always)]
pub(super) fn reverse_node(table: &[f64], w: f64) -> f64 {
    let x = w * 0.5 + 32768.0;
    if x <= 0.0 {
        return table[0] + w + 65536.0;
    }
    if x >= 65535.0 {
        return table[65535] + w - 65534.0;
    }
    let i = x as usize;
    table[i] + (x - i as f64) * (table[i + 1] - table[i])
}
#[inline(always)]
pub(super) fn rk2<const N: usize>(
    y: [f64; N],
    mut delta: impl FnMut([f64; N]) -> [f64; N],
) -> [f64; N] {
    let a = delta(y);
    let b = delta(core::array::from_fn(|i| y[i] + a[i] * 0.5));
    core::array::from_fn(|i| y[i] + b[i])
}
#[inline(always)]
pub(super) fn rk4<const N: usize>(
    y: [f64; N],
    mut delta: impl FnMut([f64; N]) -> [f64; N],
) -> [f64; N] {
    let a = delta(y);
    let b = delta(core::array::from_fn(|i| y[i] + a[i] * 0.5));
    let c = delta(core::array::from_fn(|i| y[i] + b[i] * 0.5));
    let d = delta(core::array::from_fn(|i| y[i] + c[i]));
    core::array::from_fn(|i| y[i] + (a[i] + 2.0 * b[i] + 2.0 * c[i] + d[i]) * (1.0 / 6.0))
}

/// Integrating factor for the explicitly linear portions of the coupled
/// resonance output and buffered EXT network. The nonlinear physical current
/// and tap/feedback dependence are still evaluated at every RK stage.
#[derive(Clone, Copy)]
pub(super) struct CoupledLinear {
    a: [f64; 4],
    resonance_rate: f64,
    dt: f64,
    half: [f64; 4],
    full: [f64; 4],
    resonance_half: f64,
    resonance_full: f64,
}
impl CoupledLinear {
    pub(super) const IDENTITY: Self = Self {
        a: [0.0; 4],
        resonance_rate: 0.0,
        dt: 0.0,
        half: [1.0, 0.0, 0.0, 1.0],
        full: [1.0, 0.0, 0.0, 1.0],
        resonance_half: 1.0,
        resonance_full: 1.0,
    };
    pub(super) fn new(feedback: f64, resonance: bool, injection_ohms: f64, dt: f64) -> Self {
        let a = if feedback > 0.0 {
            let branch = 1.0
                / (crate::feedback::EXT_INPUT_OHMS
                    + (1.0 - feedback) * crate::feedback::EXT_POT_OHMS);
            [
                -(1.0 / crate::feedback::EXT_BUFFER_OHMS + branch)
                    / crate::feedback::EXT_BUFFER_FARADS,
                branch / crate::feedback::EXT_BUFFER_FARADS,
                branch / crate::feedback::EXT_COUPLING_FARADS,
                -branch / crate::feedback::EXT_COUPLING_FARADS,
            ]
        } else {
            [0.0; 4]
        };
        let resonance_rate = if resonance {
            -(1.0 / crate::feedback::OUTPUT_LOAD_OHMS + 1.0 / injection_ohms)
                / crate::feedback::OUTPUT_FARADS
        } else {
            0.0
        };
        let exp_matrix = |time: f64| {
            if feedback == 0.0 {
                return [1.0, 0.0, 0.0, 1.0];
            }
            let mid = (a[0] + a[3]) * 0.5;
            let diff = (a[0] - a[3]) * 0.5;
            let root = crate::math::sqrt(diff * diff + a[1] * a[2]);
            let p = crate::math::exp((mid + root) * time);
            let q = crate::math::exp((mid - root) * time);
            let avg = (p + q) * 0.5;
            let spread = (p - q) * 0.5 / root;
            [
                avg + diff * spread,
                a[1] * spread,
                a[2] * spread,
                avg - diff * spread,
            ]
        };
        Self {
            a,
            resonance_rate,
            dt,
            half: exp_matrix(dt * 0.5),
            full: exp_matrix(dt),
            resonance_half: crate::math::exp(resonance_rate * dt * 0.5),
            resonance_full: crate::math::exp(resonance_rate * dt),
        }
    }
    fn evolve(&self, mut x: [f64; 6], half: bool) -> [f64; 6] {
        let e = if half { self.half } else { self.full };
        let r = if half {
            self.resonance_half
        } else {
            self.resonance_full
        };
        x[3] *= r;
        let a = x[4];
        let b = x[5];
        x[4] = e[0] * a + e[1] * b;
        x[5] = e[2] * a + e[3] * b;
        x
    }
    fn nonlinear(&self, x: [f64; 6], mut delta: [f64; 6]) -> [f64; 6] {
        delta[3] -= self.dt * self.resonance_rate * x[3];
        delta[4] -= self.dt * (self.a[0] * x[4] + self.a[1] * x[5]);
        delta[5] -= self.dt * (self.a[2] * x[4] + self.a[3] * x[5]);
        delta
    }
}

/// Coupled integrating-factor RK4; `delta` returns the full physical derivative
/// multiplied by dt, exactly like [`rk4`].
pub(super) fn rk4_coupled_linear(
    y: [f64; 6],
    linear: &CoupledLinear,
    mut delta: impl FnMut([f64; 6]) -> [f64; 6],
) -> [f64; 6] {
    let a = linear.nonlinear(y, delta(y));
    let b_state = linear.evolve(core::array::from_fn(|i| y[i] + 0.5 * a[i]), true);
    let b = linear.nonlinear(b_state, delta(b_state));
    let half_y = linear.evolve(y, true);
    let c_state = core::array::from_fn(|i| half_y[i] + 0.5 * b[i]);
    let c = linear.nonlinear(c_state, delta(c_state));
    let full_y = linear.evolve(y, false);
    let half_c = linear.evolve(c, true);
    let d_state = core::array::from_fn(|i| full_y[i] + half_c[i]);
    let d = linear.nonlinear(d_state, delta(d_state));
    let full_a = linear.evolve(a, false);
    let half_b = linear.evolve(b, true);
    let half_c = linear.evolve(c, true);
    core::array::from_fn(|i| {
        full_y[i] + (full_a[i] + 2.0 * half_b[i] + 2.0 * half_c[i] + d[i]) / 6.0
    })
}

/// Shape-preserving cubic interpolation over four uniformly spaced physical
/// samples. The caller supplies the interval containing the requested value.
/// This is a numerical candidate, not a measured supply characteristic.
#[allow(dead_code)]
pub(super) fn monotone_four(values: [f64; 4], interval: usize, t: f64) -> f64 {
    let d = [
        values[1] - values[0],
        values[2] - values[1],
        values[3] - values[2],
    ];
    let interior = |a: f64, b: f64| {
        if a * b > 0.0 {
            2.0 * a * b / (a + b)
        } else {
            0.0
        }
    };
    let edge = |a: f64, b: f64| {
        let m = (3.0 * a - b) * 0.5;
        if m * a <= 0.0 {
            0.0
        } else if a * b < 0.0 && m.abs() > 3.0 * a.abs() {
            3.0 * a
        } else {
            m
        }
    };
    let slopes = [
        edge(d[0], d[1]),
        interior(d[0], d[1]),
        interior(d[1], d[2]),
        edge(d[2], d[1]),
    ];
    let t2 = t * t;
    let t3 = t2 * t;
    (2.0 * t3 - 3.0 * t2 + 1.0) * values[interval]
        + (t3 - 2.0 * t2 + t) * slopes[interval]
        + (-2.0 * t3 + 3.0 * t2) * values[interval + 1]
        + (t3 - t2) * slopes[interval + 1]
}
