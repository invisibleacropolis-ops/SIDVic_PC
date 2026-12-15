//! Per-thread measurements of actual resource work (not a real-time guarantee).
/// Actual resource operations performed by the calling thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceActivity {
    /// Accesses to global resource caches, including hits.
    pub cache_accesses: usize,
    /// Physical table, DAC or FIR constructions.
    pub builds: usize,
    /// Additional emulated cycles used for filter warm-up/DC estimates.
    pub warm_cycles: u64,
}
#[cfg(feature = "std")]
std::thread_local! {
    static ACTIVITY: core::cell::Cell<ResourceActivity> = const { core::cell::Cell::new(ResourceActivity { cache_accesses: 0, builds: 0, warm_cycles: 0 }) };
}
/// Read this thread's counters. Other workers do not contaminate the result.
pub fn resource_activity() -> ResourceActivity {
    #[cfg(feature = "std")]
    {
        ACTIVITY.with(core::cell::Cell::get)
    }
    #[cfg(not(feature = "std"))]
    {
        ResourceActivity::default()
    }
}
pub(crate) fn record(cache: usize, build: usize, warm: u64) {
    #[cfg(feature = "std")]
    ACTIVITY.with(|a| {
        let mut v = a.get();
        v.cache_accesses += cache;
        v.builds += build;
        v.warm_cycles += warm;
        a.set(v);
    });
    #[cfg(not(feature = "std"))]
    let _ = (cache, build, warm);
}
