//! Thread-local stamped O(1) binding lookup scratch for stage argument buffer generation.

use super::args::UboWord;

pub(super) const UBO_STAMP_SLOTS: usize = 32;
pub(super) const TEX_STAMP_SLOTS: usize = 160;
pub(super) const IMG_STAMP_SLOTS: usize = 32;
pub(super) const SAMP_STAMP_SLOTS: usize = 32;
pub(super) const SBUF_STAMP_SLOTS: usize = 32;

/// The buffers and stamped O(1) binding lookup tables that `build_args` reuses from draw to draw.
pub(super) struct ArgsScratch {
    pub(super) args: Vec<u8>,
    pub(super) drv: Vec<u8>,
    pub(super) support: Vec<u8>,
    pub(super) ubos: Vec<UboWord>,
    pub(super) stamp: u32,
    pub(super) ubo_stamp: [u32; UBO_STAMP_SLOTS],
    pub(super) ubo_word: [u64; UBO_STAMP_SLOTS],
    pub(super) tex_stamp: [u32; TEX_STAMP_SLOTS],
    pub(super) tex_handle: [u64; TEX_STAMP_SLOTS],
    pub(super) img_stamp: [u32; IMG_STAMP_SLOTS],
    pub(super) img_handle: [u64; IMG_STAMP_SLOTS],
    pub(super) samp_stamp: [u32; SAMP_STAMP_SLOTS],
    pub(super) samp_val: [u64; SAMP_STAMP_SLOTS],
    pub(super) sbuf_stamp: [u32; SBUF_STAMP_SLOTS],
    pub(super) sbuf_idx: [u16; SBUF_STAMP_SLOTS],
}

impl Default for ArgsScratch {
    fn default() -> Self {
        Self {
            args: Vec::new(),
            drv: Vec::new(),
            support: Vec::new(),
            ubos: Vec::new(),
            stamp: 0,
            ubo_stamp: [0; UBO_STAMP_SLOTS],
            ubo_word: [0; UBO_STAMP_SLOTS],
            tex_stamp: [0; TEX_STAMP_SLOTS],
            tex_handle: [0; TEX_STAMP_SLOTS],
            img_stamp: [0; IMG_STAMP_SLOTS],
            img_handle: [0; IMG_STAMP_SLOTS],
            samp_stamp: [0; SAMP_STAMP_SLOTS],
            samp_val: [0; SAMP_STAMP_SLOTS],
            sbuf_stamp: [0; SBUF_STAMP_SLOTS],
            sbuf_idx: [0; SBUF_STAMP_SLOTS],
        }
    }
}

impl ArgsScratch {
    pub(super) fn next_stamp(&mut self) -> u32 {
        let next = self.stamp.wrapping_add(1);
        if next == 0 {
            self.ubo_stamp.fill(0);
            self.tex_stamp.fill(0);
            self.img_stamp.fill(0);
            self.samp_stamp.fill(0);
            self.sbuf_stamp.fill(0);
            self.stamp = 1;
        } else {
            self.stamp = next;
        }
        self.stamp
    }
    pub(super) fn stamp_stage_inputs(
        &mut self,
        stamp: u32,
        mask: u8,
        inp: &super::StageInputs<'_>,
        samplers: &crate::fastmap::FastMap<u32, u64>,
    ) {
        if mask & crate::programs::BIT_UBO != 0 {
            for u in &self.ubos {
                let s = u.slot as usize;
                if s < UBO_STAMP_SLOTS {
                    self.ubo_stamp[s] = stamp;
                    self.ubo_word[s] = u.word;
                }
            }
        }
        if mask & crate::programs::BIT_TEX != 0 {
            for t in inp.textures.iter().filter(|t| t.stage == inp.stage) {
                let s = t.slot as usize;
                if s < TEX_STAMP_SLOTS && self.tex_stamp[s] != stamp {
                    self.tex_stamp[s] = stamp;
                    self.tex_handle[s] = t.handle;
                }
            }
        }
        if mask & crate::programs::BIT_IMG != 0 {
            for t in inp.images.iter().filter(|t| t.stage == inp.stage) {
                let s = t.slot as usize;
                if s < IMG_STAMP_SLOTS && self.img_stamp[s] != stamp {
                    self.img_stamp[s] = stamp;
                    self.img_handle[s] = t.handle;
                }
            }
        }
        if mask & crate::programs::BIT_SAMP != 0 {
            for s in inp.samplers.iter().filter(|s| s.stage == inp.stage) {
                let slot = s.slot as usize;
                if slot < SAMP_STAMP_SLOTS
                    && self.samp_stamp[slot] != stamp
                    && let Some(&res) = samplers.get(&s.id)
                {
                    self.samp_stamp[slot] = stamp;
                    self.samp_val[slot] = res;
                }
            }
        }
        if mask & crate::programs::BIT_SBUF != 0 {
            for (idx, s) in inp.sbufs.iter().enumerate() {
                if s.stage == inp.stage {
                    let slot = s.slot as usize;
                    if slot < SBUF_STAMP_SLOTS
                        && self.sbuf_stamp[slot] != stamp
                        && let Ok(i) = u16::try_from(idx)
                    {
                        self.sbuf_stamp[slot] = stamp;
                        self.sbuf_idx[slot] = i;
                    }
                }
            }
        }
    }
}

thread_local! {
    static ARGS_SCRATCH: std::cell::RefCell<ArgsScratch> = std::cell::RefCell::new(ArgsScratch::default());
}

/// Runs `f` with a borrowed thread-local [`ArgsScratch`] (without moving it by value).
pub(super) fn with_scratch<R>(f: impl FnOnce(&mut ArgsScratch) -> R) -> R {
    ARGS_SCRATCH.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            f(&mut guard)
        } else {
            let mut scratch = ArgsScratch::default();
            f(&mut scratch)
        }
    })
}
