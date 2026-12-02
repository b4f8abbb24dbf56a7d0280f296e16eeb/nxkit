//! A Program data section with a compression layer (FS header 0x178) above its IVFC tree (issues #100, #113, #115,
//! #124). The RomFS tables lie after the file data at RomFS offsets, which are larger than the stored (compressed)
//! data level. Without the layer the extract read the tables past the end of the data level.
use super::*;

const APP: u64 = 0x0100_0000_0000_0000;

#[test]
fn compressed_program_data_is_read_through_its_compression_table() {
    use common::Stored::{Lz4, Plain, Zeros};
    let dir = common::tmp("compressed-program-data");
    let keys = common::write_keys(&dir);
    let first = b"first file before the zeros".to_vec();
    let last: Vec<u8> = (0..0x5000u32).map(|i| (i % 251) as u8).collect();
    let files = [
        ("first.txt", first.clone()),
        ("zeros.bin", vec![0; 0x20000]),
        ("last.bin", last.clone()),
    ];
    // the header stored as it is, then the first file and zeros as LZ4, zeros with no stored bytes, zeros as LZ4,
    // the last file and the tables stored as they are
    let ranges = [
        (0x200, Plain),
        (0x4000, Lz4),
        (0x10000, Zeros),
        (0x4000, Lz4),
        (0, Plain),
    ];
    let (data, image) = common::compressed_romfs_section(&files, &ranges);
    let tables = u64::from_le_bytes(image[0x18..0x20].try_into().unwrap());
    let stored = u64::from_le_bytes(
        data.fs[0x18 + 0x18 + 8..0x18 + 0x18 + 16]
            .try_into()
            .unwrap(),
    );
    assert!(
        tables > stored,
        "the fixture must place the tables past the stored data"
    );
    let mut title = common::title(0x80, APP, 0, 1, true);
    let (program, _) = common::nca(
        0,
        APP,
        vec![
            (
                0,
                common::pfs0_section(&[
                    ("main".into(), b"NSO0compressed".to_vec()),
                    ("main.npdm".into(), common::npdm(APP)),
                ]),
            ),
            (1, data),
        ],
    );
    title.files[0].1 = program;
    let base = dir.join("base.nsp");
    std::fs::write(&base, common::pfs0(&title.files)).unwrap();
    let args = Args {
        nsp_dir: base,
        keys: Some(keys),
        threads: 2,
        ..Args::default()
    };
    let progress = Progress::new(crate::events::Mode::Off, Box::new(std::io::sink()));
    let game = extract(&args, &progress).unwrap();
    let romfs: Vec<_> = all_files(&game)
        .into_iter()
        .filter(|(n, _)| n.starts_with("romfs/"))
        .collect();
    assert_eq!(
        romfs,
        vec![
            ("romfs/first.txt".into(), first),
            ("romfs/last.bin".into(), last),
            ("romfs/zeros.bin".into(), vec![0; 0x20000]),
        ]
    );
    common::cleanup(&dir);
}
