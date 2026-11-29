//! The preload thread: the uniform snapshots of a frame go to the scratch memory once, before the chunks start.

use std::thread::JoinHandle;

use super::*;

/// The scratch address of each uniform snapshot, by the address of its bytes.
pub(super) type Preloaded = FastMap<usize, u64>;

/// Synchronous threshold for uniform snapshot preload: avoids spawning an OS thread per frame when small.
const INLINE_PRELOAD_BYTES: usize = 512 * 1024;

/// Result of [`start`]: either preloaded inline without thread overhead, or queued on a worker thread.
pub(super) enum Preload {
    Done(Preloaded),
    Thread(JoinHandle<Preloaded>),
}

/// Pushes every uniform snapshot of `detail` to `scratch`, inline when `<= 512 KiB` or on a worker thread.
pub(super) fn start(
    detail: &FrameDetail,
    scratch: &Arc<Scratch>,
) -> std::io::Result<Option<Preload>> {
    if !detail.has_snapshots {
        return Ok(None);
    }
    let mut quick = [0usize; 256];
    let mut seen: FastSet<usize> = FastSet::with_capacity_and_hasher(256, Default::default());
    let mut snaps: Vec<Arc<[u8]>> = Vec::with_capacity(256);
    let mut total_bytes = 0usize;
    let mut note_snap = |b: &Arc<[u8]>| {
        let p = b.as_ptr() as usize;
        let slot = ((p >> 4) ^ (p >> 12)) & 255;
        if quick[slot] == p {
            return;
        }
        quick[slot] = p;
        if seen.insert(p) {
            total_bytes += b.len();
            snaps.push(Arc::clone(b));
        }
    };
    let mut prev_draw = 0usize;
    for d in &detail.draws {
        if !d.has_snapshot {
            continue;
        }
        let ptr = Arc::as_ptr(d) as usize;
        if ptr == prev_draw {
            continue;
        }
        prev_draw = ptr;
        for u in d.ubos.iter().chain(d.sbufs.iter()) {
            if let Some(b) = &u.snapshot {
                note_snap(b);
            }
        }
    }
    for d in &detail.dispatches {
        for u in &d.ubos {
            if let Some(b) = &u.snapshot {
                note_snap(b);
            }
        }
    }
    if snaps.is_empty() {
        return Ok(None);
    }
    let upload_all = |scratch: &Scratch, snaps: &[Arc<[u8]>]| {
        let mut preloaded: Preloaded =
            FastMap::with_capacity_and_hasher(snaps.len(), Default::default());
        for bytes in snaps {
            if let Ok(a) = scratch.push(bytes) {
                preloaded.insert(bytes.as_ptr() as usize, a);
            }
        }
        preloaded
    };
    if total_bytes <= INLINE_PRELOAD_BYTES {
        return Ok(Some(Preload::Done(upload_all(scratch, &snaps))));
    }
    let scratch = scratch.clone();
    std::thread::Builder::new()
        .name("nxkit-preload".into())
        .spawn(move || {
            nxkit_metal::thread::set_user_interactive();
            upload_all(&scratch, &snaps)
        })
        .map(|h| Some(Preload::Thread(h)))
}

/// The addresses collected, or none when nothing ran or the worker panicked.
pub(super) fn finish(preload: std::io::Result<Option<Preload>>) -> Preloaded {
    match preload {
        Ok(Some(Preload::Done(p))) => p,
        Ok(Some(Preload::Thread(h))) => h.join().unwrap_or_default(),
        _ => FastMap::default(),
    }
}
