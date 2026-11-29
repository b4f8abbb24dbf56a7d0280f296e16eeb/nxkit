//! Grouping of raw word loads near one 64 bit base: base decomposition, dominators and `plan_group`.

use super::*;

/// The members of a group lie this far from the first member's offset at most, in bytes, so that the range one
/// resolve covers stays a few kilobytes.
pub(super) const GROUP_WINDOW: u32 = 2048;
/// The largest offset a group adds to its base: the sum of the offsets stays a positive 32 bit number.
pub(super) const GROUP_MAX_OFFSET: u32 = 1 << 30;

/// The operand a chain of copies leads to.
pub(super) fn canon(ir: &Ir, mut o: Opd) -> Opd {
    while let Some(n) = ir.asg_operation(o)
        && ir.op(n).inst == Inst::Copy
        && let Some(Some(src)) = ir.op(n).sources.first().copied()
        && ir.ty(src) == OperandType::LocalVariable
    {
        o = src;
    }
    o
}

/// The value of a constant operand. An undefined one is the zero register.
pub(super) fn constant_of(ir: &Ir, o: Opd) -> Option<i32> {
    match ir.ty(o) {
        OperandType::Constant => Some(ir.value(o)),
        OperandType::Undefined => Some(0),
        _ => None,
    }
}

/// The constant source of `Add` and the other one.
pub(super) fn add_with_constant(ir: &Ir, n: NodeId) -> Option<(Opd, u32)> {
    let o = ir.op(n);
    if o.inst != Inst::Add || o.sources.len() != 2 {
        return None;
    }
    let (a, b) = (o.sources[0]?, o.sources[1]?);
    let (x, k) = match (constant_of(ir, a), constant_of(ir, b)) {
        (None, Some(k)) => (a, k),
        (Some(k), None) => (b, k),
        _ => return None,
    };
    let k = u32::try_from(k).ok().filter(|k| *k < GROUP_MAX_OFFSET)?;
    Some((x, k))
}

/// `{x, y} + k` of the 64 bit address `{lo, hi}`: the low word is `x + k` and the high word `y` plus the carry out of
/// that sum, as the front end writes a 64 bit add of a constant.
pub(super) fn base_plus_constant(ir: &Ir, lo: Opd, hi: Opd) -> Option<(Opd, Opd, u32)> {
    let (x, k) = add_with_constant(ir, ir.asg_operation(lo)?)?;
    let hadd = ir.asg_operation(hi)?;
    let o = ir.op(hadd);
    if o.inst != Inst::Add || o.sources.len() != 2 {
        return None;
    }
    let (p, q) = (o.sources[0]?, o.sources[1]?);
    let is_carry = |c: Opd| -> bool {
        let Some(sel) = ir.asg_operation(canon(ir, c)) else {
            return false;
        };
        let so = ir.op(sel);
        if so.inst != Inst::ConditionalSelect || so.sources.len() != 3 {
            return false;
        }
        let (Some(cond), Some(one), Some(zero)) = (so.sources[0], so.sources[1], so.sources[2])
        else {
            return false;
        };
        if ir.ty(one) != OperandType::Constant
            || ir.value(one) != 1
            || ir.ty(zero) != OperandType::Constant
            || ir.value(zero) != 0
        {
            return false;
        }
        let Some(cmp) = ir.asg_operation(canon(ir, cond)) else {
            return false;
        };
        let co = ir.op(cmp);
        // The sum is below an addend exactly when the add carried
        co.inst == Inst::CompareLessU32
            && co.sources.len() == 2
            && co.sources[0].map(|a| canon(ir, a)) == Some(canon(ir, lo))
            && co.sources[1].is_some_and(|b| {
                let b = canon(ir, b);
                b == canon(ir, x) || constant_of(ir, b).is_some_and(|c| c as u32 == k)
            })
    };
    let y = if is_carry(q) {
        p
    } else if is_carry(p) {
        q
    } else {
        return None;
    };
    Some((x, y, k))
}

/// The base of the 64 bit address `{lo, hi}` and the constant offset from it: the address is `base + offset`, however
/// many constant adds make it.
pub(super) fn decompose(ir: &Ir, lo: Opd, hi: Opd) -> (Opd, Opd, u32) {
    let (mut lo, mut hi, mut k) = (canon(ir, lo), canon(ir, hi), 0u32);
    for _ in 0..8 {
        let Some((x, y, c)) = base_plus_constant(ir, lo, hi) else {
            break;
        };
        let Some(sum) = k.checked_add(c).filter(|s| *s < GROUP_MAX_OFFSET) else {
            break;
        };
        (lo, hi, k) = (canon(ir, x), canon(ir, y), sum);
    }
    (lo, hi, k)
}

/// The immediate dominator of each block ("A Simple, Fast Dominance Algorithm"). Block 0 is the entry and its own
/// dominator, and a block it does not reach has none.
pub(super) fn immediate_dominators(blocks: &[Block]) -> Vec<Option<usize>> {
    let n = blocks.len();
    let mut idom: Vec<Option<usize>> = vec![None; n];
    if n == 0 {
        return idom;
    }
    // Post order of the depth first search from the entry
    let mut post: Vec<usize> = Vec::new();
    let mut seen = vec![false; n];
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    seen[0] = true;
    while let Some((b, k)) = stack.pop() {
        let succ = [blocks[b].next, blocks[b].branch];
        if k < 2 {
            stack.push((b, k + 1));
            if let Some(c) = succ[k]
                && c < n
                && !seen[c]
            {
                seen[c] = true;
                stack.push((c, 0));
            }
        } else {
            post.push(b);
        }
    }
    let mut number = vec![usize::MAX; n];
    for (i, b) in post.iter().enumerate() {
        number[*b] = i;
    }
    idom[0] = Some(0);
    loop {
        let mut changed = false;
        for &b in post.iter().rev().skip(1) {
            let mut new: Option<usize> = None;
            for &p in &blocks[b].preds {
                if p >= n || idom[p].is_none() || number[p] == usize::MAX {
                    continue;
                }
                new = Some(match new {
                    None => p,
                    Some(mut x) => {
                        let mut y = p;
                        while x != y {
                            while number[x] < number[y] {
                                x = idom[x].unwrap_or(0);
                            }
                            while number[y] < number[x] {
                                y = idom[y].unwrap_or(0);
                            }
                        }
                        x
                    }
                });
            }
            if idom[b] != new {
                idom[b] = new;
                changed = true;
            }
        }
        if !changed {
            return idom;
        }
    }
}

/// Block `a` dominates block `b`.
pub(super) fn dominates(idom: &[Option<usize>], a: usize, b: usize) -> bool {
    let mut cur = b;
    loop {
        if cur == a {
            return true;
        }
        match idom.get(cur).copied().flatten() {
            Some(next) if next != cur => cur = next,
            _ => return false,
        }
    }
}

/// The two operands are one operand, or constants of one value.
pub(super) fn same_operand(ir: &Ir, a: Opd, b: Opd) -> bool {
    a == b || (constant_of(ir, a).is_some() && constant_of(ir, a) == constant_of(ir, b))
}

/// The raw word loads of one block that read near one 64 bit base: one resolve of the range they span finds the pool
/// table entry that holds all of it, and each load adds that entry's delta to its address, with the helper that
/// searches the table for the loads that find no such entry. Returns whether a group was made, with the resolve put
/// in before the load at `pos`.
pub(super) fn plan_group(
    ir: &mut Ir,
    blocks: &mut [Block],
    bi: usize,
    pos: usize,
    env: &mut Env,
    ctx: &mut Gts,
    hfm: &mut Hfm,
) -> R<bool> {
    let first = blocks[bi].ops[pos];
    let (lo, hi) = (s(ir, first, 0)?, s(ir, first, 1)?);
    if ir.op(first).sources.len() != 2 {
        return Ok(false);
    }
    let (base, k0, c0) = indexed::decompose_addr(ir, lo, hi);
    if let indexed::AddrBase::Direct(bl, _) = base
        && matches!(ir.ty(bl), OperandType::Constant | OperandType::Undefined)
    {
        return Ok(false);
    }
    if !trace_targets(ir, blocks, bi, first, ctx)?.is_empty() {
        return Ok(false);
    }
    let idom = ctx
        .idom
        .get_or_insert_with(|| immediate_dominators(blocks))
        .clone();
    let reachable = |cb: usize| cb == 0 || idom.get(cb).copied().flatten().is_some();
    // Every raw word load of the function that reads near the same base, in the blocks the entry reaches
    let mut members = vec![(first, k0, bi, c0)];
    for cb in 0..blocks.len() {
        if !reachable(cb) {
            continue;
        }
        for j in 0..blocks[cb].ops.len() {
            let n = blocks[cb].ops[j];
            if n == first || !ir.is_op(n) {
                continue;
            }
            let o = ir.op(n);
            if o.inst != Inst::Load
                || o.storage_kind != StorageKind::GlobalMemory
                || o.sources.len() != 2
                || ctx.members.contains_key(&n)
            {
                continue;
            }
            let (l, h) = (s(ir, n, 0)?, s(ir, n, 1)?);
            let (nb, k, nc) = indexed::decompose_addr(ir, l, h);
            if !indexed::same_base(ir, nb, base) || k.abs_diff(k0) > GROUP_WINDOW {
                continue;
            }
            if trace_targets(ir, blocks, cb, n, ctx)?.is_empty() {
                members.push((n, k, cb, nc));
            }
        }
    }
    if members.len() < 2 {
        return Ok(false);
    }
    // The resolve goes into the block that dominates all of them, before the first of them in it, or before its
    // branch. The base is computed by then.
    let mut at_block = bi;
    for (_, _, cb, _) in &members {
        while !dominates(&idom, at_block, *cb) {
            at_block = idom[at_block].ok_or("block without dominator")?;
        }
    }
    for o in indexed::base_operands(base).into_iter().flatten() {
        if ir.ty(o) != OperandType::LocalVariable {
            continue;
        }
        let Some(def) = ir.data(o).asg_op else {
            return Ok(false);
        };
        let Some(def_block) = (0..blocks.len()).find(|cb| blocks[*cb].ops.contains(&def)) else {
            return Ok(false);
        };
        if !dominates(&idom, def_block, at_block) {
            return Ok(false);
        }
    }
    let ends = blocks[at_block].ops.len()
        - usize::from(blocks[at_block].ops.last().is_some_and(|n| {
            ir.is_op(*n)
                && matches!(
                    ir.op(*n).inst,
                    Inst::Branch
                        | Inst::BranchIfTrue
                        | Inst::BranchIfFalse
                        | Inst::Discard
                        | Inst::Return
                )
        }));
    let put_at = members
        .iter()
        .filter(|m| m.2 == at_block)
        .filter_map(|m| blocks[at_block].ops.iter().position(|n| *n == m.0))
        .min()
        .map_or(ends, |p| p.min(ends));
    let members_with_block = members;
    let (Some(min_k), Some(max_k)) = (
        members_with_block.iter().map(|m| m.1).min(),
        members_with_block.iter().map(|m| m.1).max(),
    ) else {
        return Ok(false);
    };
    let span = max_k - min_k + 4;
    let (range_id, range_last) = match ctx.range_fn {
        Some(r) => r,
        None => {
            let Some((f, last)) = super::super::gts_raw::raw_range(ir, env)? else {
                return Ok(false);
            };
            let r = (hfm.add_function(f), last);
            ctx.range_fn = Some(r);
            r
        }
    };
    let mut ops: Vec<NodeId> = Vec::new();
    let (base_lo, base_hi) = indexed::emit_base(ir, &mut ops, base);
    let mut add = |ir: &mut Ir, inst: Inst, kind: StorageKind, src: &[Opd]| -> Opd {
        let d = ir.local();
        let n = ir.new_op(inst, kind, Some(d), src);
        ops.push(n);
        d
    };
    let c_fn = ir.const_(range_id);
    let (c_min, c_span) = (ir.const_(min_k as i32), ir.const_(span as i32));
    let raw_entry = add(
        ir,
        Inst::Call,
        StorageKind::None,
        &[c_fn, base_lo, base_hi, c_min, c_span],
    );
    let max_c = members_with_block.iter().map(|m| m.3).max().unwrap_or(0);
    let entry = if let indexed::AddrBase::Indexed { idx_root, .. } = base
        && max_c > 0
    {
        // Guard against 32-bit unsigned wraparound of `idx_root + c`: when `idx_root > u32::MAX - max_c`, force
        // `entry = 0` so every member takes the exact per-word slow path.
        let lim = ir.const_((u32::MAX - max_c) as i32);
        let no_wrap = add(
            ir,
            Inst::CompareLessOrEqualU32,
            StorageKind::None,
            &[idx_root, lim],
        );
        let c_zero = ir.const_(0);
        add(
            ir,
            Inst::ConditionalSelect,
            StorageKind::None,
            &[no_wrap, raw_entry, c_zero],
        )
    } else {
        raw_entry
    };
    // The resolve leaves the chosen entry's delta in its last-entry memory: no table read waits between the resolve
    // and the loads
    let mut last_word = |ir: &mut Ir, word: i32| -> Opd {
        let (c_last, c_w) = (ir.const_(range_last), ir.const_(word));
        add(ir, Inst::Load, StorageKind::LocalMemory, &[c_last, c_w])
    };
    let delta_low = last_word(ir, super::super::gts_raw::LAST_DELTA);
    let delta_high = last_word(ir, super::super::gts_raw::LAST_DELTA + 1);
    let resolved = Resolved {
        entry,
        delta_low,
        delta_high,
    };
    for (i, op) in ops.into_iter().enumerate() {
        blocks[at_block].ops.insert(put_at + i, op);
    }
    let vectorized = vectorize_runs(ir, blocks, &members_with_block, resolved, env, ctx, hfm)?;
    let mut any_scalar = false;
    for (n, _, _, _) in members_with_block {
        if !vectorized.contains(&n) {
            ctx.members.insert(n, resolved);
            any_scalar = true;
        }
    }
    if any_scalar && ctx.load_fn.is_none() {
        let slow_id = match ctx.slow_load_fn {
            Some(id) => id,
            None => {
                let Some(f) = super::super::gts_raw::raw_target(
                    ir,
                    env,
                    Inst::Load,
                    StorageKind::GlobalMemory,
                    true,
                )?
                else {
                    return Ok(false);
                };
                let id = hfm.add_function(f);
                ctx.slow_load_fn = Some(id);
                id
            }
        };
        let Some(f) = super::super::gts_raw::raw_load_in_range(ir, env, slow_id)? else {
            return Ok(false);
        };
        ctx.load_fn = Some(hfm.add_function(f));
    }
    Ok(true)
}

fn is_vec_barrier(ir: &Ir, n: NodeId) -> bool {
    if !ir.is_op(n) {
        return false;
    }
    let o = ir.op(n);
    matches!(
        o.inst,
        Inst::Store
            | Inst::Barrier
            | Inst::GroupMemoryBarrier
            | Inst::MemoryBarrier
            | Inst::Call
            | Inst::AtomicAdd
            | Inst::AtomicAnd
            | Inst::AtomicCompareAndSwap
            | Inst::AtomicMaxS32
            | Inst::AtomicMaxU32
            | Inst::AtomicMinS32
            | Inst::AtomicMinU32
            | Inst::AtomicOr
            | Inst::AtomicSwap
            | Inst::AtomicXor
    )
}

/// Fuses contiguous 2..=4 word raw global load runs within the same basic block and index addend into
/// `LoadMultiRawVec{2,3,4}` calls.
fn vectorize_runs(
    ir: &mut Ir,
    blocks: &mut [Block],
    members: &[(NodeId, u32, usize, u32)],
    resolved: Resolved,
    env: &mut Env,
    ctx: &mut Gts,
    hfm: &mut Hfm,
) -> R<std::collections::HashSet<NodeId>> {
    use std::collections::{BTreeMap, HashSet};
    let mut done = HashSet::new();
    let mut by_block_c: BTreeMap<(usize, u32), Vec<(NodeId, u32)>> = BTreeMap::new();
    for &(n, k, cb, c) in members {
        by_block_c.entry((cb, c)).or_default().push((n, k));
    }
    for ((cb, _c), mut items) in by_block_c {
        items.sort_by_key(|&(_, k)| k);
        // Deduplicate offsets (keep first node per offset).
        let mut by_off: BTreeMap<u32, NodeId> = BTreeMap::new();
        for (n, k) in items {
            by_off.entry(k).or_insert(n);
        }
        let keys: Vec<u32> = by_off.keys().copied().collect();
        let mut used_off: HashSet<u32> = HashSet::new();
        for &k in &keys {
            if used_off.contains(&k) {
                continue;
            }
            let mut run_nodes = Vec::with_capacity(4);
            for lane in 0..4u32 {
                let off = k.saturating_add(lane * 4);
                if used_off.contains(&off) {
                    break;
                }
                if let Some(&n) = by_off.get(&off) {
                    run_nodes.push((off, n));
                } else {
                    break;
                }
            }
            if run_nodes.len() < 2 {
                continue;
            }
            // Locate each node's current index in `blocks[cb].ops` and verify no intervening side effects.
            let mut run_pos = Vec::with_capacity(run_nodes.len());
            let mut dests = Vec::with_capacity(run_nodes.len());
            let mut ok = true;
            for &(_, n) in &run_nodes {
                let Some(p) = blocks[cb].ops.iter().position(|&x| x == n) else {
                    ok = false;
                    break;
                };
                let Some(d) = ir.op(n).dests.first().copied().flatten() else {
                    ok = false;
                    break;
                };
                run_pos.push(p);
                dests.push(d);
            }
            if !ok {
                continue;
            }
            let pos0 = run_pos[0];
            if run_pos[1..].iter().any(|&p| p <= pos0) {
                continue;
            }
            let max_pos = run_pos.iter().copied().max().unwrap_or(pos0);
            if ((pos0 + 1)..max_pos).any(|p| is_vec_barrier(ir, blocks[cb].ops[p])) {
                continue;
            }
            let len = run_nodes.len();
            let slow_id = match ctx.slow_load_fn {
                Some(id) => id,
                None => {
                    let Some(f) = super::super::gts_raw::raw_target(
                        ir,
                        env,
                        Inst::Load,
                        StorageKind::GlobalMemory,
                        true,
                    )?
                    else {
                        continue;
                    };
                    let id = hfm.add_function(f);
                    ctx.slow_load_fn = Some(id);
                    id
                }
            };
            let vec_id = match ctx.vec_load_fn[len - 2] {
                Some(id) => id,
                None => {
                    let Some(f) = super::super::gts_raw::raw_load_vec(ir, env, len, slow_id)?
                    else {
                        continue;
                    };
                    let id = hfm.add_function(f);
                    ctx.vec_load_fn[len - 2] = Some(id);
                    id
                }
            };
            let n0 = run_nodes[0].1;
            let (lo0, hi0) = (s(ir, n0, 0)?, s(ir, n0, 1)?);
            let mut call_args = Vec::with_capacity(6 + len);
            call_args.push(ir.const_(vec_id));
            call_args.push(lo0);
            call_args.push(hi0);
            call_args.push(resolved.entry);
            call_args.push(resolved.delta_low);
            call_args.push(resolved.delta_high);
            for &(_, n) in &run_nodes {
                ir.clear_dests(n);
            }
            call_args.extend_from_slice(&dests);
            let call = ir.new_op(Inst::Call, StorageKind::None, None, &call_args);
            // Remove tail loads in descending position order, then replace `pos0` with `call`.
            let mut del_pos: Vec<usize> = run_pos[1..].to_vec();
            del_pos.sort_unstable();
            for p in del_pos.into_iter().rev() {
                crate::opt::utils::delete_node(ir, &mut blocks[cb], p);
            }
            blocks[cb].ops.insert(pos0, call);
            crate::opt::utils::delete_node(ir, &mut blocks[cb], pos0 + 1);
            for (off, n) in run_nodes {
                used_off.insert(off);
                done.insert(n);
            }
        }
    }
    Ok(done)
}
