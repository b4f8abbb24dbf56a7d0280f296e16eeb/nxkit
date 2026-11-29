use super::*;
use crate::detail::{DispatchDetail, FrameDetail};
use crate::programs::ImgAccess;

fn bind(stage: Stage, slot: u32, handle: u64) -> TextureBind {
    TextureBind {
        stage,
        slot,
        handle,
    }
}

#[test]
fn sites_pair_each_stage_with_its_key() {
    let mut detail = FrameDetail::default();
    detail.dispatches.push(DispatchDetail {
        program: "cs".into(),
        push: None,
        groups: [1; 3],
        indirect: None,
        ubos: vec![],
        sbufs: vec![],
        textures: vec![],
        samplers: Vec::new(),
        images: vec![bind(Stage::Compute, 1, 9)],
    });
    detail.dispatches.push(DispatchDetail {
        program: "".into(),
        push: None,
        groups: [1; 3],
        indirect: None,
        ubos: vec![],
        sbufs: vec![],
        textures: vec![],
        samplers: Vec::new(),
        images: vec![bind(Stage::Compute, 0, 3)],
    });
    let s = sites(&detail);
    assert_eq!(s.len(), 1);
    assert_eq!(
        (s[0].key, s[0].stage, s[0].draw),
        ("cs", Stage::Compute, None)
    );
    assert_eq!(s[0].binds[0].handle, 9);
}

#[test]
fn a_sampled_texture_buffer_takes_its_handle_from_the_texture_binds() {
    let mut detail = FrameDetail::default();
    detail.dispatches.push(DispatchDetail {
        program: "cs".into(),
        push: None,
        groups: [1; 3],
        indirect: None,
        ubos: vec![],
        sbufs: vec![],
        textures: vec![bind(Stage::Compute, 2, 7)],
        samplers: Vec::new(),
        images: vec![bind(Stage::Compute, 2, 9)],
    });
    let s = sites(&detail);
    assert_eq!(s.len(), 1, "a stage with texture binds only is a site too");
    let decl = |sampled| Decl {
        reg: 2,
        sampled,
        dim: TextureKind::D2,
        img: ImgDecl {
            access: ImgAccess::Read,
            atomic: false,
            signed: false,
            buffer: true,
            float: true,
        },
    };
    assert_eq!(s[0].handle(&decl(true)), Some(7));
    assert_eq!(s[0].handle(&decl(false)), Some(9));
    assert_eq!(decl(true).code(), SAMPLED_BUFFER);
    assert_eq!(decl(false).code(), 0);
}

#[test]
fn an_atomic_or_written_image_counts_as_a_write() {
    let read = ImgDecl {
        access: ImgAccess::Read,
        atomic: false,
        signed: false,
        buffer: false,
        float: true,
    };
    let rw = ImgDecl {
        access: ImgAccess::ReadWrite,
        atomic: false,
        signed: false,
        buffer: false,
        float: true,
    };
    let atomic = ImgDecl {
        access: ImgAccess::Read,
        atomic: true,
        signed: true,
        buffer: false,
        float: true,
    };
    assert!(!read.writes());
    assert!(rw.writes());
    assert!(atomic.writes());
    assert_eq!((read.atomic_code(), atomic.atomic_code()), (0, 2));
}
