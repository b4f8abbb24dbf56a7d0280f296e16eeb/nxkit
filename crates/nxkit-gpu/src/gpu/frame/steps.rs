//! Steps of the frame encode that stand apart: the write tracking, the uploads and the private mode passes.

use super::*;

/// The levels and layers that the frame wrote, and the last pass that wrote them, for the copy-back.
#[allow(clippy::too_many_arguments)]
fn record_write(
    id: TexId,
    pass_idx: usize,
    kind: PassKind,
    textures: &FastMap<TexId, Res>,
    copyback_on: bool,
    first_write: &mut FastMap<TexId, usize>,
    gpu_wrote: &mut Vec<TexId>,
    dirty: &mut FastMap<TexId, (Dirty, usize)>,
) {
    let memoryless = textures
        .get(&id)
        .is_none_or(|r| r.desc.storage == nxkit_metal::Storage::Memoryless);
    if !memoryless && first_write.insert(id, pass_idx).is_none() {
        gpu_wrote.push(id);
    }
    if !memoryless && copyback_on {
        let e = dirty.entry(id).or_default();
        e.1 = pass_idx;
        if kind != PassKind::Render {
            e.0 = Dirty::All;
        }
    }
}

/// What `Gpu::track_writes` finds: the first pass that writes each texture, the textures that the GPU wrote, and the
/// levels and layers that were written with the last pass to write them.
type Written = (
    FastMap<TexId, usize>,
    Vec<TexId>,
    FastMap<TexId, (Dirty, usize)>,
);

/// What `Gpu::rename_begin` prepares for a frame: rename map, slot buffer, merge runs and indirect snapshots.
type RenameSlot = (
    crate::rename::RenameMap,
    Option<Arc<DataBuffer>>,
    Vec<crate::rename::MergeRun>,
    FastMap<(u64, u32), u64>,
);

impl Gpu {
    /// The storage ranges that the frame reads from a copy of its own (`overlap`, `rename`): the map where the
    /// bindings read, the buffer of the slot, the merge ranges and CPU-written indirect-arg snapshots.
    pub(super) fn rename_begin(
        &self,
        detail: &FrameDetail,
        pools: &Arc<GuestPools>,
        region: usize,
    ) -> RenameSlot {
        if self.overlap {
            let gpu_writes = self.rename.note_rw_writes(detail, &self.programs);
            let b = self.rename.begin_slot(
                region,
                detail.rename.as_ref(),
                self.gmem.learned(),
                &gpu_writes,
            );
            let runs: Vec<crate::rename::MergeRun> = b
                .merges
                .into_iter()
                .filter_map(|(cap, idx, addr, size, slot, copy2)| {
                    let guest = pools.resolve(addr, u64::from(size)).ok()?.real;
                    Some(crate::rename::MergeRun {
                        cap,
                        idx,
                        guest,
                        slot,
                        copy2,
                    })
                })
                .collect();
            (b.map, b.buf, runs, b.indirect_snaps)
        } else {
            (
                crate::rename::RenameMap::new(),
                None,
                Vec::new(),
                FastMap::default(),
            )
        }
    }
    /// A render target that is copied back stays at the native size, and the other attachments of its passes with it.
    pub(in crate::gpu) fn pin_copyback_targets(
        &self,
        plan: &PassPlan,
        view: &dyn EncodeView,
        uses: &mut FastMap<TexId, Use>,
    ) {
        if crate::copyback::enabled() {
            let mut pin: FastSet<TexId> = uses
                .iter()
                .filter(|(id, u)| {
                    u.attachment
                        && view
                            .record(**id)
                            .is_ok_and(|rec| self.copyback.candidate(**id, rec).is_some())
                })
                .map(|(id, _)| *id)
                .collect();
            if !pin.is_empty() {
                let mut co = Vec::new();
                for p in plan.passes.iter().filter(|p| p.kind == PassKind::Render) {
                    let atts = plan.attachments_of(p);
                    if atts.iter().any(|a| pin.contains(&a.tex)) {
                        co.extend(atts.iter().map(|a| a.tex).filter(|t| !pin.contains(t)));
                    }
                }
                for t in co {
                    static SHOWN: std::sync::atomic::AtomicU32 =
                        std::sync::atomic::AtomicU32::new(0);
                    if pin.insert(t)
                        && crate::diag("copyback")
                        && SHOWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 50
                    {
                        eprintln!(
                            "DIAG copyback pins {t:?} at the native size, it shares a pass with a copied-back texture"
                        );
                    }
                }
                for id in pin {
                    if let Some(u) = uses.get_mut(&id) {
                        u.cpu_read = true;
                    }
                }
            }
        }
    }

    /// The first pass that writes each texture, the textures that the GPU wrote and the levels and layers that
    /// the frame wrote (for the copy-back).
    pub(super) fn track_writes(
        frame: &Frame,
        plan: &PassPlan,
        textures: &FastMap<TexId, Res>,
        pass_images: &[crate::images::PassImages],
    ) -> Written {
        let mut first_write: FastMap<TexId, usize> =
            FastMap::with_capacity_and_hasher(textures.len(), Default::default());
        let mut gpu_wrote: Vec<TexId> = Vec::with_capacity(32);
        // The levels and layers that the frame wrote, and the last pass that wrote them, for the copy-back.
        let mut dirty: FastMap<TexId, (Dirty, usize)> = FastMap::default();
        let copyback_on = crate::copyback::enabled();
        for (i, p) in plan.passes.iter().enumerate() {
            if !matches!(
                p.kind,
                PassKind::Render | PassKind::Compute | PassKind::Copy
            ) {
                continue;
            }
            for a in plan.attachments_of(p) {
                if !a.is_untouched() {
                    record_write(
                        a.tex,
                        i,
                        p.kind,
                        textures,
                        copyback_on,
                        &mut first_write,
                        &mut gpu_wrote,
                        &mut dirty,
                    );
                }
            }
            for cmd_idx in p.cmds.clone() {
                match frame.cmds.get(cmd_idx as usize) {
                    Some(Cmd::Dispatch { writes, .. }) => {
                        for &id in frame.list(*writes) {
                            record_write(
                                id,
                                i,
                                p.kind,
                                textures,
                                copyback_on,
                                &mut first_write,
                                &mut gpu_wrote,
                                &mut dirty,
                            );
                        }
                    }
                    Some(Cmd::Copy { dst: Some(id), .. }) => record_write(
                        *id,
                        i,
                        p.kind,
                        textures,
                        copyback_on,
                        &mut first_write,
                        &mut gpu_wrote,
                        &mut dirty,
                    ),
                    Some(Cmd::Downsample { dst, .. }) => record_write(
                        *dst,
                        i,
                        p.kind,
                        textures,
                        copyback_on,
                        &mut first_write,
                        &mut gpu_wrote,
                        &mut dirty,
                    ),
                    _ => {}
                }
            }
            if let Some(extra) = pass_images.get(i) {
                for &id in &extra.writes {
                    record_write(
                        id,
                        i,
                        p.kind,
                        textures,
                        copyback_on,
                        &mut first_write,
                        &mut gpu_wrote,
                        &mut dirty,
                    );
                }
            }
            if p.kind == PassKind::Render && copyback_on {
                for a in plan.attachments_of(p) {
                    if a.is_untouched() {
                        continue;
                    }
                    let Some((d, _)) = dirty.get_mut(&a.tex) else {
                        continue;
                    };
                    let three_d = textures
                        .get(&a.tex)
                        .is_some_and(|r| r.desc.kind == nxkit_metal::TextureKind::D3);
                    if three_d {
                        *d = Dirty::All;
                    } else if a.store == nxkit_nvn::passes::StoreAction::Store {
                        d.add(a.view.level(), a.view.layer());
                    }
                }
            }
        }
        (first_write, gpu_wrote, dirty)
    }

    /// Uploads the textures that the guest changed, scaled or plain, into the first command buffer. Returns the
    /// textures that were deswizzled.
    pub(super) fn upload_textures(
        &mut self,
        view: &dyn EncodeView,
        first: &mut CommandBuffer,
        scratch: &Scratch,
        pools: &Arc<GuestPools>,
        textures: &FastMap<TexId, Res>,
        stats: &mut EncodeStats,
    ) -> Vec<TexId> {
        let mut deswizzled = Vec::new();
        self.transfer.begin_frame();
        let mut zeroer =
            freshzero::Zeroer::new(crate::diag::knob_on(crate::diag::KnobBits::FRESH_ZERO));
        let mut scaled_queued = Vec::new();
        for (id, res) in textures {
            let Ok(rec) = view.record(*id) else { continue };
            if TextureStore::needs_scaled_upload(res, rec) {
                // The guest layout has the native size: a staging texture takes it and a kernel scales it.
                let wait = self.copyback.upload_waits(rec);
                let t_up = Instant::now();
                let r = self
                    .transfer
                    .upload_scaled(first, scratch, pools, rec, res, wait);
                stats.upload_ns += nanos(t_up, Instant::now());
                match r {
                    Ok(()) => scaled_queued.push((*id, res.barrier_id)),
                    Err(why) => {
                        stats.scaled_upload_lost += 1;
                        stats.skip(why);
                    }
                }
                continue;
            }
            if crate::diag("stale")
                && crate::diag::tex_match(
                    res.desc.format,
                    res.desc.width,
                    res.desc.height,
                    res.desc.array_layers,
                )
            {
                self.stale_diag(*id, rec, res);
            }
            if res.in_place.is_some() {
                // The texture is the guest bytes: a CPU write needs no upload, and the record is in sync.
                if rec.residency == nxkit_nvn::resource::Residency::GuestNewer {
                    deswizzled.push(*id);
                }
                continue;
            }
            if !TextureStore::needs_upload(res, rec) {
                if zeroer.zero(&self.ctx, first, res) {
                    self.barriers.seed(res.barrier_id, Stages::FRAGMENT);
                }
                continue;
            }
            let wait = self.copyback.upload_waits(rec);
            let t_up = Instant::now();
            let r = self.transfer.upload(first, scratch, pools, rec, res, wait);
            stats.upload_ns += nanos(t_up, Instant::now());
            static UPLOADS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if crate::diag("upload")
                && crate::diag::tex_filtered()
                && crate::diag::tex_match(
                    res.desc.format,
                    res.desc.width,
                    res.desc.height,
                    res.desc.array_layers,
                )
                && crate::diag::first(&UPLOADS, 200)
            {
                eprintln!(
                    "DIAG upload {id:?} {:?} {}x{} levels {} at {:#x} flags {:#x} packaged {:?} block 2^{} residency {:?} scaled {} linear {}: {:?}",
                    res.desc.format,
                    res.desc.width,
                    res.desc.height,
                    res.desc.mip_levels,
                    rec.address.get(),
                    rec.desc.flags,
                    rec.desc.packaged_block,
                    rec.layout.tile_h,
                    rec.residency,
                    res.scaled,
                    rec.layout.linear,
                    r.as_ref().err()
                );
            }
            match r {
                Ok(()) => {
                    stats.uploads += 1;
                    stats.compute_passes += 1;
                    deswizzled.push(*id);
                    self.barriers
                        .seed(res.barrier_id, Stages::DISPATCH | Stages::BLIT);
                }
                Err(why) => stats.skip(why),
            }
        }

        zeroer.report();
        // The scaled textures that became native keep their contents: the same pass scales them down. Their records
        // stay as they are, since the GPU copy is still the newer one.
        let mut carried = Vec::new();
        for (from, to) in self.store.take_carries() {
            if self.transfer.queue_carry(&from, &to) {
                carried.push(to.barrier_id);
            } else {
                stats.skip(Skip::Transfer);
            }
        }
        if !scaled_queued.is_empty() || !carried.is_empty() {
            let (scaled, lost) = self.transfer.flush_scaled(first);
            let scaled = scaled.min(scaled_queued.len() as u32);
            stats.scaled_uploads += scaled;
            stats.uploads += scaled;
            stats.scaled_upload_lost += lost;
            stats.compute_passes += 1;
            for barrier_id in carried {
                self.barriers
                    .seed(barrier_id, Stages::DISPATCH | Stages::BLIT);
            }
            // The scaling writes the texture with compute stages, like the plain upload. A texture that lost part of
            // its write still changed, so every queued texture gets the seed.
            for (id, barrier_id) in scaled_queued {
                if lost == 0 {
                    deswizzled.push(id);
                }
                self.barriers
                    .seed(barrier_id, Stages::DISPATCH | Stages::BLIT);
            }
        }
        deswizzled
    }
}
