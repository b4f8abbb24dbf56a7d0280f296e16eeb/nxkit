//! The subresource and optional format of a render attachment (`TargetView`).

/// The subresource and optional format of a render attachment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TargetView(u32);

impl TargetView {
    /// Decodes the private 16-byte NVN view layout emitted by the runtime.
    pub fn from_words(words: [u32; 4]) -> Self {
        let flags = words[0] & 0xff;
        let level = if flags & 1 != 0 {
            words[0] >> 16 & 31
        } else {
            0
        };
        let layer = if flags & 2 != 0 { words[1] >> 16 } else { 0 };
        let format = if flags & 4 != 0 {
            (words[1] & 0x1ff) << 21 | 1 << 30
        } else {
            0
        };
        Self(level | layer << 5 | format)
    }

    /// The mip level written by the attachment.
    pub fn level(self) -> u32 {
        self.0 & 31
    }

    /// The array layer or cube face written by the attachment.
    pub fn layer(self) -> u32 {
        self.0 >> 5 & 0xffff
    }

    /// A format override. `None` uses the texture format.
    pub fn format(self) -> Option<i32> {
        (self.0 & (1 << 30) != 0).then_some((self.0 >> 21 & 0x1ff) as i32)
    }

    /// The raw packed bits, for serializing frame dumps.
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Reconstructs a view from raw packed bits produced by [`TargetView::raw`].
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}
