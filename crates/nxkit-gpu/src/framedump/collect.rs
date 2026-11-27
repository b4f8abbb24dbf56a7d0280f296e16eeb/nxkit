//! Collects a self-contained single-frame snapshot and sparse guest memory chunks before encoding.

use nxkit_metal::{Context, GuestSpace, TextureKind};
use nxkit_nvn::frame::Frame;
use nxkit_nvn::passes::PassPlan;
use nxkit_nvn::resource::Residency;
use nxkit_nvn::tic::Tsc;

use super::codec::encode;
use super::data::{FrameDump, GpuTexDump};
use crate::detail::{CopyKind, DrawArgs, FrameDetail};
use crate::gmem::Gmem;
use crate::guestpools::GuestPools;
use crate::snapshot::{EncodeView, Snapshot};
use crate::textures::TextureStore;

const BLOCK_BYTES: u64 = 4096;
const UNKNOWN_ROOM_CAP: u64 = 4 * 1024 * 1024;
const BULK_POOL_BUDGET: usize = 192 * 1024 * 1024;
const BULK_POOL_MAX: u64 = 64 * 1024 * 1024;

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_and_encode(
    guest: &GuestSpace,
    scale: f32,
    depth_zero_to_one: bool,
    frame: &Frame,
    plan: &PassPlan,
    detail: &FrameDetail,
    view: &dyn EncodeView,
    pools: &GuestPools,
    pool_ids: &[u32],
    samplers: &[(u32, Tsc)],
    gmem: &Gmem,
    store: &TextureStore,
    ctx: &Context,
) -> Vec<u8> {
    let snapshot =
        Snapshot::from_encode_view(frame, plan, detail, view, pool_ids, samplers.to_vec());

    let mut gpu_textures = Vec::new();
    let mut gpu_ranges: Vec<(u64, u64)> = Vec::new();
    for (&id, rec) in snapshot.records() {
        let Some(res) = store.get(id) else {
            continue;
        };
        let capture_gpu = rec.residency == Residency::GpuNewer
            || (res.scaled && rec.residency != Residency::GuestNewer);
        if !capture_gpu {
            continue;
        }
        let d = res.desc;
        let slices_count = match d.kind {
            TextureKind::D3 => d.depth,
            TextureKind::Cube => 6,
            TextureKind::CubeArray => 6 * d.array_layers,
            _ => d.array_layers,
        }
        .max(1);
        let mut slices = Vec::new();
        for level in 0..d.mip_levels {
            for slice in 0..slices_count {
                if let Some(bytes) = res.tex.debug_read_image(ctx, level, slice) {
                    slices.push((level, slice, bytes));
                }
            }
        }
        if !slices.is_empty() {
            gpu_textures.push(GpuTexDump {
                id,
                scaled: res.scaled,
                width: d.width,
                height: d.height,
                slices,
            });
            gpu_ranges.push((rec.address.get(), rec.end()));
        }
    }
    merge_ranges(&mut gpu_ranges);

    let mut must_ranges = collect_explicit_ranges(detail, &snapshot, pools, &gpu_ranges);
    merge_ranges(&mut must_ranges);

    let mut bulk_ranges = collect_bulk_ranges(pools, gmem, &gpu_ranges);
    merge_ranges(&mut bulk_ranges);

    let map = guest.address_map();
    let base = map.gpu_base();
    let end = base + guest.len();
    let mut plain = |a: u64, part: &mut [u8]| {
        a.checked_sub(base)
            .filter(|off| {
                off.checked_add(part.len() as u64)
                    .is_some_and(|e| e <= map.len())
            })
            .is_some_and(|off| guest.read(off, part).is_ok())
    };
    let mut read_va = |va: u64, out: &mut [u8]| match pools.overlay() {
        Some(o) => o.read_with(va, out, &mut plain),
        None => plain(va, out),
    };

    let mut blocks: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut seen_pages: Vec<u64> = Vec::new();
    let mut dumped_bytes = 0usize;
    dump_interval_list(
        &must_ranges,
        base,
        end,
        &mut read_va,
        &mut seen_pages,
        &mut blocks,
        &mut dumped_bytes,
        usize::MAX,
    );
    let mut bulk_dumped = 0usize;
    dump_interval_list(
        &bulk_ranges,
        base,
        end,
        &mut read_va,
        &mut seen_pages,
        &mut blocks,
        &mut bulk_dumped,
        BULK_POOL_BUDGET,
    );
    let chunks = coalesce_blocks(blocks);

    let pool_list = pools
        .entries()
        .iter()
        .map(|e| (e.start, e.end - e.start, e.buf.flags()))
        .collect();

    let dump = FrameDump {
        guest_len: guest.len(),
        scale,
        depth_zero_to_one,
        frame: frame.clone(),
        plan: plan.clone(),
        detail: detail.clone(),
        snapshot,
        pools: pool_list,
        chunks,
        gpu_textures,
    };
    encode(&dump)
}

fn pool_room(pools: &GuestPools, addr: u64, cap: u64) -> u64 {
    pools.resolve_start(addr).map_or(0, |l| l.room.min(cap))
}

fn index_elem_bytes(index_type: u32) -> u64 {
    match index_type {
        0 => 1,
        1 => 2,
        _ => 4,
    }
}

fn collect_explicit_ranges(
    detail: &FrameDetail,
    snapshot: &Snapshot,
    pools: &GuestPools,
    gpu_ranges: &[(u64, u64)],
) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut push = |addr: u64, len: u64| {
        if addr != 0 && len != 0 {
            out.push((addr, addr.saturating_add(len)));
        }
    };
    let mut prev = 0usize;
    for d in &detail.draws {
        let ptr = std::sync::Arc::as_ptr(d) as usize;
        if ptr == prev {
            continue;
        }
        prev = ptr;
        for u in d.ubos.iter().chain(d.sbufs.iter()) {
            if u.snapshot.is_none() {
                push(u.address, u64::from(u.size));
            }
        }
        for s in &d.streams {
            let len = if s.size != 0 {
                s.size
            } else {
                pool_room(pools, s.address, UNKNOWN_ROOM_CAP)
            };
            push(s.address, len);
        }
        match d.args {
            DrawArgs::Indexed {
                index_type,
                address,
                count,
                ..
            } => push(address, u64::from(count) * index_elem_bytes(index_type)),
            DrawArgs::ArraysIndirect { indirect } => push(indirect, 16),
            DrawArgs::IndexedIndirect {
                address, indirect, ..
            } => {
                push(indirect, 20);
                push(address, pool_room(pools, address, UNKNOWN_ROOM_CAP));
            }
            DrawArgs::MultiIndirectCount {
                index,
                indirect,
                count,
                max,
                stride,
            } => {
                if let Some((_, a)) = index {
                    push(a, pool_room(pools, a, UNKNOWN_ROOM_CAP));
                }
                push(indirect, u64::from(max) * stride.max(20));
                push(count, 4);
            }
            DrawArgs::MeshTasksIndirect { indirect } => push(indirect, 8),
            DrawArgs::Arrays { .. } | DrawArgs::MeshTasks { .. } => {}
        }
        if let Some(cap) = &d.capture {
            for &(a, s) in &cap.buffers {
                push(a, s);
            }
            if let Some(a) = cap.load {
                push(a, 32);
            }
            if let Some(a) = cap.save {
                push(a, 32);
            }
        }
    }
    for d in &detail.dispatches {
        for u in d.ubos.iter().chain(d.sbufs.iter()) {
            if u.snapshot.is_none() {
                push(u.address, u64::from(u.size));
            }
        }
        if let Some(a) = d.indirect {
            push(a, 12);
        }
    }
    for c in &detail.copies {
        match c.kind {
            CopyKind::BufferToBuffer => push(c.src_addr, c.bytes),
            CopyKind::BufferFill => push(c.dst_addr, c.bytes),
            CopyKind::BufferToTexture => {
                push(c.buffer, pool_room(pools, c.buffer, UNKNOWN_ROOM_CAP));
            }
            _ => {}
        }
    }
    for rec in snapshot.records().values() {
        let s = rec.address.get();
        let e = rec.end();
        if !gpu_ranges.iter().any(|&(gs, ge)| s >= gs && e <= ge) {
            out.push((s, e));
        }
    }
    out
}

fn collect_bulk_ranges(
    pools: &GuestPools,
    gmem: &Gmem,
    gpu_ranges: &[(u64, u64)],
) -> Vec<(u64, u64)> {
    let mut out = gmem.learned().to_vec();
    for e in pools.entries() {
        let len = e.end - e.start;
        // Include CPU-accessible / descriptor / constant pools (flags & 1 == 0) or smaller pools up to 64 MiB.
        if (e.buf.flags() & 0x1 == 0 || len <= BULK_POOL_MAX) && len <= BULK_POOL_MAX {
            subtract_sorted(e.start, e.end, gpu_ranges, &mut out);
        }
    }
    out
}

fn subtract_sorted(start: u64, end: u64, excluded: &[(u64, u64)], out: &mut Vec<(u64, u64)>) {
    let mut cur = start;
    for &(es, ee) in excluded {
        if ee <= cur {
            continue;
        }
        if es >= end {
            break;
        }
        if es > cur {
            out.push((cur, es));
        }
        cur = cur.max(ee);
        if cur >= end {
            return;
        }
    }
    if cur < end {
        out.push((cur, end));
    }
}

fn merge_ranges(ranges: &mut Vec<(u64, u64)>) {
    ranges.retain(|&(s, e)| e > s);
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (s, e) in ranges.drain(..) {
        match out.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => out.push((s, e)),
        }
    }
    *ranges = out;
}

#[allow(clippy::too_many_arguments)]
fn dump_interval_list(
    intervals: &[(u64, u64)],
    guest_base: u64,
    guest_end: u64,
    read_va: &mut impl FnMut(u64, &mut [u8]) -> bool,
    seen_pages: &mut Vec<u64>,
    out: &mut Vec<(u64, Vec<u8>)>,
    dumped_bytes: &mut usize,
    budget: usize,
) {
    let mut buf = vec![0u8; BLOCK_BYTES as usize];
    for &(s, e) in intervals {
        let lo = s.max(guest_base) & !(BLOCK_BYTES - 1);
        let hi = e
            .min(guest_end)
            .next_multiple_of(BLOCK_BYTES)
            .min(guest_end);
        let mut page = lo;
        while page < hi {
            if *dumped_bytes >= budget {
                return;
            }
            if let Err(pos) = seen_pages.binary_search(&page) {
                seen_pages.insert(pos, page);
                let len = ((hi - page).min(BLOCK_BYTES)) as usize;
                let slice = &mut buf[..len];
                if read_va(page, slice) && slice.iter().any(|&b| b != 0) {
                    *dumped_bytes += len;
                    out.push((page, slice.to_vec()));
                }
            }
            page += BLOCK_BYTES;
        }
    }
}

fn coalesce_blocks(mut blocks: Vec<(u64, Vec<u8>)>) -> Vec<(u64, Vec<u8>)> {
    blocks.sort_unstable_by_key(|(a, _)| *a);
    let mut out: Vec<(u64, Vec<u8>)> = Vec::new();
    for (addr, data) in blocks {
        match out.last_mut() {
            Some((prev_addr, prev_data)) if *prev_addr + prev_data.len() as u64 == addr => {
                prev_data.extend_from_slice(&data);
            }
            _ => out.push((addr, data)),
        }
    }
    out
}
