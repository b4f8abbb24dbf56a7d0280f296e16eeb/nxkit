//! Parsing and static GPU slab allocation for immutable shader `c[1]` constant buffers.

use std::sync::Arc;

use nxkit_metal::{Context, DataBuffer};

use crate::json::Json;
use crate::skip::Skip;

const SLAB_BYTES: u64 = 64 * 1024;
const ALIGN_BYTES: u64 = 16;

/// Parses the optional hex `c1` string from shader reflection JSON, padded to 16 bytes.
pub(super) fn parse_hex(json: &Json) -> Result<Vec<u8>, Skip> {
    let mut c1 = Vec::new();
    if let Some(hex) = json.get("c1").and_then(Json::as_str) {
        for pair in hex.as_bytes().chunks(2) {
            let s = std::str::from_utf8(pair).map_err(|_| Skip::Program)?;
            c1.push(u8::from_str_radix(s, 16).map_err(|_| Skip::Program)?);
        }
        if !c1.is_empty() {
            c1.resize(c1.len().next_multiple_of(16).max(16), 0);
        }
    }
    Ok(c1)
}

/// Persistent slab allocator for immutable per-shader `c[1]` constant blocks.
#[derive(Default)]
pub(super) struct C1Pool {
    slabs: Vec<Arc<DataBuffer>>,
    cursor: u64,
}

impl C1Pool {
    /// Writes `data` once into a resident GPU slab and returns its 16-byte-aligned GPU address.
    pub(super) fn intern(&mut self, ctx: &Context, data: &[u8]) -> Option<u64> {
        if data.is_empty() {
            return None;
        }
        let len = data.len() as u64;
        let start = self.cursor.next_multiple_of(ALIGN_BYTES);
        let need_new = self
            .slabs
            .last()
            .is_none_or(|slab| start.checked_add(len).is_none_or(|end| end > slab.len()));
        let (slab, off) = if need_new {
            let slab = Arc::new(DataBuffer::new(ctx, len.max(SLAB_BYTES)).ok()?);
            self.slabs.push(slab);
            self.cursor = 0;
            (self.slabs.last()?, 0)
        } else {
            (self.slabs.last()?, start)
        };
        slab.write(off, data).ok()?;
        self.cursor = off + len;
        Some(slab.gpu_address() + off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c1_pool_packs_aligned_entries_and_rolls_slabs() {
        let Ok(ctx) = Context::system_default() else {
            return;
        };
        let mut pool = C1Pool::default();
        assert_eq!(pool.intern(&ctx, &[]), None);

        let a = vec![0x11u8; 20];
        let b = vec![0x22u8; 32];
        let addr_a = pool.intern(&ctx, &a).unwrap();
        let addr_b = pool.intern(&ctx, &b).unwrap();
        assert_eq!(addr_a % ALIGN_BYTES, 0);
        assert_eq!(addr_b % ALIGN_BYTES, 0);
        assert_eq!(addr_b - addr_a, 32);
        assert_eq!(pool.slabs.len(), 1);

        let big = vec![0x33u8; SLAB_BYTES as usize];
        let addr_big = pool.intern(&ctx, &big).unwrap();
        assert_eq!(addr_big % ALIGN_BYTES, 0);
        assert_eq!(pool.slabs.len(), 2);

        let mut got = vec![0u8; 20];
        pool.slabs[0].read(0, &mut got).unwrap();
        assert_eq!(got, a);
        pool.slabs[0].read(32, &mut got[..16]).unwrap();
        assert!(got[..16].iter().all(|&x| x == 0x22));
        let mut got_big = vec![0u8; SLAB_BYTES as usize];
        pool.slabs[1].read(0, &mut got_big).unwrap();
        assert_eq!(got_big, big);
    }
}
