//! The compression layer of an NCA section (the compression info at 0x178 of the section's FS header). It lies above
//! the section's hash layer: the checked data level holds the stored ranges and, at the info's table offset, a bucket
//! tree. Each 0x18-byte entry maps a range of the section's file system (RomFS, PFS0) to the checked data level:
//! stored as it is, all zeros (nothing stored) or one LZ4 block. File system offsets are larger than data level
//! offsets once a range is compressed, so a reader without this layer reads past the end of the data level.
//!
//! Entry layout: virtual offset (u64), physical offset (u64), compression type (u8), compression level (u8), two
//! reserved bytes, physical size (u32). A range ends where the next entry starts, the last one at the tree's end.

use std::sync::Arc;

use crate::bktr::bucket_entries;
use crate::cache::BlockCache;
use crate::error::{ExtractError, Result};
use crate::nca::{FsHeader, u32le, u64le};
use crate::storage::Storage;

/// The largest compression table that is read into memory.
const TABLE_MAX: u64 = 256 << 20;
/// The largest range that one LZ4 block can expand to (an allocation bound for an untrusted table).
const BLOCK_MAX: u64 = 16 << 20;

/// How a range is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The bytes as they are.
    Plain,
    /// All zeros, nothing stored.
    Zeros,
    /// One LZ4 block.
    Lz4,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    virt: u64,
    phys: u64,
    phys_size: u64,
    kind: Kind,
}

/// Whether the section has a compression layer (a table offset and a table size that are not zero).
pub fn exists(fs: &FsHeader) -> bool {
    u64le(&fs.raw, 0x178) != 0 && u64le(&fs.raw, 0x180) != 0
}

/// The file system of a section with a compression layer, over the checked data level.
pub struct CompressedStorage {
    inner: Arc<dyn Storage>,
    entries: Vec<Entry>,
    size: u64,
    cache: Arc<BlockCache>,
    cache_id: u32,
}

impl CompressedStorage {
    /// Reads the compression table of `fs` from `inner` (the checked data level) and checks every entry against it.
    pub fn open(
        inner: Arc<dyn Storage>,
        fs: &FsHeader,
        cache: Arc<BlockCache>,
    ) -> Result<CompressedStorage> {
        let h = &fs.raw;
        let (table_off, table_size) = (u64le(h, 0x178), u64le(h, 0x180));
        let count = u32le(h, 0x190);
        if h.get(0x188..0x18c) != Some(b"BKTR") || u32le(h, 0x18c) > 1 || count > i32::MAX as u32 {
            return Err(ExtractError::format(
                "invalid compression bucket tree header",
            ));
        }
        if table_size > TABLE_MAX {
            return Err(ExtractError::format("compression table too large"));
        }
        let table = inner.read_vec(table_off, table_size as usize)?;
        let (raw, size) = bucket_entries(&table, 0x18, count)?;
        let mut entries = Vec::with_capacity(raw.len());
        for e in raw {
            let kind = match e[0x10] {
                0 => Kind::Plain,
                1 => Kind::Zeros,
                3 => Kind::Lz4,
                x => {
                    return Err(ExtractError::Unsupported(format!(
                        "compressed section with compression type {x}"
                    )));
                }
            };
            entries.push(Entry {
                virt: u64le(e, 0),
                phys: u64le(e, 8),
                phys_size: u64::from(u32le(e, 0x14)),
                kind,
            });
        }
        if entries.first().is_some_and(|e| e.virt != 0)
            || entries.windows(2).any(|w| w[0].virt >= w[1].virt)
            || entries.last().is_some_and(|e| e.virt >= size)
            || (entries.is_empty() && size != 0)
        {
            return Err(ExtractError::format(
                "compression table not sorted from 0 to its end",
            ));
        }
        let storage = CompressedStorage {
            inner,
            entries,
            size,
            cache_id: cache.new_id(),
            cache,
        };
        for i in 0..storage.entries.len() {
            let (e, len) = (storage.entries[i], storage.virt_size(i));
            let stored = match e.kind {
                Kind::Plain => len,
                Kind::Zeros => 0,
                Kind::Lz4 if len > BLOCK_MAX => {
                    return Err(ExtractError::Unsupported(format!(
                        "compressed range of {len:#x} bytes"
                    )));
                }
                Kind::Lz4 => e.phys_size,
            };
            if e.phys
                .checked_add(stored)
                .is_none_or(|end| end > storage.inner.size())
            {
                return Err(ExtractError::format(
                    "compressed range outside the section's data",
                ));
            }
        }
        Ok(storage)
    }

    fn virt_size(&self, i: usize) -> u64 {
        let end = self.entries.get(i + 1).map_or(self.size, |n| n.virt);
        end - self.entries[i].virt
    }

    /// The ranges `(offset, length)` of the checked data level that the bytes `[offset, offset + len)` come from.
    pub fn physical(&self, offset: u64, len: u64) -> Vec<(u64, u64)> {
        let mut out = Vec::new();
        let end = offset.saturating_add(len).min(self.size);
        let mut i = self
            .entries
            .partition_point(|e| e.virt <= offset)
            .saturating_sub(1);
        while i < self.entries.len() && self.entries[i].virt < end {
            let e = self.entries[i];
            let vend = e.virt + self.virt_size(i);
            match e.kind {
                Kind::Plain => {
                    let (a, b) = (offset.max(e.virt), end.min(vend));
                    out.push((e.phys + (a - e.virt), b - a));
                }
                Kind::Zeros => {}
                Kind::Lz4 => out.push((e.phys, e.phys_size)),
            }
            i += 1;
        }
        out
    }

    fn decompress(&self, i: usize) -> Result<Vec<u8>> {
        let e = self.entries[i];
        let src = self.inner.read_vec(e.phys, e.phys_size as usize)?;
        nxb_split::lz4::block(&src, self.virt_size(i) as usize)
            .map_err(|x| ExtractError::format(format!("compressed range at {:#x}: {x}", e.virt)))
    }
}

impl Storage for CompressedStorage {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if offset
            .checked_add(buf.len() as u64)
            .is_none_or(|e| e > self.size)
        {
            return Err(ExtractError::format(format!(
                "compressed section: read of {} bytes at {offset:#x} past the end ({:#x})",
                buf.len(),
                self.size
            )));
        }
        let mut i = self
            .entries
            .partition_point(|e| e.virt <= offset)
            .saturating_sub(1);
        let mut pos = 0usize;
        while pos < buf.len() {
            let e = self.entries[i];
            let off = offset + pos as u64;
            let within = off - e.virt;
            let n = (self.virt_size(i) - within).min((buf.len() - pos) as u64) as usize;
            let dst = &mut buf[pos..pos + n];
            match e.kind {
                Kind::Plain => self.inner.read_at(e.phys + within, dst)?,
                Kind::Zeros => dst.fill(0),
                Kind::Lz4 => {
                    let block = self
                        .cache
                        .get(self.cache_id, i as u64, || self.decompress(i))?;
                    dst.copy_from_slice(&block[within as usize..within as usize + n]);
                }
            }
            pos += n;
            i += 1;
        }
        Ok(())
    }
}

/// `inner` through the compression layer of `fs`, or `inner` itself when the section has none.
pub fn layer(
    inner: Arc<dyn Storage>,
    fs: &FsHeader,
    cache: &Arc<BlockCache>,
) -> Result<Arc<dyn Storage>> {
    if exists(fs) {
        Ok(Arc::new(CompressedStorage::open(inner, fs, cache.clone())?))
    } else {
        Ok(inner)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::storage::MemStorage;

    const NODE: usize = 0x4000;

    /// A data level `stored`, then the table of `entries` `(virt, phys, type, phys size)`, and the FS header.
    fn section(
        mut stored: Vec<u8>,
        entries: &[(u64, u64, u8, u32)],
        end: u64,
    ) -> (Arc<dyn Storage>, FsHeader) {
        let mut table = vec![0u8; 2 * NODE];
        table[4..8].copy_from_slice(&1u32.to_le_bytes());
        table[8..16].copy_from_slice(&end.to_le_bytes());
        table[NODE + 4..NODE + 8].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        table[NODE + 8..NODE + 16].copy_from_slice(&end.to_le_bytes());
        for (i, &(virt, phys, kind, size)) in entries.iter().enumerate() {
            let o = NODE + 16 + 0x18 * i;
            table[o..o + 8].copy_from_slice(&virt.to_le_bytes());
            table[o + 8..o + 16].copy_from_slice(&phys.to_le_bytes());
            table[o + 0x10] = kind;
            table[o + 0x14..o + 0x18].copy_from_slice(&size.to_le_bytes());
        }
        let table_off = stored.len() as u64;
        stored.extend_from_slice(&table);
        let mut raw = vec![0u8; 0x200];
        raw[3] = 3;
        raw[0x178..0x180].copy_from_slice(&table_off.to_le_bytes());
        raw[0x180..0x188].copy_from_slice(&(table.len() as u64).to_le_bytes());
        raw[0x188..0x18c].copy_from_slice(b"BKTR");
        raw[0x18c..0x190].copy_from_slice(&1u32.to_le_bytes());
        raw[0x190..0x194].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        let fs = FsHeader {
            raw,
            fs_type: 0,
            hash_type: 3,
            encryption: 3,
            upper: [0; 8],
        };
        (Arc::new(MemStorage(stored)), fs)
    }

    fn open(inner: Arc<dyn Storage>, fs: &FsHeader) -> Result<CompressedStorage> {
        CompressedStorage::open(inner, fs, Arc::new(BlockCache::new(4)))
    }

    #[test]
    fn reads_cross_plain_zero_and_lz4_ranges() {
        // "abcd", 8 zeros, "x" * 20 as an LZ4 block (a literal, a match of 14 at distance 1, 5 literals), "end!"
        let mut lz4 = vec![0x1a, b'x', 1, 0];
        lz4.extend_from_slice(&[0x50, b'x', b'x', b'x', b'x', b'x']);
        let mut stored = b"abcd".to_vec();
        stored.extend_from_slice(&lz4);
        stored.extend_from_slice(b"end!");
        let lz4_len = lz4.len() as u32;
        let (inner, fs) = section(
            stored,
            &[
                (0, 0, 0, 4),
                (4, 0, 1, 0),
                (12, 4, 3, lz4_len),
                (32, 4 + u64::from(lz4_len), 0, 4),
            ],
            36,
        );
        let c = open(inner, &fs).unwrap();
        assert_eq!(c.size(), 36);
        let mut want = b"abcd".to_vec();
        want.extend_from_slice(&[0; 8]);
        want.extend_from_slice(&[b'x'; 20]);
        want.extend_from_slice(b"end!");
        assert_eq!(c.read_vec(0, 36).unwrap(), want);
        assert_eq!(c.read_vec(10, 5).unwrap(), want[10..15].to_vec());
        assert_eq!(c.read_vec(30, 4).unwrap(), want[30..34].to_vec());
        assert!(c.read_vec(33, 4).is_err());
        assert_eq!(
            c.physical(2, 32),
            vec![(2, 2), (4, u64::from(lz4_len)), (4 + u64::from(lz4_len), 2)]
        );
    }

    #[test]
    fn invalid_tables_are_refused() {
        // an unknown compression type
        let (inner, fs) = section(vec![0; 4], &[(0, 0, 2, 4)], 4);
        assert!(matches!(
            open(inner, &fs),
            Err(ExtractError::Unsupported(_))
        ));
        // a stored range past the data level's end
        let (inner, fs) = section(vec![0; 4], &[(0, 0x10000, 0, 4)], 4);
        assert!(matches!(open(inner, &fs), Err(ExtractError::Format(_))));
        // entries not sorted from 0
        let (inner, fs) = section(vec![0; 8], &[(4, 0, 0, 4), (0, 4, 0, 4)], 8);
        assert!(matches!(open(inner, &fs), Err(ExtractError::Format(_))));
        // an LZ4 block shorter than its range
        let (inner, fs) = section(vec![0x40, 1, 2, 3, 4], &[(0, 0, 3, 5)], 8);
        let c = open(inner, &fs).unwrap();
        assert!(c.read_vec(0, 8).is_err());
        // no compression layer: the storage is returned as it is
        let (inner, mut fs) = section(vec![7; 4], &[(0, 0, 0, 4)], 4);
        fs.raw[0x178..0x188].fill(0);
        let cache = Arc::new(BlockCache::new(1));
        let same = layer(inner.clone(), &fs, &cache).unwrap();
        assert_eq!(same.size(), inner.size());
    }
}
