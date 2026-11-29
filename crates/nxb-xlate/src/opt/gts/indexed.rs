//! Scaled-index 64-bit address decomposition (`ptr64 + uint64(idx + c) * stride + k`) for raw global load grouping.
//!
//! Shaders that read an array of structs through a 64-bit pointer (for example 8 neighboring 16-byte light probes at
//! `ptr + (idx + 0..7) * 16`) compute each element's base with a separate `mul`/`mulhi` + 64-bit add. Recognizing
//! this pattern collapses all 8 elements into one `LoadMultiRawRange` resolve guarded by a 2-op wrap check
//! `uint32(idx) <= u32::MAX - max_c`, which is exact for every 32-bit value of `idx`.

use super::group::{
    GROUP_MAX_OFFSET, GROUP_WINDOW, add_with_constant, canon, constant_of, decompose, same_operand,
};
use crate::ir::{Inst, Ir, NodeId, Opd, OperandType, StorageKind};

/// Canonical base of a raw 64-bit global memory address.
#[derive(Clone, Copy)]
pub(super) enum AddrBase {
    /// Plain 64-bit base `(lo, hi)`.
    Direct(Opd, Opd),
    /// Scaled-index 64-bit base `ptr64(ptr_lo, ptr_hi) + uint64(idx_root) * stride`.
    Indexed {
        ptr_lo: Opd,
        ptr_hi: Opd,
        idx_root: Opd,
        stride: u32,
    },
}

/// Decomposes `{lo, hi}` into `(base, byte_offset, index_addend)`.
///
/// For `AddrBase::Indexed`, the address equals `ptr64 + uint64(uint32(idx_root + index_addend)) * stride + k`
/// where `byte_offset = index_addend * stride + k`. Whenever `uint32(idx_root) <= u32::MAX - index_addend`,
/// `uint32(idx_root + index_addend)` does not wrap and the address equals `(ptr64 + uint64(idx_root) * stride) + byte_offset`.
pub(super) fn decompose_addr(ir: &Ir, lo: Opd, hi: Opd) -> (AddrBase, u32, u32) {
    let (bl, bh, k) = decompose(ir, lo, hi);
    if let Some((ptr_lo, ptr_hi, idx, stride)) = match_scaled_add64(ir, bl, bh) {
        let (root, c) = decompose_idx_add(ir, idx, stride);
        if let Some(off) = c
            .checked_mul(stride)
            .and_then(|s| s.checked_add(k))
            .filter(|&s| s < GROUP_MAX_OFFSET)
        {
            return (
                AddrBase::Indexed {
                    ptr_lo,
                    ptr_hi,
                    idx_root: root,
                    stride,
                },
                off,
                c,
            );
        }
    }
    (AddrBase::Direct(bl, bh), k, 0)
}

/// True when `a` and `b` represent the same base expression.
pub(super) fn same_base(ir: &Ir, a: AddrBase, b: AddrBase) -> bool {
    match (a, b) {
        (AddrBase::Direct(al, ah), AddrBase::Direct(bl, bh)) => {
            same_operand(ir, al, bl) && same_operand(ir, ah, bh)
        }
        (
            AddrBase::Indexed {
                ptr_lo: apl,
                ptr_hi: aph,
                idx_root: ai,
                stride: astr,
            },
            AddrBase::Indexed {
                ptr_lo: bpl,
                ptr_hi: bph,
                idx_root: bi,
                stride: bstr,
            },
        ) => {
            astr == bstr
                && same_operand(ir, apl, bpl)
                && same_operand(ir, aph, bph)
                && same_operand(ir, ai, bi)
        }
        _ => false,
    }
}

/// Returns the operands that must dominate the resolve placement block.
pub(super) fn base_operands(base: AddrBase) -> [Option<Opd>; 3] {
    match base {
        AddrBase::Direct(lo, hi) => [Some(lo), Some(hi), None],
        AddrBase::Indexed {
            ptr_lo,
            ptr_hi,
            idx_root,
            ..
        } => [Some(ptr_lo), Some(ptr_hi), Some(idx_root)],
    }
}

/// Emits the 64-bit base `(base_lo, base_hi)` into `ops` for `LoadMultiRawRange`.
pub(super) fn emit_base(ir: &mut Ir, ops: &mut Vec<NodeId>, base: AddrBase) -> (Opd, Opd) {
    let arg = |ir: &mut Ir, o: Opd| match constant_of(ir, o) {
        Some(v) => ir.const_(v),
        None => o,
    };
    match base {
        AddrBase::Direct(lo, hi) => (arg(ir, lo), arg(ir, hi)),
        AddrBase::Indexed {
            ptr_lo,
            ptr_hi,
            idx_root,
            stride,
        } => {
            let mut add = |ir: &mut Ir, inst: Inst, src: &[Opd]| -> Opd {
                let d = ir.local();
                let n = ir.new_op(inst, StorageKind::None, Some(d), src);
                ops.push(n);
                d
            };
            let plo = arg(ir, ptr_lo);
            let phi = arg(ir, ptr_hi);
            let idx = arg(ir, idx_root);
            let cs = ir.const_(stride as i32);
            let mul_lo = add(ir, Inst::Multiply, &[idx, cs]);
            let mul_hi = add(ir, Inst::MultiplyHighU32, &[idx, cs]);
            let lo = add(ir, Inst::Add, &[mul_lo, plo]);
            let wrapped = add(ir, Inst::CompareLessU32, &[lo, mul_lo]);
            let (k1, k0) = (ir.const_(1), ir.const_(0));
            let carry = add(ir, Inst::ConditionalSelect, &[wrapped, k1, k0]);
            let hi_sum = add(ir, Inst::Add, &[mul_hi, phi]);
            let hi = add(ir, Inst::Add, &[hi_sum, carry]);
            (lo, hi)
        }
    }
}

/// Strips a single small positive constant addend `idx = root + c` (with `c * stride <= GROUP_WINDOW`).
fn decompose_idx_add(ir: &Ir, idx: Opd, stride: u32) -> (Opd, u32) {
    let idx = canon(ir, idx);
    if let Some(n) = ir.asg_operation(idx)
        && let Some((root, c)) = add_with_constant(ir, n)
        && c.checked_mul(stride).is_some_and(|b| b <= GROUP_WINDOW)
    {
        return (canon(ir, root), c);
    }
    (idx, 0)
}

/// Matches `lo = mul_lo + ptr_lo`, `hi = (mul_hi + ptr_hi) + carry` where `(mul_lo, mul_hi) = uint64(idx) * stride`.
fn match_scaled_add64(ir: &Ir, lo: Opd, hi: Opd) -> Option<(Opd, Opd, Opd, u32)> {
    let lo_op = ir.op(ir.asg_operation(lo)?);
    if lo_op.inst != Inst::Add || lo_op.sources.len() != 2 {
        return None;
    }
    let (a, b) = (canon(ir, lo_op.sources[0]?), canon(ir, lo_op.sources[1]?));
    // Try both operand orders for `(mul_lo, ptr_lo)`.
    for (mul_lo, ptr_lo) in [(a, b), (b, a)] {
        let Some((idx, stride)) = match_mul_lo(ir, mul_lo) else {
            continue;
        };
        if let Some(ptr_hi) = match_hi_add(ir, hi, lo, mul_lo, ptr_lo, idx, stride) {
            return Some((ptr_lo, ptr_hi, idx, stride));
        }
    }
    None
}

fn match_mul_lo(ir: &Ir, opd: Opd) -> Option<(Opd, u32)> {
    let o = ir.op(ir.asg_operation(opd)?);
    if o.sources.len() != 2 {
        return None;
    }
    let (a, b) = (o.sources[0]?, o.sources[1]?);
    match o.inst {
        Inst::Multiply => {
            let (idx, s) = match (constant_of(ir, a), constant_of(ir, b)) {
                (None, Some(s)) => (a, s),
                (Some(s), None) => (b, s),
                _ => return None,
            };
            let stride = u32::try_from(s).ok().filter(|&s| (1..=256).contains(&s))?;
            Some((canon(ir, idx), stride))
        }
        Inst::ShiftLeft => {
            let sh = u32::try_from(constant_of(ir, b)?)
                .ok()
                .filter(|&s| (1..=8).contains(&s))?;
            Some((canon(ir, a), 1u32 << sh))
        }
        _ => None,
    }
}

fn match_mul_hi(ir: &Ir, opd: Opd, idx: Opd, stride: u32) -> bool {
    let Some(n) = ir.asg_operation(canon(ir, opd)) else {
        return false;
    };
    let o = ir.op(n);
    if o.sources.len() != 2 {
        return false;
    }
    let (Some(a), Some(b)) = (o.sources[0], o.sources[1]) else {
        return false;
    };
    match o.inst {
        Inst::MultiplyHighU32 => {
            (same_operand(ir, canon(ir, a), idx) && constant_of(ir, b) == Some(stride as i32))
                || (same_operand(ir, canon(ir, b), idx)
                    && constant_of(ir, a) == Some(stride as i32))
        }
        Inst::ShiftRightU32 if stride.is_power_of_two() => {
            let sh = stride.trailing_zeros();
            sh > 0
                && same_operand(ir, canon(ir, a), idx)
                && constant_of(ir, b) == Some((32 - sh) as i32)
        }
        _ => false,
    }
}

fn is_add_carry(ir: &Ir, opd: Opd, lo: Opd, mul_lo: Opd, ptr_lo: Opd) -> bool {
    let Some(sel) = ir.asg_operation(canon(ir, opd)) else {
        return false;
    };
    let so = ir.op(sel);
    if so.inst != Inst::ConditionalSelect || so.sources.len() != 3 {
        return false;
    }
    let (Some(cond), Some(one), Some(zero)) = (so.sources[0], so.sources[1], so.sources[2]) else {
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
    co.inst == Inst::CompareLessU32
        && co.sources.len() == 2
        && co.sources[0].map(|x| canon(ir, x)) == Some(lo)
        && co.sources[1].is_some_and(|x| {
            let x = canon(ir, x);
            x == mul_lo || x == ptr_lo
        })
}

/// Matches `hi = (mul_hi + ptr_hi) + carry` (or any equivalent reassociation of those three terms).
fn match_hi_add(
    ir: &Ir,
    hi: Opd,
    lo: Opd,
    mul_lo: Opd,
    ptr_lo: Opd,
    idx: Opd,
    stride: u32,
) -> Option<Opd> {
    let o = ir.op(ir.asg_operation(hi)?);
    if o.inst != Inst::Add || o.sources.len() != 2 {
        return None;
    }
    let (p, q) = (canon(ir, o.sources[0]?), canon(ir, o.sources[1]?));
    // Flatten two nested Adds into 3 summands.
    let try_pair = |carry_cand: Opd, rest: Opd| -> Option<Opd> {
        if !is_add_carry(ir, carry_cand, lo, mul_lo, ptr_lo) {
            return None;
        }
        let ro = ir.op(ir.asg_operation(rest)?);
        if ro.inst != Inst::Add || ro.sources.len() != 2 {
            return None;
        }
        let (r0, r1) = (canon(ir, ro.sources[0]?), canon(ir, ro.sources[1]?));
        if match_mul_hi(ir, r0, idx, stride) {
            Some(r1)
        } else if match_mul_hi(ir, r1, idx, stride) {
            Some(r0)
        } else {
            None
        }
    };
    if let Some(ptr_hi) = try_pair(q, p).or_else(|| try_pair(p, q)) {
        return Some(ptr_hi);
    }
    // Also handle `hi = mul_hi + (ptr_hi + carry)` or `ptr_hi + (mul_hi + carry)`.
    let try_mul_outer = |mul_cand: Opd, rest: Opd| -> Option<Opd> {
        if !match_mul_hi(ir, mul_cand, idx, stride) {
            return None;
        }
        let ro = ir.op(ir.asg_operation(rest)?);
        if ro.inst != Inst::Add || ro.sources.len() != 2 {
            return None;
        }
        let (r0, r1) = (canon(ir, ro.sources[0]?), canon(ir, ro.sources[1]?));
        if is_add_carry(ir, r1, lo, mul_lo, ptr_lo) {
            Some(r0)
        } else if is_add_carry(ir, r0, lo, mul_lo, ptr_lo) {
            Some(r1)
        } else {
            None
        }
    };
    try_mul_outer(p, q).or_else(|| try_mul_outer(q, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decomposes_scaled_indexed_pointer_with_constant_addend() {
        let mut ir = Ir::default();
        let ptr_lo = ir.local();
        let ptr_hi = ir.local();
        let root = ir.local();
        let c3 = ir.const_(3);
        let idx = ir.local();
        let _ = ir.new_op(Inst::Add, StorageKind::None, Some(idx), &[root, c3]);
        let c16 = ir.const_(16);
        let mul_lo = ir.local();
        let _ = ir.new_op(Inst::Multiply, StorageKind::None, Some(mul_lo), &[idx, c16]);
        let mul_hi = ir.local();
        let _ = ir.new_op(
            Inst::MultiplyHighU32,
            StorageKind::None,
            Some(mul_hi),
            &[idx, c16],
        );
        let lo = ir.local();
        let _ = ir.new_op(Inst::Add, StorageKind::None, Some(lo), &[mul_lo, ptr_lo]);
        let wrap = ir.local();
        let _ = ir.new_op(
            Inst::CompareLessU32,
            StorageKind::None,
            Some(wrap),
            &[lo, mul_lo],
        );
        let (k1, k0) = (ir.const_(1), ir.const_(0));
        let carry = ir.local();
        let _ = ir.new_op(
            Inst::ConditionalSelect,
            StorageKind::None,
            Some(carry),
            &[wrap, k1, k0],
        );
        let hi_sum = ir.local();
        let _ = ir.new_op(
            Inst::Add,
            StorageKind::None,
            Some(hi_sum),
            &[mul_hi, ptr_hi],
        );
        let hi = ir.local();
        let _ = ir.new_op(Inst::Add, StorageKind::None, Some(hi), &[hi_sum, carry]);

        let (base, off, c) = decompose_addr(&ir, lo, hi);
        assert_eq!(off, 48);
        assert_eq!(c, 3);
        assert!(matches!(
            base,
            AddrBase::Indexed {
                ptr_lo: pl,
                ptr_hi: ph,
                idx_root: r,
                stride: 16
            } if pl == ptr_lo && ph == ptr_hi && r == root
        ));
    }
}
