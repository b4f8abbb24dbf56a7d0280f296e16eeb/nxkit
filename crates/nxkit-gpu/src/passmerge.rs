//! Shader-accurate render-pass merging and independent render-pass hoisting.
//!
//! `nxkit-nvn::analyse` runs without shader reflections, so sticky unused NVN texture bindings prevent merging
//! adjacent passes on identical render targets (e.g. consecutive depth or G-buffer passes), and interleaved shadow
//! renders (`shadow_i -> project_i`) split the projection target into separate TBDR load/store passes.
//!
//! Using `barriers::reads::ReadsScratch`, `PassImages`, `ClearFold`, and shader `writes_memory` facts, this planner:
//! 1. Hoists provably independent intermediate render passes `M` before a render pass `A` when a subsequent pass `B`
//!    shares `A`'s exact attachments and can merge into `A`.
//! 2. Merges adjacent compatible render passes (ignoring no-op `Sync` and folded clear passes) so each group runs in
//!    one Metal render pass encoder with zero intermediate store/load traffic.

use nxkit_metal::{Storage, TextureKind};
use nxkit_nvn::frame::{Cmd, Frame};
use nxkit_nvn::passes::{AttachmentPlan, Pass, PassKind, PassPlan};
use nxkit_nvn::resource::TexId;

use crate::barriers::reads::ReadsScratch;
use crate::clearfold::ClearFold;
use crate::detail::FrameDetail;
use crate::fastmap::FastMap;
use crate::images::PassImages;
use crate::ordinal::Ordinal;
use crate::programs::Programs;
use crate::textures::Res;

/// Planned execution order and merged render-pass groups for one frame.
#[derive(Debug, Default)]
pub(crate) struct PassMerge {
    /// Execution order of head pass indices into `PassPlan::passes`. Merged tail passes are omitted here and listed
    /// under `tails[head]`.
    pub(crate) order: Vec<usize>,
    /// Merged tail pass indices for each head pass index.
    pub(crate) tails: FastMap<usize, Vec<usize>>,
    /// Number of independent passes hoisted before a merge head.
    pub(crate) hoisted: u32,
    /// Number of render passes merged into an earlier render pass.
    pub(crate) merged: u32,
}

impl PassMerge {
    /// Identity execution plan (`0..n`, no reordering or merging).
    pub(crate) fn identity(n: usize) -> Self {
        Self {
            order: (0..n).collect(),
            tails: FastMap::default(),
            hoisted: 0,
            merged: 0,
        }
    }

    /// True when at least one pass was hoisted or merged.
    pub(crate) fn has_changes(&self) -> bool {
        self.hoisted > 0 || self.merged > 0
    }

    /// Tail pass indices merged into `head`, or an empty slice.
    pub(crate) fn tails(&self, head: usize) -> &[usize] {
        self.tails.get(&head).map_or(&[], Vec::as_slice)
    }
}

#[derive(Default)]
struct PassFacts {
    eligible: bool,
    hoistable: bool,
    has_clear_or_discard: bool,
    writes_memory: bool,
    gpu_driven: bool,
    /// Barrier IDs of attachments written by this pass.
    att_writes: Vec<TexId>,
    /// Barrier IDs of all writes (attachments + storage image writes).
    all_writes: Vec<TexId>,
    /// Barrier IDs of shader reads (sampled + storage image reads/writes, excluding attachments).
    shader_reads: Vec<TexId>,
    /// Barrier IDs of all reads (shader reads + loaded attachments).
    all_reads: Vec<TexId>,
}

fn draw_range(ords: &[Ordinal], p: &Pass) -> std::ops::Range<u32> {
    let first = ords.get(p.cmds.start as usize).map_or(0, |o| o.draw);
    let end = ords
        .get(p.cmds.end as usize)
        .map_or(first, |o| o.draw)
        .max(first);
    first..end
}

fn bid_of(textures: &FastMap<TexId, Res>, id: TexId) -> TexId {
    textures.get(&id).map_or(id, |r| r.barrier_id)
}

fn push_unique(v: &mut Vec<TexId>, id: TexId) {
    if !v.contains(&id) {
        v.push(id);
    }
}

fn intersects(a: &[TexId], b: &[TexId]) -> bool {
    a.iter().any(|x| b.contains(x))
}

fn same_touched_attachments(a: &[AttachmentPlan], b: &[AttachmentPlan]) -> bool {
    let mut ia = a.iter().filter(|x| !x.is_untouched());
    let mut ib = b.iter().filter(|x| !x.is_untouched());
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return true,
            (Some(l), Some(r)) => {
                if l.tex != r.tex || l.slot != r.slot || l.view != r.view {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

fn has_partial_clear(frame: &Frame, p: &Pass) -> bool {
    p.cmds.clone().any(|c| {
        !frame.skips(c)
            && matches!(
                frame.cmds.get(c as usize),
                Some(
                    Cmd::ClearColor { full: false, .. }
                        | Cmd::ClearDepthStencil { full: false, .. }
                )
            )
    })
}

fn compute_merge_window(plan: &PassPlan, clear_fold: &ClearFold, is_kpass: &[bool]) -> Vec<bool> {
    let n = plan.passes.len();
    let active: Vec<usize> = (0..n)
        .filter(|&i| plan.passes[i].kind != PassKind::Sync && !clear_fold.skips(i))
        .collect();
    let mut needed = vec![false; n];
    let is_cand = |idx: usize| {
        let p = &plan.passes[idx];
        p.kind == PassKind::Render
            && !is_kpass.get(idx).copied().unwrap_or(false)
            && plan.attachments_of(p).iter().any(|a| !a.is_untouched())
    };
    for (ai, &a) in active.iter().enumerate() {
        if !is_cand(a) {
            continue;
        }
        let atts_a = plan.attachments_of(&plan.passes[a]);
        let hi = (ai + 3).min(active.len().saturating_sub(1));
        for aj in (ai + 1)..=hi {
            let b = active[aj];
            if plan.passes[b].kind != PassKind::Render {
                break;
            }
            if is_cand(b) && same_touched_attachments(atts_a, plan.attachments_of(&plan.passes[b]))
            {
                for &idx in &active[ai..=aj] {
                    needed[idx] = true;
                }
            }
        }
    }
    needed
}

#[allow(clippy::too_many_arguments)]
fn collect_facts(
    frame: &Frame,
    plan: &PassPlan,
    detail: &FrameDetail,
    ords: &[Ordinal],
    textures: &FastMap<TexId, Res>,
    programs: &Programs,
    reads: &ReadsScratch,
    pass_images: &[PassImages],
    clear_fold: &ClearFold,
    has_query: &dyn Fn(usize, std::ops::Range<u32>) -> bool,
    is_kpass: &[bool],
    needed: &[bool],
) -> Vec<PassFacts> {
    let mut out = Vec::with_capacity(plan.passes.len());
    let mut writes_cache: FastMap<(usize, bool), bool> =
        FastMap::with_capacity_and_hasher(128, Default::default());
    for (idx, p) in plan.passes.iter().enumerate() {
        let mut f = PassFacts::default();
        if !needed[idx]
            || p.kind != PassKind::Render
            || clear_fold.skips(idx)
            || is_kpass.get(idx).copied().unwrap_or(false)
        {
            out.push(f);
            continue;
        }
        let atts = plan.attachments_of(p);
        let touched_count = atts.iter().filter(|a| !a.is_untouched()).count();
        if touched_count == 0 {
            out.push(f);
            continue;
        }
        let range = draw_range(ords, p);
        let has_gate = frame
            .gates
            .iter()
            .any(|g| g.range.start < p.cmds.end && g.range.end > p.cmds.start)
            || frame
                .gpu_conds
                .iter()
                .any(|g| g.cmds.start < p.cmds.end && g.cmds.end > p.cmds.start);
        let has_query = has_query(idx, range.clone());
        let bad_att = atts.iter().filter(|a| !a.is_untouched()).any(|a| {
            textures.get(&a.tex).is_none_or(|r| {
                r.desc.format.is_compressed()
                    || r.desc.storage == Storage::Memoryless
                    || r.desc.kind == TextureKind::D3
            })
        });
        let Some(meta) = reads.pass(idx) else {
            out.push(f);
            continue;
        };
        let pool_fb = meta.use_plan_fallback || meta.pre_frag_fallback;
        let mut has_cap = false;
        let mut has_store_split = false;
        let mut prev_ptr = 0usize;
        for n in range.clone() {
            let Some(d) = detail.draws.get(n as usize) else {
                continue;
            };
            f.gpu_driven |= d.args.is_indirect() || d.args.is_mesh();
            has_cap |= d.capture.is_some();
            has_store_split |= d.raster.discard;
            let ptr = std::sync::Arc::as_ptr(d) as usize;
            if ptr == prev_ptr {
                continue;
            }
            prev_ptr = ptr;
            if f.writes_memory {
                continue;
            }
            let stages = [
                Some((&d.program.vertex, true)),
                d.program.fragment.as_ref().map(|k| (k, false)),
                d.program.task.as_ref().map(|k| (k, false)),
                d.program.mesh.as_ref().map(|k| (k, false)),
            ];
            for (k, vertex) in stages.into_iter().flatten() {
                if k.is_empty() {
                    continue;
                }
                let kptr = std::sync::Arc::as_ptr(k).cast::<u8>() as usize;
                let w = *writes_cache
                    .entry((kptr, vertex))
                    .or_insert_with(|| programs.stage(k, vertex).is_ok_and(|s| s.writes_memory));
                if w {
                    f.writes_memory = true;
                    break;
                }
            }
        }
        for a in atts.iter().filter(|a| !a.is_untouched()) {
            let b = bid_of(textures, a.tex);
            push_unique(&mut f.att_writes, b);
            push_unique(&mut f.all_writes, b);
            if a.loads_old() && clear_fold.folded_clear(idx, a.slot).is_none() {
                push_unique(&mut f.all_reads, b);
            }
            if a.load != nxkit_nvn::passes::LoadAction::Load
                || (a.flags_byte() & 0b00_0011) != 0
                || clear_fold.folded_clear(idx, a.slot).is_some()
            {
                f.has_clear_or_discard = true;
            }
        }
        if has_partial_clear(frame, p) {
            f.has_clear_or_discard = true;
        }
        for &id in reads
            .pre_frag_reads(meta)
            .iter()
            .chain(reads.frag_reads(meta))
        {
            let b = bid_of(textures, id);
            push_unique(&mut f.shader_reads, b);
            push_unique(&mut f.all_reads, b);
        }
        if let Some(imgs) = pass_images.get(idx) {
            for &id in &imgs.reads {
                let b = bid_of(textures, id);
                push_unique(&mut f.shader_reads, b);
                push_unique(&mut f.all_reads, b);
            }
            for &id in &imgs.writes {
                let b = bid_of(textures, id);
                push_unique(&mut f.shader_reads, b);
                push_unique(&mut f.all_reads, b);
                push_unique(&mut f.all_writes, b);
            }
        }
        let clean = !has_gate && !has_query && !bad_att && !has_cap && !has_store_split && !pool_fb;
        f.eligible = clean;
        f.hoistable = clean && !f.writes_memory && !f.gpu_driven;
        out.push(f);
    }
    out
}

fn can_merge(plan: &PassPlan, fa: &PassFacts, a_idx: usize, fb: &PassFacts, b_idx: usize) -> bool {
    fa.eligible
        && fb.eligible
        && !fb.has_clear_or_discard
        && !fa.writes_memory
        && same_touched_attachments(
            plan.attachments_of(&plan.passes[a_idx]),
            plan.attachments_of(&plan.passes[b_idx]),
        )
        && !intersects(&fb.shader_reads, &fa.all_writes)
}

fn independent(fa: &PassFacts, fm: &PassFacts) -> bool {
    fa.hoistable
        && fm.hoistable
        && !intersects(&fm.all_writes, &fa.all_reads)
        && !intersects(&fm.all_writes, &fa.all_writes)
        && !intersects(&fm.all_reads, &fa.all_writes)
}

/// Computes a reordered and merged execution plan over `plan`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan(
    frame: &Frame,
    plan: &PassPlan,
    detail: &FrameDetail,
    ords: &[Ordinal],
    textures: &FastMap<TexId, Res>,
    programs: &Programs,
    reads: &ReadsScratch,
    pass_images: &[PassImages],
    clear_fold: &ClearFold,
    has_query: &dyn Fn(usize, std::ops::Range<u32>) -> bool,
    has_tupscale: bool,
    is_kpass: &[bool],
    enabled: bool,
) -> PassMerge {
    let n = plan.passes.len();
    if !enabled || has_tupscale || n < 2 {
        return PassMerge::identity(n);
    }
    let needed = compute_merge_window(plan, clear_fold, is_kpass);
    if !needed.iter().any(|&x| x) {
        return PassMerge::identity(n);
    }
    let mut facts = collect_facts(
        frame,
        plan,
        detail,
        ords,
        textures,
        programs,
        reads,
        pass_images,
        clear_fold,
        has_query,
        is_kpass,
        &needed,
    );
    let mut order: Vec<usize> = (0..n).collect();
    let mut tails: FastMap<usize, Vec<usize>> = FastMap::default();
    let mut hoisted = 0u32;
    let mut merged = 0u32;

    // Single forward pass with lookahead: merge adjacent compatible passes and hoist independent render passes
    // sitting between two mergeable passes (e.g. shadow_i -> project_i -> shadow_{i+1} -> project_{i+1}).
    let mut pos = 0usize;
    while pos < order.len() {
        let a = order[pos];
        if !facts[a].eligible {
            pos += 1;
            continue;
        }
        // Find the next active pass after `pos` (skipping Sync and folded clears).
        let next_pos = ((pos + 1)..order.len()).find(|&j| {
            let idx = order[j];
            plan.passes[idx].kind != PassKind::Sync && !clear_fold.skips(idx)
        });
        let Some(j) = next_pos else {
            break;
        };
        let b = order[j];
        if plan.passes[b].kind == PassKind::Render && can_merge(plan, &facts[a], a, &facts[b], b) {
            merge_into(&mut facts, &mut tails, a, b);
            order.remove(j);
            merged += 1;
            continue;
        }
        // Look ahead up to 2 active intermediate render passes to hoist independent passes before `a`.
        if facts[a].hoistable && plan.passes[b].kind == PassKind::Render {
            let mut inter: [usize; 2] = [0; 2];
            let mut inter_len = 0usize;
            let mut target_pos = None;
            let mut k = j;
            while k < order.len() && inter_len <= 2 {
                let idx = order[k];
                if plan.passes[idx].kind == PassKind::Sync || clear_fold.skips(idx) {
                    k += 1;
                    continue;
                }
                if plan.passes[idx].kind != PassKind::Render {
                    break;
                }
                if inter_len > 0 && can_merge(plan, &facts[a], a, &facts[idx], idx) {
                    target_pos = Some(k);
                    break;
                }
                if inter_len == 2 || !independent(&facts[a], &facts[idx]) {
                    break;
                }
                inter[inter_len] = k;
                inter_len += 1;
                k += 1;
            }
            if let Some(tpos) = target_pos {
                let target = order[tpos];
                // Move each intermediate pass before `a` in order, then merge `target` into `a`.
                let moved: Vec<usize> = inter[..inter_len].iter().map(|&p| order[p]).collect();
                order.remove(tpos);
                for &mp in inter[..inter_len].iter().rev() {
                    order.remove(mp);
                }
                for (off, mp_idx) in moved.into_iter().enumerate() {
                    order.insert(pos + off, mp_idx);
                }
                pos += inter_len;
                merge_into(&mut facts, &mut tails, a, target);
                hoisted += inter_len as u32;
                merged += 1;
                continue;
            }
        }
        pos += 1;
    }

    if (hoisted > 0 || merged > 0) && crate::diag("passmerge") {
        eprintln!(
            "DIAG passmerge gpu: hoisted {hoisted} passes, merged {merged} render passes ({} -> {} order entries)",
            n,
            order.len()
        );
    }
    PassMerge {
        order,
        tails,
        hoisted,
        merged,
    }
}

fn merge_into(facts: &mut [PassFacts], tails: &mut FastMap<usize, Vec<usize>>, a: usize, b: usize) {
    let b_reads = std::mem::take(&mut facts[b].all_reads);
    let b_writes = std::mem::take(&mut facts[b].all_writes);
    let b_wm = facts[b].writes_memory;
    let b_gd = facts[b].gpu_driven;
    let fa = &mut facts[a];
    for id in b_reads {
        push_unique(&mut fa.all_reads, id);
    }
    for id in b_writes {
        push_unique(&mut fa.all_writes, id);
    }
    fa.writes_memory |= b_wm;
    fa.gpu_driven |= b_gd;
    fa.hoistable &= !b_wm && !b_gd;
    tails.entry(a).or_default().push(b);
}

#[cfg(test)]
#[path = "passmerge_tests.rs"]
mod tests;
