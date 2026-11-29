//! Encoding draws of tail render passes merged into a head pass (`crate::passmerge`).

use super::*;

/// Returns the effective store action of `slot` after accounting for merged tail render passes.
pub(super) fn merged_store(
    sh: &EncodeCtx<'_>,
    index: usize,
    slot: Slot,
    fallback: StoreAction,
) -> StoreAction {
    sh.pass_merge
        .tails(index)
        .last()
        .and_then(|&last_idx| {
            sh.plan
                .attachments_of(&sh.plan.passes[last_idx])
                .iter()
                .find(|b| !b.is_untouched() && b.slot == slot)
                .map(|b| b.store)
        })
        .unwrap_or(fallback)
}

/// Runs indirect prepass across `range` plus any merged tail passes of `index`.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepass_with_tails(
    sh: &EncodeCtx<'_>,
    cb: &mut CommandBuffer,
    table: &ArgumentTable,
    scratch: &Scratch,
    index: usize,
    range: std::ops::Range<u32>,
    tails: &[usize],
    stats: &mut EncodeStats,
) -> Prepass {
    if tails.is_empty() {
        return crate::indirect::prepass(sh, cb, table, scratch, sh.queries, index, range, stats);
    }
    let mut ranges = Vec::with_capacity(1 + tails.len());
    ranges.push(range);
    for &ti in tails {
        if let Some(tp) = sh.plan.passes.get(ti) {
            ranges.push(draw_range(sh, tp));
        }
    }
    crate::indirect::prepass_ranges(sh, cb, table, scratch, sh.queries, index, &ranges, stats)
}

/// Returns the shared visibility result buffer if `index` or any merged tail pass counts samples.
pub(super) fn visibility_buffer<'a>(
    sh: &'a EncodeCtx<'_>,
    index: usize,
    tails: &[usize],
) -> Option<&'a nxkit_metal::DataBuffer> {
    let q = sh.queries?;
    if let Some(v) = q.pass(index) {
        return Some(v.buffer);
    }
    tails.iter().find_map(|&ti| q.pass(ti).map(|v| v.buffer))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn encode_merged_tails(
    sh: &EncodeCtx<'_>,
    pc: &PassCtx,
    rp: &mut RenderPass<'_>,
    tr: &mut Tracker,
    scratch: &Scratch,
    cs: &mut ChunkScratch,
    pre: &Prepass,
    object_table: &ArgumentTable,
    counting: &mut Option<u64>,
    tails: &[usize],
    stats: &mut EncodeStats,
) {
    for &tail_idx in tails {
        let Some(tail_pass) = sh.plan.passes.get(tail_idx) else {
            continue;
        };
        let trange = draw_range(sh, tail_pass);
        let toff = disabled_draws(sh, tail_pass, &trange);
        let tvis = sh.queries.and_then(|q| Some((q, q.pass(tail_idx)?)));
        let tcounts = |n: u32| {
            tvis.as_ref().and_then(|(q, v)| match q.draw_slot(n) {
                Some(slot) => v.offset(slot),
                None => q.mesh_offset(n),
            })
        };
        let tclears = partial::partial_clears(sh.frame, tail_pass, trange.start);
        let mut tnext = 0;
        for tn in trange.clone() {
            while let Some(&(_, cmd)) = tclears.get(tnext).filter(|(at, _)| *at <= tn) {
                tnext += 1;
                if !sh.frame.skips(cmd) {
                    partial::encode(sh, pc, rp, tr, cmd, stats);
                }
            }
            if toff
                .as_ref()
                .is_some_and(|o| o[(tn - trange.start) as usize])
            {
                stats.render_cond_draws += 1;
                continue;
            }
            draw_counted(
                sh,
                pc,
                rp,
                tr,
                scratch,
                &mut cs.memo,
                &mut cs.stages,
                pre,
                object_table,
                tvis.as_ref(),
                &tcounts,
                counting,
                tn,
                stats,
            );
        }
        while let Some(&(_, cmd)) = tclears.get(tnext) {
            tnext += 1;
            if !sh.frame.skips(cmd) {
                partial::encode(sh, pc, rp, tr, cmd, stats);
            }
        }
    }
}
