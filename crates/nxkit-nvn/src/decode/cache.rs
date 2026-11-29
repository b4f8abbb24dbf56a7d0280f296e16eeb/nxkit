//! The cache of recording summaries.
//!
//! Games reuse recordings. Breath of the Wild records the commands of each model once and submits them in every frame.
//! The cache keeps the [`Summary`] of a recording by its handle, so a later submit does not decode again.
//!
//! A summary is valid for the inherited state that it needs. A handle can have several summaries for different states.
//! A summary is dropped when the game writes its command memory again, and so are the summaries of the recordings that call it.
//! A summary is also dropped when a texture address or a handle that it resolved now names something else.

use std::collections::BTreeMap;

/// A map/set with the fast hasher of `foldhash`. The keys are addresses and ids, so the map needs no protection against
/// crafted keys.
type HashMap<K, V> = std::collections::HashMap<K, V, foldhash::fast::RandomState>;

pub(crate) type HandleCache = [(u64, Option<TexId>, u32); 64];

use crate::decode::{Ref, State, Summary};
use crate::descriptors::Descriptors;
use crate::record::RecordChunk;
use crate::resource::{ResourceTable, TexId};

/// The most summaries that one handle keeps. The oldest goes first.
pub const MAX_ENTRIES_PER_HANDLE: usize = 64;
/// A summary is stable after this many hits.
pub const STABLE_HITS: u32 = 3;

/// The counters of the cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Lookups that found a valid summary.
    pub hits: u64,
    /// Lookups that decoded a recording.
    pub misses: u64,
    /// Handles that lost their summaries because the command memory changed.
    pub invalidations: u64,
    /// Summaries that were dropped because a texture or a handle changed.
    pub revalidations: u64,
    /// Summaries that were dropped because a handle had too many.
    pub evictions: u64,
    /// Addresses and handles that named no texture, counted at decode.
    pub unresolved: u64,
}

/// The summaries of one handle and the one that answered last.
#[derive(Debug, Default)]
struct Entries {
    list: Vec<Summary>,
    /// Mirrors `list[i].key_hash` in a dense array (8 entries per cache line).
    hashes: Vec<u64>,
    /// `Some(needs)` while every entry in `list` shares the exact same `Needs`.
    uniform_needs: Option<crate::decode::Needs>,
    /// True once `list` contains entries with differing `Needs`.
    mixed_needs: bool,
    /// Next slot to overwrite when `list.len() == MAX_ENTRIES_PER_HANDLE` (O(1) FIFO eviction).
    evict_pos: usize,
    // a hint: a game submits the same recording under the same state again and again
    recent: usize,
    /// Summaries dropped because the list was full, and hits, since the handle was first seen.
    evicted: u32,
    hits: u32,
    /// A handle that is called with more states than [`MAX_ENTRIES_PER_HANDLE`] (a model recording that runs once per
    /// instance) drops its summaries as fast as it makes them. It keeps one summary, the last, and a lookup looks only
    /// at that one. It stays in `by_start` and `parents`, so a write to its memory still drops its callers.
    cold: bool,
}

impl Entries {
    fn clear_list(&mut self) {
        self.list.clear();
        self.hashes.clear();
        self.uniform_needs = None;
        self.mixed_needs = false;
        self.evict_pos = 0;
        self.recent = 0;
    }

    fn note_needs(&mut self, needs: crate::decode::Needs) {
        if self.list.is_empty() {
            self.uniform_needs = Some(needs);
            self.mixed_needs = false;
        } else if !self.mixed_needs && self.uniform_needs != Some(needs) {
            self.mixed_needs = true;
            self.uniform_needs = None;
        }
    }

    fn push_or_evict(&mut self, s: Summary, evictions: &mut u64) -> usize {
        if self.cold {
            self.clear_list();
        } else if self.list.len() >= MAX_ENTRIES_PER_HANDLE {
            *evictions += 1;
            self.evicted += 1;
            if self.evicted >= COLD_AFTER && self.hits.saturating_mul(COLD_RATIO) < self.evicted {
                self.cold = true;
                self.clear_list();
            } else {
                let idx = self.evict_pos % self.list.len();
                let h = s.key_hash;
                let n = s.needs;
                self.list[idx] = s;
                self.hashes[idx] = h;
                if self.uniform_needs != Some(n) {
                    self.mixed_needs = true;
                    self.uniform_needs = None;
                }
                self.evict_pos = (idx + 1) % MAX_ENTRIES_PER_HANDLE;
                self.recent = idx;
                return idx;
            }
        }
        let h = s.key_hash;
        self.note_needs(s.needs);
        self.list.push(s);
        self.hashes.push(h);
        let idx = self.list.len() - 1;
        self.recent = idx;
        idx
    }

    fn remove_at(&mut self, i: usize) {
        self.list.remove(i);
        self.hashes.remove(i);
        self.recent = 0;
        if self.list.is_empty() {
            self.uniform_needs = None;
            self.mixed_needs = false;
            self.evict_pos = 0;
        } else if self.evict_pos > i {
            self.evict_pos -= 1;
        } else if self.evict_pos >= self.list.len() {
            self.evict_pos = 0;
        }
    }
}

/// A handle with this many evictions turns cold when it had fewer than one hit per [`COLD_RATIO`] evictions.
const COLD_AFTER: u32 = 64;
const COLD_RATIO: u32 = 8;

/// Reusable scratch buffers for [`crate::decode::build::Builder`] across misses.
#[derive(Debug, Default)]
pub(crate) struct BuilderScratch {
    pub(crate) undo_tex: Vec<(u8, Option<TexId>)>,
    pub(crate) undo_img: Vec<(u8, Option<TexId>)>,
    pub(crate) scratch: Vec<TexId>,
}

/// Reusable scratch buffers for [`crate::decode`] across misses so decoding needs no per-call reader or set allocations.
#[derive(Debug)]
pub(crate) struct DecodeScratch {
    pub(crate) readers: [RecordChunk; crate::decode::MAX_CALL_DEPTH as usize + 1],
    pub(crate) handle_cache: HandleCache,
    handle_gen: u32,
    pub(crate) dedup_refs: std::collections::HashSet<Ref, foldhash::fast::FixedState>,
    pub(crate) dedup_children: std::collections::HashSet<u64, foldhash::fast::FixedState>,
    pub(crate) builder_pool: Vec<BuilderScratch>,
}

impl Default for DecodeScratch {
    fn default() -> Self {
        let state = foldhash::fast::FixedState::default();
        Self {
            readers: std::array::from_fn(|_| RecordChunk::new()),
            handle_cache: [(0, None, 0); 64],
            handle_gen: 0,
            dedup_refs: std::collections::HashSet::with_hasher(state.clone()),
            dedup_children: std::collections::HashSet::with_hasher(state),
            builder_pool: Vec::new(),
        }
    }
}

impl DecodeScratch {
    /// Invalidates buffered record chunks across all call depths.
    pub(crate) fn invalidate_readers(&mut self) {
        for r in &mut self.readers {
            r.invalidate();
        }
    }

    /// Returns a fresh non-zero generation tag for the shared handle cache, clearing stale tags on wrap.
    pub(crate) fn next_handle_gen(&mut self) -> u32 {
        if self.handle_gen == u32::MAX {
            for entry in &mut self.handle_cache {
                entry.2 = 0;
            }
            self.handle_gen = 1;
        } else {
            self.handle_gen += 1;
        }
        self.handle_gen
    }
}

/// The summaries of the recordings of the game.
#[derive(Debug, Default)]
pub struct RecCache {
    entries: HashMap<u64, Entries>,
    // (start, handle) to end, for the recordings that occupy command memory
    by_start: BTreeMap<(u64, u64), u64>,
    parents: HashMap<u64, Vec<u64>>,
    longest: u64,
    pub(crate) scratch: DecodeScratch,
    /// The counters.
    pub stats: CacheStats,
    /// The counters and clocks of `NXKIT_DIAG=decodeprof`.
    pub prof: crate::prof::DecodeProf,
}

impl RecCache {
    /// An empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of handles that have a summary.
    pub fn handles(&self) -> usize {
        self.entries.len()
    }

    /// The summary at an index of a handle.
    pub fn entry(&self, handle: u64, index: usize) -> Option<&Summary> {
        self.entries.get(&handle)?.list.get(index)
    }

    /// Appends queue-ordering marks from any cached summary for `handle`, returning `true` on hit.
    ///
    /// Queue marks depend only on the recorded command words (never on inherited queue state or
    /// texture/descriptor epochs), and `RecCache` invalidates handles on any command-memory write.
    pub(crate) fn cached_queue_marks(
        &self,
        handle: u64,
        out: &mut Vec<crate::marks::MarkOp>,
    ) -> bool {
        let Some(s) = self.entries.get(&handle).and_then(|e| e.list.first()) else {
            return false;
        };
        for m in &s.stream.marks {
            if m.op.orders_queues() {
                out.push(m.op);
            }
        }
        true
    }

    /// Finds a summary of `handle` that fits the inherited state and still holds.
    pub fn find(
        &mut self,
        handle: u64,
        inherited: &State,
        table: &ResourceTable,
        desc: &Descriptors,
        mem: &impl crate::mem::GuestMem,
    ) -> Option<usize> {
        let e = self.entries.get_mut(&handle)?;
        let fits = |s: &Summary| s.key.matches(&s.needs, inherited);
        let i = match e.list.get(e.recent) {
            Some(s) if fits(s) => e.recent,
            _ if e.cold => return None,
            _ => {
                let mut found = None;
                if let Some(needs) = e.uniform_needs {
                    let h = crate::decode::Key::hash_of(&needs, inherited);
                    for (i, &sh) in e.hashes.iter().enumerate() {
                        if i != e.recent && sh == h && fits(&e.list[i]) {
                            found = Some(i);
                            break;
                        }
                    }
                } else {
                    // Mixed-needs fallback: memoize the inherited-state hash across runs of equal needs.
                    let mut memo: Option<(crate::decode::Needs, u64)> = None;
                    for (i, &sh) in e.hashes.iter().enumerate() {
                        if i == e.recent {
                            continue;
                        }
                        let n_s = e.list[i].needs;
                        let h = match memo {
                            Some((n, h)) if n == n_s => h,
                            _ => {
                                let h = crate::decode::Key::hash_of(&n_s, inherited);
                                memo = Some((n_s, h));
                                h
                            }
                        };
                        if sh == h && fits(&e.list[i]) {
                            found = Some(i);
                            break;
                        }
                    }
                }
                found?
            }
        };
        let clock = crate::prof::Clock::start();
        let ok = Self::still_holds(&mut e.list[i], table, desc, mem, &mut self.prof);
        self.prof.ns_refs += clock.ns();
        if !ok {
            self.prof.dropped += 1;
            e.remove_at(i);
            self.stats.revalidations += 1;
            return None;
        }
        e.recent = i;
        e.hits = e.hits.saturating_add(1);
        e.list[i].hits = e.list[i].hits.saturating_add(1);
        self.stats.hits += 1;
        Some(i)
    }

    /// True when every resolution of the summary is still the same. A texture address or a handle can only resolve to
    /// something else when a texture or a pool slot changed, and both count their changes, so a summary that was
    /// checked at the current counts is not walked again. A deferred bind reads guest memory, which changes without
    /// notice, so those are always read.
    fn still_holds(
        s: &mut Summary,
        table: &ResourceTable,
        desc: &Descriptors,
        mem: &impl crate::mem::GuestMem,
        prof: &mut crate::prof::DecodeProf,
    ) -> bool {
        let (t_ep, d_ep) = (table.epoch(), desc.epoch());
        let check_addr = s.checked.0 != t_ep;
        let check_handle = s.checked.1 != d_ep;
        if !check_addr && !check_handle {
            prof.epoch_skips += 1;
        } else {
            if !s.refs.is_empty() {
                let mut checked = 0u64;
                let same = s.refs.iter().all(|r| match *r {
                    crate::decode::Ref::Addr(..) if check_addr => {
                        checked += 1;
                        r.holds(table, desc, mem)
                    }
                    crate::decode::Ref::Handle(..) if check_handle => {
                        checked += 1;
                        r.holds(table, desc, mem)
                    }
                    _ => true,
                });
                prof.refs_checked += checked;
                if !same {
                    return false;
                }
            }
            s.checked = (t_ep, d_ep);
        }
        s.deferred.iter().all(|r| r.holds(table, desc, mem))
    }

    /// Keeps a summary and returns its index. A new recording drops the summaries of the memory that it overwrote.
    pub fn insert(&mut self, handle: u64, s: Summary) -> usize {
        let fresh = !self.entries.contains_key(&handle);
        if fresh {
            for r in &s.spans {
                self.longest = self.longest.max(r.end - r.start);
                self.by_start.insert((r.start, handle), r.end);
            }
        }
        for &c in &s.children {
            let ps = self.parents.entry(c).or_default();
            if !ps.contains(&handle) {
                ps.push(handle);
            }
        }
        let e = self.entries.entry(handle).or_default();
        e.push_or_evict(s, &mut self.stats.evictions)
    }

    /// Tells that the game wrote `[start, end)` of host memory.
    /// Every handle whose records overlap loses its summaries. The recordings that call it lose theirs too.
    pub fn invalidate(&mut self, start: u64, end: u64) {
        self.scratch.invalidate_readers();
        let from = (start.saturating_sub(self.longest), 0);
        let hit: Vec<u64> = self
            .by_start
            .range(from..(end, 0))
            .filter(|((_, _), e)| **e > start)
            .map(|((_, h), _)| *h)
            .collect();
        for h in hit {
            self.drop_handle(h);
        }
    }

    fn drop_handle(&mut self, handle: u64) {
        let Some(Entries { list, .. }) = self.entries.remove(&handle) else {
            return;
        };
        self.stats.invalidations += 1;
        for s in &list {
            for r in &s.spans {
                self.by_start.remove(&(r.start, handle));
            }
            for c in &s.children {
                if let Some(p) = self.parents.get_mut(c)
                    && let Some(idx) = p.iter().position(|&h| h == handle)
                {
                    p.swap_remove(idx);
                }
            }
        }
        for p in self.parents.remove(&handle).into_iter().flatten() {
            self.drop_handle(p);
        }
    }

    /// The summaries that could become indirect command buffers and are stable: no blocking command and enough hits.
    /// The result is the handle, the number of draws and the number of hits. The limits of Metal are not checked here.
    pub fn icb_candidates(&self) -> Vec<(u64, u32, u32)> {
        let mut out: Vec<_> = self
            .entries
            .iter()
            .flat_map(|(h, l)| l.list.iter().map(move |s| (*h, s)))
            .filter(|(_, s)| s.blockers == 0 && s.draws > 0 && s.hits >= STABLE_HITS)
            .map(|(h, s)| (h, s.draws, s.hits))
            .collect();
        out.sort_unstable();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Delta, Key, Needs};
    use crate::frame::CmdStream;
    use crate::mem::VecMem;
    use crate::resource::TexId;

    fn make_summary(
        needs: Needs,
        st: &State,
        span: std::ops::Range<u64>,
        children: Vec<u64>,
    ) -> Summary {
        let key = Key::of(&needs, st);
        let key_hash = key.hash_value();
        Summary {
            stream: CmdStream::new(),
            needs,
            key,
            key_hash,
            delta: Delta::default(),
            refs: Vec::new(),
            children,
            spans: [span].into(),
            blockers: 0,
            draws: 0,
            unresolved: 0,
            hits: 0,
            checked: (0, 0),
            deferred: Vec::new(),
        }
    }

    #[test]
    fn uniform_needs_hash_scan_hits_and_misses_and_mixed_needs_falls_back() {
        let mut cache = RecCache::new();
        let table = ResourceTable::new();
        let desc = Descriptors::new();
        let mem = VecMem::new(0, 64);
        let needs_a = Needs {
            tex: 1u128 << 2,
            ..Needs::default()
        };
        let needs_b = Needs {
            tex: 1u128 << 5,
            ..Needs::default()
        };
        let mut st1 = State::default();
        st1.set_tex(2, Some(TexId(10)));
        let mut st2 = State::default();
        st2.set_tex(2, Some(TexId(20)));
        cache.insert(0x100, make_summary(needs_a, &st1, 0x100..0x110, vec![]));
        cache.insert(0x100, make_summary(needs_a, &st2, 0x100..0x110, vec![]));
        assert_eq!(cache.entries[&0x100].uniform_needs, Some(needs_a));

        // Recent is index 1 (st2); lookup with st1 exercises the uniform_needs hash scan.
        assert_eq!(cache.find(0x100, &st1, &table, &desc, &mem), Some(0));
        let mut st3 = State::default();
        st3.set_tex(2, Some(TexId(30)));
        assert_eq!(cache.find(0x100, &st3, &table, &desc, &mem), None);

        // Inserting a distinct Needs switches to mixed_needs fallback without breaking lookups.
        let mut st4 = State::default();
        st4.set_tex(5, Some(TexId(99)));
        cache.insert(0x100, make_summary(needs_b, &st4, 0x100..0x110, vec![]));
        assert!(cache.entries[&0x100].mixed_needs);
        assert_eq!(cache.find(0x100, &st1, &table, &desc, &mem), Some(0));
        assert_eq!(cache.find(0x100, &st4, &table, &desc, &mem), Some(2));
    }

    #[test]
    fn ring_eviction_and_cold_transition_plus_cascading_parents() {
        let mut cache = RecCache::new();
        let table = ResourceTable::new();
        let desc = Descriptors::new();
        let mem = VecMem::new(0, 64);
        let needs = Needs {
            tex: 1u128 << 1,
            ..Needs::default()
        };
        let st_n = |id: u32| {
            let mut st = State::default();
            st.set_tex(1, Some(TexId(id)));
            st
        };
        // Insert MAX_ENTRIES_PER_HANDLE + COLD_AFTER distinct states with zero hits -> ring evicts then turns cold.
        for id in 0..(MAX_ENTRIES_PER_HANDLE as u32 + COLD_AFTER) {
            cache.insert(0x200, make_summary(needs, &st_n(id), 0x200..0x210, vec![]));
        }
        assert!(cache.entries[&0x200].cold);
        assert_eq!(cache.entries[&0x200].list.len(), 1);
        assert_eq!(cache.entries[&0x200].hashes.len(), 1);
        assert!(cache.find(0x200, &st_n(0), &table, &desc, &mem).is_none());

        // Child + duplicate children in parent summary: invalidating child cascades cleanly once.
        cache.insert(0x300, make_summary(needs, &st_n(1), 0x300..0x320, vec![]));
        cache.insert(
            0x400,
            make_summary(needs, &st_n(1), 0x400..0x420, vec![0x300, 0x300]),
        );
        assert_eq!(cache.handles(), 3);
        cache.invalidate(0x310, 0x314);
        assert_eq!(cache.handles(), 1);
    }
}
