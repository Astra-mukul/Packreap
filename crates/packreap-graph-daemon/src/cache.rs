//! Bounded, generation-stamped hot cache for read-heavy requests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use serde_json::Value;

use crate::protocol::Request;

/// Upper bound on cached responses before the cache is reset wholesale.
const MAX_CACHE_ENTRIES: usize = 512;

/// Snapshot of hot-cache counters exposed through the daemon status endpoint.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CacheStats {
    /// Cached responses currently held.
    pub entries: usize,
    /// Successful lookups since startup.
    pub hits: u64,
    /// Missed lookups since startup.
    pub misses: u64,
    /// Current cache generation.
    pub generation: u64,
}

#[derive(Default)]
struct CacheInner {
    generation: u64,
    entries: HashMap<Request, Value>,
}

/// In-memory cache of serialized responses, invalidated on every graph change.
pub(crate) struct HotCache {
    inner: Mutex<CacheInner>,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl HotCache {
    pub(crate) fn new() -> Self {
        Self {
            inner: Mutex::new(CacheInner::default()),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    /// Current generation; pass this to [`HotCache::insert`] to avoid storing
    /// results computed against a graph that has since changed.
    pub(crate) fn generation(&self) -> u64 {
        self.inner.lock().generation
    }

    /// Look up a cached response, updating hit/miss counters.
    pub(crate) fn get(&self, key: &Request) -> Option<Value> {
        let value = self.inner.lock().entries.get(key).cloned();
        if value.is_some() {
            self.hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.misses.fetch_add(1, Ordering::Relaxed);
        }
        value
    }

    /// Store a response if the graph generation is still the one the result was
    /// computed from.
    pub(crate) fn insert(&self, generation: u64, key: Request, value: Value) {
        let mut inner = self.inner.lock();
        if inner.generation != generation {
            return;
        }
        if inner.entries.len() >= MAX_CACHE_ENTRIES {
            inner.entries.clear();
        }
        inner.entries.insert(key, value);
    }

    /// Drop every cached response and bump the generation.
    pub(crate) fn invalidate(&self) -> u64 {
        let mut inner = self.inner.lock();
        inner.entries.clear();
        inner.generation = inner.generation.wrapping_add(1);
        inner.generation
    }

    /// Read counters and entry count.
    pub(crate) fn stats(&self) -> CacheStats {
        let inner = self.inner.lock();
        CacheStats {
            entries: inner.entries.len(),
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            generation: inner.generation,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn key(query: &str) -> Request {
        Request::SearchSymbols {
            query: query.to_string(),
            kind: None,
            limit: None,
        }
    }

    #[test]
    fn stores_and_serves_values_within_a_generation() {
        let cache = HotCache::new();
        let generation = cache.generation();
        assert!(cache.get(&key("graph")).is_none());
        cache.insert(generation, key("graph"), json!(["hit"]));
        assert_eq!(cache.get(&key("graph")), Some(json!(["hit"])));
        let stats = cache.stats();
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.hits, 1);
        assert_eq!(stats.misses, 1);
    }

    #[test]
    fn rejects_results_computed_before_an_invalidation() {
        let cache = HotCache::new();
        let stale_generation = cache.generation();
        let current = cache.invalidate();
        assert_eq!(current, stale_generation + 1);
        cache.insert(stale_generation, key("graph"), json!("stale"));
        assert!(cache.get(&key("graph")).is_none());
    }

    #[test]
    fn invalidate_clears_entries_and_bumps_generation() {
        let cache = HotCache::new();
        let generation = cache.generation();
        cache.insert(generation, key("graph"), json!("fresh"));
        assert_eq!(cache.stats().entries, 1);
        let next = cache.invalidate();
        assert_eq!(next, generation + 1);
        assert_eq!(cache.stats().entries, 0);
        assert!(cache.get(&key("graph")).is_none());
    }

    #[test]
    fn cache_resets_when_full() {
        let cache = HotCache::new();
        let generation = cache.generation();
        for index in 0..MAX_CACHE_ENTRIES {
            cache.insert(generation, key(&format!("q{index}")), json!(index));
        }
        assert_eq!(cache.stats().entries, MAX_CACHE_ENTRIES);
        cache.insert(generation, key("overflow"), json!("new"));
        assert_eq!(cache.stats().entries, 1);
        assert_eq!(cache.get(&key("overflow")), Some(json!("new")));
    }
}
