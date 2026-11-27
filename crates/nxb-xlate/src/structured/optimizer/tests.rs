use super::*;
use crate::ir::IoVariable;
use crate::ir::StorageKind;
use crate::props::Definitions;
use crate::structured::{StructFunction, StructInfo, StructResources};

struct NoRes;
impl StructResources for NoRes {
    fn constant_buffer_binding(&mut self, slot: i32) -> Result<i32, String> {
        Ok(slot)
    }
    fn set_used_constant_buffer_binding(&mut self, _: i32) {}
}

#[test]
fn non_debug_mode_inlines_single_use_chain_and_prunes_dead_locals() {
    let defs = Definitions::default();
    let mut res = NoRes;
    let mut ctx = Context::new(&defs, &mut res, 0, false);
    let main = ctx.cur.main_block;
    let a = ctx.ast.new_operand(OperandType::Argument, 0);
    let v1 = ctx.ast.new_local(AggType::S32);
    let v2 = ctx.ast.new_local(AggType::S32);
    let v_dead = ctx.ast.new_local(AggType::S32);
    ctx.cur.locals = vec![v1, v2, v_dead];
    let k1 = ctx.ast.new_const(1);
    let k2 = ctx.ast.new_const(2);
    let add = ctx.ast.new_op(
        Inst(Inst::Add.0 | Inst::FP32),
        StorageKind::None,
        false,
        0,
        vec![a, k1],
    );
    let asg1 = ctx.ast.new_assign(v1, add);
    let mul = ctx.ast.new_op(
        Inst(Inst::Multiply.0 | Inst::FP32),
        StorageKind::None,
        false,
        0,
        vec![v1, k2],
    );
    let asg2 = ctx.ast.new_assign(v2, mul);
    let dead_op = ctx.ast.new_op(
        Inst(Inst::Subtract.0 | Inst::FP32),
        StorageKind::None,
        false,
        0,
        vec![a, k2],
    );
    let asg_dead = ctx.ast.new_assign(v_dead, dead_op);
    let loc = ctx.ast.new_const(IoVariable::UserDefined.0 as i32);
    let comp = ctx.ast.new_const(0);
    let st = ctx.ast.new_op(
        Inst::Store,
        StorageKind::Output,
        false,
        0,
        vec![loc, comp, v2],
    );
    for n in [asg1, asg2, asg_dead, st] {
        ctx.ast.add(main, n).unwrap();
    }
    optimize(&mut ctx).unwrap();
    assert_eq!(ctx.ast.children(main), vec![st]);
    assert!(ctx.cur.locals.is_empty());
    let st_src = ctx.ast.op(st).unwrap().sources[2];
    assert_eq!(st_src, mul);
    assert_eq!(ctx.ast.op(mul).unwrap().sources[0], add);
    let _ = StructInfo::default();
    let _ = StructFunction {
        main_block: main,
        name: String::new(),
        return_type: AggType::VOID,
        in_arguments: vec![],
        out_arguments: vec![],
        locals: vec![],
    };
}

#[test]
fn propagation_stops_when_dependency_is_overwritten() {
    let defs = Definitions::default();
    let mut res = NoRes;
    let mut ctx = Context::new(&defs, &mut res, 0, false);
    let main = ctx.cur.main_block;
    let a = ctx.ast.new_operand(OperandType::Argument, 0);
    let vx = ctx.ast.new_local(AggType::S32);
    let v1 = ctx.ast.new_local(AggType::S32);
    let v_out = ctx.ast.new_local(AggType::S32);
    ctx.cur.locals = vec![vx, v1, v_out];
    let k1 = ctx.ast.new_const(1);
    let k9 = ctx.ast.new_const(9);
    let asg_x0 = ctx.ast.new_assign(vx, a);
    let add = ctx
        .ast
        .new_op(Inst::Add, StorageKind::None, false, 0, vec![vx, k1]);
    let asg1 = ctx.ast.new_assign(v1, add);
    // Overwrites `vx` before `v1` is read, so `v1 = vx + 1` must NOT be moved past `vx = 9`.
    let asg_x1 = ctx.ast.new_assign(vx, k9);
    let asg_out = ctx.ast.new_assign(v_out, v1);
    for n in [asg_x0, asg1, asg_x1, asg_out] {
        ctx.ast.add(main, n).unwrap();
    }
    // Give `v_out` a use so it is not pruned as dead.
    let loc = ctx.ast.new_const(IoVariable::UserDefined.0 as i32);
    let comp = ctx.ast.new_const(0);
    let st = ctx.ast.new_op(
        Inst::Store,
        StorageKind::Output,
        false,
        0,
        vec![loc, comp, v_out],
    );
    ctx.ast.add(main, st).unwrap();
    optimize(&mut ctx).unwrap();
    // `asg1` and `asg_x1` must stay separate in order.
    let children = ctx.ast.children(main);
    assert!(children.contains(&asg1), "{children:?}");
    assert!(children.contains(&asg_x1), "{children:?}");
}
