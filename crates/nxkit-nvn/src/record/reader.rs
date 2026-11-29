//! Chunked reader for sequential NVN command records in guest memory.

use crate::error::{NvnError, Result};
use crate::mem::GuestMem;

use super::{HEADER_BYTES, MAX_RECORD_BYTES, Record};

const CHUNK_BYTES: usize = 512;
const INITIAL_FETCH: usize = 64;

/// Adaptive buffered sequential reader over [`GuestMem`] that starts small for short subroutines and grows up to 512 B
/// across contiguous command records.
#[derive(Debug)]
pub struct RecordChunk {
    buf: [u8; CHUNK_BYTES],
    base: u64,
    len: usize,
    fetch: usize,
}

impl Default for RecordChunk {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordChunk {
    /// Creates an empty chunk reader.
    pub fn new() -> Self {
        Self {
            buf: [0; CHUNK_BYTES],
            base: 0,
            len: 0,
            fetch: INITIAL_FETCH,
        }
    }

    /// Drops any buffered bytes, e.g. after guest memory may have been mutated mid-walk.
    #[inline]
    pub fn invalidate(&mut self) {
        self.len = 0;
        self.fetch = INITIAL_FETCH;
    }

    /// Reads and validates the 8-byte record header at `host`, returning `(op, arg, size)`.
    #[inline]
    pub fn header(&mut self, mem: &impl GuestMem, host: u64) -> Result<(u16, u16, u32)> {
        let h = self.ensure(mem, host, HEADER_BYTES as usize)?;
        let op = u16::from_le_bytes([h[0], h[1]]);
        let arg = u16::from_le_bytes([h[2], h[3]]);
        let size = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        if size < HEADER_BYTES || !size.is_multiple_of(8) || size as usize > MAX_RECORD_BYTES {
            return Err(NvnError::BadRecord("size"));
        }
        Ok((op, arg, size))
    }

    /// Reads the payload slice (bytes after the 8-byte header) of a record whose header was already read at `host`.
    #[inline]
    pub(crate) fn payload(&mut self, mem: &impl GuestMem, host: u64, size: u32) -> Result<&[u8]> {
        let slice = self.ensure(mem, host, size as usize)?;
        Ok(&slice[HEADER_BYTES as usize..size as usize])
    }

    /// Reads the body of a record whose `(op, arg, size)` header was already read at `host`.
    #[inline]
    pub fn read_with_header(
        &mut self,
        mem: &impl GuestMem,
        host: u64,
        op: u16,
        arg: u16,
        size: u32,
    ) -> Result<Record> {
        let body = self.payload(mem, host, size)?;
        Record::from_raw(op, arg, body)
    }

    /// Reads the full record at `host` and returns it with its byte size.
    #[inline]
    pub fn read(&mut self, mem: &impl GuestMem, host: u64) -> Result<(Record, u32)> {
        let (op, arg, size) = self.header(mem, host)?;
        let rec = self.read_with_header(mem, host, op, arg, size)?;
        Ok((rec, size))
    }

    #[inline]
    fn ensure(&mut self, mem: &impl GuestMem, host: u64, need: usize) -> Result<&[u8]> {
        let cached = self.len > 0
            && host
                .checked_sub(self.base)
                .and_then(|d| usize::try_from(d).ok())
                .is_some_and(|off| off <= self.len && self.len - off >= need);
        if !cached {
            self.fill(mem, host, need)?;
        }
        let off = (host - self.base) as usize;
        Ok(&self.buf[off..off + need])
    }

    fn fill(&mut self, mem: &impl GuestMem, host: u64, need: usize) -> Result<()> {
        if need > self.buf.len() {
            self.len = 0;
            return Err(NvnError::BadRecord("size"));
        }
        let sequential = self.len > 0 && host == self.base.wrapping_add(self.len as u64);
        self.len = 0;
        self.fetch = if sequential {
            (self.fetch * 2).min(CHUNK_BYTES)
        } else {
            INITIAL_FETCH
        };
        let target = self.fetch.max(need).min(CHUNK_BYTES);
        let mut prev = 0usize;
        for try_len in [target, MAX_RECORD_BYTES, need] {
            if try_len < need || try_len > self.buf.len() || try_len == prev {
                continue;
            }
            prev = try_len;
            if mem.read(host, &mut self.buf[..try_len]).is_ok() {
                self.base = host;
                self.len = try_len;
                return Ok(());
            }
        }
        mem.read(host, &mut self.buf[..need])?;
        self.base = host;
        self.len = need;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ext::{Ext, ExtCode};
    use crate::mem::VecMem;

    #[test]
    fn chunk_reads_across_boundaries_small_subroutines_and_at_end_of_memory() {
        let base = 0x1000_0000u64;
        // 512 + 64 bytes so records cross the max 512 B chunk boundary and end right at memory limit.
        let mut mem = VecMem::new(base, 512 + 64);
        let mut pos = base;
        let big = Record::Ext(Ext::new(ExtCode::Push, 0).bytes(&[0xab; 64]))
            .encode()
            .unwrap();
        let draw = Record::Draw.encode().unwrap();
        while pos + u64::from(big.len()) + 8 <= base + 512 + 64 {
            mem.write(pos, big.as_bytes()).unwrap();
            pos += u64::from(big.len());
        }
        while pos + u64::from(draw.len()) + 8 <= base + 512 + 64 {
            mem.write(pos, draw.as_bytes()).unwrap();
            pos += u64::from(draw.len());
        }
        let end = Record::End.encode().unwrap();
        mem.write(pos, end.as_bytes()).unwrap();

        let mut reader = RecordChunk::new();
        let mut cur = base;
        loop {
            let expected = Record::read(&mem, cur).unwrap();
            let got = reader.read(&mem, cur).unwrap();
            assert_eq!(got, expected);
            if matches!(got.0, Record::End) {
                break;
            }
            cur += u64::from(got.1);
        }
        // Small subroutine < 64 B works cleanly and resets adaptive fetch on non-sequential jump.
        let mut tiny = VecMem::new(0x2000_0000, 16);
        tiny.write(0x2000_0000, draw.as_bytes()).unwrap();
        tiny.write(0x2000_0008, end.as_bytes()).unwrap();
        assert_eq!(reader.read(&tiny, 0x2000_0000).unwrap().0, Record::Draw);
        assert_eq!(reader.fetch, INITIAL_FETCH);
        let (op, arg, sz) = reader.header(&tiny, 0x2000_0008).unwrap();
        assert_eq!(
            reader
                .read_with_header(&tiny, 0x2000_0008, op, arg, sz)
                .unwrap(),
            Record::End
        );

        // Invalidate forces a refill at tail.
        reader.invalidate();
        assert_eq!(reader.read(&mem, cur).unwrap().0, Record::End);
    }
}
