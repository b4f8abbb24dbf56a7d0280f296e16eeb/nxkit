//! Binary-search initial step tests for `gmem::update_table_into`.

use super::*;

#[test]
fn entry_zero_word_7_holds_exact_binary_search_step_and_finds_every_range() {
    let cases: &[(usize, u32)] = &[
        (0, 1),
        (1, 1),
        (2, 2),
        (3, 2),
        (4, 4),
        (130, 128),
        (350, 256),
        (ENTRIES - 1, 4096),
    ];
    for &(n, want) in cases {
        let t = build_table(
            (0..n as u64).map(|i| ((i + 1) * 0x2000, (i + 1) * 0x2000 + 0x1000, i * 0x100)),
        );
        let start_step = u32_at(&t.bytes, 28);
        assert_eq!((t.ranges.len(), start_step), (n + 1, want), "n={n}");
        let search = |addr: u64| {
            let (mut idx, mut step) = (0usize, start_step as usize);
            while step != 0 {
                if u64_at(&t.bytes, (idx + step) * ENTRY_BYTES) <= addr {
                    idx += step;
                }
                step >>= 1;
            }
            if addr < u64_at(&t.bytes, idx * ENTRY_BYTES + 8) {
                idx
            } else {
                0
            }
        };
        if n == 0 {
            assert_eq!(search(0x2000), 0);
            continue;
        }
        for k in [1, (n / 2).max(1), n] {
            let (lo, hi) = t.ranges[k];
            assert_eq!((search(lo), search(hi - 1), search(hi)), (k, k, 0));
        }
        assert_eq!(search(0x100), 0);
    }
}
