//! Measure real continuous-supply SID transitions and rendering.
use sidv_core::{ChipConfig, ChipModel, Sid, SupplyStatus, VddSteps};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
}
struct Counting;
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if MEASURING.try_with(Cell::get).unwrap_or(false) {
            ALLOCATIONS.with(|v| v.set(v.get() + 1));
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if MEASURING.try_with(Cell::get).unwrap_or(false) {
            FREES.with(|v| v.set(v.get() + 1));
        }
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if MEASURING.try_with(Cell::get).unwrap_or(false) {
            ALLOCATIONS.with(|v| v.set(v.get() + 1));
            FREES.with(|v| v.set(v.get() + 1));
        }
        unsafe { System.realloc(ptr, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
#[ignore = "Continuous supply candidate is inactive until realtime capacity is resolved"]
fn fractional_supply_sweep_and_bank_handover_do_no_callback_resource_work() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let cfg = ChipConfig::new(model);
        let base = match model {
            ChipModel::Mos6581 => cfg.circuit.mos6581.vdd,
            ChipModel::Mos8580 => cfg.circuit.mos8580.vdd,
        };
        let mut sid = Sid::from_chip_config(&cfg);
        let first = VddSteps::prepare(&cfg, base - 1.0, base + 1.5);
        let next = VddSteps::prepare(&cfg, base - 1.0, base + 1.5);
        sid.set_vdd_steps(first);
        sid.set_live_res_drive(0.25);
        sid.set_live_ext_feedback(0.25);
        assert_eq!(sid.set_live_vdd(base + 0.25), SupplyStatus::Applied);
        let activity = sidv_core::resource_activity();
        let mut out = [0.0f64; 128];
        ALLOCATIONS.with(|v| v.set(0));
        FREES.with(|v| v.set(0));
        MEASURING.with(|v| v.set(true));
        let mut accepted = true;
        for offset in [0.125, 0.249, 0.25, 0.499, 0.5, 0.501, 0.75, 1.0, 0.25] {
            accepted &= sid.set_live_vdd(base + offset) == SupplyStatus::Applied;
            let _ = sid.sample(64, &mut out, 1);
        }
        let retired = sid.replace_vdd_steps(next);
        accepted &= sid.set_live_vdd(base + 0.375) == SupplyStatus::Applied;
        let result = sid.sample(512, &mut out, 1);
        MEASURING.with(|v| v.set(false));
        assert!(accepted && result.0 > 0);
        assert_eq!(ALLOCATIONS.with(Cell::get), 0, "{model:?}");
        assert_eq!(FREES.with(Cell::get), 0, "{model:?}");
        assert_eq!(sidv_core::resource_activity(), activity, "{model:?}");
        assert!(out[..result.0].iter().all(|v| v.is_finite()));
        drop(retired);
    }
}
