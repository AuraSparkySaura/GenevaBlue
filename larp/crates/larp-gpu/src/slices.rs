//! geneva (24 and 27 Dec 2026): depth textures of several slices without the copies into their twins and back.
//!
//! Each time the title draws a lamp's shadows (render phase 21) it takes the lamp's picture into the unordered layout
//! and out of it again, for a compute program that may first copy slices of still shadows into the slices it then
//! draws what moves into (`CS_DepthCopy`). On the console a program writes a depth texture as any other; here it
//! writes the texture's colour twin, so each of these waits copied the texture (`HostList::twin_in`, `twin_out`):
//! by night and in lit rooms 4 to 6 ms a frame with the program (Arc 140T, the heavy frames of two long sessions),
//! nearly all of it for pictures no program wrote.
//!
//! With the flag `slice_copies` the twin of such a texture holds nothing between two commands ([`alone`]): the depth
//! texture always holds everything, and the title's waits copy nothing. Its copy program goes out as copies of slices
//! into the depth texture itself ([`pairs`]). Any other program that names the twin finds in it what the texture
//! holds, copied in right ahead of it, and what it leaves there is copied back behind it, in the same list
//! ([`HostList::names_twin`]): nothing hangs on the order in which the title's threads record its lists.
//!
//! geneva (28 Dec 2026): so do the lamps' pictures of one slice ([`lamp`]), 2.5 copies a frame in one run (22,865 frames)
//! against 1.0 of several slices: each cost its twin's copy, the program and the copy back. And the stencil plane of the tiled
//! lighting's picture stays where it is around the one program that names only the depth plane's twin ([`leaves_stencil`]).
//!
//! [`HostList::names_twin`]: crate::host::HostList::names_twin

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The title's copy program (`CS_DepthCopy`).
pub(crate) const DEPTH_COPY: &str = "ec982aaadc623a49";
/// The title's program that enlarges the picture's depth to the screen's size (`CS_DepthUpscale`), for what it draws with a
/// depth test into the enlarged picture.
pub(crate) const DEPTH_ENLARGED: &str = "53bf43a0abccda0e";

/// geneva (28 Dec 2026): whether the enlarged depth is made only where a command names it. In none of 37 recorded frames of
/// nine runs did one, and its program and the copy out of its twin were 0.31 ms of every frame. Both are taken
/// out of the recording as it is sent, where no list behind it in the send names the texture
/// (`crate::host::leave_out_spares`). Named by a list of a later send all the same, it is made from there on, as before: that
/// one frame has an older one's. Not with the trial flag `enlarged_always`.
pub(crate) fn spared() -> bool {
    static ALWAYS: crate::trial::Quick = crate::trial::Quick::new("enlarged_always");
    !ALWAYS.on() && !SPARED_WRONGLY.load(Relaxed)
}

/// The depth texture (its host copy's address) whose making was left out last, until it is made again; 0: none.
pub(crate) static SPARED_LAST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// One was named after it was left out.
static SPARED_WRONGLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The making of one was left out.
pub(crate) fn spared_one() {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Relaxed) + 1;
    if n.is_power_of_two() {
        tracing::info!(n, "enlarged depth: not made, as nothing names it");
    }
}

/// A list names the one left out last.
pub(crate) fn spared_wrongly() {
    if !SPARED_WRONGLY.swap(true, Relaxed) {
        tracing::warn!("enlarged depth: named in a later send than the one it was left out of; it is made in every frame from here on");
    }
}

/// The texels one of its groups copies in each direction.
const GROUP: u32 = 32;

pub(crate) fn asked() -> bool {
    static ON: crate::trial::Quick = crate::trial::Quick::new("slice_copies");
    ON.on()
}

/// Whether `depth` holds everything itself, its twin nothing between two commands: a depth texture of several slices
/// without a stencil plane, or a lamp's of one ([`lamp`]).
pub(crate) fn alone(depth: &crate::resource::HostTexture, twin: &crate::resource::Twin) -> bool {
    let [_, slices, planes] = depth.shape();
    (slices >= 2 || twin.lamp) && planes == 1 && twin.through.is_none() && asked()
}

/// geneva (28 Dec 2026): whether a depth texture of one slice, with unordered access, is a lamp's picture: `format` the family of the
/// title's format, its sides, its levels. The title takes two other kinds of one slice into the unordered layout (recorded frames
/// of three runs): the tiled lighting's, with a stencil plane, and the full size depth that
/// `CS_DepthUpscale` writes whole; that one is copied back once and stays as it was (1080 is no multiple of 64).
///
/// Asked once for each texture, when its twin is made, which keeps the answer: with waits that go one way and programs that go
/// the other a texture loses what it holds, and the title keeps a still picture for as long as the lamp is near. So
/// `no_single_slices` is a flag for a whole run, not for a trial in one.
pub(crate) fn lamp(format: u32, sides: [u64; 2], levels: u16) -> bool {
    static OFF: crate::trial::Quick = crate::trial::Quick::new("no_single_slices");
    of_a_lamp(format, sides, levels) && !OFF.on()
}

fn of_a_lamp(format: u32, sides: [u64; 2], levels: u16) -> bool {
    const SIXTEEN_BITS: u32 = 53;
    format == SIXTEEN_BITS && levels == 1 && sides.iter().all(|&side| side != 0 && side.is_multiple_of(u64::from(2 * GROUP)))
}

/// geneva (28 Dec 2026): the title's program that writes each pixel's kind of material into the depth plane of the tiled lighting's
/// picture (`CS_MaterialTilesInitial`). Its one view of the picture is of that plane (recorded frames of a street) and
/// it stores floats alone, which the stencil plane's twin does not take.
const MATERIAL_TILES: &str = "bad01f53f53248e5";

/// Whether the program `hash` neither reads nor writes the twin of a stencil plane, though its list has the texture in the unordered
/// layout. By name: any other is given the twin with what the plane holds, as before.
pub(crate) fn leaves_stencil(hash: &str) -> bool {
    hash == MATERIAL_TILES
}

/// Whether the twin of a stencil plane is given what the plane holds only ahead of a program that may name it (or at the list's end).
/// (A list goes one way or the other as a whole: `HostList::stencil_later` decides it, so a trial may change this in a run.)
pub(crate) fn stencils_late() -> bool {
    static OFF: crate::trial::Quick = crate::trial::Quick::new("stencil_at_once");
    !OFF.on()
}

std::thread_local! {
    static COPYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether what this thread records just now is the title's copy program, to go out as copies of slices: the twin it
/// names is neither read nor written.
pub(crate) fn copying() -> bool {
    COPYING.get()
}

/// `record`, with [`copying`] saying `so`.
pub(crate) fn while_copying<T>(so: bool, record: impl FnOnce() -> T) -> T {
    COPYING.set(so);
    let done = record();
    COPYING.set(false);
    done
}

/// A texture as a view shows it: the size of the level it shows, levels and slices of the texture, the level, the
/// first slice, and what a texel is read or written as, where that is its bits (`plain`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shown {
    pub(crate) size: [u32; 2],
    pub(crate) levels: u32,
    pub(crate) slices: u32,
    pub(crate) level: u32,
    pub(crate) first: u32,
    pub(crate) plain: Option<u32>,
}

/// What a texel of host format `texture` goes in and out as through a view of format `view` (0: none given), if those
/// are its bits as they lie: 16 bits as steps (56) and 32 as a float (41), the forms a depth texture and its twin
/// have. (With [`crate::resource::depth16_as_32`] the title's 16 bits are the host's 32.)
pub(crate) fn plain(texture: u32, view: u32) -> Option<u32> {
    let wide = crate::resource::depth16_as_32();
    match (crate::resource::family(texture), crate::resource::pc_format(view)) {
        (53, 0 | 53 | 55 | 56) => Some(56),
        (39, 0 | 39 | 40 | 41) => Some(41),
        (39, 53 | 55 | 56) if wide => Some(41),
        _ => None,
    }
}

/// The subresources (from, to) that the title's program copies as they are, dispatched in `groups` with `scale`
/// (of a texel, to the place it reads) and the slices `from` and `to` it begins at; none where it does anything else
/// than copy whole levels of the same size and form.
pub(crate) fn pairs(source: Shown, target: Shown, scale: [f32; 2], [from, to]: [u32; 2], groups: [u32; 3]) -> Option<Vec<(u32, u32)>> {
    let whole = |i: usize| {
        let texels = target.size[i];
        texels != 0 && groups[i].saturating_mul(GROUP) >= texels && (scale[i] * texels as f32 - 1.0).abs() < 1.0 / 1024.0
    };
    if source.size != target.size || source.plain.is_none() || source.plain != target.plain || !whole(0) || !whole(1) {
        return None;
    }
    let count = groups[2];
    let all = |s: Shown, at: u32| {
        let first = s.first.checked_add(at)?;
        (s.level < s.levels && first.checked_add(count)? <= s.slices).then_some(first)
    };
    let (from, to) = (all(source, from)?, all(target, to)?);
    let pair = |i| (source.level + (from + i) * source.levels, target.level + (to + i) * target.levels);
    (count != 0).then(|| (0..count).map(pair).collect())
}

/// Since the last report: copies between a texture and its twin left out at the title's waits; twins given to a program
/// after all; the title's copies made as copies of slices, their slices, and those its program made after all; stencil planes
/// left where they are.
static SAID: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
pub(crate) const LEFT_OUT: usize = 0;
pub(crate) const GIVEN: usize = 1;
pub(crate) const COPIES: usize = 2;
pub(crate) const SLICES: usize = 3;
pub(crate) const NOT: usize = 4;
pub(crate) const STENCILS: usize = 5;

pub(crate) fn add(what: usize, n: usize) {
    SAID[what].fetch_add(n as u64, Relaxed);
}

/// A line for the log; none where nothing was asked.
pub(crate) fn said(frames: f64) -> Option<String> {
    let s = SAID.each_ref().map(|c| c.swap(0, Relaxed));
    (s.iter().any(|&n| n != 0)).then(|| {
        format!(
            "slice copies, of {frames:.0} frames: {} of the title's made as copies of {} slices, {} by its own program; copies between depth \
             textures of slices and their twins: {} left out at its waits, {} made there and back for a program; {} stencil planes left where they are",
            s[COPIES], s[SLICES], s[NOT], s[LEFT_OUT], s[GIVEN], s[STENCILS],
        )
    })
}

#[test]
fn a_lamp_s_picture_of_one_slice_is_copied_as_one() {
    for size in [[1536u32, 1536], [768, 768], [512, 384]] {
        assert!(of_a_lamp(53, size.map(u64::from), 1), "{size:?}");
        let shown = Shown { size, levels: 1, slices: 1, level: 0, first: 0, plain: Some(41) };
        let groups = [size[0] / GROUP, size[1] / GROUP, 1];
        assert_eq!(pairs(shown, shown, size.map(|s| 1.0 / s as f32), [0, 0], groups), Some(vec![(0, 0)]), "{size:?}");
    }
    // The depth the title makes at the screen's size; the tiled lighting's; one of 32 bits; one with levels; nothing.
    for (format, sides, levels) in [(53, [1920, 1080], 1), (44, [960, 544], 1), (39, [1536, 1536], 1), (53, [1536, 1536], 2), (53, [0, 0], 1)] {
        assert!(!of_a_lamp(format, sides, levels), "{format} {sides:?} {levels}");
    }
}

#[test]
fn one_program_alone_leaves_the_stencil_plane_s_twin_alone() {
    assert!(leaves_stencil("bad01f53f53248e5"));
    // (CS_GenerateMaterialMasks writes both planes.)
    assert!(!leaves_stencil("f0c91b4d2578f5bf") && !leaves_stencil(DEPTH_COPY) && !leaves_stencil(""));
}

#[test]
fn only_whole_slices_of_one_size_and_form_are_copied_as_slices() {
    let source = Shown { size: [512, 512], levels: 1, slices: 40, level: 0, first: 0, plain: Some(56) };
    let target = Shown { slices: 16, first: 2, ..source };
    let scale = [1.0 / 512.0; 2];
    let asked = |s, t, scale, at, groups| pairs(s, t, scale, at, groups);
    // Slices 7, 8 and 9 into 3, 4 and 5 (the view begins at slice 2).
    assert_eq!(asked(source, target, scale, [7, 1], [16, 16, 3]), Some(vec![(7, 3), (8, 4), (9, 5)]));
    // More groups than the slice has room for write nothing past it.
    assert!(asked(source, target, scale, [7, 1], [17, 16, 3]).is_some());
    // A part of a slice; another size; another scale; another form; past the end; nothing.
    assert_eq!(asked(source, target, scale, [7, 1], [15, 16, 3]), None);
    assert_eq!(asked(Shown { size: [1024, 1024], ..source }, target, scale, [7, 1], [16, 16, 3]), None);
    assert_eq!(asked(source, target, [1.0 / 1024.0, 1.0 / 512.0], [7, 1], [16, 16, 3]), None);
    assert_eq!(asked(source, target, [0.0; 2], [7, 1], [16, 16, 3]), None);
    assert_eq!(asked(source, target, [f32::NAN; 2], [7, 1], [16, 16, 3]), None);
    assert_eq!(asked(Shown { plain: Some(41), ..source }, target, scale, [7, 1], [16, 16, 3]), None);
    assert_eq!(asked(Shown { plain: None, ..source }, Shown { plain: None, ..target }, scale, [7, 1], [16, 16, 3]), None);
    assert_eq!(asked(source, target, scale, [38, 1], [16, 16, 3]), None);
    assert_eq!(asked(source, target, scale, [7, 12], [16, 16, 3]), None);
    assert_eq!(asked(source, target, scale, [u32::MAX, 1], [16, 16, 3]), None);
    assert_eq!(asked(source, target, scale, [7, 1], [16, 16, 0]), None);
    // Subresources go by levels first.
    let (s, t) = (Shown { levels: 3, level: 1, size: [256, 256], ..source }, Shown { levels: 2, level: 1, size: [256, 256], ..target });
    assert_eq!(asked(s, t, [1.0 / 256.0; 2], [2, 0], [8, 8, 2]), Some(vec![(7, 5), (10, 7)]));
}
