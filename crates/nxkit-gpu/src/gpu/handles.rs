//! The resolution of the texture handles of a frame and the copy-back of what the GPU wrote.

use super::*;

mod copyback;
mod trace;

impl Gpu {
    pub(super) fn resolve_handles(
        &mut self,
        view: &dyn EncodeView,
        detail: &FrameDetail,
        pool_ids: &[u32],
        scale: f32,
        textures: &mut FastMap<TexId, Res>,
        stats: &mut EncodeStats,
    ) -> Handles {
        let mut out = Handles {
            map: FastMap::with_capacity_and_hasher(512, Default::default()),
            keep: Vec::with_capacity(512),
            fits: FastMap::default(),
            images: FastMap::default(),
        };
        // Each handle is resolved once a frame, also when it fails: a handle that does not resolve is bound by many
        // draws, and trying it again for each of them cost a millisecond in heavy frames. A direct-mapped stack filter
        // drops repeated handle lookups in L1 without touching the hash table.
        let mut quick = [0u64; 1024];
        let mut seen: FastSet<u64> = FastSet::default();
        seen.reserve(512);
        let mut resolve =
            |handle: u64, textures: &mut FastMap<TexId, Res>, stats: &mut EncodeStats| {
                // Handle 0 is a slot the game left empty. The binding reads it as the null texture.
                if handle == 0 {
                    return;
                }
                let slot = ((handle.wrapping_mul(0x9e37_79b9_7f4a_7c15)) >> 54) as usize;
                if quick[slot] == handle {
                    return;
                }
                quick[slot] = handle;
                if !seen.insert(handle) {
                    return;
                }
                match self.resolve_one(view, handle, scale, textures, stats) {
                    Ok((r, owner, tex_view)) => {
                        self.bindless.publish(handle, r, owner);
                        out.map.insert(handle, r);
                        out.keep.push(tex_view);
                    }
                    Err(why) => stats.skip(why),
                }
            };
        let mut prev_ptr = 0usize;
        for d in &detail.draws {
            let ptr = Arc::as_ptr(d) as usize;
            if ptr == prev_ptr || d.textures.is_empty() {
                continue;
            }
            prev_ptr = ptr;
            for t in &d.textures {
                resolve(t.handle, textures, stats);
            }
        }
        for d in &detail.dispatches {
            for t in &d.textures {
                resolve(t.handle, textures, stats);
            }
        }
        self.resolve_pool(view, pool_ids, scale, textures, &mut out, stats);
        out
    }

    /// Reads the bitmap of the texture pool, writes the head of the tables and the samplers, and returns the texture
    /// ids to fill for the frame: the ids that shaders marked, when a draw or dispatch of the frame has a `tex_pool`
    /// binding, else none. A snapshot lists the ids that were wanted when the front end captured it.
    pub(super) fn pool_prepare(
        &mut self,
        view: &dyn EncodeView,
        detail: &FrameDetail,
        stats: &mut EncodeStats,
    ) -> Vec<u32> {
        let limit = view.texture_limit();
        if let Some(limit) = limit {
            self.bindless.raise_texture_limit(limit);
        }
        let scanned = limit.map_or_else(Vec::new, |l| self.bindless.wanted(l));
        self.pool_hint.set_ids(&scanned);
        self.fill_samplers(view, stats);
        // A texture of an element may be gone since the last frame (`nvnTextureFinalize`, eviction).
        self.pool_release();
        if scanned.is_empty() && view.pool_ids().is_none_or(<[u32]>::is_empty) {
            return Vec::new();
        }
        if !self.frame_reads_pool(detail) {
            return Vec::new();
        }
        let ids = view.pool_ids().map_or(scanned, <[u32]>::to_vec);
        nxkit_nvn::diag::note_n(nxkit_nvn::diag::Reason::PoolWanted, ids.len() as u64);
        ids
    }

    /// Sets to 0 the elements of the texture table whose Metal texture the store dropped or replaced.
    pub(super) fn pool_release(&mut self) {
        let store = &self.store;
        let cleared = self
            .bindless
            .release_gone(|t, generation| store.get(t).map(|r| r.generation) != Some(generation));
        nxkit_nvn::diag::note_n(nxkit_nvn::diag::Reason::PoolCleared, u64::from(cleared));
    }

    /// Writes the element of every registered sampler into the sampler table, when a sampler was registered since the
    /// last time. A sampler read is not marked, so the host fills them all.
    fn fill_samplers(&mut self, view: &dyn EncodeView, stats: &mut EncodeStats) {
        let epoch = view.sampler_epoch();
        if !self.pool_hint.needs_samplers(epoch) {
            return;
        }
        let samplers = view.samplers();
        if !samplers.is_empty() {
            self.samplers_cache.clone_from(&samplers);
        }
        let mut complete = true;
        for (id, tsc) in samplers {
            match self.bindless.sampler(Some(&tsc)) {
                Ok(resource) => self.bindless.publish_sampler(id, resource),
                Err(why) => {
                    complete = false;
                    stats.skip(why);
                }
            }
        }
        if complete {
            self.pool_hint.set_sampler_epoch(epoch);
        }
    }

    fn check_pool_decl(&mut self, key: &str, vertex: bool) -> bool {
        if key.is_empty() {
            return false;
        }
        let map = &mut self.pool_decl[usize::from(vertex)];
        match map.get(key) {
            Some(has) => *has,
            None => {
                let has = self.programs.stage(key, vertex).is_ok_and(|p| {
                    p.binds
                        .iter()
                        .any(|b| b.kind == crate::programs::BindKind::TexPool)
                });
                map.insert(key.to_owned(), has);
                has
            }
        }
    }

    /// True when a draw or dispatch of the frame runs a shader that has a `tex_pool` binding.
    fn frame_reads_pool(&mut self, detail: &FrameDetail) -> bool {
        let mut checked_ptr: FastSet<(usize, bool)> = FastSet::default();
        let mut prev_ptr = 0usize;
        for d in &detail.draws {
            let ptr = Arc::as_ptr(d) as usize;
            if ptr == prev_ptr {
                continue;
            }
            prev_ptr = ptr;
            let p = &d.program;
            let stages = [
                Some((&p.vertex, true)),
                p.fragment.as_ref().map(|k| (k, false)),
                p.task.as_ref().map(|k| (k, false)),
                p.mesh.as_ref().map(|k| (k, false)),
            ];
            for (key, vertex) in stages.into_iter().flatten() {
                if !key.is_empty()
                    && checked_ptr.insert((Arc::as_ptr(key).cast::<u8>() as usize, vertex))
                    && self.check_pool_decl(key, vertex)
                {
                    return true;
                }
            }
        }
        let mut checked_disp: FastSet<&str> = FastSet::default();
        for d in &detail.dispatches {
            let key = d.program.as_str();
            if !key.is_empty() && checked_disp.insert(key) && self.check_pool_decl(key, false) {
                return true;
            }
        }
        false
    }

    /// Fills the element of each wanted texture id, after the bound handles. An id that names no live texture gets 0.
    fn resolve_pool(
        &mut self,
        view: &dyn EncodeView,
        ids: &[u32],
        scale: f32,
        textures: &mut FastMap<TexId, Res>,
        out: &mut Handles,
        stats: &mut EncodeStats,
    ) {
        use nxkit_nvn::diag::{Reason, note, note_n};
        let (mut filled, mut unresolved) = (0u64, 0u64);
        for &id in ids {
            // Descriptor 0 is the unbound slot: its element stays the null texture.
            if id == 0 {
                continue;
            }
            match self.resolve_pool_one(view, id, scale, textures, stats) {
                Ok(Some((tex, owner))) => {
                    filled += u64::from(self.bindless.publish_texture(
                        id,
                        tex.gpu_resource_id(),
                        owner,
                    ));
                    out.keep.push(tex);
                }
                Ok(None) => {
                    self.bindless.clear_texture(id);
                    if unresolved == 0 {
                        note(Reason::PoolUnresolved, format_args!("texture id {id}"));
                    }
                    unresolved += 1;
                }
                Err(why) => {
                    self.bindless.clear_texture(id);
                    stats.skip(why);
                }
            }
        }
        note_n(Reason::PoolFilled, filled);
        note_n(Reason::PoolUnresolved, unresolved.saturating_sub(1));
    }

    /// The view of descriptor `id` and the owner of its element, or `None` when the id has no live texture.
    #[allow(clippy::type_complexity)]
    fn resolve_pool_one(
        &mut self,
        view: &dyn EncodeView,
        id: u32,
        scale: f32,
        textures: &mut FastMap<TexId, Res>,
        stats: &mut EncodeStats,
    ) -> std::result::Result<Option<(Texture, (TexId, u64))>, Skip> {
        let Ok(slot) = view.texture_slot(id) else {
            return Ok(None);
        };
        let tex = slot.texture;
        if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(tex) {
            let Ok(rec) = view.record(tex) else {
                return Ok(None);
            };
            let res = self.store.ensure(rec, scale, Use::default(), stats)?;
            e.insert(res);
        }
        let res = textures.get(&tex).ok_or(Skip::Texture)?;
        let tex_view = self.store.view(tex, res, &slot.header, stats)?;
        Ok(Some((tex_view, (tex, res.generation))))
    }

    /// Makes the views that the shaders of the frame declare for their texture bindings when they differ from the
    /// view of the descriptor (a cube read as a cube array, a 2D array read as 2D). Metal reads a texture of another
    /// type than the argument declares as one fixed value.
    pub(super) fn fit_handles(
        &mut self,
        view: &dyn EncodeView,
        detail: &FrameDetail,
        textures: &FastMap<TexId, Res>,
        handles: &mut Handles,
        stats: &mut EncodeStats,
    ) {
        let mut needed: FastSet<(u64, nxkit_metal::TextureKind)> = FastSet::default();
        needed.reserve(64);
        // Cache declared TextureKind views per shader Arc pointer so repeated draws borrow without Arc refcount ops.
        let mut decl_cache: FastMap<(usize, bool), DeclViews> =
            FastMap::with_capacity_and_hasher(128, Default::default());
        let fit_decl = &mut self.fit_decl;
        let programs = &self.programs;
        let mut quick_fit = [(0u64, nxkit_metal::TextureKind::D2); 1024];
        let note_pair =
            |h: u64,
             k: nxkit_metal::TextureKind,
             quick: &mut [(u64, nxkit_metal::TextureKind); 1024],
             needed: &mut FastSet<(u64, nxkit_metal::TextureKind)>| {
                if h == 0 {
                    return;
                }
                let slot = (((h ^ (k as u64)).wrapping_mul(0x9e37_79b9_7f4a_7c15)) >> 54) as usize;
                if quick[slot] == (h, k) {
                    return;
                }
                quick[slot] = (h, k);
                if handles.map.contains_key(&h) {
                    needed.insert((h, k));
                }
            };
        let mut prev_ptr = 0usize;
        for d in &detail.draws {
            let ptr = Arc::as_ptr(d) as usize;
            if ptr == prev_ptr || d.textures.is_empty() {
                continue;
            }
            prev_ptr = ptr;
            let key_ptr = |s: &Arc<str>| Arc::as_ptr(s).cast::<u8>() as usize;
            let vp = (!d.program.vertex.is_empty()).then(|| key_ptr(&d.program.vertex));
            if let Some(p) = vp {
                decl_cache
                    .entry((p, true))
                    .or_insert_with(|| declared_views(fit_decl, programs, &d.program.vertex, true));
            }
            let fp = d.program.fragment.as_ref().map(key_ptr);
            if let (Some(f), Some(p)) = (&d.program.fragment, fp) {
                decl_cache
                    .entry((p, false))
                    .or_insert_with(|| declared_views(fit_decl, programs, f, false));
            }
            let tp = d.program.task.as_ref().map(key_ptr);
            if let (Some(t), Some(p)) = (&d.program.task, tp) {
                decl_cache
                    .entry((p, false))
                    .or_insert_with(|| declared_views(fit_decl, programs, t, false));
            }
            let mp = d.program.mesh.as_ref().map(key_ptr);
            if let (Some(m), Some(p)) = (&d.program.mesh, mp) {
                decl_cache
                    .entry((p, false))
                    .or_insert_with(|| declared_views(fit_decl, programs, m, false));
            }
            let slice_for =
                |p: Option<usize>, vertex: bool| -> &[(u32, nxkit_metal::TextureKind)] {
                    p.and_then(|k| decl_cache.get(&(k, vertex)))
                        .map_or(&[], |v| &v[..])
                };
            let vs = slice_for(vp, true);
            let fs = slice_for(fp, false);
            let ts = slice_for(tp, false);
            let ms = slice_for(mp, false);
            if vs.is_empty() && fs.is_empty() && ts.is_empty() && ms.is_empty() {
                continue;
            }
            for t in &d.textures {
                let views = match t.stage {
                    crate::detail::Stage::Vertex => vs,
                    crate::detail::Stage::Fragment => fs,
                    crate::detail::Stage::Task => ts,
                    crate::detail::Stage::Mesh => ms,
                    _ => continue,
                };
                if let Some(&(_, k)) = views.iter().find(|&&(reg, _)| reg == t.slot) {
                    note_pair(t.handle, k, &mut quick_fit, &mut needed);
                }
            }
        }
        for d in &detail.dispatches {
            if d.textures.is_empty() {
                continue;
            }
            let views = declared_views(fit_decl, programs, &d.program, false);
            if views.is_empty() {
                continue;
            }
            for t in &d.textures {
                if t.stage == crate::detail::Stage::Compute
                    && let Some(&(_, k)) = views.iter().find(|&&(reg, _)| reg == t.slot)
                {
                    note_pair(t.handle, k, &mut quick_fit, &mut needed);
                }
            }
        }
        for (h, k) in needed {
            let Ok((slot, _)) = view.resolve(h) else {
                continue;
            };
            let Some(res) = textures.get(&slot.texture) else {
                continue;
            };
            let Ok(base) = self.store.view(slot.texture, res, &slot.header, stats) else {
                continue;
            };
            if base.desc().kind == k {
                continue;
            }
            if let Ok(t) = self
                .store
                .view_as(slot.texture, res, &slot.header, Some(k), stats)
            {
                static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                if crate::diag("fit") && crate::diag::first(&SHOWN, 300) {
                    eprintln!(
                        "DIAG fit handle {h:#x} {:?} {:?} -> {k:?}",
                        slot.texture,
                        base.desc().kind
                    );
                }
                handles.fits.insert((h, k), t.gpu_resource_id());
                handles.keep.push(t);
            }
        }
    }

    /// The `stale` category: hashes the guest bytes of a texture every frame and prints when they changed, with the
    /// residency that the front end has for it. A change while the texture is not `GuestNewer` is a CPU write that the
    /// front end did not see. It reads the whole texture, so `NXKIT_DIAG_TEX` should narrow it down.
    pub(super) fn stale_diag(
        &self,
        id: TexId,
        rec: &nxkit_nvn::resource::TextureRecord,
        res: &Res,
    ) {
        use std::hash::{Hash, Hasher};
        static SEEN: Mutex<Option<FastMap<u64, u64>>> = Mutex::new(None);
        static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let mut buf = vec![0u8; rec.layout.size as usize];
        let off = rec
            .address
            .get()
            .wrapping_sub(self.guest.address_map().gpu_base());
        if self.guest.read(off, &mut buf).is_err() {
            return;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        buf.hash(&mut h);
        let h = h.finish();
        let mut g = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
        let key = rec.address.get();
        if g.get_or_insert_with(FastMap::default)
            .insert(key, h)
            .is_some_and(|old| old != h)
            && crate::diag::first(&SHOWN, 200)
        {
            eprintln!(
                "DIAG stale {id:?} {:?} {}x{} addr {key:#x} changed, residency {:?} needs upload {} in place {}",
                res.desc.format,
                res.desc.width,
                res.desc.height,
                rec.residency,
                TextureStore::needs_upload(res, rec),
                res.in_place.is_some()
            );
        }
    }

    fn resolve_one(
        &mut self,
        view: &dyn EncodeView,
        handle: u64,
        scale: f32,
        textures: &mut FastMap<TexId, Res>,
        stats: &mut EncodeStats,
    ) -> std::result::Result<(Resolved, (TexId, u64), Texture), Skip> {
        let (slot, tsc) = view.resolve(handle).map_err(|e| {
            let what = format_args!("handle {handle:#x}: {e:?}");
            nxkit_nvn::diag::note(nxkit_nvn::diag::Reason::HandleUnresolved, what);
            crate::tex_skip(what)
        })?;
        let id = slot.texture;
        if let std::collections::hash_map::Entry::Vacant(e) = textures.entry(id) {
            let rec = view.record(id).map_err(|e| {
                let what = format_args!("handle {handle:#x} tex {id:?}: {e:?}");
                nxkit_nvn::diag::note(nxkit_nvn::diag::Reason::HandleUnresolved, what);
                crate::tex_skip(what)
            })?;
            let res = self.store.ensure(rec, scale, Use::default(), stats)?;
            e.insert(res);
        }
        let res = textures.get(&id).ok_or(Skip::Texture)?;
        let tex_view = self.store.view(id, res, &slot.header, stats)?;
        if crate::diag::tracks_handles() || crate::patch::handles_on() {
            crate::diag::note_handle(handle, id);
        }
        trace::trace_handle(view, handle, id, res, &slot.header);
        trace::border_diag(handle, id, res, tsc);
        if crate::diag("bc") && res.desc.format.is_compressed() {
            static SEEN_BC: std::sync::Mutex<Vec<TexId>> = std::sync::Mutex::new(Vec::new());
            if let (Ok(rec), Ok(mut seen)) = (view.record(id), SEEN_BC.lock())
                && !seen.contains(&id)
                && seen.len() < 200
            {
                seen.push(id);
                let map = self.guest.address_map();
                let mut head = vec![0u8; 32.min(rec.layout.size as usize)];
                let read = rec
                    .address
                    .get()
                    .checked_sub(map.gpu_base())
                    .is_some_and(|off| self.guest.read(off, &mut head).is_ok());
                eprintln!(
                    "DIAG bc {id:?} {}x{} {:?} residency {:?} size {} guest_read {read} head {head:02x?}",
                    res.desc.width,
                    res.desc.height,
                    res.desc.format,
                    rec.residency,
                    rec.layout.size
                );
            }
        }
        if crate::diag("hnd") {
            static SEEN: std::sync::Mutex<Vec<(u64, TexId, u64)>> =
                std::sync::Mutex::new(Vec::new());
            let key = (handle, id, 0u64);
            if let Ok(mut seen) = SEEN.lock()
                && !seen.contains(&key)
                && seen.len() < 2000
            {
                seen.push(key);
                let v = tex_view.desc();
                eprintln!(
                    "DIAG hnd {handle} {id:?} backing {}x{} {:?} scaled {} view {}x{} {:?} kind {:?}",
                    res.desc.width,
                    res.desc.height,
                    res.desc.format,
                    res.scaled,
                    v.width,
                    v.height,
                    v.format,
                    v.kind
                );
                if matches!(v.kind, nxkit_metal::TextureKind::Cube) {
                    eprintln!(
                        "DIAG hnd cube {handle} {id:?} swizzle {:?} view {:?} levels {}+{} backing_levels {} identity_view {}",
                        slot.header.view.swizzle,
                        slot.header.view.format,
                        slot.header.view.base_level,
                        slot.header.view.levels,
                        res.desc.mip_levels,
                        tex_view.gpu_resource_id() == res.tex.gpu_resource_id()
                    );
                }
            }
        }
        let sampler = self.bindless.sampler(tsc)?;
        Ok((
            Resolved {
                texture: tex_view.gpu_resource_id(),
                sampler,
                scaled: res.scaled,
            },
            (id, res.generation),
            tex_view,
        ))
    }
}
