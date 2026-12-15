//! Bounded solver work admission. These are engineering work limits, not a
//! promise that every host meets an audio deadline (measured separately).
use crate::circuit::{Circuit6581, Circuit8580};
use crate::{ChipConfig, ChipModel, FilterModel};

/// Maximum intrinsic RK4 substeps per physical second admitted for live controls.
pub const LIVE_SUBSTEPS_PER_SECOND: f64 = 8_000_000.0;
/// Larger bounded budget for developer captures; independent reference equations
/// remain available for circuits outside this fast-kernel envelope.
pub const RENDER_SUBSTEPS_PER_SECOND: f64 = 64_000_000.0;

/// Result of a range-control request. Rejection holds the actual circuit state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolverStatus {
    /// The requested physical range is active.
    Applied,
    /// Required solver work exceeds the declared live envelope.
    CapacityExceeded,
    /// A non-finite request, or its exponential, is unrepresentable.
    InvalidRequest,
    /// The selected filter has no physical range control.
    Unsupported,
}

/// Requested/applied range telemetry; supply readiness has its own status.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolverState {
    /// Last finite requested range, octaves above the configured cutoff.
    pub requested_range_octaves: f64,
    /// Range actually used by the capacitor model.
    pub applied_range_octaves: f64,
    /// Required intrinsic substep rate for the last finite request.
    pub requested_substeps_per_second: f64,
    /// Live work envelope, excluding digital-edge and callback overhead.
    pub live_limit_substeps_per_second: f64,
    /// Result of the last range request.
    pub status: SolverStatus,
}
impl Default for SolverState {
    fn default() -> Self {
        Self {
            requested_range_octaves: 0.0,
            applied_range_octaves: 0.0,
            requested_substeps_per_second: 0.0,
            live_limit_substeps_per_second: LIVE_SUBSTEPS_PER_SECOND,
            status: SolverStatus::Unsupported,
        }
    }
}

pub(crate) fn rate_6581(c: &Circuit6581, mobility: f64, range_scale: f64) -> f64 {
    let stock = Circuit6581::STOCK;
    let speed = mobility / stock.ucox
        * (c.wl_vcr / stock.wl_vcr).max(c.wl_snake / stock.wl_snake)
        * crate::math::square(c.vdd_scale());
    stock.cap / (2e-6 * c.cap.min(c.cap2) * range_scale) * speed
}
pub(crate) fn rate_8580(c: &Circuit8580, range_scale: f64) -> f64 {
    let stock = Circuit8580::STOCK;
    let speed =
        c.ucox / stock.ucox * c.dac_wl0 / stock.dac_wl0 * crate::math::square(c.vdd_scale());
    stock.cap / (2e-6 * c.cap.min(c.cap2) * range_scale) * speed
}
pub(crate) fn required_rate(cfg: &ChipConfig, range_scale: f64, supply: Option<f64>) -> f64 {
    if cfg.filter_model != FilterModel::Ekv {
        return 0.0;
    }
    let rate = match cfg.model {
        ChipModel::Mos6581 => {
            let mut c = cfg.circuit.mos6581;
            if let Some(v) = supply {
                c.vdd = v;
            }
            // Reserve the whole supported curve-control range, not just its
            // current value. This allows curve edits without hidden work growth.
            rate_6581(&c, c.ucox * 2.0, range_scale).max(
                crate::feedback::required_substeps_per_second(
                    c.cap * range_scale,
                    crate::feedback::INJECTION_6581_OHMS,
                ),
            )
        }
        ChipModel::Mos8580 => {
            let mut c = cfg.circuit.mos8580;
            if let Some(v) = supply {
                c.vdd = v;
            }
            rate_8580(&c, range_scale).max(crate::feedback::required_substeps_per_second(
                c.cap * range_scale,
                crate::feedback::INJECTION_8580_OHMS,
            ))
        }
    };
    rate.max(crate::feedback::EXT_REQUIRED_RATE)
}
