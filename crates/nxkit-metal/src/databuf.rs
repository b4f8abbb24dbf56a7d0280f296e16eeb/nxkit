//! A persistent shared buffer that the CPU writes and shaders read through its GPU address.
//!
//! The host uses it for argument buffers that hold resource IDs and buffer addresses, for example the argument
//! buffer of an indirect command buffer, which must keep its content between frames. The buffer joins the
//! residency set. The caller makes sure the GPU does not read a range while the CPU rewrites it.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLBuffer, MTLDevice, MTLResource, MTLResourceOptions};

use crate::address::check_outside_window;
use crate::device::Context;
use crate::error::{MetalError, Result, create};

/// A shared buffer with a fixed size.
pub struct DataBuffer {
    pub(crate) raw: Retained<ProtocolObject<dyn MTLBuffer>>,
    ctx: Context,
    len: u64,
    _tracked: crate::memstats::Tracked,
}

// SAFETY: the buffer is a thread safe Metal object. Writers are bounds checked and the caller keeps two writers off
// the same range.
unsafe impl Send for DataBuffer {}
// SAFETY: see `Send`.
unsafe impl Sync for DataBuffer {}

impl DataBuffer {
    /// Makes a zeroed buffer of `len` bytes. It joins the residency set.
    pub fn new(ctx: &Context, len: u64) -> Result<Self> {
        Self::make(ctx, len, true)
    }

    /// Makes a buffer of `len` bytes that the CPU does not fill with zeros first. Use it when everything that is read
    /// is written before: a staging buffer that a kernel fills. It joins the residency set.
    pub fn new_unfilled(ctx: &Context, len: u64) -> Result<Self> {
        Self::make(ctx, len, false)
    }

    fn make(ctx: &Context, len: u64, zero: bool) -> Result<Self> {
        if len == 0 {
            return Err(MetalError::Invalid("a data buffer needs at least one byte"));
        }
        let raw = ctx
            .device()
            .newBufferWithLength_options(len as usize, MTLResourceOptions::StorageModeShared)
            .ok_or_else(|| create("data buffer", "newBufferWithLength returned nil"))?;
        if zero {
            // SAFETY: `contents` points to `len` bytes of shared memory that nobody else uses yet.
            unsafe { std::ptr::write_bytes(raw.contents().cast::<u8>(), 0, len as usize) };
        }
        check_outside_window("data buffer", raw.gpuAddress(), raw.length() as u64)?;
        ctx.add_allocation(ProtocolObject::from_ref(&*raw));
        let tracked = crate::memstats::Tracked::new(
            crate::memstats::Kind::Buffer,
            raw.allocatedSize() as u64,
        );
        Ok(Self {
            raw,
            ctx: ctx.clone(),
            len,
            _tracked: tracked,
        })
    }

    /// The size in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// True when the buffer has no bytes. It never is, the constructor refuses that.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The GPU address of the first byte.
    pub fn gpu_address(&self) -> u64 {
        self.raw.gpuAddress()
    }

    /// The host address of the first byte (the buffer is shared memory and stays mapped while it lives).
    pub fn host_address(&self) -> u64 {
        self.raw.contents() as u64
    }

    /// Copies `data` to `offset`.
    pub fn write(&self, offset: u64, data: &[u8]) -> Result<()> {
        let end = offset
            .checked_add(data.len() as u64)
            .filter(|e| *e <= self.len)
            .ok_or(MetalError::OutOfRange {
                addr: offset,
                len: data.len() as u64,
            })?;
        debug_assert!(end <= self.len);
        // SAFETY: `[offset, end)` is inside the buffer (checked above) and `data` is a separate allocation.
        unsafe {
            let dst = self.raw.contents().cast::<u8>().add(offset as usize);
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
        }
        Ok(())
    }

    /// Zeroes `len` bytes starting at `offset`.
    pub fn zero(&self, offset: u64, len: u64) -> Result<()> {
        let end = offset
            .checked_add(len)
            .filter(|e| *e <= self.len)
            .ok_or(MetalError::OutOfRange { addr: offset, len })?;
        debug_assert!(end <= self.len);
        if len > 0 {
            // SAFETY: `[offset, end)` is inside the shared buffer (checked above).
            unsafe {
                let dst = self.raw.contents().cast::<u8>().add(offset as usize);
                std::ptr::write_bytes(dst, 0, len as usize);
            }
        }
        Ok(())
    }

    /// Copies `out.len()` bytes from `offset`.
    pub fn read(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        offset
            .checked_add(out.len() as u64)
            .filter(|e| *e <= self.len)
            .ok_or(MetalError::OutOfRange {
                addr: offset,
                len: out.len() as u64,
            })?;
        // SAFETY: the range is inside the buffer (checked above) and `out` is a separate allocation.
        unsafe {
            let src = self.raw.contents().cast::<u8>().add(offset as usize);
            std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), out.len());
        }
        Ok(())
    }

    /// Loads the u32 at `offset` with a relaxed atomic load. The GPU may set bits of the word at the same time (a bitmap
    /// that shaders fill with atomic ORs). `offset` must be a multiple of 4.
    pub fn load_u32(&self, offset: u64) -> Result<u32> {
        let word = self.word(offset)?;
        Ok(word.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Loads `dst.len()` contiguous `u32` words starting at `offset` with relaxed atomic loads into `dst`.
    /// `offset` must be a multiple of 4.
    pub fn load_u32_slice(&self, offset: u64, dst: &mut [u32]) -> Result<()> {
        if dst.is_empty() {
            return Ok(());
        }
        if !offset.is_multiple_of(4) {
            return Err(MetalError::Invalid("an atomic word needs a 4 byte offset"));
        }
        let bytes = dst
            .len()
            .checked_mul(4)
            .ok_or(MetalError::Invalid("u32 slice load overflow"))?;
        offset
            .checked_add(bytes as u64)
            .filter(|e| *e <= self.len)
            .ok_or(MetalError::OutOfRange {
                addr: offset,
                len: bytes as u64,
            })?;
        // SAFETY: `[offset, offset + bytes)` lies within `self.raw`, is 4-byte aligned, and shared memory may be
        // updated atomically by the GPU while loaded relaxed on the CPU.
        unsafe {
            let base = self
                .raw
                .contents()
                .cast::<u8>()
                .add(offset as usize)
                .cast::<std::sync::atomic::AtomicU32>();
            for (i, out) in dst.iter_mut().enumerate() {
                *out = (*base.add(i)).load(std::sync::atomic::Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// ANDs `mask` into the u32 at `offset` with an atomic read-modify-write and returns the word before. A bit that the
    /// GPU sets between a load and this call stays set when `mask` has a one there. `offset` must be a multiple of 4.
    pub fn fetch_and_u32(&self, offset: u64, mask: u32) -> Result<u32> {
        let word = self.word(offset)?;
        Ok(word.fetch_and(mask, std::sync::atomic::Ordering::AcqRel))
    }

    fn word(&self, offset: u64) -> Result<&std::sync::atomic::AtomicU32> {
        if !offset.is_multiple_of(4) {
            return Err(MetalError::Invalid("an atomic word needs a 4 byte offset"));
        }
        offset
            .checked_add(4)
            .filter(|e| *e <= self.len)
            .ok_or(MetalError::OutOfRange {
                addr: offset,
                len: 4,
            })?;
        // SAFETY: the word is inside the buffer (checked above) and 4 byte aligned (the contents of a buffer are page
        // aligned and the offset is a multiple of 4). The buffer lives as long as `self`, and shared memory may be
        // accessed atomically by the GPU and other threads.
        Ok(unsafe {
            std::sync::atomic::AtomicU32::from_ptr(
                self.raw
                    .contents()
                    .cast::<u8>()
                    .add(offset as usize)
                    .cast::<u32>(),
            )
        })
    }

    /// Bitwise-ORs `blocks` blocks of `acc.len()` little-endian `u32` words spaced `stride_bytes` apart starting at
    /// `offset` into `acc`, then zeroes those `acc.len()` words in each block.
    pub fn drain_or_u32_blocks_strided(
        &self,
        offset: u64,
        blocks: usize,
        stride_bytes: usize,
        acc: &mut [u32],
    ) -> Result<()> {
        if blocks == 0 || acc.is_empty() {
            return Ok(());
        }
        if !offset.is_multiple_of(4) || !stride_bytes.is_multiple_of(4) {
            return Err(MetalError::Invalid(
                "u32 block drain needs 4 byte alignment",
            ));
        }
        let block_bytes = acc
            .len()
            .checked_mul(4)
            .ok_or(MetalError::Invalid("u32 block size overflow"))?;
        if stride_bytes < block_bytes {
            return Err(MetalError::Invalid("u32 drain stride smaller than block"));
        }
        let total_span = (blocks - 1)
            .checked_mul(stride_bytes)
            .and_then(|s| s.checked_add(block_bytes))
            .ok_or(MetalError::Invalid("u32 total drain overflow"))?;
        offset
            .checked_add(total_span as u64)
            .filter(|e| *e <= self.len)
            .ok_or(MetalError::OutOfRange {
                addr: offset,
                len: total_span as u64,
            })?;
        // SAFETY: `[offset, offset + total_span)` is within `self.raw`, 4-byte aligned, and exclusively accessed.
        unsafe {
            let base = self.raw.contents().cast::<u8>().add(offset as usize);
            for b in 0..blocks {
                let ptr = base.add(b * stride_bytes);
                let chunk = std::slice::from_raw_parts(ptr.cast::<u32>(), acc.len());
                for (dst, &src) in acc.iter_mut().zip(chunk) {
                    *dst |= u32::from_le(src);
                }
                std::ptr::write_bytes(ptr, 0, block_bytes);
            }
        }
        Ok(())
    }

    /// Bitwise-ORs `blocks` contiguous blocks of `acc.len()` little-endian `u32` words starting at `offset` into `acc`,
    /// then zeroes those bytes in place.
    pub fn drain_or_u32_blocks(&self, offset: u64, blocks: usize, acc: &mut [u32]) -> Result<()> {
        if blocks == 0 || acc.is_empty() {
            return Ok(());
        }
        if !offset.is_multiple_of(4) {
            return Err(MetalError::Invalid("u32 block drain needs a 4 byte offset"));
        }
        let block_bytes = acc
            .len()
            .checked_mul(4)
            .ok_or(MetalError::Invalid("u32 block size overflow"))?;
        self.drain_or_u32_blocks_strided(offset, blocks, block_bytes, acc)
    }
}

impl Drop for DataBuffer {
    fn drop(&mut self) {
        self.ctx
            .remove_allocation(ProtocolObject::from_ref(&*self.raw));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drain_or_u32_blocks_accumulates_zeroes_and_checks_bounds() {
        let Ok(ctx) = Context::system_default() else {
            return;
        };
        let buf = DataBuffer::new(&ctx, 64).unwrap();
        buf.write(16, &0b0101u32.to_le_bytes()).unwrap();
        buf.write(36, &0b1010u32.to_le_bytes()).unwrap();
        let mut acc = [0u32; 4];
        buf.drain_or_u32_blocks(16, 2, &mut acc).unwrap();
        assert_eq!(acc, [0b0101, 0b1010, 0, 0]);
        let mut zeroed = [0u8; 32];
        buf.read(16, &mut zeroed).unwrap();
        assert!(zeroed.iter().all(|&b| b == 0));
        buf.write(8, &[0xabu8; 16]).unwrap();
        buf.zero(8, 16).unwrap();
        buf.read(8, &mut zeroed[..16]).unwrap();
        assert!(zeroed[..16].iter().all(|&b| b == 0));
        assert!(matches!(
            buf.drain_or_u32_blocks(2, 1, &mut acc),
            Err(MetalError::Invalid(_))
        ));
        assert!(matches!(
            buf.drain_or_u32_blocks(48, 2, &mut acc),
            Err(MetalError::OutOfRange { .. })
        ));
        buf.write(0, &0x1122_3344u32.to_le_bytes()).unwrap();
        buf.write(4, &0x5566_7788u32.to_le_bytes()).unwrap();
        let mut slice = [0u32; 2];
        buf.load_u32_slice(0, &mut slice).unwrap();
        assert_eq!(slice, [0x1122_3344, 0x5566_7788]);
        assert!(matches!(
            buf.load_u32_slice(2, &mut slice),
            Err(MetalError::Invalid(_))
        ));
    }
}
