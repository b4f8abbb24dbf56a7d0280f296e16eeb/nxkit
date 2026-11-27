//! `AstOptimizer`: removes empty blocks, and when `debug_mode` is off performs single-use pure expression
//! propagation and dead-local elimination to slash register pressure and unlock SIMD patterns.

use super::ast::*;
use super::context::Context;
use crate::ir::agg::AggType;
use crate::ir::{Inst, OperandType};
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_INLINE_DEPTH: usize = 16;

/// `AstOptimizer.Optimize`.
pub fn optimize(ctx: &mut Context) -> Result<(), String> {
    let main = ctx.cur.main_block;
    if !ctx.debug_mode {
        propagate_and_prune(&mut ctx.ast, main, &mut ctx.cur.locals);
    }
    remove_empty_blocks(&mut ctx.ast, main, ctx.debug_mode)
}

fn is_pure_inst(inst: Inst) -> bool {
    matches!(
        inst,
        Inst::Absolute
            | Inst::Add
            | Inst::Subtract
            | Inst::Multiply
            | Inst::Divide
            | Inst::Negate
            | Inst::Ceiling
            | Inst::Floor
            | Inst::Truncate
            | Inst::Round
            | Inst::Cosine
            | Inst::Sine
            | Inst::ExponentB2
            | Inst::LogarithmB2
            | Inst::SquareRoot
            | Inst::ReciprocalSquareRoot
            | Inst::FusedMultiplyAdd
            | Inst::Clamp
            | Inst::Minimum
            | Inst::Maximum
            | Inst::ClampU32
            | Inst::MinimumU32
            | Inst::MaximumU32
            | Inst::Modulo
            | Inst::CompareEqual
            | Inst::CompareGreater
            | Inst::CompareGreaterOrEqual
            | Inst::CompareLess
            | Inst::CompareLessOrEqual
            | Inst::CompareNotEqual
            | Inst::CompareGreaterOrEqualU32
            | Inst::CompareGreaterU32
            | Inst::CompareLessOrEqualU32
            | Inst::CompareLessU32
            | Inst::ConvertFP32ToS32
            | Inst::ConvertFP32ToU32
            | Inst::ConvertS32ToFP32
            | Inst::ConvertU32ToFP32
            | Inst::BitwiseAnd
            | Inst::BitwiseExclusiveOr
            | Inst::BitwiseNot
            | Inst::BitwiseOr
            | Inst::BitCount
            | Inst::BitfieldExtractS32
            | Inst::BitfieldExtractU32
            | Inst::BitfieldInsert
            | Inst::BitfieldReverse
            | Inst::FindLSB
            | Inst::FindMSBS32
            | Inst::FindMSBU32
            | Inst::IsNan
            | Inst::MultiplyHighS32
            | Inst::MultiplyHighU32
            | Inst::ShiftLeft
            | Inst::ShiftRightS32
            | Inst::ShiftRightU32
            | Inst::LogicalAnd
            | Inst::LogicalNot
            | Inst::LogicalOr
            | Inst::LogicalExclusiveOr
            | Inst::ConditionalSelect
            | Inst::PackDouble2x32
            | Inst::UnpackDouble2x32
            | Inst::PackHalf2x16
            | Inst::UnpackHalf2x16
    )
}

fn is_bool_producing_inst(inst: Inst) -> bool {
    matches!(
        inst,
        Inst::CompareEqual
            | Inst::CompareGreater
            | Inst::CompareGreaterOrEqual
            | Inst::CompareLess
            | Inst::CompareLessOrEqual
            | Inst::CompareNotEqual
            | Inst::CompareGreaterOrEqualU32
            | Inst::CompareGreaterU32
            | Inst::CompareLessOrEqualU32
            | Inst::CompareLessU32
            | Inst::IsNan
            | Inst::LogicalAnd
            | Inst::LogicalNot
            | Inst::LogicalOr
            | Inst::LogicalExclusiveOr
    )
}

fn is_pure_expr(ast: &Ast, a: A) -> bool {
    match ast.kind(a) {
        Kind::Operand { ty, .. } => matches!(
            ty,
            OperandType::Constant
                | OperandType::Undefined
                | OperandType::Argument
                | OperandType::LocalVariable
        ),
        Kind::Operation(o) => {
            let inst = Inst(o.inst.0 & Inst::MASK);
            !o.force_precise
                && is_pure_inst(inst)
                && o.sources.iter().all(|&s| is_pure_expr(ast, s))
        }
        _ => false,
    }
}

fn expr_depth(ast: &Ast, a: A) -> usize {
    match ast.kind(a) {
        Kind::Operation(o) => {
            1 + o
                .sources
                .iter()
                .map(|&s| expr_depth(ast, s))
                .max()
                .unwrap_or(0)
        }
        _ => 1,
    }
}

fn expr_is_bool(ast: &Ast, a: A) -> bool {
    match ast.kind(a) {
        Kind::Operand {
            ty: OperandType::LocalVariable | OperandType::Argument,
            var_type,
            ..
        } => *var_type == AggType::BOOL,
        Kind::Operation(o) => is_bool_producing_inst(Inst(o.inst.0 & Inst::MASK)),
        _ => false,
    }
}

fn is_scalar_32_or_bool(ty: AggType) -> bool {
    (ty.0 & AggType::ELEMENT_COUNT_MASK == 0) && ty != AggType::FP64 && ty != AggType::VOID
}

fn can_inline_assign(ast: &Ast, dest: A, src: A) -> bool {
    let Kind::Operand {
        ty: OperandType::LocalVariable,
        var_type: dest_ty,
        ..
    } = ast.kind(dest)
    else {
        return false;
    };
    if !is_scalar_32_or_bool(*dest_ty) {
        return false;
    }
    if matches!(
        ast.kind(src),
        Kind::Operand {
            ty: OperandType::Constant | OperandType::Undefined,
            ..
        }
    ) {
        return *dest_ty != AggType::BOOL;
    }
    let src_bool = expr_is_bool(ast, src);
    (*dest_ty == AggType::BOOL) == src_bool
}

fn collect_expr_locals(ast: &Ast, a: A, out: &mut HashSet<A>) {
    match ast.kind(a) {
        Kind::Operand {
            ty: OperandType::LocalVariable,
            ..
        } => {
            out.insert(a);
        }
        Kind::Operation(o) => {
            for &s in &o.sources {
                collect_expr_locals(ast, s, out);
            }
        }
        _ => {}
    }
}

fn count_refs_expr(ast: &Ast, a: A, uses: &mut HashMap<A, usize>) {
    match ast.kind(a) {
        Kind::Operand {
            ty: OperandType::LocalVariable,
            ..
        } => {
            *uses.entry(a).or_insert(0) += 1;
        }
        Kind::Operation(o) => {
            for &s in &o.sources {
                count_refs_expr(ast, s, uses);
            }
        }
        _ => {}
    }
}

fn count_refs_block(
    ast: &Ast,
    block: A,
    defs: &mut HashMap<A, usize>,
    uses: &mut HashMap<A, usize>,
) {
    for node in ast.children(block) {
        match ast.kind(node) {
            Kind::Block(d) => {
                if let Some(c) = d.cond {
                    count_refs_expr(ast, c, uses);
                }
                count_refs_block(ast, node, defs, uses);
            }
            Kind::Assign { dest, src } => {
                if matches!(
                    ast.kind(*dest),
                    Kind::Operand {
                        ty: OperandType::LocalVariable,
                        ..
                    }
                ) {
                    *defs.entry(*dest).or_insert(0) += 1;
                }
                count_refs_expr(ast, *src, uses);
            }
            Kind::Operation(_) => count_refs_expr(ast, node, uses),
            _ => {}
        }
    }
}

fn expr_uses_local(ast: &Ast, root: A, target: A) -> bool {
    match ast.kind(root) {
        Kind::Operand {
            ty: OperandType::LocalVariable,
            ..
        } => root == target,
        Kind::Operation(o) => o.sources.iter().any(|&s| expr_uses_local(ast, s, target)),
        _ => false,
    }
}

fn replace_local_in_expr(ast: &mut Ast, root: A, target: A, replacement: A) -> A {
    match ast.kind(root).clone() {
        Kind::Operand {
            ty: OperandType::LocalVariable,
            ..
        } if root == target => replacement,
        Kind::Operation(o) => {
            let mut new_srcs = o.sources.clone();
            let mut changed = false;
            for s in &mut new_srcs {
                let r = replace_local_in_expr(ast, *s, target, replacement);
                if r != *s {
                    *s = r;
                    changed = true;
                }
            }
            if changed && let Some(srcs) = ast.op_sources_mut(root) {
                *srcs = new_srcs;
            }
            root
        }
        _ => root,
    }
}

struct Cand {
    assign: A,
    dest: A,
    src: A,
    deps: HashSet<A>,
}

fn propagate_in_block(
    ast: &mut Ast,
    block: A,
    defs: &HashMap<A, usize>,
    uses: &HashMap<A, usize>,
) -> bool {
    let mut changed = false;
    let mut pending: Vec<Cand> = Vec::new();
    let children = ast.children(block);

    let try_substitute =
        |ast: &mut Ast, pending: &mut Vec<Cand>, root: A, assign_node: Option<A>| -> bool {
            let mut sub_changed = false;
            let mut i = 0;
            while i < pending.len() {
                let cur_root = match assign_node {
                    Some(a) => match ast.kind(a) {
                        Kind::Assign { src, .. } => *src,
                        _ => root,
                    },
                    None => root,
                };
                if expr_uses_local(ast, cur_root, pending[i].dest) {
                    let cand = pending.remove(i);
                    let new_root = replace_local_in_expr(ast, cur_root, cand.dest, cand.src);
                    if let Some(a) = assign_node {
                        ast.set_assign_src(a, new_root);
                    }
                    ast.remove(block, cand.assign);
                    sub_changed = true;
                    // Earlier pending entries might be referenced inside `cand.src`; restart scan cleanly.
                    i = 0;
                    continue;
                }
                i += 1;
            }
            sub_changed
        };

    for node in children {
        match ast.kind(node).clone() {
            Kind::Assign { dest, src } => {
                if !pending.is_empty() {
                    changed |= try_substitute(ast, &mut pending, src, Some(node));
                }
                pending.retain(|c| c.dest != dest && !c.deps.contains(&dest));
                let cur_src = match ast.kind(node) {
                    Kind::Assign { src, .. } => *src,
                    _ => src,
                };
                if defs.get(&dest).copied().unwrap_or(0) == 1
                    && uses.get(&dest).copied().unwrap_or(0) == 1
                    && is_pure_expr(ast, cur_src)
                    && can_inline_assign(ast, dest, cur_src)
                    && expr_depth(ast, cur_src) <= MAX_INLINE_DEPTH
                {
                    let mut deps = HashSet::new();
                    collect_expr_locals(ast, cur_src, &mut deps);
                    if !deps.contains(&dest) {
                        pending.push(Cand {
                            assign: node,
                            dest,
                            src: cur_src,
                            deps,
                        });
                    }
                }
            }
            Kind::Operation(_) => {
                if !pending.is_empty() {
                    changed |= try_substitute(ast, &mut pending, node, None);
                }
            }
            Kind::Block(d) => {
                if d.ty == BlockType::If
                    && let Some(cond) = d.cond
                    && !pending.is_empty()
                {
                    let mut cur_cond = cond;
                    let mut i = 0;
                    while i < pending.len() {
                        if expr_uses_local(ast, cur_cond, pending[i].dest) {
                            let cand = pending.remove(i);
                            cur_cond = replace_local_in_expr(ast, cur_cond, cand.dest, cand.src);
                            ast.set_condition(node, Some(cur_cond));
                            ast.remove(block, cand.assign);
                            changed = true;
                            i = 0;
                            continue;
                        }
                        i += 1;
                    }
                }
                pending.clear();
                changed |= propagate_in_block(ast, node, defs, uses);
            }
            Kind::Comment(_) | Kind::Operand { .. } => {}
        }
    }
    changed
}

fn eliminate_dead_assigns(ast: &mut Ast, block: A, uses: &HashMap<A, usize>) -> bool {
    let mut removed = false;
    for node in ast.children(block) {
        match ast.kind(node).clone() {
            Kind::Block(_) => {
                removed |= eliminate_dead_assigns(ast, node, uses);
            }
            Kind::Assign { dest, src }
                if matches!(
                    ast.kind(dest),
                    Kind::Operand {
                        ty: OperandType::LocalVariable,
                        ..
                    }
                ) && uses.get(&dest).copied().unwrap_or(0) == 0
                    && is_pure_expr(ast, src) =>
            {
                ast.remove(block, node);
                removed = true;
            }
            _ => {}
        }
    }
    removed
}

fn propagate_and_prune(ast: &mut Ast, main: A, locals: &mut Vec<A>) {
    for _ in 0..8 {
        let (mut defs, mut uses) = (HashMap::new(), HashMap::new());
        count_refs_block(ast, main, &mut defs, &mut uses);
        let did_prop = propagate_in_block(ast, main, &defs, &uses);
        let (mut defs, mut uses) = (HashMap::new(), HashMap::new());
        count_refs_block(ast, main, &mut defs, &mut uses);
        let did_dce = eliminate_dead_assigns(ast, main, &uses);
        if !did_prop && !did_dce {
            break;
        }
    }
    let (mut defs, mut uses) = (HashMap::new(), HashMap::new());
    count_refs_block(ast, main, &mut defs, &mut uses);
    locals
        .retain(|l| defs.get(l).copied().unwrap_or(0) > 0 || uses.get(l).copied().unwrap_or(0) > 0);
}

fn remove_empty_blocks(ast: &mut Ast, main: A, allow_else_if: bool) -> Result<(), String> {
    let mut pending: VecDeque<A> = VecDeque::new();
    pending.push_back(main);
    while let Some(block) = pending.pop_front() {
        for node in ast.children(block) {
            if ast.is_block(node) {
                pending.push_back(node);
            }
        }
        let Some(parent) = ast.parent(block) else {
            continue;
        };
        let next_block = ast.next(block).filter(|n| ast.is_block(*n));
        let has_else = next_block.is_some_and(|n| ast.block_type(n) == Some(BlockType::Else));
        let is_if = ast.block_type(block) == Some(BlockType::If);
        if ast.count(block) == 0 {
            if is_if {
                if has_else && let Some(nb) = next_block {
                    let c = ast.cond(block).ok_or("if without condition")?;
                    let inv = ast.new_simple_op(Inst::LogicalNot, vec![c]);
                    ast.set_condition(nb, Some(inv));
                    ast.set_type(nb, BlockType::If);
                }
                ast.remove(parent, block);
            } else if ast.block_type(block) == Some(BlockType::Else) {
                ast.remove(parent, block);
            }
        } else if allow_else_if
            && is_if
            && ast.block_type(parent) == Some(BlockType::Else)
            && ast.count(parent) == if has_else { 2 } else { 1 }
        {
            let pop = ast.parent(parent).ok_or("else without parent")?;
            ast.remove(parent, block);
            ast.add_after(pop, parent, block)?;
            if has_else && let Some(nb) = next_block {
                ast.remove(parent, nb);
                ast.add_after(pop, block, nb)?;
            }
            ast.remove(pop, parent);
            ast.set_type(block, BlockType::ElseIf);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
