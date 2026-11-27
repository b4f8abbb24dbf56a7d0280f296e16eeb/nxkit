//! Data structures for serialized single-frame GPU dumps (`NXFDUMP1`).

use nxkit_nvn::frame::Frame;
use nxkit_nvn::passes::PassPlan;
use nxkit_nvn::resource::TexId;

use crate::detail::FrameDetail;
use crate::snapshot::Snapshot;

/// Magic header for serialized binary frame dumps.
pub(super) const MAGIC: &[u8; 8] = b"NXFDUMP1";

/// Pre-frame GPU-resident texture contents captured before encoding the dumped frame.
#[derive(Debug)]
pub struct GpuTexDump {
    /// Texture ID in `Snapshot::records`.
    pub id: TexId,
    /// Whether the captured Metal texture was created at the frame's render scale.
    pub scaled: bool,
    /// Texture width in pixels (as captured).
    pub width: u32,
    /// Texture height in pixels (as captured).
    pub height: u32,
    /// Uncompressed `(level, slice, raw_bytes)` entries read via `Texture::debug_read_image`.
    pub slices: Vec<(u32, u32, Vec<u8>)>,
}

/// Complete self-contained snapshot of a single frame's CPU/GPU inputs.
#[derive(Debug)]
pub struct FrameDump {
    /// Total virtual guest address space length in bytes.
    pub guest_len: u64,
    /// Active render scale factor when captured.
    pub scale: f32,
    /// Device clip depth mode (`false` = -1..1, `true` = 0..1).
    pub depth_zero_to_one: bool,
    /// NVN frame command stream and pass-level metadata.
    pub frame: Frame,
    /// Analysed render/compute/copy pass plan.
    pub plan: PassPlan,
    /// Per-draw, dispatch, clear, copy, and recording details.
    pub detail: FrameDetail,
    /// Snapshot of used texture records, handles, pool slots, and samplers.
    pub snapshot: Snapshot,
    /// Registered NVN memory pools `(guest_va_start, len, flags)`.
    pub pools: Vec<(u64, u64, u32)>,
    /// Sparse guest VA chunks `(guest_va_start, bytes)`.
    pub chunks: Vec<(u64, Vec<u8>)>,
    /// Pre-frame GPU-resident textures captured from `TextureStore`.
    pub gpu_textures: Vec<GpuTexDump>,
}
