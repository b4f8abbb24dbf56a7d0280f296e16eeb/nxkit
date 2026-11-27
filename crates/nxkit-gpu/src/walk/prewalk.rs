//! Speculative walking of held submits while another thread waits for the GPU.

use std::sync::Arc;
use std::time::Instant;

use nxkit_nvn::cmdbuf::CommandHandle;
use nxkit_nvn::mem::GuestMem;
use nxkit_nvn::record::ext::Ext;

use super::{SnapKey, State, Walker};
use crate::detail::{DispatchDetail, DrawDetail, FrameDetail, UboDetail};
use crate::fastmap::FastSet;

/// A deferred `UpdateUniform` captured during [`Walker::prewalk`] without mutating guest memory.
pub(super) struct PreUpdate {
    pub(super) draw_idx: usize,
    pub(super) dispatch_idx: usize,
    pub(super) ext: Ext,
}

/// Result of a speculative [`Walker::prewalk`] for one held queue.
pub(super) struct PreWalked {
    handles: Vec<CommandHandle>,
    origin_lower_left: bool,
    in_state: State,
    out_state: State,
    prog_epoch: u64,
    updated_epoch: u64,
    needs_snaps: bool,
    spans: Vec<(u64, u64)>,
    updates: Vec<PreUpdate>,
    unique_ubos: Vec<SnapKey>,
    detail: FrameDetail,
    records: u32,
}

impl PreWalked {
    pub(super) fn overlaps_any(&self, ranges: &[(u64, u64)]) -> bool {
        self.spans
            .iter()
            .any(|(ps, pe)| ranges.iter().any(|(s, e)| s < pe && ps < e))
    }
}

impl Walker {
    pub(super) fn note_prewalk_span(&mut self, start: u64, end: u64) {
        if !self.prewalking {
            return;
        }
        match self.prewalk_spans.last_mut() {
            Some((s, e)) if start <= *e && *s <= end => {
                *s = (*s).min(start);
                *e = (*e).max(end);
            }
            _ => self.prewalk_spans.push((start, end)),
        }
    }
    /// Speculatively walks `handles` for a held submit on `queue` without mutating guest memory or queue state.
    /// Aborts immediately if a recording mutates memory (`UpdateUniform`) or uses transform feedback.
    pub(crate) fn prewalk<M: GuestMem>(
        &mut self,
        mem: &mut M,
        queue: u64,
        handles: &[CommandHandle],
        origin_lower_left: bool,
    ) {
        self.drain_invalidations();
        self.prewalked.remove(&queue);
        if self.feedback.active() {
            return;
        }
        self.snaps.get_mut().clear();
        let in_state = self.queues.get(&queue).cloned().unwrap_or_default();
        let mut st = in_state.clone();
        st.origins[0] = origin_lower_left;
        let saved_out = std::mem::take(&mut self.out);
        let saved_origin = std::mem::replace(&mut self.origin_lower_left, origin_lower_left);
        let records_before = self.counters.records;
        let saved_bypass = std::mem::replace(&mut self.bypass, true);
        self.prewalking = true;
        self.prewalk_aborted = false;
        self.prewalk_needs_snaps.set(false);
        self.prewalk_spans.clear();
        self.prewalk_updates.clear();
        self.prewalk_ubos.borrow_mut().clear();
        for h in handles {
            st.copy_strides = [0; 2];
            self.walk_top(mem, &mut st, h.0);
            if self.prewalk_aborted {
                break;
            }
        }
        let aborted = self.prewalk_aborted;
        self.prewalking = false;
        self.prewalk_aborted = false;
        self.bypass = saved_bypass;
        self.origin_lower_left = saved_origin;
        self.snaps.get_mut().clear();
        let spans = std::mem::take(&mut self.prewalk_spans);
        let updates = std::mem::take(&mut self.prewalk_updates);
        let unique_ubos = std::mem::take(&mut *self.prewalk_ubos.borrow_mut());
        let detail = std::mem::replace(&mut self.out, saved_out);
        let records = (self.counters.records - records_before) as u32;
        self.counters.records = records_before;
        if !aborted {
            self.prewalked.insert(
                queue,
                PreWalked {
                    handles: handles.to_vec(),
                    origin_lower_left,
                    in_state,
                    out_state: st,
                    prog_epoch: self.prog_epoch,
                    updated_epoch: self.updated_epoch,
                    needs_snaps: self.prewalk_needs_snaps.get(),
                    spans,
                    updates,
                    unique_ubos,
                    detail,
                    records,
                },
            );
        }
    }

    /// Consumes a matching speculative walk for `(queue, handles)` if all preconditions still hold.
    pub(super) fn apply_prewalked<M: GuestMem>(
        &mut self,
        mem: &mut M,
        queue: u64,
        handles: &[CommandHandle],
        started: Instant,
    ) -> bool {
        let Some(mut pw) = self.prewalked.remove(&queue) else {
            return false;
        };
        let state_matches = self.queues.get(&queue).map_or_else(
            || pw.in_state == State::default(),
            |cur| *cur == pw.in_state,
        );
        if pw.handles != handles
            || pw.origin_lower_left != self.origin_lower_left
            || pw.prog_epoch != self.prog_epoch
            || self.feedback.active()
            || !state_matches
        {
            return false;
        }
        let mut overlapping = FastSet::default();
        let (mut min_addr, mut max_addr) = (u64::MAX, 0u64);
        if !self.copy_all {
            let mut update_ranges = std::mem::take(&mut self.scratch_ranges);
            update_ranges.clear();
            for upd in &pw.updates {
                let at = upd.ext.word64(0).saturating_add(upd.ext.word64(4));
                let len = usize::from(upd.ext.arg)
                    .min(upd.ext.words().get(6..).map_or(0, |w| w.len() * 4));
                Self::insert_merged(&mut update_ranges, at, at.saturating_add(len as u64), 0);
            }
            let check_existing = pw.needs_snaps || pw.updated_epoch != self.updated_epoch;
            if check_existing || !update_ranges.is_empty() {
                for &(addr, size) in &pw.unique_ubos {
                    if (check_existing && self.is_updated_range(addr, size))
                        || (!update_ranges.is_empty()
                            && Self::ranges_overlap(&update_ranges, addr, size))
                    {
                        overlapping.insert((addr, size));
                        min_addr = min_addr.min(addr);
                        max_addr = max_addr.max(addr);
                    }
                }
            }
            self.scratch_ranges = update_ranges;
        }
        self.snaps.get_mut().clear();
        if !self.copy_all && !self.snap_sbufs && overlapping.is_empty() {
            if !pw.updates.is_empty() {
                let mut bytes = std::mem::take(&mut self.update_bytes);
                for upd in &pw.updates {
                    self.write_update(mem, &upd.ext, &mut bytes);
                }
                self.update_bytes = bytes;
            }
        } else {
            let mut d_idx = 0usize;
            let mut disp_idx = 0usize;
            let mut bytes = std::mem::take(&mut self.update_bytes);
            for upd in &pw.updates {
                while d_idx < upd.draw_idx {
                    self.refresh_draw_ubos(
                        mem,
                        &mut pw.detail.draws[d_idx],
                        &overlapping,
                        min_addr,
                        max_addr,
                    );
                    d_idx += 1;
                }
                while disp_idx < upd.dispatch_idx {
                    self.refresh_dispatch_ubos(
                        mem,
                        &mut pw.detail.dispatches[disp_idx],
                        &overlapping,
                        min_addr,
                        max_addr,
                    );
                    disp_idx += 1;
                }
                self.write_update(mem, &upd.ext, &mut bytes);
            }
            self.update_bytes = bytes;
            while d_idx < pw.detail.draws.len() {
                self.refresh_draw_ubos(
                    mem,
                    &mut pw.detail.draws[d_idx],
                    &overlapping,
                    min_addr,
                    max_addr,
                );
                d_idx += 1;
            }
            while disp_idx < pw.detail.dispatches.len() {
                self.refresh_dispatch_ubos(
                    mem,
                    &mut pw.detail.dispatches[disp_idx],
                    &overlapping,
                    min_addr,
                    max_addr,
                );
                disp_idx += 1;
            }
        }
        let draws_added = pw.detail.draws.len() as u32;
        let dispatches_added = pw.detail.dispatches.len() as u32;
        self.out.append(pw.detail);
        self.queues.insert(queue, pw.out_state);
        let c = &mut self.counters;
        c.submits += 1;
        c.recordings += handles.len() as u32;
        c.records += u64::from(pw.records);
        c.draws += draws_added;
        c.dispatches += dispatches_added;
        let ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        c.ns += ns;
        if self.prof.on() {
            self.prof.report(
                u64::from(pw.records),
                draws_added as usize,
                dispatches_added as usize,
                ns,
            );
        }
        true
    }

    fn refresh_draw_ubos<M: GuestMem>(
        &self,
        mem: &mut M,
        slot: &mut Arc<DrawDetail>,
        overlapping: &FastSet<SnapKey>,
        min_addr: u64,
        max_addr: u64,
    ) {
        let hit_ubo = |u: &UboDetail| {
            self.copy_all
                || (u.address >= min_addr
                    && u.address <= max_addr
                    && overlapping.contains(&(u.address, u.size)))
        };
        let need_u = slot.ubos.iter().any(hit_ubo);
        let need_s = self.snap_sbufs && !slot.sbufs.is_empty();
        if need_u || need_s {
            let draw = Arc::make_mut(slot);
            for u in draw.ubos.iter_mut().filter(|u| need_u && hit_ubo(u)) {
                u.snapshot = self.snapshot(mem, u.address, u.size);
            }
            for b in draw.sbufs.iter_mut().filter(|_| need_s) {
                b.snapshot = self.snapshot(mem, b.address, b.size);
            }
        }
    }

    fn refresh_dispatch_ubos<M: GuestMem>(
        &self,
        mem: &mut M,
        dispatch: &mut DispatchDetail,
        overlapping: &FastSet<SnapKey>,
        min_addr: u64,
        max_addr: u64,
    ) {
        let hits = |u: &UboDetail| {
            self.copy_all
                || (u.address >= min_addr
                    && u.address <= max_addr
                    && overlapping.contains(&(u.address, u.size)))
        };
        if dispatch.ubos.iter().any(hits) {
            for u in &mut dispatch.ubos {
                if hits(u) {
                    u.snapshot = self.snapshot(mem, u.address, u.size);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nxkit_metal::AddressMap;
    use nxkit_nvn::mem::VecMem;
    use nxkit_nvn::record::Record;
    use nxkit_nvn::record::ext::{Ext, ExtCode};

    fn write_records(mem: &mut VecMem, at: u64, recs: &[Record]) {
        let mut pos = at;
        for r in recs {
            let enc = r.encode().unwrap();
            let bytes = enc.as_bytes();
            mem.write(pos, bytes).unwrap();
            pos += bytes.len() as u64;
        }
    }

    #[test]
    fn prewalk_followed_by_submit_matches_direct_submit_bit_for_bit() {
        let map = AddressMap::new(0x1000, 0x2000, 0x100).unwrap();
        let mut w_pre = Walker::new(Default::default(), map);
        let mut w_dir = Walker::new(Default::default(), map);
        let mut mem_pre = VecMem::new(0x1000, 0x100);
        let mut mem_dir = VecMem::new(0x1000, 0x100);
        let clear = Ext::new(ExtCode::ClearColor, 0).u32(0xf);
        let recs = [Record::Ext(clear), Record::Draw, Record::End];
        write_records(&mut mem_pre, 0x1000, &recs);
        write_records(&mut mem_dir, 0x1000, &recs);

        let h = [CommandHandle(0x1000)];
        w_pre.prewalk(&mut mem_pre, 7, &h, true);
        w_pre.submit(&mut mem_pre, 7, &h);
        w_dir.submit(&mut mem_dir, 7, &h);

        let d_pre = w_pre.take();
        let d_dir = w_dir.take();
        assert_eq!(d_pre.draws, d_dir.draws);
        assert_eq!(d_pre.clears, d_dir.clears);
        assert!(w_pre.queues.get(&7) == w_dir.queues.get(&7));
    }

    #[test]
    fn prewalk_defers_update_uniform_without_mutating_guest_memory_and_matches_direct_submit() {
        use nxkit_nvn::backend::{ShaderKey, StageKey};
        use nxkit_nvn::ext::DrawKind;

        let map = AddressMap::new(0x1000, 0x2000, 0x200).unwrap();
        let mut w_pre = Walker::new(Default::default(), map);
        let mut w_dir = Walker::new(Default::default(), map);
        let mut mem_pre = VecMem::new(0x1000, 0x200);
        let mut mem_dir = VecMem::new(0x1000, 0x200);
        let sk = [StageKey {
            index: 0,
            key: Some(ShaderKey([1; 8])),
            code: 0,
            code_len: 0,
        }];
        w_pre.program_set(0x2000, &sk);
        w_dir.program_set(0x2000, &sk);

        let prog = Ext::new(ExtCode::Program, 0).u64(0x2000).u32(0b01);
        let bind = Ext::new(ExtCode::UniformBuffer, 0).u64(0x2180).u64(16);
        let upd1 = Ext::new(ExtCode::UpdateUniform, 4)
            .u64(0x2180)
            .u64(16)
            .u64(0)
            .u32(0xdead_beef);
        let upd2 = Ext::new(ExtCode::UpdateUniform, 4)
            .u64(0x2180)
            .u64(16)
            .u64(0)
            .u32(0xcafe_babe);
        let draw = Ext::new(ExtCode::Draw, DrawKind::Arrays as u16)
            .u32(4)
            .u32(0)
            .u32(3);
        let recs = [
            Record::Ext(prog),
            Record::Ext(bind),
            Record::Ext(upd1),
            Record::Ext(draw),
            Record::Ext(upd2),
            Record::Ext(draw),
            Record::End,
        ];
        write_records(&mut mem_pre, 0x1000, &recs);
        write_records(&mut mem_dir, 0x1000, &recs);

        let h = [CommandHandle(0x1000)];
        w_pre.prewalk(&mut mem_pre, 1, &h, true);
        let mut buf = [0u8; 4];
        mem_pre.read(0x1180, &mut buf).unwrap();
        assert_eq!(buf, [0, 0, 0, 0]);
        assert!(w_pre.prewalked.contains_key(&1));

        w_pre.submit(&mut mem_pre, 1, &h);
        w_dir.submit(&mut mem_dir, 1, &h);
        mem_pre.read(0x1180, &mut buf).unwrap();
        assert_eq!(u32::from_le_bytes(buf), 0xcafe_babe);
        let d_pre = w_pre.take();
        let d_dir = w_dir.take();
        assert_eq!(d_pre.draws, d_dir.draws);
        assert_eq!(
            &d_pre.draws[0].ubos[0].snapshot.as_ref().unwrap()[..4],
            &0xdead_beef_u32.to_le_bytes()
        );
        assert_eq!(
            &d_pre.draws[1].ubos[0].snapshot.as_ref().unwrap()[..4],
            &0xcafe_babe_u32.to_le_bytes()
        );
    }

    #[test]
    fn prewalk_invalidates_on_program_set_and_recording_invalidation() {
        let map = AddressMap::new(0x1000, 0x2000, 0x100).unwrap();
        let mut w = Walker::new(Default::default(), map);
        let mut mem = VecMem::new(0x1000, 0x100);
        write_records(&mut mem, 0x1000, &[Record::Draw, Record::End]);
        let h = [CommandHandle(0x1000)];

        w.prewalk(&mut mem, 2, &h, true);
        assert!(w.prewalked.contains_key(&2));
        w.program_set(0x3000, &[]);
        assert!(!w.prewalked.contains_key(&2));

        w.prewalk(&mut mem, 2, &h, true);
        assert!(w.prewalked.contains_key(&2));
        // Unrelated invalidation outside the recording's span keeps the speculative walk cached.
        w.invalidations().push(0x1080, 0x10c0);
        w.drain_invalidations();
        assert!(w.prewalked.contains_key(&2));
        // Overlapping invalidation evicts the cached walk, falling back cleanly to a direct submit.
        w.invalidations().push(0x1000, 0x1040);
        w.submit(&mut mem, 2, &h);
        assert!(!w.prewalked.contains_key(&2));
        assert_eq!(w.take().draws.len(), 1);
    }

    #[test]
    fn prewalk_works_after_prior_update_uniform_and_refreshes_overlapping_ubos_on_apply() {
        use nxkit_nvn::backend::{ShaderKey, StageKey};
        use nxkit_nvn::ext::DrawKind;

        let map = AddressMap::new(0x1000, 0x2000, 0x200).unwrap();
        let mut w_pre = Walker::new(Default::default(), map);
        let mut w_dir = Walker::new(Default::default(), map);
        let mut mem_pre = VecMem::new(0x1000, 0x200);
        let mut mem_dir = VecMem::new(0x1000, 0x200);
        let sk = [StageKey {
            index: 0,
            key: Some(ShaderKey([1; 8])),
            code: 0,
            code_len: 0,
        }];
        w_pre.program_set(0x2000, &sk);
        w_dir.program_set(0x2000, &sk);

        // Prior UpdateUniform marks GPU 0x2100..0x2104 (host 0x1100..0x1104) in self.updated permanently.
        let upd = Ext::new(ExtCode::UpdateUniform, 4)
            .u64(0x2100)
            .u64(16)
            .u64(0)
            .u32(0x1122_3344);
        write_records(&mut mem_pre, 0x1000, &[Record::Ext(upd), Record::End]);
        write_records(&mut mem_dir, 0x1000, &[Record::Ext(upd), Record::End]);
        w_pre.submit(&mut mem_pre, 1, &[CommandHandle(0x1000)]);
        w_dir.submit(&mut mem_dir, 1, &[CommandHandle(0x1000)]);
        w_pre.take();
        w_dir.take();

        // Second recording binds vertex program, overlapping UBO (slot 0 at 0x2100), and non-overlapping UBO (slot 1 at 0x2140).
        let prog = Ext::new(ExtCode::Program, 0).u64(0x2000).u32(0b01);
        let bind0 = Ext::new(ExtCode::UniformBuffer, 0).u64(0x2100).u64(16);
        let bind1 = Ext::new(ExtCode::UniformBuffer, 1).u64(0x2140).u64(16);
        let draw = Ext::new(ExtCode::Draw, DrawKind::Arrays as u16)
            .u32(4)
            .u32(0)
            .u32(3);
        let recs = [
            Record::Ext(prog),
            Record::Ext(bind0),
            Record::Ext(bind1),
            Record::Ext(draw),
            Record::End,
        ];
        write_records(&mut mem_pre, 0x1060, &recs);
        write_records(&mut mem_dir, 0x1060, &recs);
        let h = [CommandHandle(0x1060)];

        w_pre.prewalk(&mut mem_pre, 1, &h, true);
        assert!(w_pre.prewalked.contains_key(&1));

        // Mutate overlapping UBO in guest memory before CPU signals release / submit runs.
        mem_pre
            .write(0x1100, &0xaabb_ccdd_u32.to_le_bytes())
            .unwrap();
        mem_dir
            .write(0x1100, &0xaabb_ccdd_u32.to_le_bytes())
            .unwrap();

        w_pre.submit(&mut mem_pre, 1, &h);
        w_dir.submit(&mut mem_dir, 1, &h);
        let d_pre = w_pre.take();
        let d_dir = w_dir.take();
        assert_eq!(d_pre.draws, d_dir.draws);
        let snap = d_pre.draws[0].ubos[0].snapshot.as_ref().unwrap();
        assert_eq!(&snap[..4], &0xaabb_ccdd_u32.to_le_bytes());
        assert!(d_pre.draws[0].ubos[1].snapshot.is_none());
    }

    #[test]
    fn prewalk_disjoint_update_uniform_takes_fast_path_and_matches_direct_submit() {
        use nxkit_nvn::backend::{ShaderKey, StageKey};
        use nxkit_nvn::ext::DrawKind;

        let map = AddressMap::new(0x1000, 0x2000, 0x200).unwrap();
        let mut w_pre = Walker::new(Default::default(), map);
        let mut w_dir = Walker::new(Default::default(), map);
        let mut mem_pre = VecMem::new(0x1000, 0x200);
        let mut mem_dir = VecMem::new(0x1000, 0x200);
        let sk = [StageKey {
            index: 0,
            key: Some(ShaderKey([1; 8])),
            code: 0,
            code_len: 0,
        }];
        w_pre.program_set(0x2000, &sk);
        w_dir.program_set(0x2000, &sk);

        let prog = Ext::new(ExtCode::Program, 0).u64(0x2000).u32(0b01);
        let bind = Ext::new(ExtCode::UniformBuffer, 0).u64(0x2140).u64(16);
        let upd = Ext::new(ExtCode::UpdateUniform, 4)
            .u64(0x2180)
            .u64(16)
            .u64(0)
            .u32(0x1234_5678);
        let draw = Ext::new(ExtCode::Draw, DrawKind::Arrays as u16)
            .u32(4)
            .u32(0)
            .u32(3);
        let recs = [
            Record::Ext(prog),
            Record::Ext(bind),
            Record::Ext(upd),
            Record::Ext(draw),
            Record::End,
        ];
        write_records(&mut mem_pre, 0x1000, &recs);
        write_records(&mut mem_dir, 0x1000, &recs);

        let h = [CommandHandle(0x1000)];
        w_pre.prewalk(&mut mem_pre, 1, &h, true);
        let pw = w_pre.prewalked.get(&1).unwrap();
        assert!(!pw.needs_snaps);
        assert_eq!(pw.unique_ubos, vec![(0x2140, 16)]);
        assert_eq!(pw.updates.len(), 1);

        w_pre.submit(&mut mem_pre, 1, &h);
        w_dir.submit(&mut mem_dir, 1, &h);
        let mut buf = [0u8; 4];
        mem_pre.read(0x1180, &mut buf).unwrap();
        assert_eq!(u32::from_le_bytes(buf), 0x1234_5678);
        let d_pre = w_pre.take();
        let d_dir = w_dir.take();
        assert_eq!(d_pre.draws, d_dir.draws);
        assert!(d_pre.draws[0].ubos[0].snapshot.is_none());
    }

    #[test]
    fn insert_merged_and_ranges_overlap_coalesce_alternating_writes() {
        let mut ranges = Vec::new();
        Walker::insert_merged(&mut ranges, 0x2000, 0x2010, 512);
        Walker::insert_merged(&mut ranges, 0x4000, 0x4010, 512);
        Walker::insert_merged(&mut ranges, 0x2010, 0x2020, 512);
        Walker::insert_merged(&mut ranges, 0x4010, 0x4020, 512);
        Walker::insert_merged(&mut ranges, 0x2008, 0x2030, 512);
        assert_eq!(ranges, vec![(0x2000, 0x2030), (0x4000, 0x4020)]);
        assert!(!Walker::ranges_overlap(&ranges, 0x2030, 16));
        assert!(Walker::ranges_overlap(&ranges, 0x2028, 16));
        assert!(Walker::ranges_overlap(&ranges, 0x3ff0, 32));
        assert!(!Walker::ranges_overlap(&ranges, 0x5000, 64));
    }
}
