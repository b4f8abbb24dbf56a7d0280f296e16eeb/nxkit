//! The kernels of a merge range (`rename`, class `Merge`).
//!
//! A merge range is written by the CPU while a frame runs (the words `C`) and by the GPU (the words `G`), and the two
//! sets of words are disjoint. A frame that binds it reads and writes a copy in its batch slot:
//!
//! - `nxkit_merge_in` runs on the GPU before the first pass of the frame. It copies the whole guest range into the copy
//!   and then takes the words of `C` from the bytes that the CPU thread captured at the flush. The guest words of `G`
//!   hold what the frame before wrote (`nxkit_merge_out` ran at its end), so the state of the GPU carries over.
//! - `nxkit_merge_out` runs on the GPU after the last pass of the frame. It writes the words of `G` and every other word
//!   that the frame changed (it differs from the second copy that `nxkit_merge_in` keeps of the start) and that is not a
//!   word of `C` into the guest range. The words of `G` that the learning saw are not enough: a culling list whose
//!   length follows what is visible writes words past them in a later frame, and those writes were lost (the foliage of
//!   Ocarina of Time went on and off from frame to frame).
//! - A word whose guest value is not the start value any more was written by the CPU while the frame ran, also when
//!   the learning has not seen the CPU write it yet. Neither kernel at the end of a frame writes it: on the console the
//!   game writes it after it waited for the frame, so the CPU's value wins. Ocarina of Time resets words that its GPU
//!   culling wrote in the same frame, in ranges that a ring hands out again and again, so the words that both write
//!   kept growing; with them the ranges became `Conflict`, every frame waited in full and the GPU clock fell to its
//!   lowest step (14 fps).
//!
//! Both kernels run as passes of their own with a barrier from all earlier work and one for all later work, so the order
//! of the frames on the queue is the order of the state.

use std::sync::Arc;

use nxkit_metal::{
    ArgumentTable, CommandBuffer, ComputeCommand, Dependency, Scope, Scratch, Stages, Visibility,
};

use super::Capture;
use crate::pipelines::Pipelines;
use crate::skip::Skip;

/// The threads of a threadgroup.
const GROUP: u32 = 256;
/// The bytes of a job.
pub(crate) const JOB_BYTES: usize = 64;

pub(crate) const MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct merge_job {
    device uint *guest;
    device uint *slot;
    device const uint *cvals;
    device const uint *cmask;
    device const uint *gmask;
    device uint *copy2;
    device const uint *cprefix;
    uint words;
    uint mask_words;
};
kernel void nxkit_merge_in(device const merge_job *jp [[buffer(0)]], uint t [[thread_position_in_grid]]) {
    merge_job j = jp[0];
    if (t >= j.words) return;
    uint v;
    if (t < j.mask_words) {
        uint block = j.cmask[t >> 5];
        bool c = ((block >> (t & 31u)) & 1u) != 0u;
        // The words of the CPU are packed in `cvals`. `cprefix` counts those before each block of 32 words.
        v = c ? j.cvals[j.cprefix[t >> 5] + popcount(block & ((1u << (t & 31u)) - 1u))] : j.guest[t];
    } else {
        v = j.guest[t];
    }
    j.slot[t] = v;
    // A probe keeps a second copy of the state at the start of the frame.
    if (j.copy2 != nullptr) j.copy2[t] = v;
}
kernel void nxkit_merge_in_full(device const merge_job *jp [[buffer(0)]], uint t [[thread_position_in_grid]]) {
    merge_job j = jp[0];
    if (t >= j.words) return;
    bool g = (t < j.mask_words) && (((j.gmask[t >> 5] >> (t & 31u)) & 1u) != 0u);
    uint v = g ? j.guest[t] : j.slot[t];
    j.slot[t] = v;
    if (j.copy2 != nullptr) j.copy2[t] = v;
}
// A word that the guest no longer holds as the frame started was written by the CPU while the frame ran. On the console
// the game writes it after it waited for the frame, so the CPU's value wins and the GPU's is not written back.
kernel void nxkit_probe_out(device const merge_job *jp [[buffer(0)]], uint t [[thread_position_in_grid]]) {
    merge_job j = jp[0];
    if (t >= j.words) return;
    uint v = j.slot[t];
    uint s = j.copy2[t];
    if (v != s && j.guest[t] == s) j.guest[t] = v;
}
kernel void nxkit_merge_out(device const merge_job *jp [[buffer(0)]], uint t [[thread_position_in_grid]]) {
    merge_job j = jp[0];
    if (t >= j.words) return;
    bool c = (t < j.mask_words) && (((j.cmask[t >> 5] >> (t & 31u)) & 1u) != 0u);
    if (c) return;
    uint v = j.slot[t];
    uint s = j.copy2[t];
    bool g = (t < j.mask_words) && (((j.gmask[t >> 5] >> (t & 31u)) & 1u) != 0u);
    if (!g && v == s) return;
    if (j.guest[t] != s) return;
    j.guest[t] = v;
}
"#;

/// A merge range of a frame: where its copy is and which capture holds its words.
pub(crate) struct MergeRun {
    pub(crate) cap: Arc<Capture>,
    /// The range in `cap`.
    pub(crate) idx: usize,
    /// The real address of the range in guest memory.
    pub(crate) guest: u64,
    /// The real address of the copy.
    pub(crate) slot: u64,
    /// The real address of the copy as it started (a probe and a merge range have one).
    pub(crate) copy2: u64,
}

/// The bytes of a job as the kernels read them: the addresses of the guest range, the copy, the packed words of the CPU,
/// the mask of the CPU, the mask for the end of the frame, the copy of the start state and the block counts, in this
/// order, followed by the number of words and the prefix mask word count.
pub(crate) fn job_bytes(addrs: [u64; 7], words: u32, mask_words: u32) -> [u8; JOB_BYTES] {
    let mut b = [0u8; JOB_BYTES];
    for (i, v) in addrs.into_iter().enumerate() {
        b[8 * i..8 * i + 8].copy_from_slice(&v.to_le_bytes());
    }
    b[56..60].copy_from_slice(&words.to_le_bytes());
    b[60..64].copy_from_slice(&mask_words.to_le_bytes());
    b
}

/// The bytes of a mask. An empty mask is one word of zeros, so that it still has an address.
fn mask_bytes(mask: &[u32]) -> Vec<u8> {
    if mask.is_empty() {
        return vec![0; 4];
    }
    mask.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// Which kernel.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Before the first pass: guest to copy.
    In,
    /// After the last pass: the words of `G` back into guest memory.
    Out,
}

/// Encodes the kernel of `phase` for `runs` as a compute pass of `cb`. At the end of a frame a merge range runs
/// `nxkit_merge_out` (every changed word that is not the CPU's) and a probe `nxkit_probe_out` (every word that differs
/// from the start copy).
pub(crate) fn encode(
    pipelines: &Pipelines,
    cb: &mut CommandBuffer,
    table: &ArgumentTable,
    scratch: &Scratch,
    runs: &[MergeRun],
    phase: Phase,
) -> Result<(), Skip> {
    if runs.is_empty() {
        return Ok(());
    }
    // The kernel of each run: its entry and its job.
    let mut jobs: Vec<(&'static str, u64, u32)> = Vec::with_capacity(runs.len());
    for r in runs {
        let range = &r.cap.ranges[r.idx];
        let words = range.len / 4;
        let push = |b: &[u8]| scratch.push(b).map_err(|_| Skip::Buffer);
        let full_start = !range.start.is_empty();
        let entry = match (phase, range.kind) {
            (Phase::In, _) if full_start => "nxkit_merge_in_full",
            (Phase::In, _) => "nxkit_merge_in",
            (Phase::Out, super::Kind::Merge) => "nxkit_merge_out",
            (Phase::Out, super::Kind::Probe) if range.cmask.iter().any(|&w| w != 0) => {
                "nxkit_merge_out"
            }
            (Phase::Out, _) => "nxkit_probe_out",
        };
        let (cvals, cprefix) = if phase == Phase::In && !full_start {
            // The words of the CPU, packed (an empty list still needs an address).
            let vals: Vec<u8> = range.cvals.iter().flat_map(|w| w.to_le_bytes()).collect();
            (
                push(if vals.is_empty() { &[0; 4] } else { &vals })?,
                push(&mask_bytes(&range.cprefix))?,
            )
        } else {
            (0, 0)
        };
        let cmask = push(&mask_bytes(&range.cmask))?;
        let gmask = push(&mask_bytes(&range.gmask))?;
        let mask_words = (if phase == Phase::In {
            if full_start {
                range.gmask.len()
            } else {
                range.cmask.len()
            }
        } else {
            range.cmask.len().min(range.gmask.len())
        } as u32)
            .saturating_mul(32);
        let job = push(&job_bytes(
            [r.guest, r.slot, cvals, cmask, gmask, r.copy2, cprefix],
            words,
            mask_words,
        ))?;
        jobs.push((entry, job, words));
    }
    jobs.sort_by_key(|j| j.0);
    let mut cp = cb.begin_compute_pass(table).map_err(|_| Skip::Encode)?;
    let enc = |cp: &mut nxkit_metal::ComputePass<'_>, c: ComputeCommand| {
        cp.encode(&c).map_err(|_| Skip::Encode)
    };
    enc(
        &mut cp,
        ComputeCommand::Depend(Dependency {
            scope: Scope::FromEarlierPasses,
            after: Stages::ALL,
            before: Stages::DISPATCH,
            visibility: Visibility::Device,
        }),
    )?;
    let mut current = "";
    for (entry, job, words) in jobs {
        if entry != current {
            let pipeline = pipelines.host_compute("nxkit-merge", MSL, entry)?;
            enc(&mut cp, ComputeCommand::SetPipeline(pipeline))?;
            current = entry;
        }
        enc(
            &mut cp,
            ComputeCommand::SetBuffer {
                index: 0,
                gpu_addr: job,
            },
        )?;
        enc(
            &mut cp,
            ComputeCommand::DispatchThreads {
                grid: [words, 1, 1],
                threads: [GROUP.min(words), 1, 1],
            },
        )?;
    }
    enc(
        &mut cp,
        ComputeCommand::Depend(Dependency {
            scope: Scope::ToLaterPasses,
            after: Stages::DISPATCH,
            before: Stages::ALL,
            visibility: Visibility::Device,
        }),
    )?;
    cp.end();
    Ok(())
}

#[cfg(test)]
mod tests;
