//! Per-shader texture view kind fitting (`Gpu::fit_handles`).

use super::*;

#[derive(Clone, Copy)]
struct ComboViews {
    stages: [Option<usize>; 4],
    stage_non_d2_mask: [u32; 4],
    stage_has_high_non_d2: [bool; 4],
    non_empty: bool,
    any_decl_non_d2: bool,
}

/// Reusable per-frame scratch collections for [`Gpu::fit_handles`].
pub(in crate::gpu) struct FitScratch {
    needed: Vec<(u64, nxkit_metal::TextureKind)>,
    decl_arena: Vec<DeclViews>,
    decl_by_key: [FastMap<String, usize>; 2],
    decl_idx: FastMap<(usize, bool), usize>,
    combo_cache: FastMap<(usize, usize, usize, usize), ComboViews>,
    quick_fit: Box<[(u64, nxkit_metal::TextureKind, u32); 4096]>,
    seen_draws: Box<[(usize, u32); 1024]>,
    epoch: u32,
}

impl Default for FitScratch {
    fn default() -> Self {
        Self {
            needed: Vec::new(),
            decl_arena: Vec::new(),
            decl_by_key: [FastMap::default(), FastMap::default()],
            decl_idx: FastMap::default(),
            combo_cache: FastMap::default(),
            quick_fit: Box::new([(0, nxkit_metal::TextureKind::D2, 0); 4096]),
            seen_draws: Box::new([(0, 0); 1024]),
            epoch: 0,
        }
    }
}

fn intern_stage(
    fit_decl: &mut [FastMap<String, DeclViews>; 2],
    programs: &crate::programs::Programs,
    decl_idx: &mut FastMap<(usize, bool), usize>,
    decl_by_key: &mut [FastMap<String, usize>; 2],
    decl_arena: &mut Vec<DeclViews>,
    key: Option<&Arc<str>>,
    vertex: bool,
) -> Option<usize> {
    let k = key.filter(|k| !k.is_empty())?;
    let p = Arc::as_ptr(k).cast::<u8>() as usize;
    if let Some(&idx) = decl_idx.get(&(p, vertex)) {
        return Some(idx);
    }
    let vi = usize::from(vertex);
    let idx = if let Some(&idx) = decl_by_key[vi].get(k.as_ref()) {
        idx
    } else {
        let idx = decl_arena.len();
        decl_arena.push(declared_views(fit_decl, programs, k, vertex));
        decl_by_key[vi].insert(k.as_ref().to_owned(), idx);
        idx
    };
    decl_idx.insert((p, vertex), idx);
    Some(idx)
}

impl Gpu {
    /// Scans shaders in the frame to collect handle/kind mismatches that need explicit views (`apply_fits`).
    pub(in crate::gpu) fn scan_fits(
        fit_decl: &mut [FastMap<String, DeclViews>; 2],
        fs: &mut FitScratch,
        programs: &crate::programs::Programs,
        detail: &FrameDetail,
        handles: &Handles,
    ) {
        fs.needed.clear();
        if fit_decl[0].is_empty() && fit_decl[1].is_empty() && !fs.decl_arena.is_empty() {
            fs.decl_arena.clear();
            fs.decl_by_key[0].clear();
            fs.decl_by_key[1].clear();
        }
        fs.decl_idx.clear();
        fs.combo_cache.clear();
        fs.epoch = fs.epoch.wrapping_add(1);
        if fs.epoch == 0 {
            fs.quick_fit.fill((0, nxkit_metal::TextureKind::D2, 0));
            fs.seen_draws.fill((0, 0));
            fs.epoch = 1;
        }
        let fit_gen = fs.epoch;
        let needed = &mut fs.needed;
        let decl_arena = &mut fs.decl_arena;
        let decl_by_key = &mut fs.decl_by_key;
        let decl_idx = &mut fs.decl_idx;
        let combo_cache = &mut fs.combo_cache;
        let quick_fit = &mut *fs.quick_fit;
        let seen_draws = &mut *fs.seen_draws;
        let note_pair =
            |h: u64,
             k: nxkit_metal::TextureKind,
             quick: &mut [(u64, nxkit_metal::TextureKind, u32); 4096],
             needed: &mut Vec<(u64, nxkit_metal::TextureKind)>| {
                if h == 0 {
                    return;
                }
                let slot = (((h ^ (k as u64)).wrapping_mul(0x9e37_79b9_7f4a_7c15)) >> 52) as usize;
                let cur = (h, k, fit_gen);
                if quick[slot] == cur {
                    return;
                }
                quick[slot] = cur;
                if handles.map.get(&h).is_some_and(|r| r.kind != k) && !needed.contains(&(h, k)) {
                    needed.push((h, k));
                }
            };
        let key_ptr = |k: Option<&Arc<str>>| {
            k.filter(|k| !k.is_empty())
                .map_or(0, |k| Arc::as_ptr(k).cast::<u8>() as usize)
        };
        let non_d2_empty = handles.non_d2.is_empty();
        let mut prev_ptr = 0usize;
        let mut prev_tex: (usize, usize, (usize, usize, usize, usize)) = (0, 0, (0, 0, 0, 0));
        let mut last_combo: ((usize, usize, usize, usize), ComboViews) = (
            (usize::MAX, 0, 0, 0),
            ComboViews {
                stages: [None; 4],
                stage_non_d2_mask: [0; 4],
                stage_has_high_non_d2: [false; 4],
                non_empty: false,
                any_decl_non_d2: false,
            },
        );
        for d in &detail.draws {
            let ptr = Arc::as_ptr(d) as usize;
            if ptr == prev_ptr || d.textures.is_empty() {
                continue;
            }
            prev_ptr = ptr;
            let dslot = ptr.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 54;
            if seen_draws[dslot] == (ptr, fit_gen) {
                continue;
            }
            seen_draws[dslot] = (ptr, fit_gen);
            let combo = (
                key_ptr(Some(&d.program.vertex)),
                key_ptr(d.program.fragment.as_ref()),
                key_ptr(d.program.task.as_ref()),
                key_ptr(d.program.mesh.as_ref()),
            );
            let cv = if combo == last_combo.0 {
                last_combo.1
            } else {
                let cv = if let Some(&cached) = combo_cache.get(&combo) {
                    cached
                } else {
                    let stages = [
                        intern_stage(
                            fit_decl,
                            programs,
                            decl_idx,
                            decl_by_key,
                            decl_arena,
                            Some(&d.program.vertex),
                            true,
                        ),
                        intern_stage(
                            fit_decl,
                            programs,
                            decl_idx,
                            decl_by_key,
                            decl_arena,
                            d.program.fragment.as_ref(),
                            false,
                        ),
                        intern_stage(
                            fit_decl,
                            programs,
                            decl_idx,
                            decl_by_key,
                            decl_arena,
                            d.program.task.as_ref(),
                            false,
                        ),
                        intern_stage(
                            fit_decl,
                            programs,
                            decl_idx,
                            decl_by_key,
                            decl_arena,
                            d.program.mesh.as_ref(),
                            false,
                        ),
                    ];
                    let mut stage_non_d2_mask = [0u32; 4];
                    let mut stage_has_high_non_d2 = [false; 4];
                    let mut non_empty = false;
                    let mut any_decl_non_d2 = false;
                    for (si, idx) in stages.into_iter().enumerate() {
                        if let Some(i) = idx {
                            let v = &decl_arena[i];
                            non_empty |= !v.is_empty();
                            any_decl_non_d2 |= v.has_non_d2;
                            stage_non_d2_mask[si] = v.non_d2_mask;
                            stage_has_high_non_d2[si] = v.has_high_non_d2;
                        }
                    }
                    let cv = ComboViews {
                        stages,
                        stage_non_d2_mask,
                        stage_has_high_non_d2,
                        non_empty,
                        any_decl_non_d2,
                    };
                    combo_cache.insert(combo, cv);
                    cv
                };
                last_combo = (combo, cv);
                cv
            };
            if !cv.non_empty || (non_d2_empty && !cv.any_decl_non_d2) {
                continue;
            }
            let tex_slice = (d.textures.as_ptr() as usize, d.textures.len(), combo);
            if tex_slice == prev_tex {
                continue;
            }
            prev_tex = tex_slice;
            if !cv.any_decl_non_d2 {
                for t in &d.textures {
                    if t.handle == 0 || !handles.maybe_non_d2(t.handle) {
                        continue;
                    }
                    let si = match t.stage {
                        crate::detail::Stage::Vertex => 0,
                        crate::detail::Stage::Fragment => 1,
                        crate::detail::Stage::Task => 2,
                        crate::detail::Stage::Mesh => 3,
                        _ => continue,
                    };
                    let Some(idx) = cv.stages[si] else { continue };
                    if let Some(k) = decl_arena[idx].kind(t.slot) {
                        note_pair(t.handle, k, quick_fit, needed);
                    }
                }
            } else {
                for t in &d.textures {
                    if t.handle == 0 {
                        continue;
                    }
                    let si = match t.stage {
                        crate::detail::Stage::Vertex => 0,
                        crate::detail::Stage::Fragment => 1,
                        crate::detail::Stage::Task => 2,
                        crate::detail::Stage::Mesh => 3,
                        _ => continue,
                    };
                    let Some(idx) = cv.stages[si] else { continue };
                    let slot_non_d2 = if t.slot < 32 {
                        (cv.stage_non_d2_mask[si] & (1u32 << t.slot)) != 0
                    } else {
                        cv.stage_has_high_non_d2[si]
                    };
                    if !slot_non_d2 && (non_d2_empty || !handles.maybe_non_d2(t.handle)) {
                        continue;
                    }
                    if let Some(k) = decl_arena[idx].kind(t.slot) {
                        note_pair(t.handle, k, quick_fit, needed);
                    }
                }
            }
        }
        let mut last_cs: (usize, Option<DeclViews>) = (0, None);
        for d in &detail.dispatches {
            if d.textures.is_empty() || d.program.is_empty() {
                continue;
            }
            let ptr = d.program.as_ptr() as usize;
            let views = if last_cs.0 == ptr
                && let Some(v) = &last_cs.1
            {
                v
            } else {
                let v = declared_views(fit_decl, programs, &d.program, false);
                last_cs.0 = ptr;
                &*last_cs.1.insert(v)
            };
            if views.is_empty() || (handles.non_d2.is_empty() && !views.has_non_d2) {
                continue;
            }
            for t in &d.textures {
                if t.stage == crate::detail::Stage::Compute
                    && (views.has_non_d2 || handles.maybe_non_d2(t.handle))
                    && let Some(k) = views.kind(t.slot)
                {
                    note_pair(t.handle, k, quick_fit, needed);
                }
            }
        }
    }

    /// Materializes any mismatched-kind views collected by [`Self::scan_fits`].
    pub(in crate::gpu) fn apply_fits(
        &mut self,
        view: &dyn EncodeView,
        textures: &FastMap<TexId, Res>,
        handles: &mut Handles,
        stats: &mut EncodeStats,
    ) {
        let mut needed_list = std::mem::take(&mut self.fit_scratch.needed);
        for &(h, k) in &needed_list {
            let Ok((slot, _)) = view.resolve(h) else {
                continue;
            };
            let Some(res) = textures.get(&slot.texture) else {
                continue;
            };
            if let Ok(t) = self
                .store
                .view_as(slot.texture, res, &slot.header, Some(k), stats)
            {
                static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if crate::diag("fit") && crate::diag::first(&SHOWN, 300) {
                    eprintln!(
                        "DIAG fit handle {h:#x} {:?} {:?} -> {k:?}",
                        slot.texture,
                        handles.map.get(&h).map(|r| r.kind)
                    );
                }
                handles.insert_fit(h, k, t.gpu_resource_id());
                handles.keep.push(t);
            }
        }
        needed_list.clear();
        self.fit_scratch.needed = needed_list;
    }
}
