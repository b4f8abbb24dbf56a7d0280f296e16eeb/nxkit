//! Per-frame flicker analysis over 160x90 RGBA8 thumbnails and optional mesh visibility summaries.

use std::path::{Path, PathBuf};

use crate::probe::MeshSummary;

use crate::inspect::jsonw::J;
use crate::inspect::png;

/// Thumbnail width in pixels.
pub(crate) const THUMB_W: u32 = 160;
/// Thumbnail height in pixels.
pub(crate) const THUMB_H: u32 = 90;
/// Bytes per RGBA8 thumbnail in the capture ring buffer.
pub(crate) const THUMB_BYTES: u64 = (THUMB_W * THUMB_H * 4) as u64;

const GRID_X: u32 = 4;
const GRID_Y: u32 = 3;

/// Metadata recorded on capture for one frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FrameMeta {
    pub(crate) frame: u64,
    pub(crate) draws: u32,
    pub(crate) mesh: Option<MeshSummary>,
}

/// Per-frame flicker metrics produced by [`analyze`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct FrameMetrics {
    pub(crate) index: usize,
    pub(crate) frame: u64,
    pub(crate) draws: u32,
    pub(crate) step_mae: f32,
    pub(crate) region_mae: f32,
    pub(crate) spike: bool,
    pub(crate) reverted: bool,
    pub(crate) mesh_drop: bool,
    pub(crate) mesh: Option<MeshSummary>,
}

/// Summary of a multi-frame flicker burst.
#[derive(Clone, Debug)]
pub(crate) struct FlickerReport {
    pub(crate) frames: Vec<FrameMetrics>,
    pub(crate) spikes: usize,
    pub(crate) reversions: usize,
    pub(crate) mesh_drops: usize,
    pub(crate) median_step_mae: f32,
    pub(crate) p95_step_mae: f32,
    pub(crate) max_step_mae: f32,
    pub(crate) max_region_mae: f32,
    pub(crate) timeline: String,
    /// `(before_idx, spike_idx, optional_after_idx)` of the strongest flicker event.
    pub(crate) worst: Option<(usize, usize, Option<usize>)>,
}

/// Whole-frame RGB MAE and maximum 4x3-cell RGB MAE between two `THUMB_W x THUMB_H` RGBA8 thumbnails.
pub(crate) fn thumb_mae(a: &[u8], b: &[u8]) -> (f32, f32) {
    let pixels = (THUMB_W * THUMB_H) as usize;
    let expect = pixels * 4;
    if a.len() < expect || b.len() < expect {
        return (0.0, 0.0);
    }
    let cell_w = THUMB_W / GRID_X;
    let cell_h = THUMB_H / GRID_Y;
    let mut cell_sum = [0u64; (GRID_X * GRID_Y) as usize];
    let mut total = 0u64;
    for y in 0..THUMB_H {
        let cy = (y / cell_h).min(GRID_Y - 1);
        for x in 0..THUMB_W {
            let cx = (x / cell_w).min(GRID_X - 1);
            let p = ((y * THUMB_W + x) * 4) as usize;
            let d = u64::from(a[p].abs_diff(b[p]))
                + u64::from(a[p + 1].abs_diff(b[p + 1]))
                + u64::from(a[p + 2].abs_diff(b[p + 2]));
            total += d;
            cell_sum[(cy * GRID_X + cx) as usize] += d;
        }
    }
    let whole = total as f32 / (pixels * 3) as f32;
    let cell_px = (cell_w * cell_h * 3) as f32;
    let max_cell = cell_sum.into_iter().max().unwrap_or(0) as f32 / cell_px;
    (whole, max_cell)
}

fn percentile(sorted: &[f32], num: usize, den: usize) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) * num) / den;
    sorted[idx]
}

/// Analyses consecutive frame thumbnails for spikes, snap-back flicker (`good -> bad -> good`), and mesh visibility drops.
pub(crate) fn analyze(thumbs: &[&[u8]], meta: &[FrameMeta]) -> FlickerReport {
    let n = thumbs.len().min(meta.len());
    if n == 0 {
        return FlickerReport {
            frames: Vec::new(),
            spikes: 0,
            reversions: 0,
            mesh_drops: 0,
            median_step_mae: 0.0,
            p95_step_mae: 0.0,
            max_step_mae: 0.0,
            max_region_mae: 0.0,
            timeline: String::new(),
            worst: None,
        };
    }

    let mut steps = vec![(0.0f32, 0.0f32); n];
    for t in 1..n {
        steps[t] = thumb_mae(thumbs[t - 1], thumbs[t]);
    }
    let mut sorted_step: Vec<f32> = steps.iter().skip(1).map(|s| s.0).collect();
    let mut sorted_reg: Vec<f32> = steps.iter().skip(1).map(|s| s.1).collect();
    sorted_step.sort_by(f32::total_cmp);
    sorted_reg.sort_by(f32::total_cmp);

    // Use the lower quartile as baseline so 50%-duty alternating flicker does not mask itself.
    let base_step = percentile(&sorted_step, 1, 4);
    let base_reg = percentile(&sorted_reg, 1, 4);
    let median_step = percentile(&sorted_step, 1, 2);
    let p95_step = percentile(&sorted_step, 95, 100);
    let max_step = sorted_step.last().copied().unwrap_or(0.0);
    let max_reg = sorted_reg.last().copied().unwrap_or(0.0);

    let mut mesh_samples: Vec<u64> = meta[..n]
        .iter()
        .filter(|m| m.draws > 0)
        .filter_map(|m| m.mesh.map(|ms| ms.total_samples))
        .collect();
    mesh_samples.sort_unstable();
    let median_mesh = if mesh_samples.is_empty() {
        0
    } else {
        mesh_samples[mesh_samples.len() / 2]
    };

    let mut frames = Vec::with_capacity(n);
    let (mut spikes, mut reversions, mut mesh_drops) = (0usize, 0usize, 0usize);
    let mut timeline = String::with_capacity(n);
    let mut best_rev: Option<(f32, usize, usize, Option<usize>)> = None;
    let mut best_spike: Option<(f32, usize, usize, Option<usize>)> = None;

    for t in 0..n {
        let (step_mae, region_mae) = steps[t];
        let step_jump = step_mae > (2.5 * base_step).max(2.0);
        let reg_jump = region_mae > (2.5 * base_reg).max(5.0);
        let mut spike = t > 0 && (step_jump || reg_jump);
        let mut reverted = false;
        let mut snap_after = None;

        if t > 0 && (step_mae > 2.0 || region_mae > 5.0) {
            for k in (t + 1)..=(t + 4).min(n - 1) {
                let (s_back, r_back) = thumb_mae(thumbs[t - 1], thumbs[k]);
                if (step_mae > 2.0 && s_back < 0.65 * step_mae)
                    || (region_mae > 5.0 && r_back < 0.65 * region_mae)
                {
                    spike = true;
                    reverted = true;
                    snap_after = Some(k);
                    break;
                }
            }
        }
        let mesh_drop = median_mesh >= 100
            && meta[t].draws > 0
            && meta[t]
                .mesh
                .is_some_and(|ms| ms.total_samples.saturating_mul(2) < median_mesh);

        if spike {
            spikes += 1;
            let cand = (region_mae, t - 1, t, snap_after);
            if best_spike.is_none_or(|b| cand.0 > b.0) {
                best_spike = Some(cand);
            }
        }
        if reverted {
            reversions += 1;
            let cand = (region_mae, t - 1, t, snap_after);
            if best_rev.is_none_or(|b| cand.0 > b.0) {
                best_rev = Some(cand);
            }
        }
        if mesh_drop {
            mesh_drops += 1;
        }
        timeline.push(if reverted {
            'R'
        } else if spike {
            'S'
        } else if mesh_drop {
            'M'
        } else {
            '.'
        });
        frames.push(FrameMetrics {
            index: t,
            frame: meta[t].frame,
            draws: meta[t].draws,
            step_mae,
            region_mae,
            spike,
            reverted,
            mesh_drop,
            mesh: meta[t].mesh,
        });
    }

    let worst = best_rev.or(best_spike).map(|(_, b, s, a)| (b, s, a));
    FlickerReport {
        frames,
        spikes,
        reversions,
        mesh_drops,
        median_step_mae: median_step,
        p95_step_mae: p95_step,
        max_step_mae: max_step,
        max_region_mae: max_reg,
        timeline,
        worst,
    }
}

fn next_flicker_dir(base: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(base).map_err(|e| format!("{}: {e}", base.display()))?;
    for n in 1..100_000u32 {
        let dir = base.join(format!("flicker-{n}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        }
    }
    Err(format!("{}: no free flicker folder", base.display()))
}

fn write_png(dir: &Path, name: &str, rgba: &[u8]) -> Result<(), String> {
    let bytes = png::encode_rgba(THUMB_W, THUMB_H, rgba)
        .ok_or_else(|| format!("failed to encode {name}"))?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes `flicker.json` plus key PNGs (`first.png` and `before`/`spike`/`after` of the worst spike) and returns summary lines.
pub(crate) fn write_report(
    base: &Path,
    report: &FlickerReport,
    thumbs: &[Vec<u8>],
) -> Result<(PathBuf, Vec<String>), String> {
    let dir = next_flicker_dir(base)?;
    if let Some(first) = thumbs.first() {
        write_png(&dir, "first.png", first)?;
    }
    if let Some((b, s, a)) = report.worst {
        if let Some(img) = thumbs.get(b) {
            write_png(&dir, &format!("before_{b}.png"), img)?;
        }
        if let Some(img) = thumbs.get(s) {
            write_png(&dir, &format!("spike_{s}.png"), img)?;
        }
        if let Some(after) = a
            && let Some(img) = thumbs.get(after)
        {
            write_png(&dir, &format!("after_{after}.png"), img)?;
        }
    }

    let j_frames: Vec<J> = report
        .frames
        .iter()
        .map(|f| {
            let mesh_j = match f.mesh {
                Some(m) => J::obj([
                    ("draws", J::uint(m.draws)),
                    ("nonzero", J::uint(m.nonzero_draws)),
                    ("zero", J::uint(m.zero_draws)),
                    ("samples", J::uint(m.total_samples)),
                ]),
                None => J::Null,
            };
            J::obj([
                ("index", J::uint(f.index)),
                ("frame", J::uint(f.frame)),
                ("draws", J::uint(f.draws)),
                ("step_mae", J::num32(f.step_mae)),
                ("region_mae", J::num32(f.region_mae)),
                ("spike", J::Bool(f.spike)),
                ("reverted", J::Bool(f.reverted)),
                ("mesh_drop", J::Bool(f.mesh_drop)),
                ("mesh", mesh_j),
            ])
        })
        .collect();
    let root = J::obj([
        ("frames", J::uint(report.frames.len())),
        ("spikes", J::uint(report.spikes)),
        ("reversions", J::uint(report.reversions)),
        ("mesh_drops", J::uint(report.mesh_drops)),
        ("median_step_mae", J::num32(report.median_step_mae)),
        ("p95_step_mae", J::num32(report.p95_step_mae)),
        ("max_step_mae", J::num32(report.max_step_mae)),
        ("max_region_mae", J::num32(report.max_region_mae)),
        ("timeline", J::str(&report.timeline)),
        ("entries", J::Arr(j_frames)),
    ]);
    let json_path = dir.join("flicker.json");
    std::fs::write(&json_path, root.pretty())
        .map_err(|e| format!("{}: {e}", json_path.display()))?;

    let mut lines = vec![
        dir.display().to_string(),
        format!(
            "frames {} spikes {} reversions {} mesh_drops {}",
            report.frames.len(),
            report.spikes,
            report.reversions,
            report.mesh_drops
        ),
        format!(
            "step_mae median {:.2} p95 {:.2} max {:.2} | max_region_mae {:.2}",
            report.median_step_mae, report.p95_step_mae, report.max_step_mae, report.max_region_mae
        ),
        format!("timeline: {}", report.timeline),
    ];
    let mut ranked: Vec<&FrameMetrics> = report.frames.iter().filter(|f| f.index > 0).collect();
    ranked.sort_by(|a, b| b.region_mae.total_cmp(&a.region_mae));
    for f in ranked.into_iter().take(5) {
        let ms = f.mesh.map_or(0, |m| m.total_samples);
        lines.push(format!(
            "idx {} frame {}: step_mae {:.2} region_mae {:.2} reverted={} mesh_drop={} mesh_samples={ms}",
            f.index, f.frame, f.step_mae, f.region_mae, f.reverted, f.mesh_drop
        ));
    }
    Ok((dir, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_frame(bg: [u8; 4], patch: Option<([u32; 4], [u8; 4])>) -> Vec<u8> {
        let mut out = vec![0u8; THUMB_BYTES as usize];
        for px in out.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&bg);
        }
        if let Some(([x0, y0, x1, y1], c)) = patch {
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = ((y * THUMB_W + x) * 4) as usize;
                    out[i..i + 4].copy_from_slice(&c);
                }
            }
        }
        out
    }

    #[test]
    fn steady_frames_report_zero_flicker() {
        let f = make_frame([40, 120, 40, 255], None);
        let thumbs: Vec<&[u8]> = vec![&f; 6];
        let meta: Vec<FrameMeta> = (0..6)
            .map(|i| FrameMeta {
                frame: i as u64,
                draws: 100,
                mesh: Some(MeshSummary {
                    draws: 10,
                    nonzero_draws: 10,
                    zero_draws: 0,
                    total_samples: 5000,
                }),
            })
            .collect();
        let rep = analyze(&thumbs, &meta);
        assert_eq!(rep.spikes, 0);
        assert_eq!(rep.reversions, 0);
        assert_eq!(rep.mesh_drops, 0);
        assert!(rep.worst.is_none());
    }

    #[test]
    fn smooth_motion_reports_zero_reversions() {
        let frames: Vec<Vec<u8>> = (0..8u32)
            .map(|t| {
                make_frame(
                    [20, 20, 20, 255],
                    Some(([t * 8, 10, t * 8 + 20, 40], [0, 200, 0, 255])),
                )
            })
            .collect();
        let refs: Vec<&[u8]> = frames.iter().map(Vec::as_slice).collect();
        let meta: Vec<FrameMeta> = (0..8)
            .map(|i| FrameMeta {
                frame: i as u64,
                draws: 50,
                mesh: None,
            })
            .collect();
        let rep = analyze(&refs, &meta);
        assert_eq!(rep.reversions, 0);
        assert_eq!(rep.spikes, 0);
    }

    #[test]
    fn detects_good_bad_bad_good_canopy_flicker_and_mesh_drop() {
        let green = make_frame(
            [30, 40, 30, 255],
            Some(([0, 0, 40, 30], [20, 180, 30, 255])),
        );
        let brown = make_frame(
            [30, 40, 30, 255],
            Some(([0, 0, 40, 30], [110, 80, 40, 255])),
        );
        // Pattern: G, G, B, B, G, G
        let refs: Vec<&[u8]> = vec![&green, &green, &brown, &brown, &green, &green];
        let counts = [4000u64, 4100, 400, 350, 4050, 4000];
        let meta: Vec<FrameMeta> = counts
            .into_iter()
            .enumerate()
            .map(|(i, s)| FrameMeta {
                frame: 100 + i as u64,
                draws: 200,
                mesh: Some(MeshSummary {
                    draws: 40,
                    nonzero_draws: if s > 1000 { 38 } else { 4 },
                    zero_draws: if s > 1000 { 2 } else { 36 },
                    total_samples: s,
                }),
            })
            .collect();
        let rep = analyze(&refs, &meta);
        assert!(rep.spikes >= 1);
        assert!(rep.reversions >= 1);
        assert_eq!(rep.mesh_drops, 2);
        let (before, spike, after) = rep.worst.expect("worst spike");
        assert_eq!(before, 1);
        assert_eq!(spike, 2);
        assert_eq!(after, Some(4));
        assert!(rep.timeline.contains('R'));
    }
}
