//! A finite-resistance supply and reservoir for a declared fantasy circuit.
//!
//! This component is not connected to the SID rack. Callers must provide actual
//! branch currents; no silicon supply-current curve is inferred from a datasheet.
//! Each update assumes constant source voltage and branch currents over that
//! physical interval. Negative currents represent energy returned by a branch.

/// Number of independently supplied branches on the fantasy rack.
pub const RAIL_BRANCHES: usize = 8;

/// Power-supply topology for a multi-SID rack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SupplyMode {
    /// Clean fantasy regulated supply: independent low-impedance rail per SID
    /// with zero sag and zero inter-chip supply crosstalk.
    #[default]
    Regulated,
    /// Shared Thevenin power supply feeding a reservoir capacitor
    /// ([`SupplyNetwork`]): per-SID analog current draws dynamically sag the
    /// shared rail voltage across chips on the same voltage domain.
    SharedRail,
}

/// Power-rail configuration for a rack of SIDs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RackSupplyConfig {
    /// Regulated (clean fantasy default) vs shared sagging rail (mod).
    pub mode: SupplyMode,
    /// Series PSU output resistance in Ohms (active in `SharedRail` mode).
    pub resistance_ohms: f64,
    /// Bulk reservoir capacitance in Farads (active in `SharedRail` mode).
    pub capacitance_farads: f64,
}

impl Default for RackSupplyConfig {
    fn default() -> Self {
        Self::REGULATED
    }
}

impl RackSupplyConfig {
    /// Clean modern fantasy regulated supply (default).
    pub const REGULATED: Self = Self {
        mode: SupplyMode::Regulated,
        resistance_ohms: 5.0,
        capacitance_farads: 1000e-6,
    };

    /// Musical shared-rail sag preset (5 Ohm series impedance, 1000 uF reservoir).
    pub const SHARED_SAG: Self = Self {
        mode: SupplyMode::SharedRail,
        resistance_ohms: 5.0,
        capacitance_farads: 1000e-6,
    };

    /// Validate that component values are finite and strictly positive.
    pub fn valid(&self) -> bool {
        self.resistance_ohms.is_finite()
            && self.resistance_ohms > 0.0
            && self.resistance_ohms <= 1000.0
            && self.capacitance_farads.is_finite()
            && self.capacitance_farads >= 1e-6
            && self.capacitance_farads <= 1.0
    }
}

/// A Thevenin source feeding a shunt reservoir capacitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupplyNetwork {
    source_volts: f64,
    resistance_ohms: f64,
    capacitance_farads: f64,
    capacitor_volts: f64,
}

/// Rail state and currents at the end of an interval.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupplyPoint {
    /// The reservoir capacitor's voltage relative to ground.
    pub volts: f64,
    /// Current flowing from the ideal source through its series resistor.
    pub source_amps: f64,
    /// Sum of the eight branch currents, positive when drawn from the rail.
    pub load_amps: f64,
    /// Physical charge on the reservoir capacitor.
    pub charge_coulombs: f64,
    /// Energy stored in the reservoir capacitor.
    pub stored_joules: f64,
}

/// Signed electrical energy transferred during one constant-current interval.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SupplyEnergy {
    /// Energy supplied by the ideal source, joules (negative means returned).
    pub source_joules: f64,
    /// Energy delivered to the branch loads, joules (negative means returned).
    pub load_joules: f64,
    /// Heat dissipated in the source resistance, joules.
    pub resistor_joules: f64,
    /// Change in reservoir capacitor energy, joules.
    pub capacitor_joules: f64,
}
impl SupplyNetwork {
    /// Construct a finite passive network; invalid component values are rejected.
    /// Initial voltage is explicit because capacitor charge is physical state.
    pub fn new(
        source_volts: f64,
        resistance_ohms: f64,
        capacitance_farads: f64,
        initial_volts: f64,
    ) -> Option<Self> {
        if !source_volts.is_finite()
            || !initial_volts.is_finite()
            || !resistance_ohms.is_finite()
            || resistance_ohms <= 0.0
            || !capacitance_farads.is_finite()
            || capacitance_farads <= 0.0
            || !(resistance_ohms * capacitance_farads).is_finite()
            || resistance_ohms * capacitance_farads <= 0.0
        {
            return None;
        }
        Some(Self {
            source_volts,
            resistance_ohms,
            capacitance_farads,
            capacitor_volts: initial_volts,
        })
    }

    /// Change the ideal source voltage without altering capacitor charge.
    pub fn set_source_volts(&mut self, volts: f64) -> bool {
        if !volts.is_finite() {
            return false;
        }
        self.source_volts = volts;
        true
    }

    /// Update series resistance and reservoir capacitance without jumping voltage.
    pub fn set_components(&mut self, resistance_ohms: f64, capacitance_farads: f64) -> bool {
        if !resistance_ohms.is_finite()
            || resistance_ohms <= 0.0
            || !capacitance_farads.is_finite()
            || capacitance_farads <= 0.0
            || !(resistance_ohms * capacitance_farads).is_finite()
            || resistance_ohms * capacitance_farads <= 0.0
        {
            return false;
        }
        self.resistance_ohms = resistance_ohms;
        self.capacitance_farads = capacitance_farads;
        true
    }

    /// Current reservoir capacitor voltage in volts.
    pub const fn volts(&self) -> f64 {
        self.capacitor_volts
    }

    /// Current state for the provided constant branch currents, without advancing time.
    pub fn point(&self, branches: &[f64; RAIL_BRANCHES]) -> Option<SupplyPoint> {
        if branches.iter().any(|i| !i.is_finite()) {
            return None;
        }
        let load_amps: f64 = branches.iter().sum();
        let source_amps = (self.source_volts - self.capacitor_volts) / self.resistance_ohms;
        let charge_coulombs = self.capacitance_farads * self.capacitor_volts;
        let stored_joules = 0.5 * charge_coulombs * self.capacitor_volts;
        if !load_amps.is_finite()
            || !source_amps.is_finite()
            || !charge_coulombs.is_finite()
            || !stored_joules.is_finite()
        {
            return None;
        }
        Some(SupplyPoint {
            volts: self.capacitor_volts,
            source_amps,
            load_amps,
            charge_coulombs,
            stored_joules,
        })
    }

    /// Advance the exact RC solution for constant source and branch currents.
    /// Invalid or non-finite computations leave the capacitor state unchanged.
    pub fn advance(
        &mut self,
        seconds: f64,
        branches: &[f64; RAIL_BRANCHES],
    ) -> Option<SupplyPoint> {
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let before = self.point(branches)?;
        let equilibrium = self.source_volts - self.resistance_ohms * before.load_amps;
        let factor =
            -crate::math::exp_m1(-seconds / (self.resistance_ohms * self.capacitance_farads));
        let next = self.capacitor_volts + (equilibrium - self.capacitor_volts) * factor;
        if !next.is_finite() {
            return None;
        }
        let mut candidate = *self;
        candidate.capacitor_volts = next;
        let point = candidate.point(branches)?;
        *self = candidate;
        Some(point)
    }

    /// Advance with the exact energy transfers for constant source and loads.
    /// An invalid interval or non-finite result leaves the network unchanged.
    pub fn advance_with_energy(
        &mut self,
        seconds: f64,
        branches: &[f64; RAIL_BRANCHES],
    ) -> Option<(SupplyPoint, SupplyEnergy)> {
        let before = self.point(branches)?;
        let mut candidate = *self;
        let after = candidate.advance(seconds, branches)?;
        if seconds == 0.0 {
            return Some((
                after,
                SupplyEnergy {
                    source_joules: 0.0,
                    load_joules: 0.0,
                    resistor_joules: 0.0,
                    capacitor_joules: 0.0,
                },
            ));
        }
        let tau = self.resistance_ohms * self.capacitance_farads;
        let x = seconds / tau;
        // Integrals of (1-exp(-t/tau)) and its square. Series avoid
        // cancellation when the interval is very short relative to R*C.
        let (a, b) = if x < 0.01 {
            let a = tau
                * x
                * x
                * (0.5 + x * (-1.0 / 6.0 + x * (1.0 / 24.0 + x * (-1.0 / 120.0 + x / 720.0))));
            let b = tau
                * x
                * x
                * x
                * (1.0 / 3.0
                    + x * (-1.0 / 4.0 + x * (7.0 / 60.0 + x * (-1.0 / 24.0 + x * 31.0 / 2520.0))));
            (a, b)
        } else {
            let one = -crate::math::exp_m1(-x);
            let two = -crate::math::exp_m1(-2.0 * x);
            (
                seconds - tau * one,
                seconds - 2.0 * tau * one + 0.5 * tau * two,
            )
        };
        let initial = before.source_amps;
        let change = before.load_amps - initial;
        let integrated_source_charge = initial * seconds + change * a;
        let heat = self.resistance_ohms
            * (initial * initial * seconds + 2.0 * initial * change * a + change * change * b);
        let energy = SupplyEnergy {
            source_joules: self.source_volts * integrated_source_charge,
            load_joules: before.load_amps
                * (self.source_volts * seconds - self.resistance_ohms * integrated_source_charge),
            resistor_joules: heat,
            // Product form avoids subtracting two nearly equal stored energies.
            capacitor_joules: 0.5
                * self.capacitance_farads
                * (after.volts - before.volts)
                * (after.volts + before.volts),
        };
        if !energy.source_joules.is_finite()
            || !energy.load_joules.is_finite()
            || !energy.resistor_joules.is_finite()
            || !energy.capacitor_joules.is_finite()
            || energy.resistor_joules < 0.0
        {
            return None;
        }
        *self = candidate;
        Some((after, energy))
    }
}
