//! Process-wide caches of filter tables, keyed by the exact circuit values they
//! depend on. Building tables is slow (the op-amp stage tables take ~0.2 s), so
//! callers construct owned [`crate::PreparedConfig`] off-thread. The live
//! handover uses its strong handles without consulting this cache.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

/// Number of table sets built since start (tests check that a prepared
/// configuration builds nothing more).
pub(crate) static BUILDS: AtomicUsize = AtomicUsize::new(0);

/// A small cache of `V`s by key; least recently used entries nobody holds are
/// dropped once it is over its limit.
pub(crate) struct Cache<V> {
    #[cfg(feature = "std")]
    entries: std::sync::Mutex<Vec<(Vec<u64>, Arc<V>)>>,
    #[cfg_attr(not(feature = "std"), allow(dead_code))]
    limit: usize,
    #[cfg(not(feature = "std"))]
    _v: core::marker::PhantomData<V>,
}

impl<V> Cache<V> {
    pub(crate) const fn new(limit: usize) -> Self {
        Self {
            #[cfg(feature = "std")]
            entries: std::sync::Mutex::new(Vec::new()),
            limit,
            #[cfg(not(feature = "std"))]
            _v: core::marker::PhantomData,
        }
    }

    /// The cached value for `key`, built (outside the lock) if missing.
    #[cfg(feature = "std")]
    pub(crate) fn get(&self, key: Vec<u64>, build: impl FnOnce() -> V) -> Arc<V> {
        crate::resource_audit::record(1, 0, 0);
        if let Some(v) = self.lookup(&key) {
            return v;
        }
        let built = Arc::new(build());
        crate::resource_audit::record(0, 1, 0);
        BUILDS.fetch_add(1, Ordering::Relaxed);
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, v)) = entries.iter().find(|(k, _)| *k == key) {
            return Arc::clone(v); // another thread built it meanwhile
        }
        entries.push((key, Arc::clone(&built)));
        while entries.len() > self.limit {
            match entries.iter().position(|(_, v)| Arc::strong_count(v) == 1) {
                Some(i) => drop(entries.remove(i)),
                None => break,
            }
        }
        built
    }

    #[cfg(feature = "std")]
    fn lookup(&self, key: &[u64]) -> Option<Arc<V>> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let i = entries.iter().position(|(k, _)| k == key)?;
        let entry = entries.remove(i);
        let v = Arc::clone(&entry.1);
        entries.push(entry); // most recently used last
        Some(v)
    }

    /// Without `std` there is no lock to guard a cache: every call builds.
    #[cfg(not(feature = "std"))]
    pub(crate) fn get(&self, _key: Vec<u64>, build: impl FnOnce() -> V) -> Arc<V> {
        BUILDS.fetch_add(1, Ordering::Relaxed);
        Arc::new(build())
    }
}
