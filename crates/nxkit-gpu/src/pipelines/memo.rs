//! Per-thread pipeline and depth-stencil lookup memos to avoid shared lock contention on hot draws.

use std::cell::RefCell;
use std::sync::Arc;

use super::*;

pub(super) const DEPTH_SLOTS: usize = 16;
const LAST_SLOTS: usize = 128;
const MESH_LAST_SLOTS: usize = 16;

fn fast_str_hash(s: &str) -> u64 {
    let b = s.as_bytes();
    if b.len() >= 8 {
        let head = u64::from_ne_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        let n = b.len();
        let tail = u64::from_ne_bytes([
            b[n - 8],
            b[n - 7],
            b[n - 6],
            b[n - 5],
            b[n - 4],
            b[n - 3],
            b[n - 2],
            b[n - 1],
        ]);
        return head.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ tail.rotate_left(23) ^ (n as u64);
    }
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &byte in b {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn arc_str_eq(a: &Arc<str>, b: &Arc<str>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

fn opt_arc_str_eq(a: &Option<Arc<str>>, b: &Option<Arc<str>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => arc_str_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

fn program_ref_eq(a: &ProgramRef, b: &ProgramRef) -> bool {
    arc_str_eq(&a.vertex, &b.vertex)
        && opt_arc_str_eq(&a.fragment, &b.fragment)
        && opt_arc_str_eq(&a.task, &b.task)
        && opt_arc_str_eq(&a.mesh, &b.mesh)
        && opt_arc_str_eq(&a.geometry, &b.geometry)
}

pub(super) struct Last {
    owner: u64,
    icb: bool,
    zero_to_one: bool,
    topology: u32,
    alpha_to_coverage: bool,
    discard: bool,
    program: ProgramRef,
    targets: Targets,
    blend: [BlendDetail; 8],
    write_masks: [u8; 8],
    pull: bool,
    swaps: (u32, u32),
    attributes: Vec<AttributeDetail>,
    streams: Vec<(u32, u32, u32)>,
    pipeline: RenderPipeline,
    key: u64,
}

impl Last {
    fn matches(
        &self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        icb: bool,
        zero_to_one: bool,
        swaps: (u32, u32),
    ) -> bool {
        self.owner == owner
            && self.swaps == swaps
            && self.icb == icb
            && self.zero_to_one == zero_to_one
            && self.topology == d.topology
            && self.alpha_to_coverage == d.raster.alpha_to_coverage
            && self.discard == d.raster.discard
            && self.write_masks == d.write_masks
            && self.blend == d.blend
            && program_ref_eq(&self.program, &d.program)
            && self.targets == *targets
            && (self.pull
                || self.attributes == d.attributes
                    && self.streams.len() == d.streams.len()
                    && self
                        .streams
                        .iter()
                        .zip(&d.streams)
                        .all(|(m, s)| *m == (s.index, s.stride, s.divisor)))
    }

    #[allow(clippy::too_many_arguments)]
    fn assign(
        &mut self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        icb: bool,
        zero_to_one: bool,
        pull: bool,
        swaps: (u32, u32),
        pipeline: RenderPipeline,
        key: u64,
    ) {
        self.owner = owner;
        self.icb = icb;
        self.zero_to_one = zero_to_one;
        self.topology = d.topology;
        self.alpha_to_coverage = d.raster.alpha_to_coverage;
        self.discard = d.raster.discard;
        self.program = d.program.clone();
        self.targets.colors.clone_from(&targets.colors);
        self.targets.samples = targets.samples;
        self.blend = d.blend;
        self.write_masks = d.write_masks;
        self.pull = pull;
        self.swaps = swaps;
        if pull {
            self.attributes.clear();
            self.streams.clear();
        } else {
            self.attributes.clone_from(&d.attributes);
            self.streams.clear();
            self.streams
                .extend(d.streams.iter().map(|s| (s.index, s.stride, s.divisor)));
        }
        self.pipeline = pipeline;
        self.key = key;
    }
}

fn cache_slot(d: &DrawDetail, targets: &Targets) -> usize {
    let vp = fast_str_hash(&d.program.vertex);
    let fp = d.program.fragment.as_deref().map_or(0, fast_str_hash);
    let mut h = vp.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ fp.rotate_left(17).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= u64::from(d.topology)
        ^ (u64::from(d.raster.alpha_to_coverage) << 8)
        ^ (u64::from(d.raster.discard) << 9)
        ^ u64::from_le_bytes(d.write_masks)
        ^ ((targets.colors.len() as u64) << 12);
    h ^= h >> 30;
    (h as usize) & (LAST_SLOTS - 1)
}

pub(super) struct LastCache {
    slots: [Option<Last>; LAST_SLOTS],
    stamps: [u64; LAST_SLOTS],
    clock: u64,
    last_hit: usize,
}

impl Default for LastCache {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
            stamps: [0; LAST_SLOTS],
            clock: 0,
            last_hit: 0,
        }
    }
}

impl LastCache {
    pub(super) fn lookup(
        &mut self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        icb: bool,
        zero_to_one: bool,
        swaps: (u32, u32),
    ) -> Option<(RenderPipeline, u64)> {
        let mru = self.last_hit;
        if let Some(m) = self.slots[mru]
            .as_ref()
            .filter(|m| m.matches(owner, d, targets, icb, zero_to_one, swaps))
        {
            self.clock = self.clock.wrapping_add(1);
            self.stamps[mru] = self.clock;
            return Some((m.pipeline.clone(), m.key));
        }
        let a = cache_slot(d, targets);
        for pos in [a, a ^ 1] {
            if let Some(m) = self.slots[pos]
                .as_ref()
                .filter(|m| m.matches(owner, d, targets, icb, zero_to_one, swaps))
            {
                self.clock = self.clock.wrapping_add(1);
                self.stamps[pos] = self.clock;
                self.last_hit = pos;
                return Some((m.pipeline.clone(), m.key));
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record(
        &mut self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        icb: bool,
        zero_to_one: bool,
        pull: bool,
        swaps: (u32, u32),
        pipeline: RenderPipeline,
        key: u64,
    ) {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        let a = cache_slot(d, targets);
        let b = a ^ 1;
        let victim = if self.slots[a].is_none() {
            a
        } else if self.slots[b].is_none() || self.stamps[b] <= self.stamps[a] {
            b
        } else {
            a
        };
        self.stamps[victim] = stamp;
        self.last_hit = victim;
        if let Some(entry) = &mut self.slots[victim] {
            entry.assign(
                owner,
                d,
                targets,
                icb,
                zero_to_one,
                pull,
                swaps,
                pipeline,
                key,
            );
        } else {
            self.slots[victim] = Some(Last {
                owner,
                icb,
                zero_to_one,
                topology: d.topology,
                alpha_to_coverage: d.raster.alpha_to_coverage,
                discard: d.raster.discard,
                program: d.program.clone(),
                targets: targets.clone(),
                blend: d.blend,
                write_masks: d.write_masks,
                pull,
                swaps,
                attributes: if pull {
                    Vec::new()
                } else {
                    d.attributes.clone()
                },
                streams: if pull {
                    Vec::new()
                } else {
                    d.streams
                        .iter()
                        .map(|s| (s.index, s.stride, s.divisor))
                        .collect()
                },
                pipeline,
                key,
            });
        }
    }
}

pub(super) struct MeshLast {
    owner: u64,
    zero_to_one: bool,
    alpha_to_coverage: bool,
    task: Option<Arc<str>>,
    mesh: Option<Arc<str>>,
    fragment: Option<Arc<str>>,
    targets: Targets,
    blend: [BlendDetail; 8],
    write_masks: [u8; 8],
    swaps: (u32, u32, u32),
    pipeline: RenderPipeline,
    key: u64,
}

impl MeshLast {
    fn matches(
        &self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        zero_to_one: bool,
        swaps: (u32, u32, u32),
    ) -> bool {
        self.owner == owner
            && self.swaps == swaps
            && self.zero_to_one == zero_to_one
            && self.alpha_to_coverage == d.raster.alpha_to_coverage
            && self.write_masks == d.write_masks
            && self.blend == d.blend
            && opt_arc_str_eq(&self.task, &d.program.task)
            && opt_arc_str_eq(&self.mesh, &d.program.mesh)
            && opt_arc_str_eq(&self.fragment, &d.program.fragment)
            && self.targets == *targets
    }

    #[allow(clippy::too_many_arguments)]
    fn assign(
        &mut self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        zero_to_one: bool,
        swaps: (u32, u32, u32),
        pipeline: RenderPipeline,
        key: u64,
    ) {
        self.owner = owner;
        self.zero_to_one = zero_to_one;
        self.alpha_to_coverage = d.raster.alpha_to_coverage;
        self.task = d.program.task.clone();
        self.mesh = d.program.mesh.clone();
        self.fragment = d.program.fragment.clone();
        self.targets.colors.clone_from(&targets.colors);
        self.targets.samples = targets.samples;
        self.blend = d.blend;
        self.write_masks = d.write_masks;
        self.swaps = swaps;
        self.pipeline = pipeline;
        self.key = key;
    }
}

fn mesh_cache_slot(d: &DrawDetail, targets: &Targets) -> usize {
    let tp = d.program.task.as_deref().map_or(0, fast_str_hash);
    let mp = d.program.mesh.as_deref().map_or(0, fast_str_hash);
    let fp = d.program.fragment.as_deref().map_or(0, fast_str_hash);
    let mut h = tp.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ mp.rotate_left(13).wrapping_mul(0xbf58_476d_1ce4_e5b9)
        ^ fp.rotate_left(29).wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^= (u64::from(d.raster.alpha_to_coverage) << 8)
        ^ u64::from_le_bytes(d.write_masks)
        ^ ((targets.colors.len() as u64) << 12);
    h ^= h >> 30;
    (h as usize) & (MESH_LAST_SLOTS - 1)
}

pub(super) struct MeshLastCache {
    slots: [Option<MeshLast>; MESH_LAST_SLOTS],
    stamps: [u64; MESH_LAST_SLOTS],
    clock: u64,
    last_hit: usize,
}

impl Default for MeshLastCache {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
            stamps: [0; MESH_LAST_SLOTS],
            clock: 0,
            last_hit: 0,
        }
    }
}

impl MeshLastCache {
    pub(super) fn lookup(
        &mut self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        zero_to_one: bool,
        swaps: (u32, u32, u32),
    ) -> Option<(RenderPipeline, u64)> {
        let mru = self.last_hit;
        if let Some(m) = self.slots[mru]
            .as_ref()
            .filter(|m| m.matches(owner, d, targets, zero_to_one, swaps))
        {
            self.clock = self.clock.wrapping_add(1);
            self.stamps[mru] = self.clock;
            return Some((m.pipeline.clone(), m.key));
        }
        let a = mesh_cache_slot(d, targets);
        for pos in [a, a ^ 1] {
            if let Some(m) = self.slots[pos]
                .as_ref()
                .filter(|m| m.matches(owner, d, targets, zero_to_one, swaps))
            {
                self.clock = self.clock.wrapping_add(1);
                self.stamps[pos] = self.clock;
                self.last_hit = pos;
                return Some((m.pipeline.clone(), m.key));
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record(
        &mut self,
        owner: u64,
        d: &DrawDetail,
        targets: &Targets,
        zero_to_one: bool,
        swaps: (u32, u32, u32),
        pipeline: RenderPipeline,
        key: u64,
    ) {
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        let a = mesh_cache_slot(d, targets);
        let b = a ^ 1;
        let victim = if self.slots[a].is_none() {
            a
        } else if self.slots[b].is_none() || self.stamps[b] <= self.stamps[a] {
            b
        } else {
            a
        };
        self.stamps[victim] = stamp;
        self.last_hit = victim;
        if let Some(entry) = &mut self.slots[victim] {
            entry.assign(owner, d, targets, zero_to_one, swaps, pipeline, key);
        } else {
            self.slots[victim] = Some(MeshLast {
                owner,
                zero_to_one,
                alpha_to_coverage: d.raster.alpha_to_coverage,
                task: d.program.task.clone(),
                mesh: d.program.mesh.clone(),
                fragment: d.program.fragment.clone(),
                targets: targets.clone(),
                blend: d.blend,
                write_masks: d.write_masks,
                swaps,
                pipeline,
                key,
            });
        }
    }
}

#[derive(Default)]
pub(super) struct DepthCache {
    pub(super) owner: u64,
    pub(super) entries: Vec<(DepthStencilDesc, DepthStencilState)>,
    pub(super) next: usize,
    pub(super) last_hit: usize,
}

impl DepthCache {
    pub(super) fn get(&mut self, owner: u64, d: &DepthStencilDesc) -> Option<DepthStencilState> {
        if self.owner != owner {
            return None;
        }
        if let Some((k, s)) = self.entries.get(self.last_hit)
            && k == d
        {
            return Some(s.clone());
        }
        for (idx, (k, s)) in self.entries.iter().enumerate() {
            if k == d {
                self.last_hit = idx;
                return Some(s.clone());
            }
        }
        None
    }

    pub(super) fn put(&mut self, owner: u64, d: DepthStencilDesc, state: DepthStencilState) {
        if self.owner != owner {
            self.entries.clear();
            self.owner = owner;
            self.next = 0;
            self.last_hit = 0;
        }
        if self.entries.len() < DEPTH_SLOTS {
            self.last_hit = self.entries.len();
            self.entries.push((d, state));
        } else {
            let idx = self.next % DEPTH_SLOTS;
            self.entries[idx] = (d, state);
            self.next = (idx + 1) % DEPTH_SLOTS;
            self.last_hit = idx;
        }
    }
}

thread_local! {
    pub(super) static LAST_PIPELINE: RefCell<LastCache> = RefCell::new(LastCache::default());
    pub(super) static LAST_MESH_PIPELINE: RefCell<MeshLastCache> = RefCell::new(MeshLastCache::default());
    pub(super) static LAST_DEPTH: RefCell<DepthCache> = RefCell::new(DepthCache::default());
}
