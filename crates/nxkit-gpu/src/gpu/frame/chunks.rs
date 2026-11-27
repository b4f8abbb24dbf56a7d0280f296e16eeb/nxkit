//! The cut of a frame into chunks (`weights_of`, `lead_chunk`) and the encode of one chunk (`run_chunk`).

use super::*;
use crate::encode::EncodeCtx;

/// The weight of each pass of the plan for the cut into chunks: its commands and one.
pub(super) fn weights_of(plan: &PassPlan) -> Vec<u32> {
    plan.passes
        .iter()
        .map(|p| p.cmds.len() as u32 + 1)
        .collect()
}

/// Whether the encode streams its command buffers (`NXKIT_STREAM_COMMIT`, on unless `0`): the first command buffers of
/// a frame are committed as soon as they are encoded, while the others are encoded.
pub(super) fn stream_enabled() -> bool {
    crate::settings::env().stream_commit
}

/// The share of the weight of a frame that its lead chunk takes at least: one in this many.
pub(super) const LEAD_SHARE: u64 = 8;

/// The frames with fewer passes than this are not streamed: their encode is short.
pub(super) const STREAM_MIN_PASSES: usize = 8;

/// Ensures a small lead chunk stands at the front of `ends` (the end of each chunk): the first passes up to about one
/// in [`LEAD_SHARE`] of the weight, or the existing first chunk when it is already small enough (`<= total / 4`) to
/// stream directly. Returns true when streaming is worthwhile and fits `max_buffers`.
pub(super) fn lead_chunk(weights: &[u32], ends: &mut Vec<usize>, max_buffers: usize) -> bool {
    if weights.len() < STREAM_MIN_PASSES || ends.len() < 2 {
        return false;
    }
    let total: u64 = weights.iter().map(|w| u64::from(*w)).sum();
    let want = total.div_ceil(LEAD_SHARE).max(1);
    let (mut acc, mut lead) = (0u64, 0usize);
    for (i, w) in weights.iter().enumerate() {
        acc += u64::from(*w);
        lead = i + 1;
        if acc >= want {
            break;
        }
    }
    if lead < ends[0] {
        if 2 + ends.len() > max_buffers {
            return false;
        }
        ends.insert(0, lead);
        return true;
    }
    let first_weight: u64 = weights[..ends[0]].iter().map(|w| u64::from(*w)).sum();
    first_weight <= total / 4 && ends.len() < max_buffers
}

pub(super) fn run_chunk(
    sh: &EncodeCtx<'_>,
    cb: &mut CommandBuffer,
    scratch: &Scratch,
    keep: &Arc<Keep>,
    range: Range<usize>,
) -> (EncodeStats, Vec<TexId>) {
    nxkit_metal::autorelease_pool(|| run_chunk_inner(sh, cb, scratch, keep, range))
}

pub(super) fn run_chunk_inner(
    sh: &EncodeCtx<'_>,
    cb: &mut CommandBuffer,
    scratch: &Scratch,
    keep: &Arc<Keep>,
    range: Range<usize>,
) -> (EncodeStats, Vec<TexId>) {
    let mut stats = EncodeStats::default();
    let mut copied = Vec::new();
    cb.retain(keep.clone());
    let Ok(tables) = Tables::new(sh.ctx) else {
        stats.skipped[Skip::Encode as usize] += 1;
        return (stats, copied);
    };
    if let Some(p) = sh.prof {
        p.chunk_start(range.start);
    }
    let mut cs = crate::encode::ChunkScratch::default();
    let mut index = range.start;
    while index < range.end {
        let Some(pass) = sh.plan.passes.get(index) else {
            index += 1;
            continue;
        };
        match pass.kind {
            PassKind::Render => {
                render_pass(sh, cb, &tables, scratch, &mut cs, index, pass, &mut stats);
                index += 1;
            }
            PassKind::Compute => {
                let mut end = index + 1;
                if !crate::nanscan::active() {
                    while end < range.end {
                        let Some(prev) = sh.plan.passes.get(end - 1) else {
                            break;
                        };
                        if crate::passes::has_native_anchor(sh, prev) {
                            break;
                        }
                        let Some(next) = sh.plan.passes.get(end) else {
                            break;
                        };
                        if next.kind != PassKind::Compute {
                            break;
                        }
                        end += 1;
                    }
                }
                if end - index >= 2 {
                    crate::passes::compute_run(sh, cb, &tables, scratch, index..end, &mut stats);
                } else {
                    compute_pass(sh, cb, &tables, scratch, index, pass, &mut stats);
                }
                index = end;
            }
            PassKind::Copy => {
                compute_pass(sh, cb, &tables, scratch, index, pass, &mut stats);
                index += 1;
            }
            PassKind::CpuRead => {
                copied.extend(cpu_read(sh, cb, scratch, index, pass, &mut stats));
                index += 1;
            }
            PassKind::Sync | PassKind::Present => index += 1,
        }
    }
    (stats, copied)
}
