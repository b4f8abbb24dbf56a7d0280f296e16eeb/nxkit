//! Where a frame finds its copies: the start values of packed words and the map of the renamed ranges.

use super::*;

impl CapRange {
    /// The bytes of the word `w` at the flush, for a word of `cmask` of a merge range.
    pub(crate) fn cvalue(&self, w: usize) -> Option<u32> {
        let block = *self.cmask.get(w / 32)?;
        if block >> (w % 32) & 1 == 0 {
            return None;
        }
        if !self.start.is_empty() {
            return self
                .start
                .get(4 * w..4 * w + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        }
        let before = (block & ((1u32 << (w % 32)) - 1)).count_ones();
        self.cvals
            .get((self.cprefix.get(w / 32)? + before) as usize)
            .copied()
    }
}

impl RenameMap {
    /// A map without a range.
    pub(crate) const fn new() -> Self {
        Self {
            entries: Vec::new(),
            gpu_writes: Vec::new(),
        }
    }

    /// The map of `entries`, `(guest address, size, real address of the copy)`.
    pub(crate) fn from_entries(mut entries: Vec<(u64, u32, u64)>) -> Self {
        entries.sort_unstable();
        Self {
            entries,
            gpu_writes: Vec::new(),
        }
    }

    /// Map of renamed entries plus merged, disjoint GPU-written intervals (`gpu_writes` and `learned`).
    pub(crate) fn with_gpu_writes(
        entries: Vec<(u64, u32, u64)>,
        gpu_writes: &[(u64, u64)],
        learned: &[(u64, u64)],
    ) -> Self {
        let mut raw: Vec<(u64, u64)> = gpu_writes
            .iter()
            .chain(learned.iter())
            .copied()
            .filter(|&(s, e)| s < e)
            .collect();
        raw.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::with_capacity(raw.len());
        for (s, e) in raw {
            if let Some(last) = merged.last_mut()
                && s <= last.1
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        let mut m = Self::from_entries(entries);
        m.gpu_writes = merged;
        m
    }

    /// True if `[addr, addr + size)` overlaps any GPU-written range of this frame.
    pub(crate) fn is_gpu_written(&self, addr: u64, size: u32) -> bool {
        if size == 0 || self.gpu_writes.is_empty() {
            return false;
        }
        let end = addr.saturating_add(u64::from(size));
        let i = self.gpu_writes.partition_point(|&(s, _)| s < end);
        i > 0 && self.gpu_writes[i - 1].1 > addr
    }

    /// The real address of the binding `[addr, addr + size)` when it lies inside a renamed range: the copy with the same
    /// offset into the range.
    pub(crate) fn resolve(&self, addr: u64, size: u32) -> Option<u64> {
        if self.entries.is_empty() {
            return None;
        }
        let i = self
            .entries
            .partition_point(|e| e.0 <= addr)
            .checked_sub(1)?;
        let (start, len, real) = self.entries[i];
        let inside = addr - start + u64::from(size) <= u64::from(len);
        inside.then(|| real + (addr - start))
    }
}
