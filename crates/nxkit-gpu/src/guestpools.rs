//! The pool set as the encoder uses it: the backing of a pool is a shared [`GuestMemory`].
//!
//! The backend, the encoder and the host share one `Arc<GuestMemory>`, so the whole mode wraps that `Arc`. The per-pool
//! mode makes one `Arc<GuestMemory>` per pool, so both modes have one snapshot type and every resolve site is the same.

use std::sync::Arc;

use nxkit_metal::{Context, GUEST_VA_BASE, GuestMemory};

use crate::pools::{Backing, PagePins, PoolSet, PoolSnapshot};

/// The pools of one moment, with shared Metal buffers as backings.
pub type GuestPools = PoolSnapshot<Arc<GuestMemory>>;

/// The set that owns the current [`GuestPools`].
pub(crate) type GuestPoolSet = PoolSet<Arc<GuestMemory>>;

impl Backing for Arc<GuestMemory> {
    fn real_base(&self) -> u64 {
        GuestMemory::real_base(self)
    }
}

/// The pins of the whole mode: the single buffer is pinned for the whole run by the host (`nxkit_hos::pinned`), so the
/// set has nothing to pin.
pub(crate) struct NoPins;

impl PagePins for NoPins {
    fn pin(&self, _start: u64, _end: u64) {}

    fn unpin(&self, _start: u64, _end: u64) {}
}

/// The set of the whole mode over `guest`: one pool over the whole range, at the virtual base `GUEST_VA_BASE`. Its
/// backing is the one buffer, so `resolve` turns a guest address into the real address of the buffer.
pub(crate) fn whole(guest: &Arc<GuestMemory>) -> GuestPoolSet {
    PoolSet::whole(
        GUEST_VA_BASE,
        guest.len(),
        Arc::clone(guest),
        Arc::new(NoPins),
    )
}

/// The set of the per-pool mode over the guest range that starts at the host address `host_base`: every registered pool
/// gets a no-copy buffer of its own over its pages rounded out to [`crate::pools::PAGE`]. The buffers join the residency
/// set without a commit. The encoder commits once per frame before it submits, so a new pool is resident before the GPU
/// work that uses it. `pins` tells the kernel which pages lie under a buffer (`nxkit_hos::pinned`).
pub(crate) fn per_pool(
    ctx: &Context,
    space: &nxkit_metal::GuestSpace,
    pins: Arc<dyn PagePins>,
) -> GuestPoolSet {
    let (ctx, space2) = (ctx.clone(), space.clone());
    let maker = move |host_start: u64, len: u64| -> Result<Arc<GuestMemory>, String> {
        space2
            .buffer_uncommitted(&ctx, host_start, len)
            .map(Arc::new)
            .map_err(|e| e.to_string())
    };
    PoolSet::new(GUEST_VA_BASE, space.host_base(), maker, pins).with_slabs(space.len(), 2u64 << 20)
}
