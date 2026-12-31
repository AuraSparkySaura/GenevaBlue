use super::*;

#[test]
fn texture_sides() {
    for (layout, access, sync, depth, expected) in [
        (6, 128, 16, false, (1, 2176, 528)),
        (1, 128, 1, false, (1, 2176, 1)),
        (19, 128, 128, false, (19, 2176, 640)),
        (3, 16, 128, true, (0, 0, 640)),
        (3, 16, 128, false, (3, 16, 128)),
        (3, 0x80000000, 0, true, (0, 0x80000000, 0)),
        (31, 128, 16, false, (0, 0, 1)),
        (5, 64, 32, true, (5, 64, 32)),
        (2, 8, 64, false, (2, 8, 64)),
    ] {
        assert_eq!(side(layout, access, sync, depth), expected);
    }
    assert_eq!(made_in(u32::MAX, false), 0);
    let writable: Vec<_> = (0..=31).filter(|&x| written_layout(x)).collect();
    assert_eq!(writable, [2, 3, 4, 8, 10, 20, 23]);
}

#[test]
fn what_is_made_ahead_is_waited_for_by_its_readers() {
    use windows::Win32::Graphics::Direct3D12::*;
    let (records, indices) = (D3D12_BARRIER_SYNC_EXECUTE_INDIRECT.0 as u32, D3D12_BARRIER_SYNC_INDEX_INPUT.0 as u32);
    let (args, index) = (D3D12_BARRIER_ACCESS_INDIRECT_ARGUMENT.0 as u32, D3D12_BARRIER_ACCESS_INDEX_BUFFER.0 as u32);
    for (r, i, sync, access) in [
        (true, false, records, args),
        (false, true, indices, index),
        (true, true, records | indices, args | index),
    ] {
        let g = behind_dispatches(r, i);
        assert_eq!((g.sync, g.access), ([128, sync], [16, access]));
    }
    let g = Wait::ClampAfter.global();
    assert_eq!((g.sync, g.access), (behind_dispatches(true, false).sync, behind_dispatches(true, false).access));
}

#[test]
fn compute_then_indirect_and_two_step_copy() {
    for (wait, stages, access) in [
        (Wait::ClampAfter, [128, 2048], [16, 512]),
        (Wait::CopyBefore, [4096, 512], [0, 0]),
        (Wait::CopyBetween, [512, 512], [2048, 1024]),
        (Wait::CopyAfter, [512, 1], [1024, 0]),
    ] {
        let g = wait.global();
        assert_eq!((g.sync, g.access), (stages, access));
    }
}
