//! Vectorized MSL bodies for `LoadMultiRawVec{2,3,4}` (`opt/gts/group.rs`).
//!
//! When `LoadMultiRawRange` proved the entire 2..=4 word run resides in one pool entry (`a2 != 0`), emits a single
//! 64/96/128-bit `packed_uintN` device load (`airc`-compatible) instead of 2..=4 scalar loads, branches, and 64-bit
//! additions. Falls back to the shared 2-arg `LoadMultiRaw` helper when `a2 == 0`.

use super::emit::{Em, R};
use crate::structured::StructInfo;
use std::fmt::Write;

#[derive(Clone, Copy)]
enum RawKind {
    Vec(usize, usize),
    FastScalar(usize),
    SlowScalar,
    Range,
}

/// Parses `LoadMultiRawVec2`/`3`/`4` into its lane count `2..=4`.
fn parse_vec(name: &str) -> Option<usize> {
    match name {
        "LoadMultiRawVec2" => Some(2),
        "LoadMultiRawVec3" => Some(3),
        "LoadMultiRawVec4" => Some(4),
        _ => None,
    }
}

fn find_slow_scalar(info: &StructInfo) -> Option<usize> {
    info.functions
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, hf)| {
            hf.name == "LoadMultiRaw" && hf.in_arguments.len() == 2 && hf.out_arguments.is_empty()
        })
        .map(|(idx, _)| idx)
}

fn classify(info: &StructInfo, i: usize) -> Option<RawKind> {
    if i == 0 {
        return None;
    }
    let f = info.functions.get(i)?;
    if let Some(len) = parse_vec(&f.name) {
        if f.in_arguments.len() == 5 && f.out_arguments.len() == len {
            return Some(RawKind::Vec(len, find_slow_scalar(info)?));
        }
        return None;
    }
    if f.name == "LoadMultiRaw" && f.out_arguments.is_empty() {
        return match f.in_arguments.len() {
            5 => Some(RawKind::FastScalar(find_slow_scalar(info)?)),
            2 => Some(RawKind::SlowScalar),
            _ => None,
        };
    }
    if f.name == "LoadMultiRawRange" && f.in_arguments.len() == 4 && f.out_arguments.is_empty() {
        return Some(RawKind::Range);
    }
    None
}

fn shared_decls_and_args(em: &Em<'_>) -> (String, String) {
    if em.shared.params.is_empty() {
        (String::new(), String::new())
    } else {
        let decls: Vec<&str> = em.shared.params.iter().map(|(d, _)| d.as_str()).collect();
        let names: Vec<&str> = em.shared.params.iter().map(|(_, a)| a.as_str()).collect();
        (
            format!(", {}", decls.join(", ")),
            format!(", {}", names.join(", ")),
        )
    }
}

/// True when function `i` is a `LoadMultiRaw*` helper whose `in_arguments` can be passed by value.
pub(super) fn by_value_inputs(info: &StructInfo, i: usize) -> bool {
    classify(info, i).is_some()
}

/// True when function `i` should carry `inline __attribute__((always_inline))`.
pub(super) fn is_always_inline(em: &Em<'_>, i: usize) -> bool {
    matches!(
        classify(em.info, i),
        Some(RawKind::Vec(..) | RawKind::FastScalar(..))
    )
}

/// Returns the 2-arg `LoadMultiRaw` callee index needed before helper `i` in topological order.
pub(super) fn slow_callee(em: &Em<'_>, i: usize) -> Option<usize> {
    match classify(em.info, i) {
        Some(RawKind::Vec(_, slow) | RawKind::FastScalar(slow)) => Some(slow),
        _ => None,
    }
}

/// Emits the slow fallback helper for `LoadMultiRawVec{2,3,4}` helper `i`.
pub(super) fn slow_fallback_def(em: &Em<'_>, i: usize) -> Option<String> {
    let Some(RawKind::Vec(len, slow_idx)) = classify(em.info, i) else {
        return None;
    };
    let (shared_decls, shared_args) = shared_decls_and_args(em);
    let mut s = String::new();
    let _ = writeln!(
        s,
        "static uint{len} dm_lraw_slow{i}(ulong dm_a{shared_decls})"
    );
    let _ = writeln!(s, "{{");
    let mut rets = Vec::with_capacity(len);
    for lane in 0..len {
        if lane == 0 {
            let _ = writeln!(s, "    int dm_lo0 = as_type<int>(uint(dm_a));");
            let _ = writeln!(s, "    int dm_hi0 = as_type<int>(uint(dm_a >> 32u));");
        } else {
            let _ = writeln!(s, "    ulong dm_a{lane} = dm_a + ulong({}u);", lane * 4);
            let _ = writeln!(s, "    int dm_lo{lane} = as_type<int>(uint(dm_a{lane}));");
            let _ = writeln!(
                s,
                "    int dm_hi{lane} = as_type<int>(uint(dm_a{lane} >> 32u));"
            );
        }
        let _ = writeln!(
            s,
            "    uint dm_r{lane} = as_type<uint>(fn{slow_idx}(dm_lo{lane}, dm_hi{lane}{shared_args}));"
        );
        rets.push(format!("dm_r{lane}"));
    }
    let _ = writeln!(s, "    return uint{len}({});", rets.join(", "));
    let _ = writeln!(s, "}}");
    Some(s)
}

/// The MSL body of function `i` when it is a `LoadMultiRawVec{2,3,4}` or 5-arg `LoadMultiRaw` helper.
pub(super) fn body(em: &Em<'_>, i: usize) -> R<Option<String>> {
    let f = &em.info.functions[i];
    if parse_vec(&f.name).is_some()
        && let Some(len) = parse_vec(&f.name)
        && (f.in_arguments.len() != 5 || f.out_arguments.len() != len)
    {
        return Err(format!("unported: {} with unexpected parameters", f.name));
    }
    match classify(em.info, i) {
        Some(RawKind::Vec(len, _)) => {
            let (_, shared_args) = shared_decls_and_args(em);
            let lanes = ["x", "y", "z", "w"];
            let mut s = String::new();
            let _ = writeln!(
                s,
                "    ulong dm_a = as_type<ulong>(uint2(as_type<uint>(a0), as_type<uint>(a1)));"
            );
            let _ = writeln!(s, "    if (a2 != 0)");
            let _ = writeln!(s, "    {{");
            let _ = writeln!(
                s,
                "        ulong dm_d = as_type<ulong>(uint2(as_type<uint>(a3), as_type<uint>(a4)));"
            );
            let _ = writeln!(
                s,
                "        packed_uint{len} dm_v = *reinterpret_cast<const device packed_uint{len}*>(dm_a + dm_d);"
            );
            for (lane, comp) in lanes.iter().enumerate().take(len) {
                let _ = writeln!(s, "        a{} = as_type<int>(dm_v.{comp});", 5 + lane);
            }
            let _ = writeln!(s, "        return;");
            let _ = writeln!(s, "    }}");
            let _ = writeln!(
                s,
                "    uint{len} dm_s = dm_lraw_slow{i}(dm_a{shared_args});"
            );
            for (lane, comp) in lanes.iter().enumerate().take(len) {
                let _ = writeln!(s, "    a{} = as_type<int>(dm_s.{comp});", 5 + lane);
            }
            Ok(Some(s))
        }
        Some(RawKind::FastScalar(slow_idx)) => {
            let (_, shared_args) = shared_decls_and_args(em);
            let mut s = String::new();
            let _ = writeln!(
                s,
                "    ulong dm_a = as_type<ulong>(uint2(as_type<uint>(a0), as_type<uint>(a1)));"
            );
            let _ = writeln!(s, "    if (a2 != 0)");
            let _ = writeln!(s, "    {{");
            let _ = writeln!(
                s,
                "        ulong dm_d = as_type<ulong>(uint2(as_type<uint>(a3), as_type<uint>(a4)));"
            );
            let _ = writeln!(
                s,
                "        return as_type<int>(*reinterpret_cast<const device uint*>(dm_a + dm_d));"
            );
            let _ = writeln!(s, "    }}");
            let _ = writeln!(s, "    return fn{slow_idx}(a0, a1{shared_args});");
            Ok(Some(s))
        }
        _ => Ok(None),
    }
}
