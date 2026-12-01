//! An absent Program data section is empty RomFS, while an invalid present section is an error.
use super::*;

const APP: u64 = 0x0100_0000_0000_0000;

fn main_nso(version: u32) -> Vec<u8> {
    // An uncompressed data segment with one word. The fused split reads this module.
    let mut nso = vec![0; 0x100];
    nso[..4].copy_from_slice(b"NSO0");
    nso[0x30..0x34].copy_from_slice(&0x100u32.to_le_bytes());
    nso[0x38..0x3c].copy_from_slice(&4u32.to_le_bytes());
    nso.extend_from_slice(&version.to_le_bytes());
    nso
}

fn package(version: u32, compressed: bool, data: Option<common::Section>) -> common::Files {
    let mut title = common::title(
        if version == 0 { 0x80 } else { 0x81 },
        APP,
        version,
        1,
        true,
    );
    let mut sections = vec![(
        0,
        common::pfs0_section(&[
            ("main".into(), main_nso(version)),
            ("main.npdm".into(), common::npdm(APP)),
        ]),
    )];
    if let Some(data) = data {
        sections.push((1, data));
    }
    let (program, plain) = common::nca(0, APP, sections);
    title.files[0].1 = if compressed {
        compressed_program(&program, &plain)
    } else {
        program
    };
    if compressed {
        title.files[0].0 = title.files[0].0.replace(".nca", ".ncz");
    }
    title.files
}

#[test]
fn absent_program_data_is_empty_for_nsp_nsz_and_code_only_updates() {
    let dir = common::tmp("absent-program-data");
    let keys = common::write_keys(&dir);
    let progress = Progress::new(crate::events::Mode::Off, Box::new(std::io::sink()));
    for (extension, compressed) in [("nsp", false), ("nsz", true)] {
        let base = dir.join(format!("base.{extension}"));
        let update = dir.join(format!("update.{extension}"));
        std::fs::write(&base, common::pfs0(&package(0, compressed, None))).unwrap();
        std::fs::write(&update, common::pfs0(&package(65536, compressed, None))).unwrap();
        let mut args = Args {
            nsp_dir: base,
            keys: Some(keys.clone()),
            threads: 2,
            ..Args::default()
        };
        for version in [0, 65536] {
            if version != 0 {
                args.update_inputs.push(update.clone());
            }
            let game = extract(&args, &progress).unwrap();
            assert_eq!(game.title_id, APP);
            assert_eq!(game.version, version);
            assert_eq!(game.modules, vec![("main".into(), main_nso(version))]);
            assert_eq!(game.npdm, common::npdm(APP));
            assert_eq!(game.name, "Test game");
            assert!(game.directories.iter().any(|p| p == "romfs"));
            assert!(!game.files.iter().any(|(p, _)| p.starts_with("romfs/")));
            assert!(game.files.iter().any(|(p, _)| p == "control.nacp"));
            assert!(game.files.iter().any(|(p, _)| p == "icon.jpg"));
            assert!(game.aoc.is_empty());
        }
        // `nxb extract` leaves `empty_romfs` false and rejects this code-only base.
        let e = nxb_extract::extract(&nxb_extract::Request {
            keys: keys.clone(),
            base: args.nsp_dir.clone(),
            out_base: dir.join("title"),
            ..Default::default()
        })
        .unwrap_err();
        assert!(e.to_string().contains("without a data section"), "{e}");
    }
    common::cleanup(&dir);
}

#[test]
fn invalid_present_program_data_never_falls_back_to_empty() {
    let dir = common::tmp("invalid-present-program-data");
    let keys = common::write_keys(&dir);
    let progress = Progress::new(crate::events::Mode::Off, Box::new(std::io::sink()));
    for unsupported in [false, true] {
        let mut data = common::romfs_section(&[("data", b"bytes".to_vec())]);
        if unsupported {
            data.fs[3] = 0xff;
        } else {
            data.bytes[0] ^= 1;
        }
        let base = dir.join("base.nsp");
        std::fs::write(&base, common::pfs0(&package(0, false, Some(data)))).unwrap();
        let args = Args {
            nsp_dir: base,
            keys: Some(keys.clone()),
            threads: 2,
            ..Args::default()
        };
        assert!(
            extract(&args, &progress).is_err(),
            "invalid present data became empty"
        );
    }
    common::cleanup(&dir);
}

#[test]
fn title_package_stage_keeps_base_files_for_a_code_only_update() {
    use crate::graph::Build;
    use crate::standalone::files;
    use std::sync::Arc;

    let dir = common::tmp("title-code-only-update");
    let args = Args {
        nsp_dir: dir.clone(),
        keys: Some(common::write_keys(&dir)),
        threads: 2,
        ..Args::default()
    };
    let base = dir.join("base.nsp");
    let update = dir.join("update.nsp");
    std::fs::write(&update, common::pfs0(&package(65536, false, None))).unwrap();
    let p = Arc::new(Progress::new(
        crate::events::Mode::Off,
        Box::new(std::io::sink()),
    ));
    std::fs::write(dir.join("game.tsv"), "shader_groups\t/=romfs\n").unwrap();
    for with_files in [true, false] {
        let expected = b"base resource";
        let data = with_files.then(|| common::romfs_section(&[("required", expected.to_vec())]));
        std::fs::write(&base, common::pfs0(&package(0, false, data))).unwrap();
        let src = crate::inputs::discover(&args).unwrap();
        let work = dir.join(if with_files {
            "with-files"
        } else {
            "without-files"
        });
        let b = Build {
            title: format!("{APP:016X}"),
            base: src.base.clone(),
            updates: src.updates.clone(),
            package: "v65536".into(),
            work: work.clone(),
            profile: (dir.clone(), Default::default()),
            shaders: work.join("shaders"),
            gpus: vec![],
            split: true,
            pipeline_lists: vec![],
            seeds: Default::default(),
            src,
        };
        files::extract(&args, &b, &p, 65536, "/required").unwrap();
        let base_image = std::fs::read(work.join("extract/v0/RomFS.img")).unwrap();
        let patch_dir = work.join("extract/v65536");
        let patch_image = std::fs::read(patch_dir.join("RomFS.img")).unwrap();
        assert_eq!(patch_image, base_image);
        let files = common::read_image(&patch_image);
        if with_files {
            assert_eq!(files, vec![("/required".into(), expected.to_vec())]);
        } else {
            assert!(files.is_empty());
            // The reference DMROMFS1 writer emits a 32-byte header and one 24-byte root entry.
            assert_eq!(patch_image.len(), 56);
            assert_eq!(
                nxb_model::sha256(&patch_image).to_string(),
                "c02e2e4d0309f054c33df1dd93fa8c1b73a95d6a87fba458768f633f53419154"
            );
        }
        assert_eq!(
            std::fs::read(patch_dir.join("ExeFS/main")).unwrap(),
            main_nso(65536)
        );
    }
    common::cleanup(&dir);
}

#[test]
fn declared_zero_length_program_section_is_invalid() {
    let dir = common::tmp("declared-empty-data");
    let mut data = common::romfs_section(&[("unused", b"bytes".to_vec())]);
    data.bytes.clear(); // A declared section at a nonzero offset, with equal start and end.
    let base = dir.join("base.nsp");
    std::fs::write(&base, common::pfs0(&package(0, false, Some(data)))).unwrap();
    let result = nxb_extract::extract(&nxb_extract::Request {
        keys: common::write_keys(&dir),
        base,
        out_base: dir.join("out"),
        empty_romfs: true,
        ..Default::default()
    });
    assert!(matches!(result, Err(nxb_extract::ExtractError::Format(_))));
    common::cleanup(&dir);
}

#[test]
fn a_missing_base_cannot_back_a_patch_and_a_manual_must_have_its_own_data() {
    let dir = common::tmp("missing-patch-base-and-manual-data");
    let base = dir.join("base.nsp");
    let update = dir.join("update.nsp");
    let mut req = nxb_extract::Request {
        keys: common::write_keys(&dir),
        base: base.clone(),
        out_base: dir.join("out"),
        updates: vec![(update.clone(), dir.join("patched"))],
        empty_romfs: true,
        html: true,
        ..Default::default()
    };
    std::fs::write(&base, common::pfs0(&package(0, false, None))).unwrap();
    let mut data = common::romfs_section(&[("data", b"new".to_vec())]);
    data.fs[4] = 4; // BKTR update data must refer to an existing base section.
    std::fs::write(&update, common::pfs0(&package(65536, false, Some(data)))).unwrap();
    let e = nxb_extract::extract(&req).unwrap_err();
    assert!(e.to_string().contains("missing base data"), "{e}");

    let data = common::romfs_section(&[("original", b"valid".to_vec())]);
    std::fs::write(&base, common::pfs0(&package(0, false, Some(data)))).unwrap();
    let e = nxb_extract::extract(&req).unwrap_err();
    assert!(
        e.to_string().contains("patch section without BKTR headers"),
        "{e}"
    );
    assert!(!dir.join("patched/RomFS.img").exists());

    let mut base_files = package(0, false, None);
    // The fixture meta lists this content ID. Give it an HtmlDocument without a data section.
    base_files[1].1 = common::nca(3, APP, vec![]).0;
    std::fs::write(&base, common::pfs0(&base_files)).unwrap();
    req.updates.clear();
    let e = nxb_extract::extract(&req).unwrap_err();
    assert!(e.to_string().contains("base HtmlDocument"), "{e}");
    common::cleanup(&dir);
}
