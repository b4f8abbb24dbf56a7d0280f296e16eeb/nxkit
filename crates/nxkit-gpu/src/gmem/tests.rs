//! Tests of the pool table layout, the hints, the write log and the learned ranges.

use super::*;

fn build_table_with(pools: impl IntoIterator<Item = (u64, u64, u64)>, coalesce: bool) -> Table {
    let mut bytes = vec![0u8; TABLE_BYTES as usize];
    init_sentinel_bytes(&mut bytes);
    let mut prev_entries = 1usize;
    let mut dirty_hints = Vec::new();
    let mut ranges = Vec::new();
    let over = update_table_into(
        &mut bytes,
        pools,
        &mut ranges,
        &mut prev_entries,
        &mut dirty_hints,
        coalesce,
    );
    Table {
        bytes,
        ranges,
        over,
    }
}

pub(crate) fn build_table(pools: impl IntoIterator<Item = (u64, u64, u64)>) -> Table {
    build_table_with(pools, false)
}

fn build_table_coalesced(pools: impl IntoIterator<Item = (u64, u64, u64)>) -> Table {
    build_table_with(pools, true)
}

fn resolve_all<B: Backing>(
    sorted: &[(u64, u64)],
    snapshot: &PoolSnapshot<B>,
) -> (Vec<(u64, u64, u64)>, u32) {
    let mut out = Vec::with_capacity(sorted.len());
    let unresolved = resolve_all_into(sorted, snapshot, false, &mut out);
    (out, unresolved)
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

#[test]
fn the_table_has_the_layout_of_the_abi() {
    let mib = 1u64 << 20;
    let t = build_table([
        (0x10 * mib, 0x14 * mib, 0),
        (0x40 * mib, 0x41 * mib, 0x1000),
    ]);
    assert_eq!(t.bytes.len(), 8192 * 32);
    // entry 0 is empty except word 7 (initial binary-search step = highest power of 2 <= 2), unused entries start at !0
    assert_eq!(&t.bytes[..28], &[0u8; 28]);
    assert_eq!(u32_at(&t.bytes, 28), 2);
    assert_eq!(u64_at(&t.bytes, 3 * 32), u64::MAX);
    assert_eq!(u64_at(&t.bytes, 3 * 32 + 8), 0);
    // entry 1 and 2: start, end, delta
    assert_eq!(
        (
            u64_at(&t.bytes, 32),
            u64_at(&t.bytes, 40),
            u64_at(&t.bytes, 48)
        ),
        (0x10 * mib, 0x14 * mib, 0)
    );
    assert_eq!(
        (
            u64_at(&t.bytes, 64),
            u64_at(&t.bytes, 72),
            u64_at(&t.bytes, 80)
        ),
        (0x40 * mib, 0x41 * mib, 0x1000)
    );
    assert_eq!(
        t.ranges,
        vec![(0, 0), (0x10 * mib, 0x14 * mib), (0x40 * mib, 0x41 * mib)]
    );
}

#[test]
fn an_overlapping_pool_keeps_the_part_past_the_earlier_one() {
    let t = build_table([(100, 200, 1), (150, 300, 2), (120, 180, 3), (400, 400, 4)]);
    // the third pool is wholly inside the second range, the fourth is empty
    assert_eq!(t.ranges, vec![(0, 0), (100, 200), (200, 300)]);
    assert_eq!(u64_at(&t.bytes, 2 * 32 + 16), 2);
}

#[test]
fn hints_name_the_entry_that_holds_a_whole_chunk() {
    let size = 1u64 << HINT_SHIFT;
    // chunks 3 and 4 lie inside [2.5 chunks, 5 chunks), and chunk 2 is cut by the start
    let t = build_table([(size * 5 / 2, size * 5, 0)]);
    let hint_of = |c: u64| u32_at(&t.bytes, (c as usize % ENTRIES) * ENTRY_BYTES + 24);
    assert_eq!(hint_of(2), 0);
    assert_eq!(hint_of(3), 3 << 13 | 1);
    assert_eq!(hint_of(4), 4 << 13 | 1);
    assert_eq!(hint_of(5), 0);
}

#[test]
fn a_full_table_counts_the_pools_it_leaves_out() {
    let t = build_table((0..ENTRIES as u64 + 5).map(|i| (i * 0x1000, i * 0x1000 + 0x800, 0)));
    assert_eq!(t.ranges.len(), ENTRIES);
    assert_eq!(t.over, 6);
}

#[test]
fn the_log_decodes_to_the_ranges_of_the_set_bits() {
    let ranges = vec![(0, 0), (10, 20), (30, 40), (50, 60)];
    let mut words = vec![0u32; ENTRIES / 32];
    words[0] = 0b1111;
    // a bit past the table is ignored
    words[3] = 1 << 7;
    assert_eq!(decode(&words, &ranges), vec![(10, 20), (30, 40), (50, 60)]);
    assert_eq!(LOG_BYTES, 1024);
}

#[test]
fn the_pools_the_snapshot_does_not_resolve_are_counted() {
    let set = shifted_set();
    set.register(0x4000, 0x4000, 0).unwrap();
    let sorted = [
        (0x4000, 0x8000),
        (0x10_0000, 0x10_1000),
        (0x20_0000, 0x20_1000),
    ];
    let (resolved, unresolved) = resolve_all(&sorted, &*set.current());
    assert_eq!(resolved, vec![(0x4000, 0x8000, SHIFT)]);
    assert_eq!(unresolved, 2);
}

/// A backing whose real address is a fixed distance from the host address, so a table delta is visible.
struct Shifted(u64);

impl Backing for Shifted {
    fn real_base(&self) -> u64 {
        self.0
    }
}

struct NoPins;

impl crate::pools::PagePins for NoPins {
    fn pin(&self, _start: u64, _end: u64) {}
    fn unpin(&self, _start: u64, _end: u64) {}
}

const SHIFT: u64 = 0x1_0000_0000;

fn shifted_set() -> crate::pools::PoolSet<Shifted> {
    crate::pools::PoolSet::new(
        0,
        0,
        |host: u64, _len: u64| Ok(Shifted(host + SHIFT)),
        Arc::new(NoPins),
    )
}

fn delta_of_entry(buf: &DataBuffer, entry: usize) -> u64 {
    let mut b = [0u8; 8];
    buf.read((entry * ENTRY_BYTES + 16) as u64, &mut b).unwrap();
    u64::from_le_bytes(b)
}

#[test]
fn two_pointer_resolve_all_matches_snapshot_resolve() {
    let set = shifted_set();
    set.register(0x4000, 0x4000, 0).unwrap();
    set.register(0x1_0000, 0x8000, 0).unwrap();
    let snap = set.current();
    // Mix hit, sub-range inside pool, edge crossing, gap miss, and trailing miss.
    let sorted = [
        (0x4000, 0x8000),
        (0x1_0000, 0x1_4000),
        (0x1_4000, 0x1_9000),
        (0x2_0000, 0x2_1000),
    ];
    let (got, unresolved) = resolve_all(&sorted, &snap);
    assert_eq!(
        got,
        vec![(0x4000, 0x8000, SHIFT), (0x1_0000, 0x1_4000, SHIFT)]
    );
    assert_eq!(unresolved, 2);
}

#[test]
fn the_table_takes_the_delta_of_a_pool_from_the_snapshot() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let set = shifted_set();
    set.register(0x4000, 0x4000, 0).unwrap();
    let mut g = Gmem::new(&ctx, false).unwrap();
    g.add_pool(0x4000, 0x4000);
    // a pool that the snapshot does not hold is left out
    g.add_pool(0x10_0000, 0x1000);
    let buf = g.refresh(0, &*set.current()).unwrap();
    assert_eq!(g.ranges(), Arc::new(vec![(0, 0), (0x4000, 0x8000)]));
    assert_eq!(delta_of_entry(&buf, 1), SHIFT);
}

#[test]
fn the_delta_of_the_whole_mode_is_the_real_address_minus_the_virtual_one() {
    use nxkit_metal::GUEST_VA_BASE;
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    // The real address of the buffer lies below the window, so the delta is negative and wraps.
    let real = 0x15_0000_0000u64;
    let snap = PoolSnapshot::whole(GUEST_VA_BASE, 0x10_0000, Shifted(real));
    let mut g = Gmem::new(&ctx, false).unwrap();
    let start = GUEST_VA_BASE + 0x4000;
    g.add_pool(start, 0x4000);
    let buf = g.refresh(0, &snap).unwrap();
    assert_eq!(g.ranges(), Arc::new(vec![(0, 0), (start, start + 0x4000)]));
    let delta = delta_of_entry(&buf, 1);
    assert_eq!(delta, real.wrapping_sub(GUEST_VA_BASE));
    assert_ne!(delta, 0);
    // The shader adds the delta to the guest address, modulo 2^64.
    assert_eq!((start + 0x10).wrapping_add(delta), real + 0x4010);
}

#[test]
fn the_whole_window_fits_the_chunk_numbers_of_the_hints() {
    use nxkit_metal::{GUEST_VA_BASE, GUEST_VA_MAX};
    // A hint holds 19 bits of the chunk number, so the last chunk of the window must fit.
    const { assert!((GUEST_VA_MAX - 1) >> HINT_SHIFT < 1 << (32 - HINT_INDEX_BITS)) };
    let size = 1u64 << HINT_SHIFT;
    let t = build_table([(GUEST_VA_BASE, GUEST_VA_BASE + 4 * size, 7)]);
    let c = GUEST_VA_BASE >> HINT_SHIFT;
    let hint = u32_at(&t.bytes, (c as usize % ENTRIES) * ENTRY_BYTES + 24);
    assert_eq!(u64::from(hint), c << 13 | 1);
}

#[test]
fn the_table_is_built_again_only_when_a_generation_changed() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let set = shifted_set();
    set.register(0x4000, 0x4000, 0).unwrap();
    let mut g = Gmem::new(&ctx, false).unwrap();
    g.add_pool(0x4000, 0x4000);
    let snap = set.current();
    let first = g.refresh(0, &*snap).unwrap();
    // the same pools and the same generation on the same slot: the same buffer
    let again = g.refresh(0, &*snap).unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    let same = g.refresh(0, &*set.current()).unwrap();
    assert!(Arc::ptr_eq(&first, &same));
    // a new snapshot generation builds into slot 1 without mutating slot 0's in-flight buffer
    set.register(0x10_0000, 0x4000, 0).unwrap();
    let newer = g.refresh(1, &*set.current()).unwrap();
    assert!(!Arc::ptr_eq(&first, &newer));
    let held = g.refresh(1, &*set.current()).unwrap();
    assert!(Arc::ptr_eq(&newer, &held));
    // so does a change of the pools of the table
    g.add_pool(0x10_0000, 0x4000);
    let _ = g.refresh(2, &*set.current()).unwrap();
    assert_eq!(g.ranges().len(), 3);
}

#[test]
fn logs_come_back_through_the_table_of_their_batch() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let g = Gmem::new(&ctx, false).unwrap();
    let logs = g.logs();
    logs.begin(1, Arc::new(vec![(0, 0), (0x100, 0x200), (0x300, 0x400)]));
    let a = logs.take(1);
    let b = logs.take(1);
    assert_eq!(b - a, LOG_BYTES);
    // the shader of the second draw stored through entry 2
    logs.buffer
        .write(b - logs.buffer.gpu_address(), &4u32.to_le_bytes())
        .unwrap();
    assert_eq!(logs.drain(1), vec![(0x300, 0x400)]);
    // drained and cleared
    assert!(logs.drain(1).is_empty());
    assert_eq!(logs.take(1), a);
}

#[test]
fn incremental_update_matches_full_rebuild_across_add_shrink_and_hint_changes() {
    let chunk = 1u64 << HINT_SHIFT;
    let mut bytes = vec![0u8; TABLE_BYTES as usize];
    init_sentinel_bytes(&mut bytes);
    let mut prev_entries = 1usize;
    let mut dirty_hints = Vec::new();
    let mut ranges = Vec::new();

    let steps: Vec<Vec<(u64, u64, u64)>> = vec![
        vec![
            (chunk * 2, chunk * 6, 0x100),
            (chunk * 10, chunk * 12 + 0x1000, 0x200),
            (chunk * 20, chunk * 21, 0x300),
        ],
        vec![
            (chunk * 3, chunk * 5, 0x400),
            (chunk * 10, chunk * 11, 0x500),
        ],
        vec![
            (chunk * 3, chunk * 4, 0x600),
            (chunk * 8, chunk * 13, 0x700),
            (chunk * 15, chunk * 17, 0x800),
            (chunk * 22, chunk * 25, 0x900),
        ],
        vec![],
    ];
    for step in steps {
        let over_inc = update_table_into(
            &mut bytes,
            step.iter().copied(),
            &mut ranges,
            &mut prev_entries,
            &mut dirty_hints,
            false,
        );
        let full = build_table(step);
        assert_eq!(over_inc, full.over);
        assert_eq!(ranges, full.ranges);
        assert_eq!(bytes, full.bytes);
    }
}

#[test]
fn adjacent_same_delta_pools_stay_separate_for_write_tracking() {
    let t = build_table([
        (0x1000, 0x2000, 0x9000),
        (0x2000, 0x5000, 0x9000),
        (0x5000, 0x7000, 0xa000),
        (0x8000, 0x9000, 0x9000),
    ]);
    assert_eq!(
        t.ranges,
        vec![
            (0, 0),
            (0x1000, 0x2000),
            (0x2000, 0x5000),
            (0x5000, 0x7000),
            (0x8000, 0x9000),
        ]
    );
    assert_eq!(u64_at(&t.bytes, 32), 0x1000);
    assert_eq!(u64_at(&t.bytes, 40), 0x2000);
    assert_eq!(u64_at(&t.bytes, 48), 0x9000);
    assert_eq!(u64_at(&t.bytes, 64), 0x2000);
    assert_eq!(u64_at(&t.bytes, 72), 0x5000);
    assert_eq!(u64_at(&t.bytes, 80), 0x9000);
    assert_eq!(u64_at(&t.bytes, 96), 0x5000);
    assert_eq!(u64_at(&t.bytes, 104), 0x7000);
    assert_eq!(u64_at(&t.bytes, 112), 0xa000);
}

#[test]
fn identical_resolved_ranges_keep_table_version_and_skip_reupload() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let set = shifted_set();
    set.register(0x4000, 0x4000, 0).unwrap();
    let mut g = Gmem::new(&ctx, false).unwrap();
    g.add_pool(0x4000, 0x4000);
    g.add_pool(0x20_0000, 0x1000);

    let b0 = g.refresh(0, &*set.current()).unwrap();
    assert_eq!(g.table_version, 1);
    assert_eq!(g.slot_built[0], 1);

    // Churn an unbacked/transient pool so PoolSnapshot generation advances with identical resolved ranges.
    let churn_id = set.register(0x80_0000, 0x1000, 0).unwrap();
    let b1 = g.refresh(1, &*set.current()).unwrap();
    assert_eq!(g.table_version, 1);
    assert_eq!(g.slot_built[1], 1);
    assert!(!Arc::ptr_eq(&b0, &b1));

    assert!(set.unregister_id(churn_id));
    let _ = g.refresh(2, &*set.current()).unwrap();
    assert_eq!(g.table_version, 1);
    assert_eq!(g.slot_built[2], 1);

    // Next time slot 0 comes round, its slot buffer already holds table_version 1.
    let b0_again = g.refresh(0, &*set.current()).unwrap();
    assert!(Arc::ptr_eq(&b0, &b0_again));
    assert_eq!(g.table_version, 1);
}

#[test]
fn contiguous_equal_delta_pools_coalesce_and_populate_hints() {
    let mib = 1u64 << 20;
    // Four adjacent 1 MiB pools with the same delta coalesce into one 4 MiB range and populate 2 MiB hints.
    // Adjacent pools with different deltas stay separate, and equal-delta pools with a gap stay separate.
    let t = build_table_coalesced([
        (0x10 * mib, 0x11 * mib, 0x5000),
        (0x11 * mib, 0x12 * mib, 0x5000),
        (0x12 * mib, 0x13 * mib, 0x5000),
        (0x13 * mib, 0x14 * mib, 0x5000),
        (0x14 * mib, 0x15 * mib, 0x6000),
        (0x16 * mib, 0x17 * mib, 0x6000),
    ]);
    assert_eq!(
        t.ranges,
        vec![
            (0, 0),
            (0x10 * mib, 0x14 * mib),
            (0x14 * mib, 0x15 * mib),
            (0x16 * mib, 0x17 * mib),
        ]
    );
    assert_eq!(u64_at(&t.bytes, 32), 0x10 * mib);
    assert_eq!(u64_at(&t.bytes, 40), 0x14 * mib);
    assert_eq!(u64_at(&t.bytes, 48), 0x5000);
    // 2 MiB chunks 8 ([0x10..0x12)) and 9 ([0x12..0x14)) now lie wholly inside entry 1.
    let hint_of = |c: u64| u32_at(&t.bytes, (c as usize % ENTRIES) * ENTRY_BYTES + 24);
    assert_eq!(hint_of(8), (8 << 13) | 1);
    assert_eq!(hint_of(9), (9 << 13) | 1);
}

#[test]
fn slab_backed_subpools_expand_and_populate_2mib_hints() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let slab = 1u64 << HINT_SHIFT;
    let base = 0xC0_0000_0000u64;
    let set = crate::pools::PoolSet::new(
        base,
        0,
        |host: u64, _len: u64| Ok(Shifted(host + SHIFT)),
        Arc::new(NoPins),
    )
    .with_slabs(8 * slab, slab);
    // Two fragmented 44 KiB pools inside the same 2 MiB chunk and one in the next chunk.
    let p0 = base + slab + 0x1_0000;
    let p1 = base + slab + 0x9_0000;
    let p2 = base + 2 * slab + 0x2_0000;
    for p in [p0, p1, p2] {
        set.register(p, 0xb000, 0).unwrap();
    }
    let mut g = Gmem::new(&ctx, true).unwrap();
    for p in [p0, p1, p2] {
        g.add_pool(p, 0xb000);
    }
    let buf = g.refresh(0, &*set.current()).unwrap();
    // Contiguous 2 MiB slabs [base + slab, base + 3 * slab) coalesce into one range with both chunk hints!
    assert_eq!(
        g.ranges(),
        Arc::new(vec![(0, 0), (base + slab, base + 3 * slab)])
    );
    let mut h1 = [0u8; 4];
    let c1 = (base + slab) >> HINT_SHIFT;
    buf.read(((c1 as usize % ENTRIES) * ENTRY_BYTES + 24) as u64, &mut h1)
        .unwrap();
    assert_eq!(u32::from_le_bytes(h1), ((c1 << 13) | 1) as u32);
}

#[test]
fn whole_mode_expands_to_single_entry_when_coalescing() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let slab = 1u64 << HINT_SHIFT;
    let base = 0xC0_0000_0000u64;
    let snap = PoolSnapshot::whole(base, 4 * slab, Shifted(0x15_0000_0000));
    let mut g = Gmem::new(&ctx, true).unwrap();
    g.add_pool(base + 0x4000, 0x4000);
    g.add_pool(base + slab + 0x4000, 0x4000);
    let _ = g.refresh(0, &snap).unwrap();
    assert_eq!(g.ranges(), Arc::new(vec![(0, 0), (base, base + 4 * slab)]));
}

#[test]
fn slab_and_straddling_pool_never_alias_deltas() {
    let Ok(ctx) = Context::system_default() else {
        return;
    };
    let slab = 1u64 << HINT_SHIFT;
    let base = 0xC0_0000_0000u64;
    let p_small = base + 0x1_0000;
    let p_straddle = base + 0x1f_0000;
    let straddle_len = 0x6_0000;

    // Case 1: merge succeeds -> one unified [base, base + 2*slab) backing with one delta and both hints.
    let set = crate::pools::PoolSet::new(
        base,
        0,
        move |host: u64, len: u64| {
            let extra = if len >= slab { 0 } else { 0x10_0000 };
            Ok(Shifted(host + SHIFT + extra))
        },
        Arc::new(NoPins),
    )
    .with_slabs(8 * slab, slab);
    set.register(p_small, 0x8000, 0).unwrap();
    set.register(p_straddle, straddle_len, 0).unwrap();
    let snap = set.current();
    assert_eq!(snap.entries().len(), 2);
    assert!(Arc::ptr_eq(&snap.entries()[0].buf, &snap.entries()[1].buf));
    let mut g = Gmem::new(&ctx, true).unwrap();
    g.add_pool(p_small, 0x8000);
    g.add_pool(p_straddle, straddle_len);
    let buf = g.refresh(0, &snap).unwrap();
    assert_eq!(g.ranges(), Arc::new(vec![(0, 0), (base, base + 2 * slab)]));
    assert_eq!(delta_of_entry(&buf, 1), SHIFT.wrapping_sub(base));

    // Case 2: merge rejected -> straddling pool falls back to 16 KiB and gmem clamps without aliasing.
    let set2 = crate::pools::PoolSet::new(
        base,
        0,
        move |host: u64, len: u64| {
            if len > slab {
                return Err("multi-slab edge unmapped".to_string());
            }
            let extra = if len == slab { 0 } else { 0x10_0000 };
            Ok(Shifted(host + SHIFT + extra))
        },
        Arc::new(NoPins),
    )
    .with_slabs(8 * slab, slab);
    set2.register(p_small, 0x8000, 0).unwrap();
    set2.register(p_straddle, straddle_len, 0).unwrap();
    let snap2 = set2.current();
    assert_eq!(snap2.entries().len(), 2);
    assert_eq!(snap2.entries()[1].buf.va_start(), p_straddle);
    let mut g2 = Gmem::new(&ctx, true).unwrap();
    g2.add_pool(p_small, 0x8000);
    g2.add_pool(p_straddle, straddle_len);
    let buf2 = g2.refresh(0, &snap2).unwrap();
    assert_eq!(
        g2.ranges(),
        Arc::new(vec![
            (0, 0),
            (base, p_straddle),
            (p_straddle, p_straddle + straddle_len),
        ])
    );
    assert_eq!(delta_of_entry(&buf2, 1), SHIFT.wrapping_sub(base));
    assert_eq!(
        delta_of_entry(&buf2, 2),
        (SHIFT + 0x10_0000).wrapping_sub(base)
    );
}

#[test]
fn hints_include_trailing_partial_chunk_only_when_aligned_and_disjoint_from_next() {
    let size = 1u64 << HINT_SHIFT;
    let hint_of = |t: &Table, c: u64| u32_at(&t.bytes, (c as usize % ENTRIES) * ENTRY_BYTES + 24);
    // Case 1: 2 MiB-aligned range ending mid-chunk at 5 MiB gets hints for full chunk 1 and trailing chunk 2.
    let t1 = build_table([(size, size * 2 + size / 2, 0)]);
    assert_eq!(hint_of(&t1, 1), (1 << 13) | 1);
    assert_eq!(hint_of(&t1, 2), (2 << 13) | 1);

    // Case 2: a second entry starting in chunk 2 suppresses the trailing hint on chunk 2.
    let t2 = build_table([
        (size, size * 2 + size / 2, 0),
        (size * 2 + size / 2, size * 2 + size * 3 / 4, 0x1000),
    ]);
    assert_eq!(hint_of(&t2, 1), (1 << 13) | 1);
    assert_eq!(hint_of(&t2, 2), 0);

    // Case 3: mid-chunk start does NOT hint its starting chunk.
    let t3 = build_table([(size + size / 4, size + size / 2, 0)]);
    assert_eq!(hint_of(&t3, 1), 0);
}

#[path = "step_tests.rs"]
mod step_tests;
