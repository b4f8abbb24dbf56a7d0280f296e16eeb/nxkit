//! Format-reinterpretation detection for `Use::format_view`.

use super::*;

fn tic_may_need_format_view(tic: &nxkit_nvn::tic::Tic) -> bool {
    tic.view.format.is_some() || tic.view.stencil
}

/// Marks `Use::format_view` only for attachments, handles, and pool slots that reinterpret pixel format.
pub(super) fn mark_format_views(
    plan: &PassPlan,
    view: &dyn EncodeView,
    detail: &FrameDetail,
    store: &crate::textures::TextureStore,
    uses: &mut FastMap<TexId, Use>,
) {
    if uses.is_empty() {
        return;
    }
    for a in &plan.attachments {
        if a.view.format().is_some()
            && let Some(u) = uses.get_mut(&a.tex)
            && !u.format_view
            && !store.is_format_viewed(a.tex)
            && view.record(a.tex).is_ok_and(|rec| {
                crate::textures::attachment_needs_format_view(rec, a.view.format())
            })
        {
            u.format_view = true;
        }
    }
    let mark_if_needed = |uses: &mut FastMap<TexId, Use>,
                          slot: &nxkit_nvn::descriptors::TextureSlot| {
        if !tic_may_need_format_view(&slot.header) {
            return;
        }
        let Some(u) = uses.get_mut(&slot.texture) else {
            return;
        };
        if u.format_view || store.is_format_viewed(slot.texture) {
            return;
        }
        if view
            .record(slot.texture)
            .is_ok_and(|rec| crate::textures::tic_needs_format_view(rec, &slot.header))
        {
            u.format_view = true;
        }
    };
    let scanned = view.for_each_tex_handle(&mut |_, resolved| {
        if let Some((slot, _)) = resolved {
            mark_if_needed(uses, slot);
        }
    });
    if let Some(pids) = view.pool_ids() {
        for &pid in pids {
            if let Ok(slot) = view.texture_slot(pid) {
                mark_if_needed(uses, slot);
            }
        }
    }
    if !scanned {
        let mut quick = [0u64; 1024];
        let mut prev_ptr = 0usize;
        for d in &detail.draws {
            let ptr = Arc::as_ptr(d) as usize;
            if ptr == prev_ptr || d.textures.is_empty() {
                continue;
            }
            prev_ptr = ptr;
            for t in &d.textures {
                if t.handle == 0 {
                    continue;
                }
                let qslot = ((t.handle.wrapping_mul(0x9e37_79b9_7f4a_7c15)) >> 54) as usize;
                if quick[qslot] == t.handle {
                    continue;
                }
                quick[qslot] = t.handle;
                if let Ok((slot, _)) = view.resolve(t.handle) {
                    mark_if_needed(uses, slot);
                }
            }
        }
        for d in &detail.dispatches {
            for t in &d.textures {
                if t.handle == 0 {
                    continue;
                }
                let qslot = ((t.handle.wrapping_mul(0x9e37_79b9_7f4a_7c15)) >> 54) as usize;
                if quick[qslot] == t.handle {
                    continue;
                }
                quick[qslot] = t.handle;
                if let Ok((slot, _)) = view.resolve(t.handle) {
                    mark_if_needed(uses, slot);
                }
            }
        }
    }
}
