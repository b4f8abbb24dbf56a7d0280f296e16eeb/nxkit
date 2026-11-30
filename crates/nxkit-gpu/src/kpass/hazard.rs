//! Intra-batch RAW/WAR/WAW hazard tracking for `kpass` compute waves.

use nxkit_nvn::resource::TexId;

use crate::bindless::Resolved;
use crate::detail::{DrawDetail, Stage};
use crate::fastmap::FastMap;
use crate::programs::{Bind, BindKind, StageProgram};
use crate::textures::Res;

/// Subresource and texture access summary for one prepared `kpass` pass.
pub(super) struct PassAccess {
    pub(super) att_writes: [(TexId, u32, u32); 4],
    pub(super) att_write_count: usize,
    pub(super) tex_reads: Vec<TexId>,
    pub(super) conservative: bool,
}

fn declared_slot_mask(binds: &[Bind]) -> (u64, bool) {
    let mut mask = 0u64;
    let mut conservative = false;
    for b in binds {
        if b.kind != BindKind::Tex {
            continue;
        }
        if b.ubo.is_some() || b.reg >= 64 {
            conservative = true;
        } else {
            mask |= 1u64 << b.reg;
        }
    }
    (mask, conservative)
}

/// Summarizes subresource attachment writes and sampled texture reads for a single-draw `kpass` pass.
pub(super) fn collect_access(
    d: &DrawDetail,
    vs: &StageProgram,
    fs: &StageProgram,
    handles: &FastMap<u64, Resolved>,
    textures: &FastMap<TexId, Res>,
    writes: ([(TexId, u32, u32); 4], usize),
) -> PassAccess {
    let (vs_mask, vs_cons) = declared_slot_mask(&vs.binds);
    let (fs_mask, fs_cons) = declared_slot_mask(&fs.binds);
    let mut conservative = vs.binds_pool
        || fs.binds_pool
        || vs.writes_memory
        || fs.writes_memory
        || !d.images.is_empty()
        || vs_cons
        || fs_cons;
    let mut tex_reads = Vec::new();
    if !conservative {
        for t in &d.textures {
            if t.handle == 0 || t.slot >= 64 {
                continue;
            }
            let declared = match t.stage {
                Stage::Vertex => (vs_mask & (1u64 << t.slot)) != 0,
                Stage::Fragment => (fs_mask & (1u64 << t.slot)) != 0,
                _ => false,
            };
            if !declared {
                continue;
            }
            match handles.get(&t.handle).and_then(|r| r.tex_id) {
                Some(tid) => {
                    let bid = textures.get(&tid).map_or(tid, |r| r.barrier_id);
                    if !tex_reads.contains(&bid) {
                        tex_reads.push(bid);
                    }
                }
                None => {
                    conservative = true;
                    break;
                }
            }
        }
    }
    PassAccess {
        att_writes: writes.0,
        att_write_count: writes.1,
        tex_reads,
        conservative,
    }
}

/// Active hazards accumulated by dispatches in the current unsynchronized wave.
#[derive(Default)]
pub(super) struct WaveHazards {
    att_writes: Vec<(TexId, u32, u32)>,
    tex_writes: Vec<TexId>,
    tex_reads: Vec<TexId>,
    conservative: bool,
}

impl WaveHazards {
    /// True when `next` has a RAW, WAR, or WAW hazard with any pass in the current wave.
    pub(super) fn needs_barrier(&self, next: &PassAccess) -> bool {
        if self.conservative || next.conservative {
            return true;
        }
        let writes = &next.att_writes[..next.att_write_count];
        for w in writes {
            if self.att_writes.contains(w) || self.tex_reads.contains(&w.0) {
                return true;
            }
        }
        next.tex_reads.iter().any(|r| self.tex_writes.contains(r))
    }

    pub(super) fn reset(&mut self) {
        self.att_writes.clear();
        self.tex_writes.clear();
        self.tex_reads.clear();
        self.conservative = false;
    }

    pub(super) fn record(&mut self, access: &PassAccess) {
        self.conservative |= access.conservative;
        for &w in &access.att_writes[..access.att_write_count] {
            if !self.att_writes.contains(&w) {
                self.att_writes.push(w);
            }
            if !self.tex_writes.contains(&w.0) {
                self.tex_writes.push(w.0);
            }
        }
        for &r in &access.tex_reads {
            if !self.tex_reads.contains(&r) {
                self.tex_reads.push(r);
            }
        }
    }
}
