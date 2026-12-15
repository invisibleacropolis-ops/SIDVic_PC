//! Floating capacitor voltage; no wrapping charge or bounded integer current.
use super::config::{FilterModelConfig, StepPlan};

#[derive(Clone)]
pub struct Integrator6581 {
    pub(super) vc: f64,
    last_delta: f64,
    snake_k: f64,
    vcr_k: f64,
    vw_half_sq: f64,
}
impl Integrator6581 {
    pub(crate) fn inherit_state(&mut self, old: &Self) {
        self.vc = old.vc;
        self.last_delta = old.last_delta;
    }
    pub fn new(c: &FilterModelConfig) -> Self {
        Self {
            vc: 0.0,
            last_delta: 0.0,
            snake_k: c.snake_scale(1.0),
            vcr_k: c.vcr_scale(1.0),
            vw_half_sq: c.vw_half_sq(0.0),
        }
    }
    pub fn rebind(&mut self, c: &FilterModelConfig, plan: StepPlan) {
        self.snake_k = c.snake_scale(plan.mult);
        self.vcr_k = c.vcr_scale(plan.mult);
    }
    pub fn set_vw(&mut self, c: &FilterModelConfig, v: f64) {
        self.vw_half_sq = c.vw_half_sq(v);
    }
    pub fn reset(&mut self) {
        self.vc = 0.0;
        self.last_delta = 0.0;
    }
    #[inline(always)]
    pub(super) fn node_and_output(&self, c: &FilterModelConfig, vc: f64) -> (f64, f64) {
        let w = vc * (1.0 / 16384.0);
        let vx = c.capacitor_node(w);
        (vx, vx - w)
    }
    #[inline(always)]
    pub(super) fn output_at(&self, c: &FilterModelConfig, vc: f64) -> f64 {
        let w = vc * (1.0 / 16384.0);
        c.capacitor_node(w) - w
    }
    #[inline(always)]
    pub(super) fn delta_with_vx(&self, c: &FilterModelConfig, vx: f64, vi: f64) -> f64 {
        c.current_increment_fast(vx, vi, self.vw_half_sq, self.snake_k, self.vcr_k)
    }
    #[inline(always)]
    pub(super) fn commit(&mut self, vc: f64) {
        self.last_delta = vc - self.vc;
        self.vc = vc;
    }
    pub(crate) fn physical_coordinates(&self, c: &FilterModelConfig) -> (f64, f64, f64, u64) {
        let w = self.vc * (1.0 / 16384.0);
        (w, self.last_delta * (1.0 / 16384.0), c.capacitor_node(w), 0)
    }
    pub(crate) fn restore_voltage(&mut self, c: &FilterModelConfig, volts: f64) -> f64 {
        self.vc = volts * c.get_n16() * 16384.0;
        self.last_delta = 0.0;
        self.output_at(c, self.vc)
    }
}
