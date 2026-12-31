//! geneva (28 Dec 2026): the darkened rim of the picture, `vignette` and `dark_edges`.
//!
//! The title darkens the rim of its picture in two ways, both in the program that finishes it:
//!
//! - a round vignette with the strength, colour and radii of the hour (`postfx_vignette_*`). Where no hour says
//!   otherwise it is black and at full strength: the middle of a side keeps about half of its light and a corner a
//!   fifth. Aiming and driving fast bring a stronger one through the same values;
//! - the screen's gradient (`postfx_grad_*`): the whole picture times one colour from top to bottom and one from
//!   side to side, white where no hour gives one, with a part that follows the light of the scene.
//!
//! `vignette = 0` leaves the first out and `dark_edges = 0` the second. While the title runs F5 goes on to the next
//! of three ways: no vignette, neither of the two, both as the title has them.
//!
//! Where: once a frame one function of the title's makes the settings of the picture's effects from the hour's
//! values, and no other code of the title names these values. Its one call is sent here (`apps/larp` `hooks.rs`
//! `picture_edges`): what is left out is set to what does nothing before it and put back behind it, so the values
//! stay the title's. No program of the card is touched. The vignettes that effects ask for (being hurt and the like)
//! are the title's own words to the player and stay; the log says which came.
//!
//! The place of the function and the numbers of the values are from larp-battlemage (GPL-3.0-or-later, its
//! `crates/larp-hle/src/screenfx.rs`), compared with the image: the title's table of these values has the hashes of
//! the names above at these numbers. Two things are otherwise here: the gradient's part that follows the scene is
//! left out with it (its values are 0 in that table), and nothing is put back into the lists of asked vignettes,
//! which the title empties itself as it reads them.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

/// What is left out, as bits.
const VIGNETTE: u8 = 1;
const GRADIENT: u8 = 2;

/// Some of the hour's values, by their number in the title's array: the first, how many, and what does nothing.
type Values = (usize, usize, f32);

/// `postfx_vignette_intensity`.
const OF_VIGNETTE: &[Values] = &[(0x2e5, 1, 0.0)];
/// `postfx_grad_{top,middle,bottom}_col_{r,g,b}`, two factors of each, the four of the part that follows the scene;
/// then the same for `{left,center,right}`. What does nothing is what the title's table has where no hour gives one.
const OF_GRADIENT: &[Values] = &[
    (0x2af, 9, 1.0),
    (0x2bb, 6, 1.0),
    (0x2c1, 4, 0.0),
    (0x2c5, 9, 1.0),
    (0x2d1, 6, 1.0),
    (0x2d7, 4, 0.0),
];
/// As many as both together.
const MOST: usize = 39;

/// Each value of what is left out, with what does nothing.
fn each(out: u8) -> impl Iterator<Item = (usize, f32)> {
    let part = move |bit: u8, of: &'static [Values]| of.iter().filter(move |_| out & bit != 0);
    part(VIGNETTE, OF_VIGNETTE)
        .chain(part(GRADIENT, OF_GRADIENT))
        .flat_map(|&(first, many, nothing)| (first..first + many).map(move |i| (i, nothing)))
}

static OUT: OnceLock<AtomicU8> = OnceLock::new();
/// The title's function was found and is reached through here.
static PLACED: AtomicBool = AtomicBool::new(false);
/// The key has changed it: the window's title says it from then on.
static CHANGED: AtomicBool = AtomicBool::new(false);

fn out() -> &'static AtomicU8 {
    OUT.get_or_init(|| {
        let cfg = larp_core::config::active();
        let bit = |kept: Option<bool>, bit: u8| if kept == Some(false) { bit } else { 0 };
        AtomicU8::new(bit(cfg.vignette, VIGNETTE) | bit(cfg.dark_edges, GRADIENT))
    })
}

fn name(out: u8) -> &'static str {
    match out {
        0 => "vignette and dark edges on",
        VIGNETTE => "no vignette",
        GRADIENT => "no dark edges",
        _ => "no vignette, no dark edges",
    }
}

/// The way after this one.
fn next(out: u8) -> u8 {
    match out {
        0 => VIGNETTE,
        VIGNETTE => VIGNETTE | GRADIENT,
        _ => 0,
    }
}

/// The title's function is reached through [`around`] from now on.
pub fn placed() {
    PLACED.store(true, Relaxed);
    tracing::info!("picture's rim: {} (F5 goes on to the next way)", name(out().load(Relaxed)));
}

/// A press of the key.
pub fn key() {
    if !PLACED.load(Relaxed) {
        return;
    }
    let new = next(out().load(Relaxed));
    out().store(new, Relaxed);
    CHANGED.store(true, Relaxed);
    tracing::info!("picture's rim: {} from now on (a key)", name(new));
}

/// For the window's title.
pub(crate) fn note() -> String {
    if !CHANGED.load(Relaxed) {
        return String::new();
    }
    format!(" | {}", name(out().load(Relaxed)))
}

/// Runs the title's function that makes the settings of the picture's effects, without what is left out.
///
/// # Safety
/// `values` is the title's array of the hour's values (0x2f6 of them and more), which nothing writes while its own
/// function reads it; `asked` are its two lists of asked vignettes, 0x110 bytes each.
pub unsafe fn around(values: *mut f32, asked: [*const u8; 2], own: impl FnOnce() -> u64) -> u64 {
    // SAFETY: the caller's array and lists.
    unsafe {
        watch(values);
        watch_asked(asked);
        with(values, if crate::trial::flag("title_edges") { 0 } else { out().load(Relaxed) }, own)
    }
}

/// # Safety
/// As [`around`].
unsafe fn with(values: *mut f32, out: u8, own: impl FnOnce() -> u64) -> u64 {
    let mut was = [0.0f32; MOST];
    for (was, (i, nothing)) in was.iter_mut().zip(each(out)) {
        // SAFETY: a number inside the caller's array.
        unsafe {
            *was = values.add(i).read();
            values.add(i).write(nothing);
        }
    }
    let back = own();
    for (was, (i, _)) in was.iter().zip(each(out)) {
        // SAFETY: as above.
        unsafe { values.add(i).write(*was) };
    }
    back
}

/// The first and the last but one of the values the log tells of.
const FIRST: usize = 0x2af;
const END: usize = 0x2ea;

/// The title's own rim in words: the vignette's strength, colour, radii and size; the gradient's colours with their
/// second factor, then the first factors and the part that follows the scene.
fn said(v: &[f32; END - FIRST]) -> String {
    let at = |i: usize| v[i - FIRST];
    let colour = |i: usize, by: usize| format!("{:.2} {:.2} {:.2}", at(i) * at(by), at(i + 1) * at(by), at(i + 2) * at(by));
    let line = |i: usize, many: usize| (i..i + many).map(|i| format!("{:.2}", at(i))).collect::<Vec<_>>().join(" ");
    format!(
        "vignette {:.2} of colour {} from {:.2} to {:.2}, size {}; top {} | middle {} | bottom {} (by {}; scene {}); left {} | centre {} | right {} (by {}; scene {})",
        at(0x2e5),
        line(0x2e2, 3),
        at(0x2e8),
        at(0x2e9),
        line(0x2e6, 2),
        colour(0x2af, 0x2be),
        colour(0x2b2, 0x2bf),
        colour(0x2b5, 0x2c0),
        line(0x2bb, 3),
        line(0x2c1, 4),
        colour(0x2c5, 0x2d4),
        colour(0x2c8, 0x2d5),
        colour(0x2cb, 0x2d6),
        line(0x2d1, 3),
        line(0x2d7, 4),
    )
}

/// The title's own values into the log when they have changed, looked at every 512th frame.
///
/// # Safety
/// As [`around`].
unsafe fn watch(values: *const f32) {
    static FRAMES: AtomicU32 = AtomicU32::new(0);
    static LAST: Mutex<String> = Mutex::new(String::new());
    if FRAMES.fetch_add(1, Relaxed) % 512 != 0 {
        return;
    }
    // SAFETY: inside the caller's array.
    let own = unsafe { values.add(FIRST).cast::<[f32; END - FIRST]>().read() };
    let now = said(&own);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != now {
        tracing::info!("picture's rim, the title's own: {now}");
        *last = now;
    }
}

/// The vignettes effects ask for, each kind (list, place and colour) once in the log. They stay.
///
/// # Safety
/// As [`around`].
unsafe fn watch_asked(asked: [*const u8; 2]) {
    static SEEN: Mutex<Vec<(usize, usize, u32)>> = Mutex::new(Vec::new());
    for (list, at) in asked.into_iter().enumerate() {
        for place in 0..4 {
            // SAFETY: four entries of 0x40 bytes behind the list's first 0x10.
            let (strength, colour, radii) = unsafe {
                let entry = at.add(0x10 + 0x40 * place);
                (
                    entry.add(0x30).cast::<f32>().read_unaligned(),
                    entry.add(0x34).cast::<u32>().read_unaligned(),
                    entry.add(0x10).cast::<[f32; 2]>().read_unaligned(),
                )
            };
            if !(strength > 0.01) {
                continue;
            }
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            if seen.len() >= 32 || seen.contains(&(list, place, colour)) {
                continue;
            }
            seen.push((list, place, colour));
            tracing::info!(
                "picture's rim: an effect asks for a vignette and has it: {} the tones, place {place}, strength {strength:.2} of {colour:08x}, from {:.2} to {:.2}",
                if list == 0 { "behind" } else { "ahead of" },
                radii[0],
                radii[1]
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_out_does_nothing_meanwhile_and_comes_back() {
        let before: Vec<f32> = (0..0x300).map(|i| i as f32 + 0.5).collect();
        for (out, changed) in [(0, 0), (VIGNETTE, 1), (GRADIENT, MOST - 1), (VIGNETTE | GRADIENT, MOST)] {
            let mut now = before.clone();
            let at = now.as_mut_ptr();
            let own = || {
                // SAFETY: the array above.
                let meanwhile = unsafe { std::slice::from_raw_parts(at, before.len()) };
                assert_eq!(meanwhile.iter().zip(&before).filter(|(a, b)| a != b).count(), changed);
                assert_eq!(meanwhile[0x2e5] == 0.0, out & VIGNETTE != 0);
                assert_eq!(meanwhile[0x2af..0x2b8] == [1.0; 9], out & GRADIENT != 0);
                // (Where the colours meet stays: with one colour it says nothing.)
                assert_eq!(meanwhile[0x2b8..0x2bb], before[0x2b8..0x2bb]);
                assert_eq!(meanwhile[0x2db..0x2e5], before[0x2db..0x2e5]);
                7
            };
            // SAFETY: as above.
            assert_eq!(unsafe { with(at, out, own) }, 7);
            assert_eq!(now, before);
        }
        assert_eq!(each(VIGNETTE | GRADIENT).count(), MOST);
    }

    #[test]
    fn a_key_goes_round_three_ways() {
        assert_eq!(next(VIGNETTE), VIGNETTE | GRADIENT);
        assert_eq!(next(next(VIGNETTE)), 0);
        assert_eq!(next(next(next(VIGNETTE))), VIGNETTE);
        assert_eq!(next(GRADIENT), 0);
    }

    #[test]
    fn the_log_s_words_take_the_values_by_number() {
        let mut v = [0.0f32; END - FIRST];
        v[0x2e5 - FIRST] = 0.75;
        v[0x2af - FIRST] = 0.5;
        v[0x2be - FIRST] = 0.5;
        let said = said(&v);
        assert!(said.starts_with("vignette 0.75 of colour 0.00"), "{said}");
        assert!(said.contains("top 0.25 0.00 0.00"), "{said}");
    }
}
