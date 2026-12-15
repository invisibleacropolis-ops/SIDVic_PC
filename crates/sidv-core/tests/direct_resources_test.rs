//! Count actual allocator/resource work around the real direct SID path.
use sidv_core::{CheckedConfig, ChipConfig, ChipModel, PreparedConfig, Sid};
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
fn actual_direct_stream_and_pending_queue_handover_do_no_callback_resource_work() {
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut cfg = ChipConfig::new(model);
        cfg.clock_freq = 50_000;
        cfg.sample_freq = 192_000;
        cfg.circuit.clock_bend = 1.0 / 128.0;
        cfg.circuit.res_drive = 0.6;
        cfg.circuit.ext_feedback = 0.25;
        let mut sid = Sid::from_chip_config(&cfg);
        for (r, v) in [(0, 52), (1, 18), (4, 0x21), (6, 0xf0), (24, 15)] {
            sid.write(r, v);
        }
        let mut prepared = PreparedConfig::build(CheckedConfig::new(cfg).unwrap(), 31);
        // Evict its coefficient cache entry. Each chip must retain its own Arc;
        // live edits/handover must not try to recover it through the cache.
        for rate in 48_000..48_012 {
            let mut other = cfg;
            other.sample_freq = rate;
            sidv_core::prepare_reconstruction(&other);
        }
        let before = sidv_core::resource_activity();
        let mut first = [0.0f64; 1];
        let mut rest = [0.0f64; 1024];
        ALLOCATIONS.with(|v| v.set(0));
        FREES.with(|v| v.set(0));
        MEASURING.with(|v| v.set(true));
        let result = sid.sample(1, &mut first, 1);
        sid.set_live_res_drive(0.8);
        sid.set_live_ext_feedback(0.5);
        sid.set_live_clock(8.0);
        sid.apply_prepared(&mut prepared);
        let drained = sid.sample(0, &mut rest, 1);
        let future = sid.sample(128, &mut rest, 1);
        MEASURING.with(|v| v.set(false));
        assert_eq!(result, (1, 0));
        assert_eq!(drained, (490, 0));
        assert_eq!(future.1, 0);
        assert!(future.0 > 0);
        assert_eq!(ALLOCATIONS.with(Cell::get), 0);
        assert_eq!(FREES.with(Cell::get), 0);
        assert_eq!(sidv_core::resource_activity(), before);
        assert!(rest[..future.0].iter().all(|v| v.is_finite()));
    }
}
