//! Non-blocking multi-frame flicker capture (`nxkit-ctl flicker`).
//!
//! Captures N consecutive presented frames on the GPU into a single shared ring buffer via a lightweight 160x90
//! downsample compute kernel with zero `self.wait()` calls, waits only for the pipeline batches already in flight, and
//! correlates frame-to-frame luminance/colour spikes against async `meshvis` sample drops.

pub(crate) mod analysis;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use nxkit_metal::{
    ArgumentTable, CommandBuffer, ComputeCommand, Context, DataBuffer, Dependency, Scope, Scratch,
    Stages, Storage, Texture, TextureKind, Use, Visibility,
};

use crate::pipelines::Pipelines;
use crate::probe::MeshSummary;

use super::{FLAGS, FLICKER, set, state};
use analysis::{FrameMeta, THUMB_BYTES, THUMB_H, THUMB_W, analyze, write_report};

pub(crate) const THUMB_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct thumb_params {
    uint dst_w;
    uint dst_h;
    uint src_w;
    uint src_h;
};
kernel void nxkit_flicker_thumb(
    texture2d<float, access::read> src [[texture(0)]],
    device uchar4 *dst [[buffer(0)]],
    constant thumb_params &p [[buffer(1)]],
    uint2 gid [[thread_position_in_grid]])
{
    if (gid.x >= p.dst_w || gid.y >= p.dst_h) return;
    uint sx = min(p.src_w - 1u, (gid.x * p.src_w + p.src_w / 2u) / p.dst_w);
    uint sy = min(p.src_h - 1u, (gid.y * p.src_h + p.src_h / 2u) / p.dst_h);
    float4 c = clamp(src.read(uint2(sx, sy)), 0.0f, 1.0f);
    dst[gid.y * p.dst_w + gid.x] = uchar4(round(c * 255.0f));
}
"#;

pub(crate) struct Done {
    pub(crate) buf: Option<Arc<DataBuffer>>,
    pub(crate) meta: Vec<FrameMeta>,
    pub(crate) mesh: Arc<Mutex<Vec<Option<MeshSummary>>>>,
}

pub(crate) struct Session {
    pub(crate) want_frames: usize,
    pub(crate) recorded: usize,
    pub(crate) draining: usize,
    pub(crate) buf: Option<Arc<DataBuffer>>,
    pub(crate) table: Option<ArgumentTable>,
    pub(crate) meta: Vec<FrameMeta>,
    pub(crate) mesh: Arc<Mutex<Vec<Option<MeshSummary>>>>,
    pub(crate) tx: Sender<Result<Done, String>>,
}

impl Session {
    pub(crate) fn new(want_frames: usize, tx: Sender<Result<Done, String>>) -> Self {
        Self {
            want_frames,
            recorded: 0,
            draining: 0,
            buf: None,
            table: None,
            meta: Vec::with_capacity(want_frames),
            mesh: Arc::new(Mutex::new(vec![None; want_frames])),
            tx,
        }
    }

    pub(crate) fn into_done(self) -> Done {
        Done {
            buf: self.buf,
            meta: self.meta,
            mesh: self.mesh,
        }
    }
}

/// Ticket returned by [`super::flicker_request`]; waits for the burst to drain and writes `flicker.json` + PNGs.
pub struct FlickerTicket {
    pub(super) rx: Receiver<Result<Done, String>>,
    pub(super) base: PathBuf,
}

impl FlickerTicket {
    /// Waits up to `timeout` for all frames and in-flight batches to finish, runs flicker analysis, and writes files.
    pub fn wait(self, timeout: Duration) -> Result<Vec<String>, String> {
        let done = match self.rx.recv_timeout(timeout) {
            Ok(r) => r?,
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!(
                    "flicker capture timed out after {} s (is the game paused?)",
                    timeout.as_secs()
                ));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err("flicker capture was dropped".to_owned());
            }
        };
        let n = done.meta.len();
        if n == 0 {
            return Err("no presented frames recorded during flicker burst".to_owned());
        }
        let buf = done.buf.ok_or_else(|| {
            "no readable present texture recorded during flicker burst".to_owned()
        })?;
        let mut raw_thumbs = Vec::with_capacity(n);
        for i in 0..n {
            let mut px = vec![0u8; THUMB_BYTES as usize];
            buf.read(i as u64 * THUMB_BYTES, &mut px)
                .map_err(|e| format!("failed to read flicker thumbnail {i}: {e:?}"))?;
            raw_thumbs.push(px);
        }
        let mesh = done.mesh.lock().unwrap_or_else(PoisonError::into_inner);
        let mut meta = done.meta;
        for (i, m) in meta.iter_mut().enumerate() {
            m.mesh = mesh.get(i).copied().flatten();
        }
        drop(mesh);
        let refs: Vec<&[u8]> = raw_thumbs.iter().map(Vec::as_slice).collect();
        let report = analyze(&refs, &meta);
        let (_, lines) = write_report(&self.base, &report, &raw_thumbs)?;
        Ok(lines)
    }
}

pub(crate) fn encode_thumb(
    pipelines: &Pipelines,
    cb: &mut CommandBuffer,
    scratch: &Scratch,
    tex: &Texture,
    buf: &Arc<DataBuffer>,
    table: &ArgumentTable,
    slot: usize,
) -> bool {
    let d = tex.desc();
    if d.kind != TextureKind::D2
        || !d.shader_read
        || tex.sample_count() > 1
        || d.storage == Storage::Memoryless
        || d.format.is_compressed()
        || d.format.has_stencil()
        || d.width == 0
        || d.height == 0
    {
        return false;
    }
    let Ok(pipeline) = pipelines.host_compute("nxkit-flicker", THUMB_MSL, "nxkit_flicker_thumb")
    else {
        return false;
    };
    let params: [u32; 4] = [THUMB_W, THUMB_H, d.width, d.height];
    let bytes: [u8; 16] = std::array::from_fn(|i| params[i / 4].to_le_bytes()[i % 4]);
    let Ok(params_addr) = scratch.push(&bytes) else {
        return false;
    };
    let Ok(mut cp) = cb.begin_compute_pass(table) else {
        return false;
    };
    let dst_addr = buf.gpu_address() + slot as u64 * THUMB_BYTES;
    let ok = cp
        .encode(&ComputeCommand::Depend(Dependency::between(
            Use::AttachmentWrite,
            Use::ComputeRead,
        )))
        .is_ok()
        && cp.encode(&ComputeCommand::SetPipeline(pipeline)).is_ok()
        && cp
            .encode(&ComputeCommand::SetTexture {
                index: 0,
                texture: tex.clone(),
            })
            .is_ok()
        && cp
            .encode(&ComputeCommand::SetBuffer {
                index: 0,
                gpu_addr: dst_addr,
            })
            .is_ok()
        && cp
            .encode(&ComputeCommand::SetBuffer {
                index: 1,
                gpu_addr: params_addr,
            })
            .is_ok()
        && cp
            .encode(&ComputeCommand::DispatchThreads {
                grid: [THUMB_W, THUMB_H, 1],
                threads: [16, 16, 1],
            })
            .is_ok()
        && cp
            .encode(&ComputeCommand::Depend(Dependency {
                scope: Scope::ToLaterPasses,
                after: Stages::DISPATCH,
                before: Stages::ALL,
                visibility: Visibility::Device,
            }))
            .is_ok();
    cp.end();
    if ok {
        cb.retain(buf.clone());
    }
    ok
}

pub(crate) fn ensure_resources(
    ctx: &Context,
    session: &mut Session,
) -> Option<(Arc<DataBuffer>, ArgumentTable)> {
    if session.buf.is_none() {
        let len = session.want_frames as u64 * THUMB_BYTES;
        session.buf = DataBuffer::new(ctx, len).ok().map(Arc::new);
    }
    if session.table.is_none() {
        session.table = ArgumentTable::new(ctx, 2, 1).ok();
    }
    Some((session.buf.clone()?, session.table.clone()?))
}

/// Starts a non-blocking capture of `frames` consecutive presented frames for flicker & mesh-drop analysis.
pub fn flicker_request(frames: u32, dir: Option<PathBuf>) -> Result<FlickerTicket, String> {
    let base = match dir {
        Some(d) => std::path::absolute(&d).map_err(|e| format!("{}: {e}", d.display()))?,
        None => crate::diag::diag_dir().clone(),
    };
    let want = usize::try_from(frames).unwrap_or(120).clamp(4, 300);
    let (tx, rx) = channel();
    let mut st = state();
    if st.flicker.is_some() {
        return Err("another flicker capture is already running".to_owned());
    }
    let session = Session::new(want, tx);
    st.last_flicker_mesh = Some(session.mesh.clone());
    st.flicker = Some(session);
    set(FLICKER, true);
    Ok(FlickerTicket { rx, base })
}

/// Lock-free fast-path hook called at the start of frame encoding; returns the thumbnail slot index while recording.
pub(crate) fn flicker_begin_slot(frame: u64, draws: u32, has_present: bool) -> Option<usize> {
    if FLAGS.load(Ordering::Relaxed) & FLICKER == 0 {
        return None;
    }
    let mut st = state();
    let mut sess = st.flicker.take()?;
    if sess.recorded < sess.want_frames {
        if !has_present {
            st.flicker = Some(sess);
            return None;
        }
        let slot = sess.recorded;
        sess.recorded += 1;
        sess.meta.push(FrameMeta {
            frame,
            draws,
            mesh: None,
        });
        if sess.recorded == sess.want_frames {
            sess.draining = nxkit_metal::BATCHES_IN_FLIGHT;
        }
        st.flicker = Some(sess);
        return Some(slot);
    }
    if sess.draining > 1 {
        sess.draining -= 1;
        st.flicker = Some(sess);
    } else {
        set(FLICKER, false);
        drop(st);
        let tx = sess.tx.clone();
        let _ = tx.send(Ok(sess.into_done()));
    }
    None
}

/// Encodes the non-blocking 160x90 compute thumbnail copy for `slot` at the end of a frame's last command buffer.
pub(crate) fn flicker_encode(
    ctx: &Context,
    pipelines: &Pipelines,
    cb: &mut CommandBuffer,
    scratch: &Scratch,
    tex: &Texture,
    slot: usize,
) {
    let (buf, table) = {
        let mut st = state();
        let Some(sess) = st.flicker.as_mut() else {
            return;
        };
        let Some(res) = ensure_resources(ctx, sess) else {
            return;
        };
        res
    };
    let _ = encode_thumb(pipelines, cb, scratch, tex, &buf, &table, slot);
}

/// Records an async end-of-batch mesh visibility summary for flicker slot `slot`.
pub(crate) fn flicker_note_mesh(slot: usize, summary: MeshSummary) {
    let target = {
        let st = state();
        st.flicker
            .as_ref()
            .map(|s| s.mesh.clone())
            .or_else(|| st.last_flicker_mesh.clone())
    };
    if let Some(mesh) = target
        && let Some(entry) = mesh
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(slot)
    {
        *entry = Some(summary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::Pipelines;
    use nxkit_metal::{
        ArchiveConfig, BatchRing, ColorAttachment, Format, LoadAction, RenderPassDesc, StoreAction,
        TextureDesc,
    };

    #[test]
    fn thumb_compute_captures_and_detects_flicker_sequence() {
        let Ok(ctx) = Context::system_default() else {
            return;
        };
        let pipelines = Pipelines::new(&ctx, &ArchiveConfig::default()).unwrap();
        let make_tex = || {
            let desc = TextureDesc::render_target_2d(64, 64, Format::Rgba8Unorm);
            Texture::new(&ctx, desc).unwrap()
        };
        let green = make_tex();
        let brown = make_tex();
        let mut ring = BatchRing::new(&ctx, 1).unwrap();
        let buf = Arc::new(DataBuffer::new(&ctx, 4 * THUMB_BYTES).unwrap());
        let table = ArgumentTable::new(&ctx, 2, 1).unwrap();
        let rp_table = ArgumentTable::new(&ctx, 1, 0).unwrap();

        let seq: [(&Texture, [f64; 4]); 4] = [
            (&green, [0.0, 0.8, 0.1, 1.0]),
            (&brown, [0.6, 0.3, 0.1, 1.0]),
            (&brown, [0.6, 0.3, 0.1, 1.0]),
            (&green, [0.0, 0.8, 0.1, 1.0]),
        ];
        let mut submitted = Vec::new();
        for (slot, (tex, clear)) in seq.into_iter().enumerate() {
            let mut batch = ring.begin(1).unwrap();
            let scratch = batch.scratch();
            let cb = &mut batch.buffers()[0];
            let desc = RenderPassDesc {
                colors: vec![Some(ColorAttachment {
                    depth_plane: 0,
                    texture: tex.clone(),
                    load: LoadAction::Clear,
                    store: StoreAction::Store,
                    clear,
                    memoryless: false,
                })],
                depth: None,
                stencil: None,
            };
            let rp = cb.begin_render_pass(&desc, &rp_table).unwrap();
            rp.end();
            assert!(encode_thumb(
                &pipelines, cb, &scratch, tex, &buf, &table, slot
            ));
            submitted.push(batch.submit().unwrap());
        }
        submitted.pop().unwrap().wait().unwrap();

        let mut thumbs = Vec::new();
        for i in 0..4 {
            let mut px = vec![0u8; THUMB_BYTES as usize];
            buf.read(i as u64 * THUMB_BYTES, &mut px).unwrap();
            thumbs.push(px);
        }
        let refs: Vec<&[u8]> = thumbs.iter().map(Vec::as_slice).collect();
        let meta: Vec<FrameMeta> = (0..4)
            .map(|i| FrameMeta {
                frame: i as u64,
                draws: 10,
                mesh: None,
            })
            .collect();
        let rep = analyze(&refs, &meta);
        assert!(rep.spikes >= 1, "expected spike, got {rep:?}");
        assert!(rep.reversions >= 1, "expected reversion, got {rep:?}");
        assert!(thumbs[0][1] > 190 && thumbs[0][0] < 10);
        assert!(thumbs[1][0] > 140 && thumbs[1][1] < 90);
    }
}
