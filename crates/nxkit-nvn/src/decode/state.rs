//! Inherited command-buffer state, summary needs/deltas, and cache lookup keys.

use crate::frame::{DrawState, RtSet};
use crate::resource::TexId;

/// The number of texture and image slots.
pub const MAX_BINDINGS: usize = 128;

/// The state of a command buffer at one point of a recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// The attachments.
    pub targets: RtSet,
    /// The scissor covers the whole target.
    pub scissor_full: bool,
    /// The state of the next draws.
    pub draw: DrawState,
    /// The textures by sampling slot.
    pub tex: [Option<TexId>; MAX_BINDINGS],
    /// The images by slot.
    pub img: [Option<TexId>; MAX_BINDINGS],
    /// Bit n is set when `tex[n].is_some()`.
    pub tex_live: u128,
    /// Bit n is set when `img[n].is_some()`.
    pub img_live: u128,
}

impl Default for State {
    /// The state of a queue when it starts a submitted recording.
    fn default() -> Self {
        Self {
            targets: RtSet::default(),
            scissor_full: true,
            draw: DrawState {
                color_write: 0xff,
                ..DrawState::default()
            },
            tex: [None; MAX_BINDINGS],
            img: [None; MAX_BINDINGS],
            tex_live: 0,
            img_live: 0,
        }
    }
}

impl State {
    /// Sets sampling slot `slot` to `value` and maintains [`Self::tex_live`].
    #[inline]
    pub fn set_tex(&mut self, slot: usize, value: Option<TexId>) {
        self.tex[slot] = value;
        let bit = 1u128 << slot;
        self.tex_live = if value.is_some() {
            self.tex_live | bit
        } else {
            self.tex_live & !bit
        };
    }

    /// Sets image slot `slot` to `value` and maintains [`Self::img_live`].
    #[inline]
    pub fn set_img(&mut self, slot: usize, value: Option<TexId>) {
        self.img[slot] = value;
        let bit = 1u128 << slot;
        self.img_live = if value.is_some() {
            self.img_live | bit
        } else {
            self.img_live & !bit
        };
    }

    /// Applies the state that a recording left behind. A queue calls this after each submit, because the state
    /// that one submit leaves is the inherited state of the next.
    pub fn apply(&mut self, d: &Delta) {
        if let Some(t) = d.targets {
            self.targets = t;
        }
        if let Some(f) = d.scissor {
            self.scissor_full = f;
        }
        if let Some(s) = d.draw {
            self.draw = s;
        }
        for (i, t) in &d.tex {
            self.set_tex(*i as usize, *t);
        }
        for (i, t) in &d.img {
            self.set_img(*i as usize, *t);
        }
    }

    /// Removes a texture from every slot, for a texture that was finalised.
    pub fn forget(&mut self, id: TexId) {
        let gone = |t: &mut Option<TexId>| {
            if *t == Some(id) {
                *t = None;
            }
        };
        self.targets.color.iter_mut().for_each(gone);
        gone(&mut self.targets.depth);
        let mut rest = self.tex_live;
        while rest != 0 {
            let i = rest.trailing_zeros() as usize;
            rest &= rest - 1;
            if self.tex[i] == Some(id) {
                self.tex[i] = None;
                self.tex_live &= !(1u128 << i);
            }
        }
        let mut rest = self.img_live;
        while rest != 0 {
            let i = rest.trailing_zeros() as usize;
            rest &= rest - 1;
            if self.img[i] == Some(id) {
                self.img[i] = None;
                self.img_live &= !(1u128 << i);
            }
        }
    }
}

/// The parts of the inherited state that a recording reads before it sets them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Needs {
    /// The attachments.
    pub targets: bool,
    /// The scissor.
    pub scissor: bool,
    /// The draw state.
    pub draw: bool,
    /// Bit n is set for sampling slot n.
    pub tex: u128,
    /// Bit n is set for image slot n.
    pub img: u128,
}

/// The parts of the state that a recording sets.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::decode) struct Sets {
    pub(in crate::decode) targets: bool,
    pub(in crate::decode) scissor: bool,
    pub(in crate::decode) draw: bool,
    pub(in crate::decode) tex: u128,
    pub(in crate::decode) img: u128,
}

pub(in crate::decode) type Slots = Vec<(u8, Option<TexId>)>;

/// The state that a recording leaves behind. Only what it set is in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delta {
    pub(in crate::decode) targets: Option<RtSet>,
    pub(in crate::decode) scissor: Option<bool>,
    pub(in crate::decode) draw: Option<DrawState>,
    pub(in crate::decode) tex: Slots,
    pub(in crate::decode) img: Slots,
}

/// The inherited state that a summary was made with. Only the needed parts are in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    targets: Option<RtSet>,
    scissor: Option<bool>,
    draw: Option<DrawState>,
    tex_live: u128,
    img_live: u128,
    tex: Vec<(u8, TexId)>,
    img: Vec<(u8, TexId)>,
}

/// The bound slots of `slots` that `mask` selects, in slot order. It visits the set bits of the mask only.
pub(in crate::decode) struct Bound<'a> {
    mask: u128,
    slots: &'a [Option<TexId>; MAX_BINDINGS],
}

impl Iterator for Bound<'_> {
    type Item = (u8, TexId);

    fn next(&mut self) -> Option<Self::Item> {
        while self.mask != 0 {
            let i = self.mask.trailing_zeros() as usize;
            self.mask &= self.mask - 1;
            if let Some(t) = self.slots.get(i).copied().flatten() {
                return Some((i as u8, t));
            }
        }
        None
    }
}

pub(in crate::decode) fn bound(mask: u128, slots: &[Option<TexId>; MAX_BINDINGS]) -> Bound<'_> {
    Bound { mask, slots }
}

fn bound_list(mask: u128, slots: &[Option<TexId>; MAX_BINDINGS]) -> Vec<(u8, TexId)> {
    let mut out = Vec::with_capacity(mask.count_ones() as usize);
    out.extend(bound(mask, slots));
    out
}

impl Key {
    pub(in crate::decode) fn of(n: &Needs, s: &State) -> Self {
        let tex_live = n.tex & s.tex_live;
        let img_live = n.img & s.img_live;
        Self {
            targets: n.targets.then_some(s.targets),
            scissor: n.scissor.then_some(s.scissor_full),
            draw: n.draw.then_some(s.draw),
            tex_live,
            img_live,
            tex: bound_list(tex_live, &s.tex),
            img: bound_list(img_live, &s.img),
        }
    }

    /// A hash of the key that `n` and `s` give, made without building the key. Equal keys have equal hashes, so a
    /// lookup compares the hashes of many summaries before it compares one key in full.
    pub fn hash_of(n: &Needs, s: &State) -> u64 {
        use std::hash::{BuildHasher, Hash, Hasher};
        let tex_live = n.tex & s.tex_live;
        let img_live = n.img & s.img_live;
        let mut h = foldhash::fast::FixedState::with_seed(0x6e786b).build_hasher();
        n.targets.then_some(s.targets).hash(&mut h);
        n.scissor.then_some(s.scissor_full).hash(&mut h);
        n.draw.then_some(s.draw).hash(&mut h);
        tex_live.hash(&mut h);
        img_live.hash(&mut h);
        for t in bound(tex_live, &s.tex) {
            t.hash(&mut h);
        }
        0xffu8.hash(&mut h);
        for t in bound(img_live, &s.img) {
            t.hash(&mut h);
        }
        h.finish()
    }

    /// Hash of this key matching [`Key::hash_of`] without rescanning `State`.
    pub fn hash_value(&self) -> u64 {
        use std::hash::{BuildHasher, Hash, Hasher};
        let mut h = foldhash::fast::FixedState::with_seed(0x6e786b).build_hasher();
        self.targets.hash(&mut h);
        self.scissor.hash(&mut h);
        self.draw.hash(&mut h);
        self.tex_live.hash(&mut h);
        self.img_live.hash(&mut h);
        for &t in &self.tex {
            t.hash(&mut h);
        }
        0xffu8.hash(&mut h);
        for &t in &self.img {
            t.hash(&mut h);
        }
        h.finish()
    }

    /// True when `s` has the same values for everything in `n`.
    pub fn matches(&self, n: &Needs, s: &State) -> bool {
        self.tex_live == (n.tex & s.tex_live)
            && self.img_live == (n.img & s.img_live)
            && self.targets == n.targets.then_some(s.targets)
            && self.scissor == n.scissor.then_some(s.scissor_full)
            && self.draw == n.draw.then_some(s.draw)
            && self.tex.iter().all(|&(i, t)| s.tex[i as usize] == Some(t))
            && self.img.iter().all(|&(i, t)| s.img[i as usize] == Some(t))
    }
}
