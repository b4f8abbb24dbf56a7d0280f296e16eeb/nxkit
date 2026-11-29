//! `GlobalToStorage.TryGenerateRawStorageOp`: a global memory access traced to no storage buffer goes through the
//! host's memory pool table.
use super::Env;
use super::gts_fn::{
    bit_offset, finish_function, function_name, inst_name, is_atomic, is_small_int,
};
use crate::helper::{B, Function};
use crate::ir::{Inst, Opd, StorageKind};

type R<T> = Result<T, String>;

/// `GmemMapCbSlot`: the sentinel constant buffer slot of the memory pool table and the write log.
pub(super) const GMEM_MAP_CB_SLOT: i32 = 0xff;
const GMEM_MAP_LOG2: i32 = 13;
const GMEM_MAP_ENTRY_WORDS: i32 = 8;
const GMEM_HINT_SHIFT: i32 = 21;
const GMEM_LOG_CB_OFFSET: i32 = 1;
/// Words of a helper's last-entry memory: the index of the entry it chose last in this invocation, then that entry's
/// start, end and delta as the table holds them (low word first). A helper whose address lies in that range reads
/// nothing from the table: the range and the delta are already in the invocation's registers.
pub(super) const LAST_WORDS: i32 = 7;
const LAST_INDEX: i32 = 0;
const LAST_START: i32 = 1;
const LAST_END: i32 = 3;
/// The first of the two delta words of a last-entry memory.
pub(super) const LAST_DELTA: i32 = 5;

/// Word `word` of the last-entry memory `last_id`.
pub(super) fn last_word(b: &mut B, last_id: i32, word: i32) -> Opd {
    let (c_last, w) = (b.ir.const_(last_id), b.ir.const_(word));
    b.op_kind(Inst::Load, StorageKind::LocalMemory, &[c_last, w])
}

fn set_last_word(b: &mut B, last_id: i32, word: i32, value: Opd) {
    let (c_last, w) = (b.ir.const_(last_id), b.ir.const_(word));
    b.raw(
        Inst::Store,
        StorageKind::LocalMemory,
        None,
        &[c_last, w, value],
    );
}

fn map_word(b: &mut B, binding: i32, entry: Opd, word: i32) -> Opd {
    let (c_b, c0) = (b.ir.const_(binding), b.ir.const_(0));
    let w = b.ir.const_(word);
    let idx = b.op(Inst::Add, &[entry, w]);
    b.op_kind(Inst::Load, StorageKind::StorageBuffer, &[c_b, c0, idx])
}

/// The address `{lo, hi}` is at or above `{low, high}`.
fn at_or_below(b: &mut B, high: Opd, low: Opd, lo: Opd, hi: Opd) -> Opd {
    let lt = b.op(Inst::CompareLessU32, &[high, hi]);
    let eq = b.op(Inst::CompareEqual, &[high, hi]);
    let le = b.op(Inst::CompareLessOrEqualU32, &[low, lo]);
    let and = b.op(Inst::BitwiseAnd, &[eq, le]);
    b.op(Inst::BitwiseOr, &[lt, and])
}

/// The address `{lo, hi}` is below `{low, high}`.
fn below(b: &mut B, high: Opd, low: Opd, lo: Opd, hi: Opd) -> Opd {
    let lt = b.op(Inst::CompareLessU32, &[hi, high]);
    let eq = b.op(Inst::CompareEqual, &[hi, high]);
    let lt2 = b.op(Inst::CompareLessU32, &[lo, low]);
    let and = b.op(Inst::BitwiseAnd, &[eq, lt2]);
    b.op(Inst::BitwiseOr, &[lt, and])
}

/// `TryGenerateRawStorageOp`: `Ok(None)` when a storage buffer cannot be reserved. Sets `UsesPhysicalPointers`.
pub(super) fn raw_target(
    ir: &mut crate::ir::Ir,
    env: &mut Env,
    inst: Inst,
    kind: StorageKind,
    returns_value: bool,
) -> R<Option<Function>> {
    raw_op(ir, env, inst, kind, returns_value)
}

/// Vectorized fast raw load (`LoadMultiRawVec2`/`3`/`4`): takes `(addr_lo, addr_hi, entry, delta_lo, delta_hi)`
/// and writes `len` consecutive 32-bit words to out arguments `5..5+len`. The MSL emitter lowers this to a single
/// `packed_uintN` 128/96/64-bit load when `entry != 0`, falling back to `slow_fn` (`LoadMultiRaw`, 2-arg) otherwise.
pub(super) fn raw_load_vec(
    ir: &mut crate::ir::Ir,
    env: &mut Env,
    len: usize,
    slow_fn: i32,
) -> R<Option<Function>> {
    if env
        .rm
        .try_get_storage_buffer_binding(env.acc, GMEM_MAP_CB_SLOT, 0, false)
        .is_none()
    {
        return Ok(None);
    }
    env.rm.properties.uses_physical_pointers = true;
    let mut b = B::new(ir);
    let addr_low = b.ir.argument(0);
    let addr_high = b.ir.argument(1);
    let _entry = b.ir.argument(2);
    let _delta_low = b.ir.argument(3);
    let _delta_high = b.ir.argument(4);
    let c_slow = b.ir.const_(slow_fn);
    for lane in 0..len {
        let (lo, hi) = if lane == 0 {
            (addr_low, addr_high)
        } else {
            let off = b.ir.const_((lane * 4) as i32);
            add64(&mut b, addr_low, addr_high, off)
        };
        let v = b.op(Inst::Call, &[c_slow, lo, hi]);
        let out = b.ir.argument(5 + lane as i32);
        b.raw(Inst::Copy, StorageKind::None, Some(out), &[v]);
    }
    b.ret(None);
    let name = format!("LoadMultiRawVec{len}");
    Ok(Some(b.finish_with(&name, false, 5, len as i32)?))
}

/// The word load of a group whose range one resolve found in one table entry: the helper takes the address, the
/// entry the resolve chose (0 when no single entry holds the range) and that entry's host delta. A chosen entry
/// loads from the address plus the delta at once. Otherwise, it delegates to the shared 2-arg `slow_fn` helper
/// instead of duplicating the table search.
pub(super) fn raw_load_in_range(
    ir: &mut crate::ir::Ir,
    env: &mut Env,
    slow_fn: i32,
) -> R<Option<Function>> {
    if env
        .rm
        .try_get_storage_buffer_binding(env.acc, GMEM_MAP_CB_SLOT, 0, false)
        .is_none()
    {
        return Ok(None);
    }
    env.rm.properties.uses_physical_pointers = true;
    let mut b = B::new(ir);
    let addr_low = b.ir.argument(0);
    let addr_high = b.ir.argument(1);
    let entry = b.ir.argument(2);
    let (delta_low, delta_high) = (b.ir.argument(3), b.ir.argument(4));
    let c_none = b.ir.const_(0);
    let resolved = b.op(Inst::CompareNotEqual, &[entry, c_none]);
    let slow = b.ir.label();
    b.branch_if_false(slow, resolved);
    let host_low = b.op(Inst::Add, &[addr_low, delta_low]);
    let wrapped = b.op(Inst::CompareLessU32, &[host_low, addr_low]);
    let (k1, k0) = (b.ir.const_(1), b.ir.const_(0));
    let carry = b.op(Inst::ConditionalSelect, &[wrapped, k1, k0]);
    let sum = b.op(Inst::Add, &[addr_high, delta_high]);
    let host_high = b.op(Inst::Add, &[sum, carry]);
    let v = b.op_kind(
        Inst::Load,
        StorageKind::GlobalMemory,
        &[host_low, host_high],
    );
    b.ret(Some(v));
    b.mark_label(slow);
    let c_slow = b.ir.const_(slow_fn);
    let sv = b.op(Inst::Call, &[c_slow, addr_low, addr_high]);
    b.ret(Some(sv));
    let name = format!(
        "{}Raw",
        function_name(Inst::Load, StorageKind::GlobalMemory, true, &[])?
    );
    Ok(Some(finish_function(b, &name, true, 5)?))
}

/// The entry of the table that holds all of `[base + min_offset, base + min_offset + span)`, or 0 when no single entry
/// holds it. The helper takes `base_low`, `base_high`, `min_offset` and `span` (4 or more, below 2^31). Returns the
/// helper and its last-entry memory: after a call that answered an entry, the words `LAST_DELTA` and `LAST_DELTA + 1`
/// of that memory hold the entry's delta.
pub(super) fn raw_range(ir: &mut crate::ir::Ir, env: &mut Env) -> R<Option<(Function, i32)>> {
    let Some(map_binding) =
        env.rm
            .try_get_storage_buffer_binding(env.acc, GMEM_MAP_CB_SLOT, 0, false)
    else {
        return Ok(None);
    };
    env.rm.properties.uses_physical_pointers = true;
    let last_id = env.rm.add_raw_last_entry_memory(LAST_WORDS);
    let mut b = B::new(ir);
    let base_low = b.ir.argument(0);
    let base_high = b.ir.argument(1);
    let min_offset = b.ir.argument(2);
    let span = b.ir.argument(3);
    let (start_low, start_high) = add64(&mut b, base_low, base_high, min_offset);
    let c_m1 = b.ir.const_(-1);
    let reach = b.op(Inst::Add, &[span, c_m1]);
    let (last_low, last_high) = add64(&mut b, start_low, start_high, reach);
    let selected = b.ir.local();
    let found_label = b.ir.label();
    let chosen = b.ir.label();
    lookup(
        &mut b,
        map_binding,
        last_id,
        start_low,
        start_high,
        selected,
        found_label,
        chosen,
    );
    b.mark_label(chosen);
    let end_high = last_word(&mut b, last_id, LAST_END + 1);
    let end_low = last_word(&mut b, last_id, LAST_END);
    // The entry starts at or below the first byte, so it holds the range when its end is above the last byte
    let first_in = below(&mut b, end_high, end_low, start_low, start_high);
    let last_in = below(&mut b, end_high, end_low, last_low, last_high);
    let both = b.op(Inst::BitwiseAnd, &[first_in, last_in]);
    let z = b.ir.const_(0);
    let r = b.op(Inst::ConditionalSelect, &[both, selected, z]);
    b.ret(Some(r));
    Ok(Some((
        finish_function(b, "LoadMultiRawRange", true, 4)?,
        last_id,
    )))
}

/// `{low, high} + addend` of a 64 bit address and a 32 bit unsigned addend.
fn add64(b: &mut B, low: Opd, high: Opd, addend: Opd) -> (Opd, Opd) {
    let sum = b.op(Inst::Add, &[low, addend]);
    let wrapped = b.op(Inst::CompareLessU32, &[sum, low]);
    let (k1, k0) = (b.ir.const_(1), b.ir.const_(0));
    let carry = b.op(Inst::ConditionalSelect, &[wrapped, k1, k0]);
    let hi = b.op(Inst::Add, &[high, carry]);
    (sum, hi)
}

/// The table entry that holds the address, or an entry that ends below it: the last entry of this invocation when it
/// holds the address (the `chosen` label, left for the caller to mark), else the hint's or the search's. `selected`
/// is that entry's index at the end, and the last-entry memory holds its index, range and delta.
#[allow(clippy::too_many_arguments)]
fn lookup(
    b: &mut B,
    map_binding: i32,
    last_id: i32,
    addr_low: Opd,
    addr_high: Opd,
    selected: Opd,
    found_label: Opd,
    chosen: Opd,
) {
    // The entry this helper chose last in this invocation, if it holds the address. A shader reads a structure word
    // after word from one pool, so all but the first access of a run choose the entry the first one chose. The
    // table's ranges are disjoint and the host binds one table for a whole draw or dispatch, so the search below would
    // choose the same entry. Its range is a copy in the invocation's registers, so this check waits for no load. The
    // memory starts at 0: the range [0, 0) holds nothing.
    let start_high = last_word(b, last_id, LAST_START + 1);
    let start_low = last_word(b, last_id, LAST_START);
    let from = at_or_below(b, start_high, start_low, addr_low, addr_high);
    let end_high = last_word(b, last_id, LAST_END + 1);
    let end_low = last_word(b, last_id, LAST_END);
    let to = below(b, end_high, end_low, addr_low, addr_high);
    let last_holds = b.op(Inst::BitwiseAnd, &[from, to]);
    let last = last_word(b, last_id, LAST_INDEX);
    b.raw(Inst::Copy, StorageKind::None, Some(selected), &[last]);
    b.branch_if_true(chosen, last_holds);
    // The hint of the address's 2 MiB chunk names an entry holding the whole chunk. An address too high for the tag
    // searches.
    let c_words = b.ir.const_(GMEM_MAP_ENTRY_WORDS);
    let c_up = b.ir.const_(32 - GMEM_HINT_SHIFT);
    let chunk_hi = b.op(Inst::ShiftLeft, &[addr_high, c_up]);
    let c_sh = b.ir.const_(GMEM_HINT_SHIFT);
    let chunk_lo = b.op(Inst::ShiftRightU32, &[addr_low, c_sh]);
    let chunk = b.op(Inst::BitwiseOr, &[chunk_hi, chunk_lo]);
    let index_mask = b.ir.const_((1 << GMEM_MAP_LOG2) - 1);
    let chunk_index = b.op(Inst::BitwiseAnd, &[chunk, index_mask]);
    let hint_entry = b.op(Inst::Multiply, &[chunk_index, c_words]);
    let hint = map_word(b, map_binding, hint_entry, 6);
    let hint_index = b.op(Inst::BitwiseAnd, &[hint, index_mask]);
    let c_zero = b.ir.const_(0);
    let used = b.op(Inst::CompareNotEqual, &[hint_index, c_zero]);
    let c_log2 = b.ir.const_(GMEM_MAP_LOG2);
    let hint_chunk = b.op(Inst::ShiftRightU32, &[hint, c_log2]);
    let same_chunk = b.op(Inst::CompareEqual, &[hint_chunk, chunk]);
    let named = b.op(Inst::BitwiseAnd, &[used, same_chunk]);
    let c_limit = b.ir.const_(1 << (GMEM_HINT_SHIFT - GMEM_MAP_LOG2));
    let low_enough = b.op(Inst::CompareLessU32, &[addr_high, c_limit]);
    let hint_fits = b.op(Inst::BitwiseAnd, &[named, low_enough]);
    b.raw(Inst::Copy, StorageKind::None, Some(selected), &[hint_index]);
    b.branch_if_true(found_label, hint_fits);
    // The last entry whose start is at or below the address (entry 0 starts at 0, so there always is one).
    // Entry 0 word 7 carries the highest power of two <= entry count (or 0 on legacy hosts -> full table width).
    let raw_step = map_word(b, map_binding, c_zero, 7);
    let has_step = b.op(Inst::CompareNotEqual, &[raw_step, c_zero]);
    let c_max = b.ir.const_(1 << (GMEM_MAP_LOG2 - 1));
    let init_step = b.op(Inst::ConditionalSelect, &[has_step, raw_step, c_max]);
    let idx = b.ir.local();
    let step = b.ir.local();
    b.raw(Inst::Copy, StorageKind::None, Some(idx), &[c_zero]);
    b.raw(Inst::Copy, StorageKind::None, Some(step), &[init_step]);
    let search_loop = b.ir.label();
    b.mark_label(search_loop);
    let candidate = b.op(Inst::Add, &[idx, step]);
    let cw = b.ir.const_(GMEM_MAP_ENTRY_WORDS);
    let entry = b.op(Inst::Multiply, &[candidate, cw]);
    let start_high = map_word(b, map_binding, entry, 1);
    let start_low = map_word(b, map_binding, entry, 0);
    let holds = at_or_below(b, start_high, start_low, addr_low, addr_high);
    let next_idx = b.op(Inst::ConditionalSelect, &[holds, candidate, idx]);
    b.raw(Inst::Copy, StorageKind::None, Some(idx), &[next_idx]);
    let c1 = b.ir.const_(1);
    let next_step = b.op(Inst::ShiftRightU32, &[step, c1]);
    b.raw(Inst::Copy, StorageKind::None, Some(step), &[next_step]);
    let keep = b.op(Inst::CompareNotEqual, &[next_step, c_zero]);
    b.branch_if_true(search_loop, keep);
    b.raw(Inst::Copy, StorageKind::None, Some(selected), &[idx]);
    b.mark_label(found_label);
    // One read of the entry's start, end and delta (six adjacent words) fills the last-entry memory
    set_last_word(b, last_id, LAST_INDEX, selected);
    let cw = b.ir.const_(GMEM_MAP_ENTRY_WORDS);
    let at = b.op(Inst::Multiply, &[selected, cw]);
    let words: Vec<Opd> = (0..6).map(|w| map_word(b, map_binding, at, w)).collect();
    for (w, v) in words.into_iter().enumerate() {
        set_last_word(b, last_id, LAST_START + w as i32, v);
    }
}

/// Builds the standalone raw global memory helper for `raw_target`.
fn raw_op(
    ir: &mut crate::ir::Ir,
    env: &mut Env,
    inst: Inst,
    kind: StorageKind,
    returns_value: bool,
) -> R<Option<Function>> {
    let small = is_small_int(kind);
    if small && is_atomic(inst) {
        let m = format!(
            "Global memory operation \"{}\" on a small integer traced to no storage buffer: not implemented.",
            inst_name(inst)?
        );
        env.acc.log(&m);
        return Ok(None);
    }
    let Some(map_binding) =
        env.rm
            .try_get_storage_buffer_binding(env.acc, GMEM_MAP_CB_SLOT, 0, false)
    else {
        return Ok(None);
    };
    let writes = inst == Inst::Store || is_atomic(inst);
    let mut log_binding = 0;
    if writes {
        let Some(l) = env.rm.try_get_storage_buffer_binding(
            env.acc,
            GMEM_MAP_CB_SLOT,
            GMEM_LOG_CB_OFFSET,
            true,
        ) else {
            return Ok(None);
        };
        log_binding = l;
    }
    env.rm.properties.uses_physical_pointers = true;
    let in_args = if inst == Inst::AtomicCompareAndSwap {
        4
    } else if writes {
        3
    } else {
        2
    };
    let last_id = env.rm.add_raw_last_entry_memory(LAST_WORDS);
    let mut b = B::new(ir);
    let addr_low = b.ir.argument(0);
    let addr_high = b.ir.argument(1);
    let selected = b.ir.local();
    let found_label = b.ir.label();
    let chosen = b.ir.label();
    lookup(
        &mut b,
        map_binding,
        last_id,
        addr_low,
        addr_high,
        selected,
        found_label,
        chosen,
    );
    let end_high = last_word(&mut b, last_id, LAST_END + 1);
    let end_low = last_word(&mut b, last_id, LAST_END);
    // An address in no pool: the entry below it ends below it
    let in_pool = below(&mut b, end_high, end_low, addr_low, addr_high);
    let skip = b.ir.label();
    b.branch_if_false(skip, in_pool);
    // The last entry's range held it, or the hint's or the search's entry does
    b.mark_label(chosen);
    if writes {
        // The write log is a bitmap of the table entries the stores and atomics wrote through. A bit is set once, so a
        // store usually costs a load and no atomic.
        let c5 = b.ir.const_(5);
        let word = b.op(Inst::ShiftRightU32, &[selected, c5]);
        let c1 = b.ir.const_(1);
        let c31 = b.ir.const_(31);
        let low5 = b.op(Inst::BitwiseAnd, &[selected, c31]);
        let bit = b.op(Inst::ShiftLeft, &[c1, low5]);
        let logged = b.ir.label();
        let (c_b, c0) = (b.ir.const_(log_binding), b.ir.const_(0));
        let old = b.op_kind(Inst::Load, StorageKind::StorageBuffer, &[c_b, c0, word]);
        let seen = b.op(Inst::BitwiseAnd, &[old, bit]);
        let z = b.ir.const_(0);
        let is_set = b.op(Inst::CompareNotEqual, &[seen, z]);
        b.branch_if_true(logged, is_set);
        let (c_b, c0) = (b.ir.const_(log_binding), b.ir.const_(0));
        b.op_kind(
            Inst::AtomicOr,
            StorageKind::StorageBuffer,
            &[c_b, c0, word, bit],
        );
        b.mark_label(logged);
    }
    let word_low = if small {
        let m = b.ir.const_(!3);
        b.op(Inst::BitwiseAnd, &[addr_low, m])
    } else {
        addr_low
    };
    let delta_low = last_word(&mut b, last_id, LAST_DELTA);
    let host_low = b.op(Inst::Add, &[word_low, delta_low]);
    let wrapped = b.op(Inst::CompareLessU32, &[host_low, word_low]);
    let (k1, k0) = (b.ir.const_(1), b.ir.const_(0));
    let carry = b.op(Inst::ConditionalSelect, &[wrapped, k1, k0]);
    let delta_high = last_word(&mut b, last_id, LAST_DELTA + 1);
    let sum = b.op(Inst::Add, &[addr_high, delta_high]);
    let host_high = b.op(Inst::Add, &[sum, carry]);
    let mut result = None;
    if inst == Inst::Load {
        let mut v = b.op_kind(
            Inst::Load,
            StorageKind::GlobalMemory,
            &[host_low, host_high],
        );
        if small {
            let bo = bit_offset(&mut b, addr_low);
            v = match kind {
                StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryS16 => {
                    let sh = b.op(Inst::ShiftRightS32, &[v, bo]);
                    let z = b.ir.const_(0);
                    let w = b.ir.const_(if kind == StorageKind::GlobalMemoryS8 {
                        8
                    } else {
                        16
                    });
                    b.op(Inst::BitfieldExtractS32, &[sh, z, w])
                }
                _ => {
                    let sh = b.op(Inst::ShiftRightU32, &[v, bo]);
                    let m = b.ir.const_(if kind == StorageKind::GlobalMemoryU8 {
                        0xff
                    } else {
                        0xffff
                    });
                    b.op(Inst::BitwiseAnd, &[sh, m])
                }
            };
        }
        result = Some(v);
    } else if inst == Inst::Store {
        let value = b.ir.argument(2);
        if small {
            let bit_size = if matches!(
                kind,
                StorageKind::GlobalMemoryS8 | StorageKind::GlobalMemoryU8
            ) {
                8
            } else {
                16
            };
            let bo = bit_offset(&mut b, addr_low);
            let head = b.ir.label();
            b.mark_label(head);
            let old = b.op_kind(
                Inst::Load,
                StorageKind::GlobalMemory,
                &[host_low, host_high],
            );
            let size = b.ir.const_(bit_size);
            let new = b.op(Inst::BitfieldInsert, &[old, value, bo, size]);
            let cas = b.op_kind(
                Inst::AtomicCompareAndSwap,
                StorageKind::GlobalMemory,
                &[host_low, host_high, old, new],
            );
            let fail = b.op(Inst::CompareNotEqual, &[cas, old]);
            b.branch_if_true(head, fail);
        } else {
            b.raw(
                Inst::Store,
                StorageKind::GlobalMemory,
                None,
                &[host_low, host_high, value],
            );
        }
    } else if inst == Inst::AtomicCompareAndSwap {
        let (a2, a3) = (b.ir.argument(2), b.ir.argument(3));
        result = Some(b.op_kind(
            Inst::AtomicCompareAndSwap,
            StorageKind::GlobalMemory,
            &[host_low, host_high, a2, a3],
        ));
    } else {
        let a2 = b.ir.argument(2);
        result = Some(b.op_kind(inst, StorageKind::GlobalMemory, &[host_low, host_high, a2]));
    }
    b.ret(result);
    b.mark_label(skip);
    if returns_value {
        let z = b.ir.const_(0);
        b.ret(Some(z));
    } else {
        b.ret(None);
    }
    let name = format!("{}Raw", function_name(inst, kind, true, &[])?);
    Ok(Some(finish_function(b, &name, returns_value, in_args)?))
}
