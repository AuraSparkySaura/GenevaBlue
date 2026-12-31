//! A wait for everything, with every access by its name.
//!
//! In a global barrier COMMON is D3D12's word for any access there is. Intel's driver (32.0.101.9261, Arc 140T) does
//! more for the word than for all the names together: it writes the card's whole cache of 8 MB back to memory and
//! empties it, and what runs next reads all it needs in again. No named access does that, nor does a texture's
//! barrier with COMMON, nor a state change of the old kind. Measured on 24 December 2026 (two small
//! test programs): a job that reads 4 MB in random places takes 22 us behind named accesses and 73 behind COMMON; behind
//! one that wrote 4 MB, 40 and 118. The layer put such a wait before each of its own jobs, and the title asks for
//! some, about a hundred a frame in all.
//!
//! Setting `arc_named_waits`. Trial flag `waits_common`: as the callers ask, for the comparison.

use super::*;

const ACCESS_RENDER_TARGET: u32 = 0x8;
/// What a buffer is used for on a direct queue: vertices, constants, indices, unordered access, shader resource,
/// indirect arguments, a copy into it, one out of it. (No acceleration structure: the setting is for play without
/// rays, [`on`].)
const DIRECT: u32 = 0x1
    | 0x2
    | ACCESS_INDEX_BUFFER
    | ACCESS_UNORDERED_ACCESS
    | ACCESS_SHADER_RESOURCE
    | ACCESS_INDIRECT_ARGUMENT
    | ACCESS_COPY_DEST
    | ACCESS_COPY_SOURCE;
/// Of those what a compute list takes (D3D12's message 1332 for the others).
const COMPUTE: u32 = DIRECT & !(0x1 | ACCESS_INDEX_BUFFER);

/// Whether the waits that leave their accesses open get them by name.
pub(super) fn on() -> bool {
    // (The tests on the card: the setting is not theirs to give.)
    #[cfg(test)]
    if std::env::var_os("LARP_TEST_NAMED_WAITS").is_some() {
        return true;
    }
    static SET: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static BACK: crate::trial::Quick = crate::trial::Quick::new("waits_common");
    *SET.get_or_init(|| {
        let set = larp_core::config::active().arc_named_waits.unwrap_or(false);
        if set {
            tracing::info!("barriers: a wait for any access names them all, and the card's cache stays as it is (arc_named_waits)");
        }
        set
    }) && !BACK.on()
}

/// The accesses that go with the stages `sync`: D3D12 refuses a stage none of the accesses beside it belongs to.
/// None for a stage of none of these (targets, depth, resolves).
fn goes_with(sync: u32, compute: bool) -> Option<u32> {
    const SHADING: u32 = 0x8 | 0x10 | SYNC_COMPUTE_SHADING | SYNC_ALL_SHADING | 0x2000;
    if sync == SYNC_ALL {
        return Some(if compute { COMPUTE } else { DIRECT });
    }
    if sync == SYNC_NONE || sync & !(SHADING | SYNC_INDEX_INPUT | SYNC_COPY | SYNC_EXECUTE_INDIRECT) != 0 {
        return None;
    }
    let with = |stages: u32, access: u32| if sync & stages != 0 { access } else { 0 };
    Some(
        with(SHADING, 0x2 | ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE)
            | with(SYNC_INDEX_INPUT, ACCESS_INDEX_BUFFER)
            | with(SYNC_COPY, ACCESS_COPY_DEST | ACCESS_COPY_SOURCE)
            | with(SYNC_EXECUTE_INDIRECT, ACCESS_INDIRECT_ARGUMENT),
    )
}

/// `g` with the accesses it leaves open by their names, and as it is where it leaves none open behind it, or where
/// D3D12 would not take the names. A wait of everything for everything has a second and a third entry on a direct
/// list: what draws wrote to their targets and to depth, which goes with no other access.
pub(super) fn by_name(g: Global, compute: bool) -> impl Iterator<Item = Global> {
    let name = |side: usize| match g.access[side] {
        ACCESS_COMMON => goes_with(g.sync[side], compute),
        named => Some(named),
    };
    let named = match (name(0), name(1)) {
        (Some(before), Some(after)) if g.access[1] == ACCESS_COMMON => Some(Global { sync: g.sync, access: [before, after] }),
        _ => None,
    }
    .filter(Global::global_takes);
    let whole = named.is_some() && !compute && g == FULL;
    let drawn = [ACCESS_RENDER_TARGET, ACCESS_DEPTH_STENCIL_WRITE].map(|a| Global { sync: g.sync, access: [a, a] });
    std::iter::once(named.unwrap_or(g)).chain(drawn.into_iter().filter(move |_| whole))
}

/// Whether `list` is one for a compute queue.
pub(super) fn of_compute(list: &ID3D12GraphicsCommandList7) -> bool {
    use windows::Win32::Graphics::Direct3D12::D3D12_COMMAND_LIST_TYPE_COMPUTE;
    // SAFETY: a plain query of a live list.
    unsafe { list.GetType() == D3D12_COMMAND_LIST_TYPE_COMPUTE }
}

#[test]
fn a_wait_for_everything_names_every_access() {
    let every = |compute| by_name(FULL, compute).map(|g| (g.sync, g.access)).collect::<Vec<_>>();
    assert_eq!(every(false), [([1, 1], [0xe97, 0xe97]), ([1, 1], [0x8, 0x8]), ([1, 1], [0x20, 0x20])]);
    assert_eq!(every(true), [([1, 1], [0xe92, 0xe92])]);
}

#[test]
fn a_wait_names_what_its_stages_do_and_keeps_what_it_names() {
    let of = |sync: [u32; 2], access: [u32; 2]| {
        let out: Vec<_> = by_name(Global { sync, access }, false).map(|g| (g.sync, g.access)).collect();
        assert_eq!(out.len(), 1);
        out[0]
    };
    // Before and after a copy of the layer's, and ahead of the exposure's program.
    assert_eq!(of([0x1000, 0x200], [0, 0]).1, [0x92, 0xc00]);
    assert_eq!(of([0x200, 1], [0x400, 0]).1, [0x400, 0xe97]);
    assert_eq!(of([1, 0x80], [0, 0]).1, [0xe97, 0x92]);
    assert_eq!(of([0x80, 0x880], [0, 0]).1, [0x92, 0x292]);
    // Names already there, stages with other accesses, and accesses no global barrier joins stay.
    for (sync, access) in [([0x80, 0x80], [0x10, 0x80]), ([0x40, 1], [0, 0]), ([1, 0x20], [0, 0]), ([0, 1], [0, 0]), ([0x40, 1], [0x8, 0])] {
        assert_eq!(of(sync, access), (sync, access));
    }
}
