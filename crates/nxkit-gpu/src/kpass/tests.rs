use super::*;

#[test]
fn topology_tris_covers_single_and_two_triangle_quads() {
    assert_eq!(topology_tris(4, 3), Some(([0, 1, 2], [0, 0, 0], 1)));
    assert_eq!(topology_tris(4, 6), Some(([0, 1, 2], [3, 4, 5], 2)));
    // Strip flips winding on odd triangle.
    assert_eq!(topology_tris(5, 4), Some(([0, 1, 2], [2, 1, 3], 2)));
    assert_eq!(topology_tris(7, 4), Some(([0, 1, 2], [0, 2, 3], 2)));
    assert_eq!(topology_tris(7, 6), None);
    assert_eq!(topology_tris(4, 9), None);
}

#[test]
fn format_and_blend_filters_reject_unsupported_states() {
    assert!(format_supported(Format::Rg11B10Float));
    assert!(format_supported(Format::Rgba16Float));
    assert!(format_supported(Format::Rgba8Unorm));
    assert!(!format_supported(Format::Rgba8UnormSrgb));
    assert!(!format_supported(Format::Depth32Float));
    assert!(!format_supported(Format::R32Uint));

    let mut b = crate::detail::BlendDetail::default();
    assert!(blend_supported(&b, Format::Rg11B10Float));
    assert!(blend_supported(&b, Format::Rgba8Unorm));
    b.enable = true;
    b.src_rgb = 5;
    b.dst_rgb = 6;
    assert!(blend_supported(&b, Format::Rg11B10Float));
    assert!(!blend_supported(&b, Format::Rgb9E5Float));
    assert!(blend_supported(&b, Format::Rgba8Unorm));
    assert!(blend_supported(&b, Format::Rgba16Float));
    b.src_rgb = 0x10;
    assert!(!blend_supported(&b, Format::Rgba8Unorm));
    assert!(!blend_supported(&b, Format::Rgba16Float));
}

#[test]
fn mixed_target_exclusion_propagates_to_fixed_point() {
    let mut candidates = vec![
        (0, [TexId(10), TexId(0), TexId(0), TexId(0)], 1, true),
        (1, [TexId(10), TexId(20), TexId(0), TexId(0)], 2, true),
        (2, [TexId(30), TexId(0), TexId(0), TexId(0)], 1, true),
    ];
    let mut non_kpass = FastSet::default();
    non_kpass.insert(TexId(20));
    exclude_mixed_targets(&mut candidates, &mut non_kpass);
    assert!(!candidates[0].3);
    assert!(!candidates[1].3);
    assert!(candidates[2].3);
}

#[test]
fn singleton_runs_are_dropped_while_synced_pairs_survive_and_propagate() {
    let kinds = [
        PassKind::Render, // 0: candidate 0
        PassKind::Sync,   // 1: transparent sync
        PassKind::Render, // 2: candidate 1 (2-pass run with 0)
        PassKind::Render, // 3: non-kpass breaks run
        PassKind::Render, // 4: isolated singleton -> dropped, puts TexId(3) in non_kpass
        PassKind::Render, // 5: non-kpass breaks run
        PassKind::Render, // 6: candidate 3 (paired with 7)
        PassKind::Render, // 7: candidate 4 (shares TexId(3) -> dropped, leaving 6 as singleton -> dropped)
    ];
    let mut candidates = vec![
        (0, [TexId(1), TexId(0), TexId(0), TexId(0)], 1, true),
        (2, [TexId(2), TexId(0), TexId(0), TexId(0)], 1, true),
        (4, [TexId(3), TexId(0), TexId(0), TexId(0)], 1, true),
        (6, [TexId(4), TexId(0), TexId(0), TexId(0)], 1, true),
        (7, [TexId(3), TexId(0), TexId(0), TexId(0)], 1, true),
    ];
    let mut non_kpass = FastSet::default();
    filter_candidates(
        kinds.len(),
        |i| kinds[i],
        None,
        &mut candidates,
        &mut non_kpass,
    );
    // Passes 0 and 2 are separated only by Sync -> kept as a 2-pass run.
    assert!(candidates[0].3);
    assert!(candidates[1].3);
    // Pass 4 is an isolated singleton -> dropped, adding TexId(3) to non_kpass.
    assert!(!candidates[2].3);
    // Pass 7 shares TexId(3) -> dropped as mixed, turning Pass 6 into a singleton -> also dropped!
    assert!(!candidates[4].3);
    assert!(!candidates[3].3);
}
