//! Barriers only where data flows (R19).
//!
//! Metal 4 runs the passes of a queue without order unless a barrier says otherwise. The planner walks the passes in
//! order and remembers for each texture the stages of its last writer and the stages that read it since. A pass gets
//! one barrier before its first command when it reads a texture that an earlier pass wrote, or writes a texture that
//! an earlier pass wrote or read. The barrier names the stages that did the earlier work and the stages of the pass.
//! All other pass boundaries get no barrier and count as avoided.
//!
//! A barrier holds back only the pass it stands in (`barrierAfterQueueStages` is a consumer barrier). A pass after it
//! without a barrier of its own may run beside the earlier work, so a barrier covers no hazard for later passes: each
//! pass that touches a texture waits for its writer itself. A writer waited for every earlier access of the texture,
//! so after it only its own write counts. The planner once dropped every hazard that any barrier waited for, and
//! Pokémon Pokopia then showed tiles of earlier frames where a later pass read a texture without a barrier.
//!
//! A barrier after queue stages also covers the passes of earlier command buffers on the same queue. This is assumed
//! from the Metal 4 documentation and is not verified on hardware.

use crate::fastmap::{FastMap, FastSet};

pub(crate) mod reads;
mod trace;

use nxkit_metal::{Dependency, Scope, Stages, Visibility};
use nxkit_nvn::frame::{Cmd, Frame};
use nxkit_nvn::passes::{Pass, PassKind, PassPlan};
use nxkit_nvn::resource::TexId;

/// The textures a pass reads and writes, derived from its commands.
#[derive(Debug, Default)]
pub(crate) struct Touch {
    /// Pre-fragment (`Vertex`/`Task`/`Mesh`) sampled reads.
    pub(crate) pre_reads: Vec<TexId>,
    /// Fragment/compute sampled reads plus attachment loads, copies, and images.
    pub(crate) reads: Vec<TexId>,
    /// Textures that the pass writes.
    pub(crate) writes: Vec<TexId>,
}

/// Epoch-stamped open-addressed dedup table for `TexId`s within a single pass.
struct SeenIds {
    slots: Vec<(u32, u32)>,
    epoch: u32,
}

impl Default for SeenIds {
    fn default() -> Self {
        Self {
            slots: vec![(0, 0); 512],
            epoch: 1,
        }
    }
}

impl SeenIds {
    fn clear(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.slots.fill((0, 0));
            self.epoch = 1;
        }
    }

    fn insert(&mut self, id: TexId, vec: &[TexId]) -> bool {
        let mask = self.slots.len() - 1;
        let mut idx = (id.0.wrapping_mul(0x9e37_79b9) as usize) & mask;
        for _ in 0..8 {
            let (stored, ep) = self.slots[idx];
            if ep != self.epoch {
                self.slots[idx] = (id.0, self.epoch);
                return true;
            }
            if stored == id.0 {
                return false;
            }
            idx = (idx + 1) & mask;
        }
        !vec.contains(&id)
    }
}

#[inline]
fn extend_unique(seen: Option<&mut SeenIds>, dst: &mut Vec<TexId>, src: &[TexId]) {
    if let Some(s) = seen {
        for &id in src {
            if s.insert(id, dst) {
                dst.push(id);
            }
        }
    } else {
        for id in src {
            if !dst.contains(id) {
                dst.push(*id);
            }
        }
    }
}

#[inline]
fn push_unique(seen: Option<&mut SeenIds>, dst: &mut Vec<TexId>, id: TexId) {
    let add = match seen {
        Some(s) => s.insert(id, dst),
        None => !dst.contains(&id),
    };
    if add {
        dst.push(id);
    }
}

#[cfg(test)]
#[path = "barriers_tests.rs"]
mod tests;

/// The stages that a pass of a kind runs.
pub(crate) fn pass_stages(kind: PassKind) -> Stages {
    match kind {
        PassKind::Render => Stages::VERTEX | Stages::FRAGMENT,
        PassKind::Compute => Stages::DISPATCH,
        _ => Stages::BLIT,
    }
}

/// Populates `out` with the textures a pass reads and writes, reusing its existing buffers.
#[allow(clippy::too_many_arguments)]
fn touch_into_seen(
    out: &mut Touch,
    mut seen_pre: Option<&mut SeenIds>,
    mut seen_reads: Option<&mut SeenIds>,
    frame: &Frame,
    plan: &PassPlan,
    p: &Pass,
    clear_fold: &crate::clearfold::ClearFold,
    pass_idx: usize,
    pass_reads: Option<&reads::ReadsScratch>,
    images: &[crate::images::PassImages],
) {
    out.pre_reads.clear();
    out.reads.clear();
    out.writes.clear();
    if let Some(s) = seen_pre.as_deref_mut() {
        s.clear();
    }
    if let Some(s) = seen_reads.as_deref_mut() {
        s.clear();
    }
    let vs_bar = p.kind == PassKind::Render && crate::diag::knob_on(crate::diag::KnobBits::VS_BAR);
    if let Some(pr) = pass_reads
        && let Some(meta) = pr.pass(pass_idx)
    {
        if meta.pre_frag_fallback || vs_bar {
            extend_unique(
                seen_pre.as_deref_mut(),
                &mut out.pre_reads,
                plan.reads_of(p),
            );
            extend_unique(
                seen_pre.as_deref_mut(),
                &mut out.pre_reads,
                pr.pre_frag_reads(meta),
            );
            if vs_bar {
                extend_unique(
                    seen_pre.as_deref_mut(),
                    &mut out.pre_reads,
                    pr.frag_reads(meta),
                );
            }
        } else {
            extend_unique(
                seen_pre.as_deref_mut(),
                &mut out.pre_reads,
                pr.pre_frag_reads(meta),
            );
        }
        if !vs_bar {
            if meta.use_plan_fallback && !meta.pre_frag_fallback {
                extend_unique(seen_reads.as_deref_mut(), &mut out.reads, plan.reads_of(p));
                extend_unique(
                    seen_reads.as_deref_mut(),
                    &mut out.reads,
                    pr.frag_reads(meta),
                );
            } else {
                extend_unique(
                    seen_reads.as_deref_mut(),
                    &mut out.reads,
                    pr.frag_reads(meta),
                );
            }
        }
    } else if p.kind == PassKind::Render {
        extend_unique(seen_pre, &mut out.pre_reads, plan.reads_of(p));
    } else {
        extend_unique(seen_reads.as_deref_mut(), &mut out.reads, plan.reads_of(p));
    }
    for a in plan.attachments_of(p) {
        if a.is_untouched() {
            continue;
        }
        out.writes.push(a.tex);
        if a.loads_old() && clear_fold.folded_clear(pass_idx, a.slot).is_none() {
            push_unique(seen_reads.as_deref_mut(), &mut out.reads, a.tex);
        }
    }
    for i in p.cmds.clone() {
        match frame.cmds.get(i as usize) {
            Some(Cmd::Dispatch { writes, .. }) => {
                if images.get(pass_idx).is_none_or(|x| x.conservative_writes) {
                    out.writes.extend_from_slice(frame.list(*writes));
                }
            }
            Some(Cmd::Copy { src, dst }) => {
                if let Some(id) = src {
                    push_unique(seen_reads.as_deref_mut(), &mut out.reads, *id);
                }
                out.writes.extend(dst);
            }
            Some(Cmd::Downsample { dst, .. }) => out.writes.push(*dst),
            _ => {}
        }
    }
}

/// What a pass reads and writes.
pub(crate) fn touch(frame: &Frame, plan: &PassPlan, p: &Pass) -> Touch {
    let mut t = Touch::default();
    let empty = crate::clearfold::ClearFold::empty();
    touch_into_seen(&mut t, None, None, frame, plan, p, &empty, 0, None, &[]);
    t
}

#[derive(Clone, Copy, Default)]
struct Hazard {
    write: Option<Stages>,
    read: Option<Stages>,
    /// True when the pending write went through a texture view alias (e.g. `kpass` `target_view`), so consumers
    /// reading the parent texture need `Visibility::DeviceAlias` (`Device | ResourceAlias`).
    alias_write: bool,
    /// The index of the last pass of this frame that wrote or read the texture, for `NXKIT_DIAG=barr`.
    last: Option<usize>,
}

fn join(a: Option<Stages>, b: Stages) -> Option<Stages> {
    Some(a.map_or(b, |a| a | b))
}

/// The barriers of a frame, and the state that carries to the next one.
#[derive(Default)]
pub(crate) struct BarrierState {
    pending: FastMap<TexId, Hazard>,
    /// The stages of the buffer copies and fills that no barrier has covered yet. They write guest memory, and the
    /// planner does not know which buffers later passes read, so every later pass waits for them once.
    buffer_write: Option<Stages>,
    scratch: Touch,
    seen_pre: SeenIds,
    seen_reads: SeenIds,
}

/// The barrier before each pass and the counts.
#[derive(Debug, Default)]
pub(crate) struct BarrierPlan {
    /// The barrier before pass `i`, or `None`.
    pub(crate) before: Vec<Option<Dependency>>,
    /// Barriers emitted.
    pub(crate) emitted: u32,
    /// Boundaries between encoded passes without a barrier.
    pub(crate) avoided: u32,
    /// With `NXKIT_DIAG=barr`: the barriers by the distance in passes to the nearest pass whose work they wait for
    /// (unknown or an earlier frame, 1, 2, 3 to 5, more). Only a barrier with independent passes in between could let
    /// them overlap with finer dependencies.
    pub(crate) distance: [u32; 5],
}

impl BarrierState {
    /// Clears cross-frame hazards after the prior GPU batch has completed.
    pub(crate) fn clear_completed(&mut self) {
        self.pending.clear();
        self.buffer_write = None;
    }

    /// Notes a texture that work before the frame wrote (an upload in the first command buffer).
    pub(crate) fn seed(&mut self, tex: TexId, stages: Stages) {
        let h = self.pending.entry(tex).or_default();
        h.write = join(h.write, stages);
    }

    /// Notes a texture that work after the passes of the frame read (a copy-back at the end of the last command
    /// buffer), so the next pass that writes it waits for that read.
    pub(crate) fn note_read(&mut self, tex: TexId, stages: Stages) {
        let h = self.pending.entry(tex).or_default();
        h.read = join(h.read, stages);
    }

    /// Forgets a texture (the game finalized it).
    pub(crate) fn forget(&mut self, tex: TexId) {
        self.pending.remove(&tex);
    }

    /// Plans the barriers of `plan` and updates the state.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan(
        &mut self,
        frame: &Frame,
        plan: &PassPlan,
        aliases: &FastMap<TexId, TexId>,
        pass_reads: Option<&reads::ReadsScratch>,
        images: &[crate::images::PassImages],
        blit_written: &FastSet<TexId>,
        clear_fold: &crate::clearfold::ClearFold,
    ) -> BarrierPlan {
        let order: Vec<usize> = (0..plan.passes.len()).collect();
        self.plan_ordered(
            frame,
            plan,
            aliases,
            pass_reads,
            images,
            blit_written,
            clear_fold,
            &order,
            &FastMap::default(),
            &[],
        )
    }

    /// Plans the barriers of `plan` in execution order `order` with merged render-pass tails `merged_tails`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_ordered(
        &mut self,
        frame: &Frame,
        plan: &PassPlan,
        aliases: &FastMap<TexId, TexId>,
        pass_reads: Option<&reads::ReadsScratch>,
        images: &[crate::images::PassImages],
        blit_written: &FastSet<TexId>,
        clear_fold: &crate::clearfold::ClearFold,
        order: &[usize],
        merged_tails: &FastMap<usize, Vec<usize>>,
        is_kpass: &[bool],
    ) -> BarrierPlan {
        let mut out = BarrierPlan {
            before: vec![None; plan.passes.len()],
            ..BarrierPlan::default()
        };
        let mut t = std::mem::take(&mut self.scratch);
        let mut first = true;
        for &index in order {
            let Some(p) = plan.passes.get(index) else {
                continue;
            };
            if clear_fold.skips(index)
                || !matches!(
                    p.kind,
                    PassKind::Render | PassKind::Compute | PassKind::Copy
                )
            {
                continue;
            }
            touch_into_seen(
                &mut t,
                Some(&mut self.seen_pre),
                Some(&mut self.seen_reads),
                frame,
                plan,
                p,
                clear_fold,
                index,
                pass_reads,
                images,
            );
            // Images that fragment shaders of the pass's draws bind are not in its commands' lists.
            if let Some(x) = images.get(index) {
                extend_unique(Some(&mut self.seen_reads), &mut t.reads, &x.reads);
                t.writes.extend_from_slice(&x.writes);
                extend_unique(Some(&mut self.seen_reads), &mut t.reads, &x.writes);
            }
            let mut mesh_samples = pass_reads
                .and_then(|pr| pr.pass(index))
                .is_some_and(|m| m.mesh_samples);
            if let Some(tails) = merged_tails.get(&index) {
                for &ti in tails {
                    if let Some(pr) = pass_reads
                        && let Some(meta) = pr.pass(ti)
                    {
                        mesh_samples |= meta.mesh_samples;
                        extend_unique(
                            Some(&mut self.seen_pre),
                            &mut t.pre_reads,
                            pr.pre_frag_reads(meta),
                        );
                        extend_unique(
                            Some(&mut self.seen_reads),
                            &mut t.reads,
                            pr.frag_reads(meta),
                        );
                    }
                    if let Some(x) = images.get(ti) {
                        extend_unique(Some(&mut self.seen_reads), &mut t.reads, &x.reads);
                        t.writes.extend_from_slice(&x.writes);
                        extend_unique(Some(&mut self.seen_reads), &mut t.reads, &x.writes);
                    }
                }
            }
            let kp = is_kpass.get(index).copied().unwrap_or(false);
            let is_render = p.kind == PassKind::Render && !kp;
            let mine = if kp {
                Stages::DISPATCH
            } else {
                pass_stages(p.kind)
            };
            let pre_frag_stages = if mesh_samples {
                Stages::VERTEX | Stages::OBJECT | Stages::MESH
            } else {
                Stages::VERTEX
            };
            let mut after: Option<Stages> = None;
            let mut before = if is_render { Stages::FRAGMENT } else { mine };
            let mut writes_involved = false;
            let mut alias_involved = false;
            let mut nearest: Option<usize> = None;
            let mut note_last = |last: Option<usize>| {
                if let Some(l) = last {
                    nearest = Some(nearest.map_or(l, |n: usize| n.max(l)));
                }
            };
            for (pre_frag, id) in t
                .pre_reads
                .iter()
                .map(|id| (true, id))
                .chain(t.reads.iter().map(|id| (false, id)))
            {
                let id = aliases.get(id).unwrap_or(id);
                if let Some(h) = self.pending.get(id).filter(|h| h.write.is_some()) {
                    note_last(h.last);
                    alias_involved |= h.alias_write;
                }
                if let Some(w) = self.pending.get(id).and_then(|h| h.write) {
                    after = join(after, w);
                    writes_involved = true;
                    // Only textures read in a pre-fragment stage hold Vertex/Object/Mesh; fragment-only reads let
                    // pre-fragment geometry overlap earlier fragment passes on the TBDR GPU.
                    if !is_render {
                        before = before | mine;
                    } else if pre_frag {
                        before = before | pre_frag_stages;
                    }
                }
            }
            for id in &t.writes {
                let id = aliases.get(id).unwrap_or(id);
                if let Some(h) = self.pending.get(id) {
                    if h.write.is_some() || h.read.is_some() {
                        note_last(h.last);
                    }
                    for s in [h.write, h.read].into_iter().flatten() {
                        after = join(after, s);
                    }
                    writes_involved |= h.write.is_some();
                    alias_involved |= h.alias_write;
                }
            }
            // A buffer copy or fill of an earlier pass: this pass waits in every stage it can read a buffer in.
            if let Some(w) = self.buffer_write {
                after = join(after, w);
                writes_involved = true;
                before = before
                    | if is_render {
                        Stages::VERTEX | Stages::FRAGMENT | Stages::OBJECT | Stages::MESH
                    } else {
                        Stages::DISPATCH | Stages::BLIT
                    };
            }
            let dep = after.map(|after| Dependency {
                scope: Scope::FromEarlierPasses,
                after,
                before,
                visibility: if writes_involved {
                    if alias_involved || kp {
                        Visibility::DeviceAlias
                    } else {
                        Visibility::Device
                    }
                } else {
                    Visibility::None
                },
            });
            // The `allbar` knob and the `nobar` file give the pass a full barrier: it waits for every stage of the
            // earlier work. The stages before the barrier must be ones that this kind of pass runs, Metal refuses
            // the others.
            let k = crate::diag::knob_bits();
            let dep = if k & crate::diag::KnobBits::ALL_BAR != 0 || crate::nobar(index) {
                Some(Dependency {
                    scope: Scope::FromEarlierPasses,
                    after: Stages::ALL,
                    before: mine,
                    visibility: Visibility::Device,
                })
            } else if k & crate::diag::KnobBits::NO_BARRIER != 0 {
                None
            } else {
                dep
            };
            if Self::traced(index) {
                self.trace_pass(frame, plan, aliases, images, index, p, &t, dep.as_ref());
            }
            if dep.is_some() && crate::diag("barr") {
                let d = nearest.map_or(0, |n| index.saturating_sub(n));
                let bucket = match d {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    3..=5 => 3,
                    _ => 4,
                };
                out.distance[bucket] += 1;
            }
            match dep {
                Some(_) => out.emitted += 1,
                None if !first => out.avoided += 1,
                None => {}
            }
            first = false;
            if let Some(d) = &dep
                && self.buffer_write.is_some_and(|w| (d.after | w) == d.after)
            {
                self.buffer_write = None;
            }
            if p.cmds
                .clone()
                .any(|i| matches!(frame.cmds.get(i as usize), Some(Cmd::BufferCopy)))
            {
                self.buffer_write = join(self.buffer_write, Stages::DISPATCH | Stages::BLIT);
            }
            for id in &t.writes {
                let id = aliases.get(id).unwrap_or(id);
                let h = self.pending.entry(*id).or_default();
                h.last = Some(index);
                // A render pass writes a compressed attachment through a block shadow and a blit after the pass.
                let stages = if is_render {
                    if blit_written.contains(id) {
                        Stages::FRAGMENT | Stages::BLIT
                    } else {
                        Stages::FRAGMENT
                    }
                } else {
                    mine
                };
                // The pass waited for every earlier write and read of the texture (a write is a hazard for both), so
                // from now on a later pass waits for this write only.
                h.write = Some(stages);
                h.alias_write = kp;
                h.read = None;
            }
            for (pre_frag, id) in t
                .pre_reads
                .iter()
                .map(|id| (true, id))
                .chain(t.reads.iter().map(|id| (false, id)))
            {
                let id = aliases.get(id).unwrap_or(id);
                let h = self.pending.entry(*id).or_default();
                h.last = Some(index);
                let stages = if is_render {
                    if pre_frag {
                        pre_frag_stages
                    } else {
                        Stages::FRAGMENT
                    }
                } else {
                    mine
                };
                h.read = join(h.read, stages);
            }
            out.before[index] = dep;
        }
        self.scratch = t;
        out
    }
    // A barrier holds back the pass it stands in, not the passes after it (a consumer barrier), so it covers
    // no hazard for them: every later pass that touches the texture waits for its writer itself.
}
