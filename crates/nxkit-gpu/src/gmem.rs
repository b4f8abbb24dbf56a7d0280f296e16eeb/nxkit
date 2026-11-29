//! Raw global memory: the pool table (`gmem_map`) and the write log (`gmem_log`) of the translated shaders.
//!
//! A guest shader that loads or stores at an address it read from memory has no storage buffer to go through. The
//! translator (`nxb-xlate` `opt/gts_raw.rs`) then looks the address up in a table of the memory pools and accesses
//! the host address that the entry gives. Each store also sets the bit of its table entry in a write log. This module
//! builds both for the host. The layout is the one of the engine's `dmsh_abi.h` (`DMSH_GMEM_*`) and of
//! `nxb-xlate` `msl/abi.rs`.
//!
//! # The table
//!
//! `ENTRIES` entries of `ENTRY_BYTES` (32) bytes, sorted by start and disjoint:
//!
//! | byte | field |
//! |---|---|
//! | 0 | start of the range, u64, guest GPU address |
//! | 8 | end of the range, u64, exclusive |
//! | 16 | delta, u64: the address the GPU reads is `guest address + delta` (wrapping). It is the real address of the pool minus its guest address, so it is not 0 and it may be negative |
//! | 24 | hint, u32: `chunk << 13 \| entry index` for the 2 MiB chunk `chunk & 8191`, 0 for none |
//! | 28 | padding |
//!
//! Entry 0 is empty (start 0, end 0), so the binary search of the shader always finds an entry. Unused entries after
//! the pools start at `!0`. A pool that overlaps an earlier one keeps only the part past that one's end: every pool is
//! a window of the same guest memory, so any pool that holds an address gives the right host address.
//!
//! The hint of the entry `chunk & 8191` names the entry that holds the whole 2 MiB chunk `chunk`. The shader checks the
//! chunk tag, so a colliding chunk falls back to the search.
//!
//! # The log
//!
//! A bitmap of `ENTRIES` bits: bit `i` of the u32 word `i / 32` is set by a shader that stored through entry `i`. Each
//! draw or dispatch with such a binding gets its own log, cleared, from a ring of logs that belongs to the batch. When
//! the batch slot comes round again (the batch ring has waited for the GPU), the logs are read and the pools that
//! shaders wrote are learned. This is a diagnostic and a hint: guest memory is the buffer itself, so a store through
//! the table reaches it at once and no copy has to follow.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use nxkit_metal::{BATCHES_IN_FLIGHT, Context, DataBuffer};
use nxkit_nvn::diag::{Reason, note, note_n};

use crate::poolreg::{Registry, count_overlapping};
use crate::pools::{Backing, PoolSnapshot};

/// Entries of the table (`GlobalToStorage.GmemMapLog2` = 13).
pub(crate) const ENTRIES: usize = 8192;
/// Bytes of one entry.
pub(crate) const ENTRY_BYTES: usize = 32;
/// Bytes of the table.
pub(crate) const TABLE_BYTES: u64 = (ENTRIES * ENTRY_BYTES) as u64;
/// The hint covers chunks of `1 << HINT_SHIFT` bytes.
pub(crate) const HINT_SHIFT: u32 = 21;
/// Bits of the entry index in a hint.
const HINT_INDEX_BITS: u32 = 13;
/// Bytes of one write log: one bit per entry.
pub(crate) const LOG_BYTES: u64 = (ENTRIES / 8) as u64;
/// Logs a batch can hand out. Later requests wrap across slots.
pub(crate) const LOGS_PER_BATCH: u32 = 32;

/// The table with the ranges of its entries, as the log decoder needs them.
#[cfg(test)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Table {
    /// The bytes to upload, `TABLE_BYTES` long.
    pub(crate) bytes: Vec<u8>,
    /// `(start, end)` of entry `i`. Entry 0 is `(0, 0)`. Only the used entries are listed.
    pub(crate) ranges: Vec<(u64, u64)>,
    /// Pools left out because the table is full.
    pub(crate) over: u32,
}

fn put_u64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

fn init_sentinel_bytes(bytes: &mut [u8]) {
    bytes.fill(0);
    bytes[28..32].copy_from_slice(&1u32.to_le_bytes());
    for k in 1..ENTRIES {
        bytes[k * ENTRY_BYTES..k * ENTRY_BYTES + 8].fill(0xff);
    }
}

fn write_hint(bytes: &mut [u8], dirty: &mut Vec<usize>, c: u64, k: usize) {
    let hint = ((c << HINT_INDEX_BITS) | k as u64) as u32;
    let idx = c as usize % ENTRIES;
    let at = idx * ENTRY_BYTES + 24;
    bytes[at..at + 4].copy_from_slice(&hint.to_le_bytes());
    dirty.push(idx);
}

fn update_table_into(
    bytes: &mut [u8],
    pools: impl IntoIterator<Item = (u64, u64, u64)>,
    ranges: &mut Vec<(u64, u64)>,
    prev_entries: &mut usize,
    dirty_hints: &mut Vec<usize>,
    coalesce: bool,
) -> u32 {
    for idx in dirty_hints.drain(..) {
        bytes[idx * ENTRY_BYTES + 24..idx * ENTRY_BYTES + 28].fill(0);
    }
    ranges.clear();
    ranges.push((0u64, 0u64));
    let (mut end, mut over) = (0u64, 0u32);
    let mut prev_delta: Option<u64> = None;
    for (start, hi, delta) in pools {
        let lo = start.max(end);
        if lo >= hi {
            continue;
        }
        if coalesce && ranges.len() > 1 && lo == end && prev_delta == Some(delta) {
            let prev_idx = ranges.len() - 1;
            ranges[prev_idx].1 = hi;
            put_u64(bytes, prev_idx * ENTRY_BYTES + 8, hi);
            end = hi;
            continue;
        }
        if ranges.len() == ENTRIES {
            over += 1;
            continue;
        }
        let at = ranges.len() * ENTRY_BYTES;
        put_u64(bytes, at, lo);
        put_u64(bytes, at + 8, hi);
        put_u64(bytes, at + 16, delta);
        ranges.push((lo, hi));
        end = hi;
        prev_delta = Some(delta);
    }
    for k in ranges.len()..*prev_entries {
        let at = k * ENTRY_BYTES;
        bytes[at..at + 8].fill(0xff);
        bytes[at + 8..at + 24].fill(0);
    }
    *prev_entries = ranges.len();
    // Each 2 MiB chunk wholly inside an entry gets a hint, plus a disjoint trailing partial chunk (shader checks `addr < end`).
    let (size, max_chunk) = (1u64 << HINT_SHIFT, 1u64 << (32 - HINT_INDEX_BITS));
    for (k, &(lo, hi)) in ranges.iter().enumerate().skip(1) {
        for c in lo.div_ceil(size)..(hi >> HINT_SHIFT).min(max_chunk) {
            write_hint(bytes, dirty_hints, c, k);
        }
        let tail = hi >> HINT_SHIFT;
        let tail_base = tail << HINT_SHIFT;
        if lo <= tail_base
            && hi > tail_base
            && tail < max_chunk
            && !ranges
                .get(k + 1)
                .is_some_and(|&(nlo, _)| (nlo >> HINT_SHIFT) == tail)
        {
            write_hint(bytes, dirty_hints, tail, k);
        }
    }
    let count = ranges.len().saturating_sub(1);
    let step = if count == 0 {
        1u32
    } else {
        (1u32 << (usize::BITS - 1 - count.leading_zeros())).min((ENTRIES / 2) as u32)
    };
    bytes[28..32].copy_from_slice(&step.to_le_bytes());
    over
}

/// Resolves each pool range against `snapshot` using a linear two-pointer scan when snapshots align.
/// When `expand_slabs` is enabled (`!overlap`), pools backed by aligned 2 MiB slabs expand to the full
/// backing `[va_start, va_start + len)` so fragmented sub-pools coalesce into 100%-hinted 2 MiB entries.
fn resolve_all_into<B: Backing>(
    sorted: &[(u64, u64)],
    snapshot: &PoolSnapshot<B>,
    expand_slabs: bool,
    out: &mut Vec<(u64, u64, u64)>,
) -> u32 {
    const SLAB: u64 = 1u64 << HINT_SHIFT;
    out.clear();
    let entries = snapshot.entries();
    let single_whole = expand_slabs && entries.len() == 1;
    let mut j = 0usize;
    let mut run = (0usize, 0usize);
    let mut unresolved = 0u32;
    let mut unsorted = false;
    let mut push_item = |item: (u64, u64, u64)| {
        if let Some(&prev) = out.last() {
            if prev == item {
                return;
            }
            if prev.0 > item.0 || (prev.0 == item.0 && prev.1 < item.1) {
                unsorted = true;
            }
        }
        out.push(item);
    };
    for &(s, e) in sorted {
        while j < entries.len() && entries[j].end <= s {
            j += 1;
        }
        if j < entries.len()
            && entries[j].start <= s
            && e <= entries[j].end
            && let Some(mem) = entries[j].buf.mem()
        {
            let buf = &entries[j].buf;
            let bstart = buf.va_start();
            let blen = buf.len();
            let is_slab = expand_slabs
                && (single_whole
                    || (bstart.is_multiple_of(SLAB) && blen >= SLAB && blen.is_multiple_of(SLAB)));
            if is_slab {
                if j >= run.1 {
                    let mut rs = j;
                    while rs > 0 && Arc::ptr_eq(&entries[rs - 1].buf, buf) {
                        rs -= 1;
                    }
                    let mut re = j + 1;
                    while re < entries.len() && Arc::ptr_eq(&entries[re].buf, buf) {
                        re += 1;
                    }
                    run = (rs, re);
                }
                let bend = bstart.saturating_add(blen);
                let safe_lo = if run.0 > 0 {
                    bstart.max(entries[run.0 - 1].end)
                } else {
                    bstart
                };
                let safe_hi = if run.1 < entries.len() {
                    bend.min(entries[run.1].start)
                } else {
                    bend
                };
                if safe_lo < safe_hi {
                    push_item((safe_lo, safe_hi, mem.real_base().wrapping_sub(bstart)));
                } else {
                    let offset = s - bstart;
                    let real = mem.real_base().wrapping_add(offset);
                    push_item((s, e, real.wrapping_sub(s)));
                }
            } else {
                let offset = s - bstart;
                let real = mem.real_base().wrapping_add(offset);
                push_item((s, e, real.wrapping_sub(s)));
            }
            continue;
        }
        if let Ok(at) = snapshot.resolve(s, e - s) {
            push_item((s, e, at.real.wrapping_sub(s)));
        } else {
            unresolved += 1;
        }
    }
    if unsorted {
        out.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        out.dedup();
    }
    unresolved
}

/// The memory pools of the game, and the table built from them.
pub(crate) struct Gmem {
    /// Every registered pool until it is removed. The table is the union of them.
    pools: Registry,
    /// Counts the changes of `pools`.
    generation: u64,
    /// The generation of `pools` and of the pool snapshot that `table_bytes` was built from.
    built: Option<(u64, u64)>,
    /// The `pools` generation last sorted into `sorted_pools`.
    pools_gen: u64,
    /// Pre-allocated GPU table buffers, one per in-flight batch slot, updated only on content change.
    buffers: [Arc<DataBuffer>; BATCHES_IN_FLIGHT],
    /// The `table_version` currently uploaded into each batch slot's buffer.
    slot_built: [u64; BATCHES_IN_FLIGHT],
    table_bytes: Vec<u8>,
    sorted_pools: Vec<(u64, u64)>,
    prev_entries: usize,
    dirty_hints: Vec<usize>,
    resolved: Vec<(u64, u64, u64)>,
    prev_resolved: Vec<(u64, u64, u64)>,
    table_version: u64,
    ranges: Arc<Vec<(u64, u64)>>,
    logs: Arc<GmemLogs>,
    /// The pools that logs showed written, sorted by start.
    learned: Vec<(u64, u64)>,
    /// Coalesce contiguous equal-delta pools into one entry when write-tracking per sub-pool is disabled (`!overlap`).
    coalesce: bool,
}

impl Gmem {
    pub(crate) fn new(ctx: &Context, coalesce: bool) -> Result<Self, nxkit_metal::MetalError> {
        let b0 = Arc::new(DataBuffer::new(ctx, TABLE_BYTES)?);
        let b1 = Arc::new(DataBuffer::new(ctx, TABLE_BYTES)?);
        let b2 = Arc::new(DataBuffer::new(ctx, TABLE_BYTES)?);
        let mut table_bytes = vec![0u8; TABLE_BYTES as usize];
        init_sentinel_bytes(&mut table_bytes);
        Ok(Self {
            pools: Registry::default(),
            generation: 1,
            built: None,
            pools_gen: 0,
            buffers: [b0, b1, b2],
            slot_built: [0; BATCHES_IN_FLIGHT],
            table_bytes,
            sorted_pools: Vec::new(),
            prev_entries: 1,
            dirty_hints: Vec::new(),
            resolved: Vec::new(),
            prev_resolved: Vec::new(),
            table_version: 0,
            ranges: Arc::new(Vec::new()),
            logs: Arc::new(GmemLogs::new(ctx)?),
            learned: Vec::new(),
            coalesce,
        })
    }

    /// A pool appeared. It is added to the pools it overlaps. None of them is dropped.
    pub(crate) fn add_pool(&mut self, start: u64, len: u64) {
        if self.pools.add(start, len) {
            self.generation += 1;
        }
    }

    /// A pool went away. The oldest registration with this start goes: a newer pool at the same start stays.
    pub(crate) fn remove_pool(&mut self, start: u64) {
        if self.pools.remove(start) {
            self.generation += 1;
        }
    }

    /// Rebuilds the CPU table when the pools or snapshot changed, and uploads it into `region`'s preallocated buffer
    /// when stale. Returns the slot buffer kept alive for the batch.
    pub(crate) fn refresh<B: Backing>(
        &mut self,
        region: usize,
        snapshot: &PoolSnapshot<B>,
    ) -> Option<Arc<DataBuffer>> {
        let stamp = (self.generation, snapshot.generation());
        if self.built != Some(stamp) {
            if self.pools_gen != self.generation {
                self.pools.sorted_into(&mut self.sorted_pools);
                self.pools_gen = self.generation;
            }
            let unresolved = resolve_all_into(
                &self.sorted_pools,
                snapshot,
                self.coalesce,
                &mut self.resolved,
            );
            if self.table_version == 0 || self.resolved != self.prev_resolved {
                let over = if let Some(ranges) = Arc::get_mut(&mut self.ranges) {
                    update_table_into(
                        &mut self.table_bytes,
                        self.resolved.iter().copied(),
                        ranges,
                        &mut self.prev_entries,
                        &mut self.dirty_hints,
                        self.coalesce,
                    )
                } else {
                    let mut ranges = Vec::with_capacity(self.resolved.len().saturating_add(1));
                    let over = update_table_into(
                        &mut self.table_bytes,
                        self.resolved.iter().copied(),
                        &mut ranges,
                        &mut self.prev_entries,
                        &mut self.dirty_hints,
                        self.coalesce,
                    );
                    self.ranges = Arc::new(ranges);
                    over
                };
                self.prev_resolved.clone_from(&self.resolved);
                self.table_version += 1;
                if unresolved != 0 {
                    note_n(Reason::GmemPoolUnresolved, u64::from(unresolved));
                }
                if over != 0 {
                    note_n(Reason::GmemPoolsOver, u64::from(over));
                }
                if crate::diag("gmem") {
                    let overlapping = count_overlapping(&self.sorted_pools);
                    eprintln!(
                        "DIAG gmem table of {} ranges (pools {}, overlapping {}, unresolved {}, over {})",
                        self.ranges.len() - 1,
                        self.sorted_pools.len(),
                        overlapping,
                        unresolved,
                        over
                    );
                }
            } else if unresolved != 0 {
                note_n(Reason::GmemPoolUnresolved, u64::from(unresolved));
            }
            self.built = Some(stamp);
        }
        let buf = &self.buffers[region];
        if self.slot_built[region] != self.table_version {
            if let Err(e) = buf.write(0, &self.table_bytes) {
                note(Reason::GmemPoolsOver, format_args!("table buffer: {e:?}"));
                return None;
            }
            self.slot_built[region] = self.table_version;
        }
        Some(Arc::clone(buf))
    }

    /// The logs of the batches.
    pub(crate) fn logs(&self) -> &Arc<GmemLogs> {
        &self.logs
    }

    /// The ranges of the table the current batch binds.
    pub(crate) fn ranges(&self) -> Arc<Vec<(u64, u64)>> {
        self.ranges.clone()
    }

    /// The pools that shaders wrote through raw pointers, as far as the logs of finished batches showed.
    pub(crate) fn learned(&self) -> &[(u64, u64)] {
        &self.learned
    }

    /// Reads the logs of the batch that used `region` before and learns its pools. Call it when the batch ring has
    /// waited for that batch.
    pub(crate) fn learn(&mut self, region: usize) {
        for r in self.logs.drain(region) {
            if let Err(at) = self.learned.binary_search(&r) {
                self.learned.insert(at, r);
                note(
                    Reason::GmemPoolWritten,
                    format_args!("{:#x}..{:#x}", r.0, r.1),
                );
                if crate::diag("gmem") {
                    eprintln!(
                        "DIAG gmem shaders wrote the pool {:#x}..{:#x} ({} learned)",
                        r.0,
                        r.1,
                        self.learned.len()
                    );
                }
            }
        }
    }
}

/// The first of `ranges` with `lo <= addr < hi`.
pub(crate) fn in_ranges(ranges: &[(u64, u64)], addr: u64) -> Option<(u64, u64)> {
    ranges
        .iter()
        .copied()
        .find(|&(lo, hi)| (lo..hi).contains(&addr))
}

/// The ranges of a table, shared with the logs that index it.
type Ranges = Arc<Vec<(u64, u64)>>;

/// The ring of write logs: `LOGS_PER_BATCH` logs for each batch slot.
pub(crate) struct GmemLogs {
    buffer: DataBuffer,
    used: [AtomicU32; BATCHES_IN_FLIGHT],
    /// The table each region's logs index.
    tables: Mutex<[Option<Ranges>; BATCHES_IN_FLIGHT]>,
}

impl GmemLogs {
    fn new(ctx: &Context) -> Result<Self, nxkit_metal::MetalError> {
        Ok(Self {
            buffer: DataBuffer::new(
                ctx,
                LOG_BYTES * u64::from(LOGS_PER_BATCH) * BATCHES_IN_FLIGHT as u64,
            )?,
            used: Default::default(),
            tables: Mutex::new(Default::default()),
        })
    }

    /// Starts the logs of `region` against `table`. The region must be drained.
    pub(crate) fn begin(&self, region: usize, table: Arc<Vec<(u64, u64)>>) {
        self.used[region].store(0, Ordering::Release);
        self.tables.lock().unwrap_or_else(PoisonError::into_inner)[region] = Some(table);
    }

    /// The GPU address of a zeroed log for one draw or dispatch of `region`. Past `LOGS_PER_BATCH`, requests wrap across slots.
    pub(crate) fn take(&self, region: usize) -> u64 {
        let n = self.used[region].fetch_add(1, Ordering::AcqRel);
        let slot = n % LOGS_PER_BATCH;
        self.buffer.gpu_address()
            + (region as u64 * u64::from(LOGS_PER_BATCH) + u64::from(slot)) * LOG_BYTES
    }

    /// Reads and clears the logs of `region`. Returns the ranges of the entries with a bit set, sorted.
    pub(crate) fn drain(&self, region: usize) -> Vec<(u64, u64)> {
        let used = self.used[region]
            .swap(0, Ordering::AcqRel)
            .min(LOGS_PER_BATCH);
        let table = self.tables.lock().unwrap_or_else(PoisonError::into_inner)[region].take();
        if used == 0 {
            return Vec::new();
        }
        let active_words = table
            .as_ref()
            .map_or(ENTRIES / 32, |t| t.len().div_ceil(32).min(ENTRIES / 32))
            .max(1);
        let mut seen = [0u32; ENTRIES / 32];
        let base = region as u64 * u64::from(LOGS_PER_BATCH) * LOG_BYTES;
        if self
            .buffer
            .drain_or_u32_blocks_strided(
                base,
                used as usize,
                LOG_BYTES as usize,
                &mut seen[..active_words],
            )
            .is_err()
            || seen[..active_words].iter().all(|&w| w == 0)
        {
            return Vec::new();
        }
        decode(
            &seen[..active_words],
            table.as_deref().map_or(&[][..], Vec::as_slice),
        )
    }
}

/// The ranges of the entries whose bit is set in `words`. Entry 0 and entries past the table are ignored.
pub(crate) fn decode(words: &[u32], ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for (w, bits) in words.iter().enumerate() {
        let mut rest = *bits;
        while rest != 0 {
            let i = w * 32 + rest.trailing_zeros() as usize;
            rest &= rest - 1;
            if i != 0
                && let Some(r) = ranges.get(i)
            {
                out.push(*r);
            }
        }
    }
    out
}

/// What the argument buffers of a frame need of the raw global memory.
#[derive(Clone, Copy)]
pub(crate) struct GmemEnv<'a> {
    /// The GPU address of the table, 0 when it could not be built.
    pub(crate) map: u64,
    /// The logs, and the region of the batch.
    pub(crate) logs: Option<(&'a GmemLogs, usize)>,
}

impl GmemEnv<'_> {
    /// An environment without a table, for tests.
    #[cfg(test)]
    pub(crate) const NONE: GmemEnv<'static> = GmemEnv { map: 0, logs: None };

    /// The address of a log for one draw or dispatch, 0 when there are no logs.
    pub(crate) fn log(&self) -> u64 {
        self.logs.map_or(0, |(l, r)| l.take(r))
    }
}

#[cfg(test)]
pub(crate) use tests::build_table;

#[cfg(test)]
mod tests;
