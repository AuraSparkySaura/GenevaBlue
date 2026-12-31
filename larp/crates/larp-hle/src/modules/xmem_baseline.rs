use super::*;

#[test]
fn exact_placeholders_follow_a_page_model() {
    // A run of equal nonzero labels is one known placeholder.
    let mut cells = [0usize; 32];
    let mut p = Placeholders::default();
    let mut seed = 0x6123_1199u32;
    for id in 1..=4096 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let start = (seed >> 27) as usize;
        let end = start + 1 + (seed as usize % (32 - start));
        let len = end - start;
        let split = (seed >> 10) % 3 == 1
            && cells[start] != 0
            && cells[start..end].iter().all(|&c| c == cells[start]);
        if split {
            p.split(start, len);
            let old = cells[start];
            for cell in &mut cells[end..] {
                if *cell == old {
                    *cell = 2 * id;
                }
            }
            cells[start..end].fill(2 * id + 1);
        } else {
            let touched = cells[start..end].to_vec();
            for cell in &mut cells {
                if touched.contains(cell) {
                    *cell = 0;
                }
            }
            if seed & 1 == 0 {
                p.one(start, len);
                cells[start..end].fill(2 * id + 1);
            } else {
                p.forget(start, len);
            }
        }
        let mut expected = std::collections::BTreeMap::new();
        let mut i = 0;
        while i < cells.len() {
            let first = i;
            i += 1;
            while i < cells.len() && cells[i] == cells[first] {
                i += 1;
            }
            if cells[first] != 0 {
                expected.insert(first, i - first);
                assert!(p.exact(first, i - first));
            }
        }
        assert_eq!(p.0, expected, "operation {id}");
    }
}

#[test]
fn reported_commit_rounds_the_limit_before_scaling() {
    for (limit, ceiling) in [
        (0, 0),
        (99, 0),
        (100, 85),
        (199, 85),
        (200, 170),
        (4096, 3400),
    ] {
        for used in [0, 1, 85, 86, 3400, usize::MAX] {
            assert_eq!(
                title_used(used, limit, TitleMemory::Kept),
                used.min(ceiling)
            );
            assert_eq!(title_used(used, limit, TitleMemory::Process), used);
        }
    }
}
