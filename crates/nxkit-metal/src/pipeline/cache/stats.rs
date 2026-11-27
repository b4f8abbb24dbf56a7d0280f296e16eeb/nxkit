//! The counters of the pipeline cache, and closing the archive shards once the prewarm is over.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{MetalError, Result};

use super::{CachedEntry, Entry, PipelineCache};

impl PipelineCache {
    /// The number of lookups that found a pipeline.
    pub fn hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }

    /// The number of pipelines built through the compiler (an archive hit counts too).
    pub fn builds(&self) -> u64 {
        self.builds.load(Ordering::Relaxed)
    }

    /// Number of pipelines currently resident in the cache.
    pub fn len(&self) -> usize {
        self.entries.read().map_or(0, |m| m.len())
    }

    /// True when the cache currently holds no resident pipelines.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of pipelines evicted to stay within `ArchiveConfig::max_entries`.
    pub fn evictions(&self) -> u64 {
        self.evictions.load(Ordering::Relaxed)
    }

    /// True when an archive was found and attached: the single archive or the index of the shards.
    pub fn has_archive(&self) -> bool {
        self.loaded_archive
    }

    /// The shards of the archive: (files in the index, pipelines in it, open now, opened since the start). None when
    /// the cache has no shards.
    pub fn shard_stats(&self) -> Option<(usize, usize, usize, u64)> {
        self.shards
            .as_ref()
            .map(|s| (s.shards(), s.pipelines(), s.open_now(), s.opens()))
    }

    /// The pairs of functions that have exact pipelines (recorded states archived fully specialized) in the shards. 0
    /// without shards.
    pub fn exact_pairs(&self) -> usize {
        self.shards.as_ref().map_or(0, |s| s.exact_pairs())
    }

    /// Closes every open archive shard. `newArchiveWithURL` keeps the whole file in malloc memory, and once the
    /// prewarm made the pipelines of the list the shards sit idle: they are the first memory that the system
    /// compresses, and a later lookup then waits for the decompression. A later lookup opens its shard again.
    /// Returns how many were open.
    pub fn close_shards(&self) -> usize {
        self.shards.as_ref().map_or(0, |s| s.close_all())
    }

    /// Inserts a compiled/loaded pipeline under `key`, evicting least-recently-used entries if `max_entries > 0`
    /// and the cache is full. Returns `true` when `key` was not already present.
    pub(super) fn insert_cached(&self, key: u64, entry: Entry) -> Result<bool> {
        let tick = self.clock.fetch_add(1, Ordering::Relaxed) + 1;
        let mut map = self
            .entries
            .write()
            .map_err(|_| MetalError::Invalid("pipeline cache lock poisoned"))?;
        if self.max_entries > 0 && !map.contains_key(&key) && map.len() >= self.max_entries {
            self.evict_lru_locked(&mut map);
        }
        Ok(map
            .insert(
                key,
                CachedEntry {
                    entry,
                    last_used: AtomicU64::new(tick),
                },
            )
            .is_none())
    }

    fn evict_lru_locked(&self, map: &mut HashMap<u64, CachedEntry>) {
        let drop_batch = (self.max_entries / 8).max(1);
        let target = self.max_entries.saturating_sub(drop_batch);
        if map.len() <= target {
            return;
        }
        let to_drop = map.len() - target;
        let mut order: Vec<(u64, u64)> = map
            .iter()
            .map(|(&k, v)| (v.last_used.load(Ordering::Relaxed), k))
            .collect();
        order.select_nth_unstable(to_drop - 1);
        let mut dropped = 0u64;
        for &(_, k) in &order[..to_drop] {
            if map.remove(&k).is_some() {
                crate::memstats::pipeline_dropped();
                dropped += 1;
            }
        }
        if dropped > 0 {
            self.evictions.fetch_add(dropped, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::device::Context;
    use crate::pipeline::{ArchiveConfig, ShaderLibrary};

    const SRC: &str = r#"#include <metal_stdlib>
using namespace metal;
kernel void noop_a(device uint* out [[buffer(0)]]) { *out = 1; }
kernel void noop_b(device uint* out [[buffer(0)]]) { *out = 2; }
kernel void noop_c(device uint* out [[buffer(0)]]) { *out = 3; }
"#;

    #[test]
    fn bounded_cache_evicts_least_recently_used() {
        let Ok(ctx) = Context::system_default() else {
            return;
        };
        let lib = ShaderLibrary::from_source(&ctx, "lru_test", SRC).unwrap();
        let cache = PipelineCache::new(
            &ctx,
            &ArchiveConfig {
                max_entries: 2,
                ..Default::default()
            },
        )
        .unwrap();
        cache.compute(1, &lib, "noop_a").unwrap();
        cache.compute(2, &lib, "noop_b").unwrap();
        assert_eq!(cache.len(), 2);
        // Touch key 1 so key 2 becomes the least recently used entry.
        cache.compute(1, &lib, "noop_a").unwrap();
        assert_eq!(cache.hits(), 1);
        cache.compute(3, &lib, "noop_c").unwrap();
        assert_eq!(cache.evictions(), 1);
        assert_eq!(cache.len(), 2);
        // Key 1 stays resident, while key 2 was evicted and must rebuild.
        cache.compute(1, &lib, "noop_a").unwrap();
        assert_eq!(cache.hits(), 2);
        assert_eq!(cache.builds(), 3);
        cache.compute(2, &lib, "noop_b").unwrap();
        assert_eq!(cache.builds(), 4);
    }
}
