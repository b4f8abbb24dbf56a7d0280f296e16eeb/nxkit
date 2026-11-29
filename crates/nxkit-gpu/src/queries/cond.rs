//! Same-frame GPU occlusion condition resolution for counted visibility offsets.

use nxkit_nvn::counters::{Source, source};
use nxkit_nvn::frame::{CondOperand, Frame};
use nxkit_nvn::passes::{PassKind, PassPlan};

use crate::fastmap::FastMap;
use crate::ordinal::Ordinal;

/// Resolved same-frame GPU occlusion condition for a single draw ordinal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedGpuCond {
    pub(crate) mode: u32,
    pub(crate) offsets_a: [u32; 4],
    pub(crate) count_a: u8,
    pub(crate) const_a: u64,
    pub(crate) offsets_b: [u32; 4],
    pub(crate) count_b: u8,
    pub(crate) const_b: u64,
}

/// Maps each conditional draw ordinal in `frame.gpu_conds` to its visibility-buffer offsets.
pub(super) fn resolve_gpu_conds(
    frame: &Frame,
    plan: &PassPlan,
    ords: &[Ordinal],
    pass_offsets: &FastMap<usize, Vec<(u32, u32)>>,
    expected: &[u32],
) -> FastMap<u32, ResolvedGpuCond> {
    let c = &frame.counters;
    let mut draw_gpu_cond = FastMap::default();
    let mut slot_vis: Vec<Vec<(usize, u32)>> = vec![Vec::new(); c.slots as usize];
    for (&pi, mine) in pass_offsets {
        for &(slot, off) in mine {
            if let Some(v) = slot_vis.get_mut(slot as usize) {
                v.push((pi, off));
            }
        }
    }
    let resolve_op = |op: CondOperand, target_pass: usize| -> Option<(u8, [u32; 4], u64)> {
        match op {
            CondOperand::Const(v) => Some((0, [0; 4], v)),
            CondOperand::SameFrameWrite(w_idx) => {
                let w = c.writes.get(w_idx as usize)?;
                if source(w.kind) != Source::Samples {
                    return None;
                }
                let mut offsets = [0u32; 4];
                let mut count = 0usize;
                for &s in c.sums_of(w) {
                    if expected.get(s as usize).copied().unwrap_or(0) == 0 {
                        continue;
                    }
                    let vis_entries = slot_vis.get(s as usize).filter(|v| !v.is_empty())?;
                    for &(src_pass, off) in vis_entries {
                        if src_pass >= target_pass || count == 4 {
                            return None;
                        }
                        offsets[count] = off;
                        count += 1;
                    }
                }
                Some((count as u8, offsets, 0))
            }
        }
    };
    for r in &frame.gpu_conds {
        let pi0 = plan.passes.partition_point(|p| p.cmds.end <= r.cmds.start);
        for (off, p) in plan.passes[pi0..].iter().enumerate() {
            if p.cmds.start >= r.cmds.end {
                break;
            }
            if p.kind != PassKind::Render {
                continue;
            }
            let d_lo = ords
                .get(r.cmds.start.max(p.cmds.start) as usize)
                .map_or(0, |o| o.draw);
            let d_hi = ords
                .get(r.cmds.end.min(p.cmds.end) as usize)
                .map_or(d_lo, |o| o.draw);
            if d_lo >= d_hi {
                continue;
            }
            let pi = pi0 + off;
            let (Some((count_a, offsets_a, const_a)), Some((count_b, offsets_b, const_b))) =
                (resolve_op(r.cond.a, pi), resolve_op(r.cond.b, pi))
            else {
                continue;
            };
            if count_a == 0 && count_b == 0 {
                continue;
            }
            let resolved = ResolvedGpuCond {
                mode: r.cond.mode,
                offsets_a,
                count_a,
                const_a,
                offsets_b,
                count_b,
                const_b,
            };
            for ord in d_lo..d_hi {
                draw_gpu_cond.insert(ord, resolved);
            }
        }
    }
    draw_gpu_cond
}
