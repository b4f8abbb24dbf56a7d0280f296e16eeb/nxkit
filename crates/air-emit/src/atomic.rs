//! Device and threadgroup atomics with relaxed order, lowering `metal::atomic_*` to
//! `air.atomic.global.*` (device scope = 2) and `air.atomic.local.*` (threadgroup scope = 1).

use msl_sema::types::{Space, Type};
use msl_sema::Error;

use crate::func::{FnGen, V};
use crate::Attrs;

type R<T> = Result<T, Error>;

/// Order, scope and volatility operands of a relaxed device-scope atomic.
const RELAXED_DEVICE: &str = "i32 0, i32 2, i32 0, i1 false";

/// Lowers `atomic_load_explicit(w)`, `atomic_fetch_or_explicit(w, b)`, and
/// `atomic_fetch_{add,min,max}_explicit(w, b)` with `memory_order_relaxed`, or returns `None`.
pub fn builtin(g: &mut FnGen<'_>, name: &str, args: &[V], ret: &Type) -> R<Option<V>> {
    let (air, sig_args, ops) = match (name, args) {
        (
            "atomic_fetch_add_explicit" | "atomic_fetch_min_explicit" | "atomic_fetch_max_explicit",
            [w, b],
        ) => {
            let op = match name {
                "atomic_fetch_add_explicit" => "add",
                "atomic_fetch_min_explicit" => "min",
                _ => "max",
            };
            match &w.ty {
                Type::Ptr(Space::Device, _) => (
                    format!("air.atomic.global.{op}.u.i32"),
                    "i32 addrspace(1)* nocapture, i32, i32, i32, i32, i1",
                    format!(
                        "i32 addrspace(1)* nocapture {}, i32 {}, {RELAXED_DEVICE}",
                        w.r, b.r
                    ),
                ),
                Type::Ptr(Space::Threadgroup, _) => (
                    format!("air.atomic.local.{op}.u.i32"),
                    "i32 addrspace(3)* nocapture, i32, i32, i32, i32, i1",
                    format!(
                        "i32 addrspace(3)* nocapture {}, i32 {}, i32 0, i32 1, i32 0, i1 false",
                        w.r, b.r
                    ),
                ),
                _ => return Err(Error::invalid(format!("{name} pointer space"))),
            }
        }
        ("atomic_load_explicit", [w]) => (
            "air.atomic.global.load.i32".to_owned(),
            "i32 addrspace(1)* nocapture, i32, i32, i32, i1",
            format!("i32 addrspace(1)* nocapture {}, {RELAXED_DEVICE}", w.r),
        ),
        ("atomic_fetch_or_explicit", [w, b]) => (
            "air.atomic.global.or.u.i32".to_owned(),
            "i32 addrspace(1)* nocapture, i32, i32, i32, i32, i1",
            format!(
                "i32 addrspace(1)* nocapture {}, i32 {}, {RELAXED_DEVICE}",
                w.r, b.r
            ),
        ),
        ("atomic_load_explicit" | "atomic_fetch_or_explicit", _) => {
            return Err(Error::invalid(format!("{name} arguments")))
        }
        _ => return Ok(None),
    };
    let attrs = Attrs::NoUnwindWillReturn;
    g.cx.in_template += 1;
    let d =
        g.cx.declare_wrapped(&air, &format!("i32 @{air}({sig_args})"), attrs);
    g.cx.in_template -= 1;
    let r = g.tmp();
    g.emit(format!("{r} = call i32 @{d}({ops}) #{}", attrs.group()));
    Ok(Some(V { r, ty: ret.clone() }))
}
