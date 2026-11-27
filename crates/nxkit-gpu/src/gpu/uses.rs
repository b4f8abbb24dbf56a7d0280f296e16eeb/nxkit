//! What the encode derives from a frame before it cuts passes: texture uses, declared views and vertex sampling.

use super::*;

/// Shared declared `(slot, texture_kind)` views for a shader program.
pub(super) type DeclViews = Arc<[(u32, nxkit_metal::TextureKind)]>;

/// The texture types that the shader of `key` declares, as (slot, type). Shared by Arc to skip clones.
pub(super) fn declared_views(
    decl: &mut [FastMap<String, DeclViews>; 2],
    programs: &crate::programs::Programs,
    key: &str,
    vertex: bool,
) -> DeclViews {
    let map = &mut decl[usize::from(vertex)];
    if let Some(cached) = map.get(key) {
        return Arc::clone(cached);
    }
    let v: DeclViews = programs
        .stage(key, vertex)
        .map(|p| {
            p.binds
                .iter()
                .filter(|b| b.kind == crate::programs::BindKind::Tex)
                .filter_map(|b| b.dim.map(|k| (b.reg, k)))
                .collect::<Vec<_>>()
                .into()
        })
        .unwrap_or_else(|_| Arc::from([]));
    map.insert(key.to_owned(), Arc::clone(&v));
    v
}

/// For each pass, whether one of its draws binds a texture in the vertex stage. Only such a render pass has to hold its
/// vertex stage until an earlier pass wrote what it samples. The others let their vertex work overlap the fragment work
/// before them.
pub(super) fn vertex_sampling_passes(
    plan: &PassPlan,
    detail: &FrameDetail,
    ords: &[crate::ordinal::Ordinal],
) -> Vec<bool> {
    plan.passes
        .iter()
        .map(|p| {
            if p.kind != nxkit_nvn::passes::PassKind::Render {
                return false;
            }
            let first = ords.get(p.cmds.start as usize).map_or(0, |o| o.draw) as usize;
            let end = ords
                .get(p.cmds.end as usize)
                .map_or(first, |o| o.draw as usize)
                .max(first);
            detail.draws.get(first..end).is_none_or(|draws| {
                draws.iter().any(|d| {
                    d.textures
                        .iter()
                        .any(|t| t.stage == crate::detail::Stage::Vertex)
                })
            })
        })
        .collect()
}
