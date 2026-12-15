//! Time at the digital/analog boundary. One SID tick holds its DAC inputs for
//! `1 / (bus_hz * live_ratio)` seconds; N internal solves each get 1/N of that.
//! Table currents use a 1 us reference step, never an assumed machine clock.

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AnalogStep(f64);

impl AnalogStep {
    pub(crate) fn from_seconds(seconds: f64) -> Self {
        assert!(seconds.is_finite() && seconds > 0.0);
        Self(seconds)
    }
    #[cfg(feature = "ekv-filter")]
    pub(crate) const TABLE_REFERENCE: Self = Self(1e-6);

    pub(crate) fn from_clock_hz(hz: f64) -> Self {
        assert!(
            hz.is_finite() && hz > 0.0,
            "analog clock must be positive and finite"
        );
        Self(1.0 / hz)
    }

    #[cfg(feature = "ekv-filter")]
    pub(crate) fn subdivide(self, steps: u32) -> Self {
        assert!(steps != 0);
        Self(self.0 / f64::from(steps))
    }

    pub(crate) const fn seconds(self) -> f64 {
        self.0
    }

    /// C scaled so reference-step current tables deliver I * actual_dt / C.
    #[cfg(feature = "ekv-filter")]
    pub(crate) fn effective_capacitance(self, cap: f64) -> f64 {
        cap * Self::TABLE_REFERENCE.0 / self.0
    }
}
