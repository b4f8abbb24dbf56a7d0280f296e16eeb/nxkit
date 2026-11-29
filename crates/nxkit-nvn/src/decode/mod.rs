//! Reads a recording from command memory and gives its summary.
//!
//! A [`Summary`] is the effect stream of one recording: the [`Cmd`](crate::frame::Cmd) values that the pass analysis reads.
//! It also says which state the recording takes from its caller ([`Needs`]), which state it leaves behind ([`Delta`]),
//! and which addresses and handles it resolved ([`Ref`]). The cache in [`crate::cache`] keeps summaries per handle.
//!
//! A call record plays another recording. The child summary is made with the state that the caller has at that point.
//! The effects of the child go into the stream of the caller. State that the child sets stays set for the caller.

pub mod cache;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::cache::{BuilderScratch, DecodeScratch, RecCache};
use crate::descriptors::Descriptors;
use crate::error::{NvnError, Result};
use crate::ext::FIRST_EXT_OP;
use crate::frame::CmdStream;
use crate::mem::GuestMem;
use crate::record::{
    OP_CALL, OP_DISPATCH, OP_DRAW, OP_END, OP_JUMP, OP_SCISSOR, OP_STATE, OP_TEXTURE, state_of,
};
use crate::resource::{ResourceTable, TexId};
use crate::space::GpuAddr;

use build::{Builder, StateUndo, delta_slots};
use state::{Sets, Slots, bound};

mod build;
mod ext;
mod scan;
mod state;

pub use scan::{queue_marks, queue_marks_at, queue_marks_cached};
pub use state::{Delta, Key, MAX_BINDINGS, Needs, State};

/// The deepest nesting of calls.
pub const MAX_CALL_DEPTH: u32 = 8;
const MAX_RECORDS: u32 = 1 << 20;

/// The recording changes attachments.
pub const BLOCK_TARGETS: u8 = 1;
/// The recording clears or discards.
pub const BLOCK_CLEAR: u8 = 2;
/// The recording dispatches compute.
pub const BLOCK_COMPUTE: u8 = 4;
/// The recording copies or resolves.
pub const BLOCK_COPY: u8 = 8;
/// The recording has a barrier, a fence, a present or a CPU read.
pub const BLOCK_SYNC: u8 = 16;

/// A resolution that a summary depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ref {
    /// A GPU address and the texture that starts there.
    Addr(u64, Option<TexId>),
    /// A texture handle and the texture it names.
    Handle(u64, Option<TexId>),
    /// The host address of a handle that a deferred bind reads, and the raw value it held.
    Deferred(u64, u64),
}

/// The result of one recording under one inherited state.
#[derive(Debug)]
pub struct Summary {
    /// The effects, including those of the recordings that it calls.
    pub stream: CmdStream,
    /// The state that the recording takes from its caller.
    pub needs: Needs,
    pub(crate) key: Key,
    /// [`Key::hash_of`] of the key.
    pub(crate) key_hash: u64,
    pub(crate) delta: Delta,
    /// The resolutions that the summary depends on.
    pub refs: Vec<Ref>,
    /// The handles of the recordings that it calls.
    pub children: Vec<u64>,
    /// The memory that the records of this recording occupy, not those of its children.
    pub spans: Vec<Range<u64>>,
    /// The kinds of commands that keep it from becoming an indirect command buffer. Zero means it can.
    pub blockers: u8,
    /// The number of draws, including those of its children.
    pub draws: u32,
    /// The number of addresses and handles that named no texture.
    pub unresolved: u32,
    /// How often the cache gave this summary.
    pub hits: u32,
    /// The `(texture table, descriptor pools)` epochs at which `refs` last held. See [`RecCache::find`].
    pub(crate) checked: (u64, u64),
    /// The deferred binds among `refs`. They read guest memory, so a hit reads them again every time.
    pub(crate) deferred: Vec<Ref>,
}

/// What the decoder reads.
pub struct Ctx<'a, M: GuestMem> {
    /// The guest memory.
    pub mem: &'a M,
    /// The textures.
    pub table: &'a ResourceTable,
    /// The descriptor pools.
    pub desc: &'a Descriptors,
}

/// The GPU address of `NXKIT_WATCH_ADDR` (hex, `0x` optional): the decoder prints the texture that each record word at
/// that address resolves to. Diagnostics only.
fn watch_addr() -> Option<u64> {
    crate::settings::live().watch_addr
}

/// The bit where a record word keeps the texture id above the GPU address. Texture storage ends below 2^40.
pub(super) const TAG_SHIFT: u32 = 40;

/// The record word of a texture: its GPU address, and above it the texture id plus one. Textures can share storage
/// (BotW makes a 854x480 and a 1920x1080 texture at one address), so the address alone does not name one texture.
/// An id that does not fit leaves the word untagged.
pub fn tag_address(addr: u64, id: TexId) -> u64 {
    match u64::from(id.0).checked_add(1) {
        Some(tag) if tag < 1 << (64 - TAG_SHIFT) && addr < 1 << TAG_SHIFT => {
            addr | tag << TAG_SHIFT
        }
        _ => addr,
    }
}

/// The GPU address of a record word of a texture: the word without the id tag above it.
pub fn untag_address(word: u64) -> u64 {
    word & ((1 << TAG_SHIFT) - 1)
}

/// The texture of a record word. A tagged word names its texture while that texture lives at the address. Otherwise
/// the newest texture at the address wins.
pub fn texture_at(table: &ResourceTable, word: u64) -> Option<TexId> {
    let addr = word & ((1 << TAG_SHIFT) - 1);
    let tag = word >> TAG_SHIFT;
    if tag != 0 {
        let id = TexId((tag - 1) as u32);
        if table.get(id).is_ok_and(|r| r.address.get() == addr) {
            return Some(id);
        }
    }
    table.at_address(GpuAddr::new(addr).ok()?).last()
}

/// The texture of a handle.
pub fn texture_of(desc: &Descriptors, handle: u64) -> Option<TexId> {
    desc.resolve(handle).ok().map(|(slot, _)| slot.texture)
}

impl Ref {
    /// True when the resolution is still the same.
    pub fn holds(&self, table: &ResourceTable, desc: &Descriptors, mem: &impl GuestMem) -> bool {
        match *self {
            Self::Addr(a, t) => texture_at(table, a) == t,
            Self::Handle(h, t) => texture_of(desc, h) == t,
            Self::Deferred(at, raw) => {
                let mut b = [0u8; 8];
                mem.read(at, &mut b).is_ok() && u64::from_le_bytes(b) == raw
            }
        }
    }
}

/// Gives the summary of a recording under an inherited state. The cache answers when it can.
/// The result is the index of the summary in the entries of the handle.
pub fn summary<M: GuestMem>(
    cache: &mut RecCache,
    cx: &Ctx<M>,
    handle: u64,
    inherited: &State,
    depth: u32,
) -> Result<usize> {
    let mut scratch_state = inherited.clone();
    summary_in_place(cache, cx, handle, &mut scratch_state, depth)
}

/// Like [`summary`], taking a mutable [`State`] whose value is temporarily mutated with an undo log on cache miss
/// and guaranteed to be restored before returning, avoiding cloning the ~2 KiB [`State`] across nested calls.
pub(crate) fn summary_in_place<M: GuestMem>(
    cache: &mut RecCache,
    cx: &Ctx<M>,
    handle: u64,
    inherited: &mut State,
    depth: u32,
) -> Result<usize> {
    summary_in_place_cancel(cache, cx, handle, inherited, depth, None)?
        .ok_or(NvnError::BadRecord("cancelled"))
}

pub(crate) fn summary_in_place_cancel<M: GuestMem>(
    cache: &mut RecCache,
    cx: &Ctx<M>,
    handle: u64,
    inherited: &mut State,
    depth: u32,
    cancel: Option<&AtomicU32>,
) -> Result<Option<usize>> {
    if depth == 0 && cancel.is_some_and(|c| c.load(Ordering::Relaxed) != 0) {
        return Ok(None);
    }
    let clock = crate::prof::Clock::start();
    let found = cache.find(handle, inherited, cx.table, cx.desc, cx.mem);
    let p = &mut cache.prof;
    p.ns_find += clock.ns();
    p.lookups += 1;
    p.depth_sum += u64::from(depth);
    p.depth_max = p.depth_max.max(depth);
    if let Some(i) = found {
        p.hits += 1;
        return Ok(Some(i));
    }
    decode_miss(cache, cx, handle, inherited, depth, cancel)
}

fn decode_miss<M: GuestMem>(
    cache: &mut RecCache,
    cx: &Ctx<M>,
    handle: u64,
    inherited: &mut State,
    depth: u32,
    cancel: Option<&AtomicU32>,
) -> Result<Option<usize>> {
    if depth == 0 && cancel.is_some_and(|c| c.load(Ordering::Relaxed) != 0) {
        return Ok(None);
    }
    cache.prof.misses += 1;
    cache.stats.misses += 1;
    let clock = crate::prof::Clock::start();
    let Some(mut s) = decode(cache, cx, handle, inherited, depth, cancel)? else {
        return Ok(None);
    };
    if depth == 0 {
        cache.prof.ns_miss += clock.ns();
    }
    s.checked = (cx.table.epoch(), cx.desc.epoch());
    cache.stats.unresolved += u64::from(s.unresolved);
    crate::diag::note_n(
        crate::diag::Reason::DecodeUnresolved,
        u64::from(s.unresolved),
    );
    Ok(Some(cache.insert(handle, s)))
}

fn note_decode_error(handle: u64, from: u64, pos: u64, spans: &[Range<u64>], e: &NvnError) {
    crate::diag::note(
        crate::diag::Reason::DecodeBadRecord,
        format_args!("recording {handle:#x} record at {pos:#x}: {e}"),
    );
    static SHOWN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if crate::diag::on("decode") && crate::diag::first(&SHOWN, 50) {
        eprintln!(
            "DIAG decode fail handle {handle:#x} from {from:#x} pos {pos:#x} spans {spans:x?}: {e}"
        );
    }
}

#[inline]
fn raw_u64_0(body: &[u8]) -> Result<u64> {
    body.get(..8)
        .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
        .ok_or(NvnError::BadRecord("payload is too short"))
}

fn recycle_builder(mut b: Builder<'_>, pool: &mut Vec<BuilderScratch>) {
    b.undo.restore(b.st);
    b.scratch.clear();
    pool.push(BuilderScratch {
        undo_tex: std::mem::take(&mut b.undo.tex),
        undo_img: std::mem::take(&mut b.undo.img),
        scratch: std::mem::take(&mut b.scratch),
    });
}

fn decode<M: GuestMem>(
    cache: &mut RecCache,
    cx: &Ctx<M>,
    handle: u64,
    inherited: &mut State,
    depth: u32,
    cancel: Option<&AtomicU32>,
) -> Result<Option<Summary>> {
    if depth > MAX_CALL_DEPTH {
        return Err(NvnError::BadRecord("calls are nested too deep"));
    }
    let prof_on = crate::prof::on();
    let handle_gen = cache.scratch.next_handle_gen();
    let bs = cache.scratch.builder_pool.pop().unwrap_or_default();
    let mut b = Builder {
        st: inherited,
        undo: StateUndo {
            tex: bs.undo_tex,
            img: bs.undo_img,
            ..Default::default()
        },
        needs: Needs::default(),
        sets: Sets::default(),
        stream: CmdStream::new(),
        refs: Vec::new(),
        children: Vec::new(),
        blockers: 0,
        draws: 0,
        unresolved: 0,
        tex_list: None,
        img_list: None,
        scratch: bs.scratch,
        own_refs: false,
        ns_apply: 0,
        ns_splice: 0,
        records: 0,
        handle_gen,
        last_addr: (0, None),
        has_deferred: false,
    };
    let mut spans = Vec::new();
    let (mut pos, mut from) = (handle, handle);
    for _ in 0..MAX_RECORDS {
        let clock = prof_on.then(std::time::Instant::now);
        b.records += 1;
        let (op, arg, size) = match cache.scratch.readers[depth as usize].header(cx.mem, pos) {
            Ok(v) => v,
            Err(e) => {
                note_decode_error(handle, from, pos, &spans, &e);
                return Err(e);
            }
        };
        let next = pos + u64::from(size);
        if op >= FIRST_EXT_OP {
            let (code, used) = match ext::ext_code_affects_summary(op, arg) {
                Some(v) => v,
                None => {
                    let e = NvnError::BadRecord("unknown operation");
                    note_decode_error(handle, from, pos, &spans, &e);
                    return Err(e);
                }
            };
            if !used {
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
                pos = next;
                continue;
            }
            let body = match cache.scratch.readers[depth as usize].payload(cx.mem, pos, size) {
                Ok(v) => v,
                Err(e) => {
                    note_decode_error(handle, from, pos, &spans, &e);
                    return Err(e);
                }
            };
            b.apply_ext_raw(cx, &mut cache.scratch.handle_cache, code, arg, body);
            if let Some(c) = clock {
                b.ns_apply += c.elapsed().as_nanos() as u64;
            }
            pos = next;
            continue;
        }
        match op {
            OP_END => {
                spans.push(from..next);
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
                let (ns_apply, ns_splice, records) = (b.ns_apply, b.ns_splice, b.records);
                let finish_start = prof_on.then(std::time::Instant::now);
                let s = finish(b, &mut cache.scratch, spans);
                let p = &mut cache.prof;
                (p.ns_apply, p.ns_splice, p.records) = (
                    p.ns_apply + ns_apply,
                    p.ns_splice + ns_splice,
                    p.records + records,
                );
                if let Some(t) = finish_start {
                    p.ns_finish += t.elapsed().as_nanos() as u64;
                }
                return Ok(Some(s));
            }
            OP_JUMP => {
                let to = match cache.scratch.readers[depth as usize]
                    .payload(cx.mem, pos, size)
                    .and_then(raw_u64_0)
                {
                    Ok(v) => v,
                    Err(e) => {
                        note_decode_error(handle, from, pos, &spans, &e);
                        return Err(e);
                    }
                };
                spans.push(from..next);
                (pos, from) = (to, to);
                continue;
            }
            OP_CALL => {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed) != 0) {
                    recycle_builder(b, &mut cache.scratch.builder_pool);
                    return Ok(None);
                }
                let h = match cache.scratch.readers[depth as usize]
                    .payload(cx.mem, pos, size)
                    .and_then(raw_u64_0)
                {
                    Ok(v) => v,
                    Err(e) => {
                        note_decode_error(handle, from, pos, &spans, &e);
                        return Err(e);
                    }
                };
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
                let Some(i) = summary_in_place_cancel(cache, cx, h, b.st, depth + 1, cancel)?
                else {
                    recycle_builder(b, &mut cache.scratch.builder_pool);
                    return Ok(None);
                };
                if let Some(c) = cache.entry(h, i) {
                    b.splice(h, c);
                }
            }
            OP_DRAW => {
                b.apply_draw();
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
            }
            OP_DISPATCH => {
                b.apply_dispatch();
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
            }
            OP_STATE => {
                b.save_draw();
                b.st.draw = state_of(arg);
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
            }
            OP_SCISSOR => {
                b.save_scissor();
                b.st.scissor_full = arg != 0;
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
            }
            OP_TEXTURE if arg < 128 => {
                let tex_handle = match cache.scratch.readers[depth as usize]
                    .payload(cx.mem, pos, size)
                    .and_then(raw_u64_0)
                {
                    Ok(v) => v,
                    Err(e) => {
                        note_decode_error(handle, from, pos, &spans, &e);
                        return Err(e);
                    }
                };
                b.apply_bind_texture(cx, &mut cache.scratch.handle_cache, arg as u8, tex_handle);
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
            }
            _ => {
                let rec = match cache.scratch.readers[depth as usize]
                    .read_with_header(cx.mem, pos, op, arg, size)
                {
                    Ok(v) => v,
                    Err(e) => {
                        note_decode_error(handle, from, pos, &spans, &e);
                        return Err(e);
                    }
                };
                b.apply(cx, &mut cache.scratch.handle_cache, rec);
                if let Some(c) = clock {
                    b.ns_apply += c.elapsed().as_nanos() as u64;
                }
            }
        }
        pos = next;
    }
    Err(NvnError::BadRecord("recording does not end"))
}

/// Drops repeated Copy items while keeping the first occurrence of each, in order.
fn dedup_with_scratch<T: Copy + Eq + std::hash::Hash>(
    vals: &mut Vec<T>,
    seen: &mut std::collections::HashSet<T, foldhash::fast::FixedState>,
) {
    if vals.len() <= 1 {
        return;
    }
    if vals.len() <= 12 {
        let mut w = 1usize;
        for r in 1..vals.len() {
            if !vals[..w].contains(&vals[r]) {
                vals[w] = vals[r];
                w += 1;
            }
        }
        vals.truncate(w);
        return;
    }
    seen.clear();
    seen.reserve(vals.len());
    vals.retain(|v| seen.insert(*v));
    seen.clear();
}

fn finish(mut b: Builder<'_>, scratch: &mut DecodeScratch, spans: Vec<Range<u64>>) -> Summary {
    // The references of one called summary are unique already. Only a mix of sources can repeat.
    if b.own_refs || b.children.len() > 1 {
        dedup_with_scratch(&mut b.refs, &mut scratch.dedup_refs);
    }
    dedup_with_scratch(&mut b.children, &mut scratch.dedup_children);
    let deferred = if b.has_deferred {
        b.refs
            .iter()
            .copied()
            .filter(|r| matches!(r, Ref::Deferred(..)))
            .collect()
    } else {
        Vec::new()
    };
    b.stream.seal();
    let delta = Delta {
        targets: b.sets.targets.then_some(b.st.targets),
        scissor: b.sets.scissor.then_some(b.st.scissor_full),
        draw: b.sets.draw.then_some(b.st.draw),
        tex: delta_slots(b.sets.tex, &b.st.tex),
        img: delta_slots(b.sets.img, &b.st.img),
    };
    b.undo.restore(b.st);
    b.scratch.clear();
    let key = Key::of(&b.needs, b.st);
    let key_hash = key.hash_value();
    let stream = std::mem::replace(&mut b.stream, CmdStream::new());
    let refs = std::mem::take(&mut b.refs);
    let children = std::mem::take(&mut b.children);
    scratch.builder_pool.push(BuilderScratch {
        undo_tex: std::mem::take(&mut b.undo.tex),
        undo_img: std::mem::take(&mut b.undo.img),
        scratch: std::mem::take(&mut b.scratch),
    });
    Summary {
        key,
        key_hash,
        needs: b.needs,
        delta,
        stream,
        refs,
        children,
        spans,
        blockers: b.blockers,
        draws: b.draws,
        unresolved: b.unresolved,
        hits: 0,
        checked: (u64::MAX, u64::MAX),
        deferred,
    }
}
