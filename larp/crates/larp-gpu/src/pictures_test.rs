//! What the host makes of the title's small whole-number pictures.
use super::*;

/// A 2D texture's description as the title gives it.
fn title(width: u32, height: u32, format: u32, flags: u32) -> ResourceDesc {
    const TEXTURE_2D: u32 = 3;
    let layers_and_levels = 1 | 1 << 16;
    ResourceDesc::from_words(&[TEXTURE_2D, 0, 0, 0, width, 0, height, layers_and_levels, format, 1, 0, 0, flags, 0])
}
const TARGET: u32 = 1;
const UNORDERED: u32 = 4;

#[test]
fn an_8_bit_whole_number_target_is_32_bit() {
    let host = |format, flags| host_desc(&title(240, 136, format, flags), false).format;
    assert_eq!(host(WHOLE_8, TARGET | UNORDERED), WHOLE_32);
    assert_eq!(host(WHOLE_8, TARGET), WHOLE_32);
    // Those the title copies into from memory stay.
    assert_eq!(host(WHOLE_8, UNORDERED), WHOLE_8);
    assert_eq!(host(WHOLE_8, 0), WHOLE_8);
    // The pipelines name a target's format alone.
    assert_eq!(target_format(WHOLE_8), WHOLE_32);
    for other in [28, 41, 42, 57, 61] {
        assert_eq!(host(other, TARGET | UNORDERED), other);
    }
}

#[test]
fn a_view_in_its_own_format_is_one_of_the_32_bit_copy() {
    let target = title(240, 136, WHOLE_8, TARGET | UNORDERED);
    assert!(same_shape(&target, &title(240, 136, WHOLE_8, 0)));
    assert!(!same_shape(&target, &title(240, 136, 61, 0)));
    assert!(same_shape(&title(240, 136, WHOLE_8, UNORDERED), &title(240, 136, 61, 0)));
    assert!(whole_stand_in(&target, &host_desc(&target, false)));
    assert!(!whole_stand_in(&title(8, 8, WHOLE_32, UNORDERED), &host_desc(&title(8, 8, WHOLE_32, UNORDERED), false)));
}

#[test]
fn views_and_clears_follow_the_copy() {
    let target = title(240, 136, WHOLE_8, TARGET | UNORDERED);
    // Its own format and its family's other ones; not what is no view of it.
    for view in [60, 61, WHOLE_8, 64] {
        assert!(stand_in_view(view, WHOLE_32), "{view}");
    }
    for (view, own) in [(WHOLE_32, WHOLE_32), (41, WHOLE_32), (WHOLE_8, 60), (61, WHOLE_8), (28, 28)] {
        assert!(!stand_in_view(view, own), "{view} on {own}");
    }
    assert_eq!(clear_format(WHOLE_8, &target, &host_desc(&target, false)), WHOLE_32);
    // A typeless 8-bit target keeps its format, and its clear value too.
    let typeless = title(240, 136, 60, TARGET);
    assert_eq!((host_desc(&typeless, false).format, clear_format(WHOLE_8, &typeless, &host_desc(&typeless, false))), (60, WHOLE_8));
}

#[test]
fn one_the_title_s_cpu_reads_keeps_its_format() {
    // The water's tile maps, which the CPU reads by the byte.
    for (w, h) in [(2048, 128), (4096, 64)] {
        let map = title(w, h, WHOLE_8, TARGET | UNORDERED);
        let host = host_desc(&map, true);
        assert_eq!((host.format, host.flags), (WHOLE_8, TARGET | UNORDERED));
        assert!(!whole_stand_in(&map, &host));
        assert_eq!(clear_format(WHOLE_8, &map, &host), WHOLE_8);
        // It still has room behind it for a 32-bit atomic.
        assert_eq!(crate::poolheap::room(&host.host_layout()), 4);
        assert_eq!(host_desc(&map, false).format, WHOLE_32);
    }
    // Any other format is as without the reader.
    for format in [16, 41, 50, 54, 57, 61, 67] {
        let one = title(64, 64, format, UNORDERED);
        assert_eq!(host_desc(&one, true).format, host_desc(&one, false).format, "{format}");
    }
}

#[test]
fn a_narrow_picture_programs_write_has_room() {
    let room = |format, flags| crate::poolheap::room(&host_desc(&title(240, 136, format, flags), false).host_layout());
    assert_eq!(room(57, UNORDERED), 4);
    assert_eq!(room(WHOLE_8, UNORDERED), 4);
    assert_eq!(room(WHOLE_8, 0), 1);
    assert_eq!(room(WHOLE_8, TARGET | UNORDERED), 1);
    assert_eq!(room(WHOLE_32, UNORDERED), 1);
    assert_eq!(room(28, UNORDERED), 1);
}

/// The two on this machine's card, as the title's own objects are made.
#[test]
#[ignore = "requires a local graphics device"]
fn the_card_makes_both() {
    let host = crate::host::host().expect("graphics device");
    const COMMON: u32 = 0;
    let make = |desc: &ResourceDesc| host_texture(desc, COMMON, std::ptr::null(), Some(&[]), 0, false).expect("a texture").0;
    let (mask, tiles) = (title(240, 136, WHOLE_8, TARGET | UNORDERED), title(240, 136, 57, UNORDERED));
    // SAFETY: plain queries of live textures.
    unsafe {
        let mask = make(&mask).GetDesc();
        assert_eq!((mask.Format.0 as u32, mask.Width, mask.Height), (WHOLE_32, 240, 136));
        assert_eq!(make(&tiles).GetDesc().Format.0, 57);
        let (heap, at) = crate::poolheap::roomy(host, &host_desc(&tiles, false).host_layout()).expect("a heap");
        let own = host.device.GetResourceAllocationInfo(0, &[host_desc(&tiles, false).host_layout()]).SizeInBytes;
        assert_eq!((heap.GetDesc().SizeInBytes, at), (own * 4, 0));
        assert!(host.device.GetDeviceRemovedReason().is_ok());
    }
}
