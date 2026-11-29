//! The guest memory as the CPU sees it: the address map with the virtual GPU base, and the host pointer.
//!
//! A [`GuestSpace`] is the guest-visible half of the guest memory. A guest GPU address is virtual: it lies in the
//! window `[GUEST_VA_BASE, GUEST_VA_MAX)` and no Metal object knows it. The space can turn a host address into such an
//! address, and it can copy bytes in and out. It holds no Metal buffer and gives no way to reach one, and it knows no
//! real GPU address. Whoever needs a buffer or a real address resolves the guest address through the pools instead.

use std::ptr::NonNull;
use std::sync::Arc;

use crate::address::{AddressMap, GUEST_VA_BASE, GUEST_VA_MAX};
use crate::error::{MetalError, Result};
use crate::guest::{GuestMemory, PAGE_SIZE, SparseMapping};
use crate::rawcopy::{check, copy_in, copy_out};

#[allow(dead_code)]
enum SpaceOwner {
    Buffer(Arc<GuestMemory>),
    Sparse(Arc<SparseMapping>),
}

/// CPU-only access to the guest memory, with the virtual GPU addresses of the guest.
///
/// [`GuestSpace::address_map`] maps a host address to its guest GPU address (`GUEST_VA_BASE` plus the offset). That is
/// not the address of any Metal buffer. The space has the CPU methods of [`GuestMemory`] with the same names and
/// signatures, and nothing else: code that needs a buffer or a real address does not compile with it.
///
/// The space is a cheap copy. It keeps the memory valid either through an `Arc<GuestMemory>` ([`GuestSpace::over`]),
/// a demand-paged anonymous mapping ([`GuestSpace::sparse`]), or through the promise of its maker
/// ([`GuestSpace::from_raw`]).
#[derive(Clone)]
pub struct GuestSpace {
    map: AddressMap,
    base: NonNull<u8>,
    /// Keeps the memory alive for a space made by `over` or `sparse`. A space made by `from_raw` has no owner.
    _owner: Option<Arc<SpaceOwner>>,
}

// SAFETY: the pointer refers to memory that is valid for the life of the space (kept by the owner, or promised by the
// maker of `from_raw`). Concurrent reads and writes of the same bytes are the caller's to order, as for any shared
// memory.
unsafe impl Send for GuestSpace {}
// SAFETY: see `Send`. All methods take `&self` and only copy bytes in and out of the region.
unsafe impl Sync for GuestSpace {}

impl GuestSpace {
    /// The space over the memory of `mem`. It keeps `mem` alive. The length must fit the window of the guest GPU
    /// addresses.
    pub fn over(mem: &Arc<GuestMemory>) -> Result<Self> {
        let map = virtual_map(mem.host_base(), mem.len())?;
        Ok(Self {
            map,
            base: mem.base_ptr(),
            _owner: Some(Arc::new(SpaceOwner::Buffer(Arc::clone(mem)))),
        })
    }

    /// A demand-paged anonymous virtual reservation of at least `len` bytes (rounded up to [`PAGE_SIZE`]).
    /// Untouched pages use zero physical memory, and registered pool slices can be bound with [`Self::buffer_uncommitted`].
    pub fn sparse(len: u64) -> Result<Self> {
        let rounded = len
            .max(PAGE_SIZE)
            .checked_next_multiple_of(PAGE_SIZE)
            .ok_or(MetalError::Invalid("sparse guest space length wraps"))?;
        if rounded > GUEST_VA_MAX - GUEST_VA_BASE {
            return Err(MetalError::Invalid(
                "the guest memory does not fit the window of the guest GPU addresses",
            ));
        }
        let mapping = Arc::new(SparseMapping::new(rounded).ok_or(MetalError::Create {
            what: "sparse guest space",
            reason: "anonymous mmap failed".to_owned(),
        })?);
        let base = mapping.base_ptr();
        let map = virtual_map(base.as_ptr() as u64, rounded)?;
        Ok(Self {
            map,
            base,
            _owner: Some(Arc::new(SpaceOwner::Sparse(mapping))),
        })
    }

    /// A space over host memory that nobody here owns: `len` bytes at the host address `host_base`. It needs no Metal
    /// buffer. The length must fit the window of the guest GPU addresses.
    ///
    /// # Safety
    ///
    /// `[host_base, host_base + len)` must be valid for reads and writes for as long as the space, every copy of it and
    /// every buffer that [`GuestSpace::buffer_uncommitted`] made over it lives. The memory must not be unmapped or moved.
    pub unsafe fn from_raw(host_base: u64, len: u64) -> Result<Self> {
        let map = virtual_map(host_base, len)?;
        let base = NonNull::new(host_base as *mut u8)
            .ok_or(MetalError::Invalid("the host base of a space is null"))?;
        Ok(Self {
            map,
            base,
            _owner: None,
        })
    }

    /// A no-copy buffer over `len` bytes at the host address `host_start`, a part of a space made by
    /// [`GuestSpace::from_raw`] or [`GuestSpace::sparse`]. The buffer joins the residency set without a commit
    /// (`GuestMemory::from_raw_uncommitted`): the caller commits once before the GPU uses it.
    /// `host_start` and `len` must be multiples of the page size. A space made by [`GuestSpace::over`] refuses, because
    /// its owner could go before the buffer.
    pub fn buffer_uncommitted(
        &self,
        ctx: &crate::Context,
        host_start: u64,
        len: u64,
    ) -> Result<GuestMemory> {
        if matches!(self._owner.as_deref(), Some(SpaceOwner::Buffer(_))) {
            return Err(MetalError::Invalid(
                "a space over a buffer makes no buffers of its own",
            ));
        }
        let base = self.base.as_ptr() as u64;
        let end = host_start
            .checked_add(len)
            .ok_or(MetalError::Invalid("a pool buffer range wraps"))?;
        if len == 0 || host_start < base || end > base + self.map.len() {
            return Err(MetalError::Invalid(
                "a pool buffer range leaves the guest space",
            ));
        }
        let ptr = NonNull::new(host_start as *mut u8).ok_or(MetalError::Invalid(
            "the host start of a pool buffer is null",
        ))?;
        // SAFETY: the range lies in the space, and the maker of the space (`from_raw`) promised that its memory stays
        // valid for every buffer made here.
        unsafe { GuestMemory::from_raw_uncommitted(ctx, ptr, len) }
    }

    /// The map between host addresses and guest GPU addresses. Its `gpu_base` is `GUEST_VA_BASE`.
    pub fn address_map(&self) -> AddressMap {
        self.map
    }

    /// The length in bytes.
    pub fn len(&self) -> u64 {
        self.map.len()
    }

    /// Always false.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The host address of the first byte.
    pub fn host_base(&self) -> u64 {
        self.map.host_base()
    }

    /// Copies bytes out of the guest memory. The offset is from the start of the region.
    pub fn read(&self, offset: u64, out: &mut [u8]) -> Result<()> {
        // SAFETY: `base` is valid for `len` bytes for the life of the space (see `Send`).
        unsafe { copy_out(self.base, self.map.len(), offset, out) }
    }

    /// Invokes `f` with a read-only view of `len` bytes starting at `offset` in guest memory without copying.
    pub fn with_bytes<R>(&self, offset: u64, len: usize, f: impl FnOnce(&[u8]) -> R) -> Result<R> {
        let end = offset
            .checked_add(len as u64)
            .ok_or(MetalError::Invalid("guest slice offset wraps"))?;
        if end > self.map.len() {
            return Err(MetalError::Invalid("guest slice leaves the guest space"));
        }
        let start = usize::try_from(offset)
            .map_err(|_| MetalError::Invalid("guest slice offset overflows"))?;
        // SAFETY: `base` is valid for `self.map.len()` bytes for the life of the space (see `Send`),
        // and `start + len <= map.len()`.
        let slice = unsafe { std::slice::from_raw_parts(self.base.as_ptr().add(start), len) };
        Ok(f(slice))
    }

    /// Copies bytes into the guest memory. The offset is from the start of the region.
    pub fn write(&self, offset: u64, data: &[u8]) -> Result<()> {
        // SAFETY: `base` is valid for `len` bytes for the life of the space (see `Send`).
        unsafe { copy_in(self.base, self.map.len(), offset, data) }
    }

    /// Sets the 32-bit word at `offset` to `new` when it holds `current`, with one atomic compare-and-swap. Returns
    /// whether it did. The offset must be a multiple of 4 and inside the region. A game thread that writes the word at
    /// the same time either comes before the swap (the word differs and stays) or after it.
    pub fn compare_exchange_u32(&self, offset: u64, current: u32, new: u32) -> Result<bool> {
        let word = self.word(offset)?;
        Ok(word
            .compare_exchange(
                current,
                new,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok())
    }

    /// Loads the 32-bit word at `offset` with an atomic load. The offset must be a multiple of 4.
    pub fn load_u32(&self, offset: u64) -> Result<u32> {
        Ok(self
            .word(offset)?
            .load(std::sync::atomic::Ordering::Acquire))
    }

    fn word(&self, offset: u64) -> Result<&std::sync::atomic::AtomicU32> {
        if !offset.is_multiple_of(4) {
            return Err(MetalError::Invalid("an atomic word needs a 4 byte offset"));
        }
        let at = check(self.map.len(), offset, 4)?;
        // SAFETY: `at` is inside the region (checked above), which `base` keeps valid for the life of the space (see
        // `Send`).
        let ptr = unsafe { self.base.as_ptr().add(at) };
        if !(ptr as usize).is_multiple_of(4) {
            return Err(MetalError::Invalid(
                "an atomic word needs an aligned address",
            ));
        }
        // SAFETY: the four bytes at `ptr` lie inside the region and `ptr` is 4 byte aligned (checked above). Other
        // threads access guest memory through the same atomic or plain copies, which the caller orders.
        Ok(unsafe { std::sync::atomic::AtomicU32::from_ptr(ptr.cast::<u32>()) })
    }
}

/// The map of a region of `len` bytes at `host_base` whose guest GPU addresses start at `GUEST_VA_BASE`. Fails when
/// the region does not fit the window.
fn virtual_map(host_base: u64, len: u64) -> Result<AddressMap> {
    if len > GUEST_VA_MAX - GUEST_VA_BASE {
        return Err(MetalError::Invalid(
            "the guest memory does not fit the window of the guest GPU addresses",
        ));
    }
    AddressMap::new(host_base, GUEST_VA_BASE, len)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEN: usize = 0x4000;

    /// A region that the test owns. The space made from it must not outlive it.
    fn region() -> Vec<u8> {
        vec![0; LEN]
    }

    fn space(mem: &mut [u8]) -> GuestSpace {
        // SAFETY: `mem` outlives the space in every test, and nothing moves or frees it.
        unsafe { GuestSpace::from_raw(mem.as_mut_ptr() as u64, mem.len() as u64) }.unwrap()
    }

    #[test]
    fn a_word_swaps_only_when_it_holds_the_expected_value() {
        let mut mem = region();
        let s = space(&mut mem);
        s.write(0x40, &7u32.to_le_bytes()).unwrap();
        assert_eq!(s.compare_exchange_u32(0x40, 6, 9), Ok(false));
        assert_eq!(s.load_u32(0x40), Ok(7));
        assert_eq!(s.compare_exchange_u32(0x40, 7, 9), Ok(true));
        let mut b = [0u8; 4];
        s.read(0x40, &mut b).unwrap();
        assert_eq!(u32::from_le_bytes(b), 9);
        assert!(s.compare_exchange_u32(0x42, 0, 1).is_err());
        assert!(s.compare_exchange_u32(LEN as u64, 0, 1).is_err());
    }

    #[test]
    fn the_base_is_virtual() {
        let mut mem = region();
        let s = space(&mut mem);
        let map = s.address_map();
        assert_eq!(map.gpu_base(), GUEST_VA_BASE);
        assert_eq!(map.host_base(), mem.as_ptr() as u64);
        assert_eq!(s.host_base(), mem.as_ptr() as u64);
        assert_eq!(s.len(), LEN as u64);
        assert!(!s.is_empty());
        let host = s.host_base() + 0x123;
        assert_eq!(map.gpu_address(host, 4), Ok(GUEST_VA_BASE + 0x123));
        assert_eq!(map.host_address(GUEST_VA_BASE + 0x123, 4), Ok(host));
        assert!(crate::is_guest_va(map.gpu_address(host, 4).unwrap()));
    }

    #[test]
    fn read_and_write_round_trip() {
        let mut mem = region();
        let s = space(&mut mem);
        s.write(0x10, &[1, 2, 3, 4]).unwrap();
        let mut out = [0u8; 4];
        s.read(0x10, &mut out).unwrap();
        assert_eq!(out, [1, 2, 3, 4]);
        // The last byte is inside, the byte after it is not.
        s.write(LEN as u64 - 1, &[9]).unwrap();
        let mut last = [0u8; 1];
        s.read(LEN as u64 - 1, &mut last).unwrap();
        assert_eq!(last, [9]);
        drop(s);
        assert_eq!(mem[0x10..0x14], [1, 2, 3, 4]);
        assert_eq!(mem[LEN - 1], 9);
    }

    #[test]
    fn a_copy_outside_the_region_fails() {
        let mut mem = region();
        let s = space(&mut mem);
        let mut out = [0u8; 8];
        assert!(s.read(LEN as u64 - 7, &mut out).is_err());
        assert!(s.read(LEN as u64 + 1, &mut out).is_err());
        assert!(s.read(u64::MAX, &mut out).is_err());
        assert!(s.write(LEN as u64 - 7, &out).is_err());
        assert!(s.write(u64::MAX - 3, &out).is_err());
        // An empty copy at the end is fine.
        assert!(s.read(LEN as u64, &mut []).is_ok());
    }

    #[test]
    fn a_length_outside_the_window_fails() {
        let window = GUEST_VA_MAX - GUEST_VA_BASE;
        // The check comes before the pointer is used, so no memory is needed.
        // SAFETY: the call fails, so the space is never made and the memory is never read.
        let too_long = unsafe { GuestSpace::from_raw(0x1_0000, window + 1) };
        assert!(too_long.is_err());
        // SAFETY: as above.
        assert!(unsafe { GuestSpace::from_raw(0x1_0000, 0) }.is_err());
        // SAFETY: as above.
        assert!(unsafe { GuestSpace::from_raw(0, 0x1000) }.is_err());
        assert!(virtual_map(0x1_0000, window).is_ok());
    }

    #[test]
    fn with_bytes_views_slice_and_rejects_oob() {
        let mut mem = region();
        let s = space(&mut mem);
        s.write(0x20, &[10, 20, 30, 40]).unwrap();
        let sum: u32 = s
            .with_bytes(0x20, 4, |b| b.iter().map(|&x| u32::from(x)).sum())
            .unwrap();
        assert_eq!(sum, 100);
        assert!(s.with_bytes(LEN as u64 - 2, 4, |_| ()).is_err());
        assert!(s.with_bytes(u64::MAX - 1, 4, |_| ()).is_err());
    }

    #[test]
    fn a_copy_of_the_space_sees_the_same_bytes() {
        let mut mem = region();
        let a = space(&mut mem);
        let b = a.clone();
        a.write(0, &[7]).unwrap();
        let mut out = [0u8; 1];
        b.read(0, &mut out).unwrap();
        assert_eq!(out, [7]);
    }
}
