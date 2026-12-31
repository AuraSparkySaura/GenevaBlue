//! geneva (20 Dec 2026): what a draw does with the title's fade pattern, `fade`.
//!
//! The title fades a thing in or out by drawing only some pixels of every 2 x 2 quad
//! ((`State::set_quad_mask`)), and leaves it to the upscaler to blend the dots over the frames that
//! follow. That is made for a picture two thirds of the screen's and thirty frames a second. At a
//! third of the screen's and ten a second a dot is three pixels wide and stands for seconds.
//!
//! - `fade = title` (or not set): the pattern as the title sets it.
//! - `fade = whole`: no dots. A draw of two or more pixels of the four is drawn whole, one of fewer
//!   not at all (a thing appears and goes at the middle of its fade).
//! - `fade = turn`: the pattern moves on by one pixel of the quad each frame, so that in four frames
//!   every pixel was drawn as often as the pattern says, for the upscaler to blend.
//!
//! `live_tune` changes it while the title runs ([`ask`]).
//! The trials `fade_whole` and `fade_turn` (`flag`, [`crate::trial`]) put one on for their frames.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Fade {
    Title,
    Whole,
    Turn,
}

/// Draws with a fade pattern since the last report, by the pixels of the quad it enables (0 to 4).
static DRAWS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

fn asked() -> Fade {
    static ASKED: OnceLock<Fade> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let mode = match larp_core::config::active().fade.as_deref() {
            Some("whole") => Fade::Whole,
            Some("turn") => Fade::Turn,
            _ => Fade::Title,
        };
        if mode != Fade::Title {
            tracing::info!(?mode, "the title's fade pattern is not drawn as set (fade)");
        }
        mode
    })
}

/// A way asked for while the title runs (`live_tune`): 0 none, else 1 title, 2 whole, 3 turn.
static LIVE: AtomicU8 = AtomicU8::new(0);

/// `fade` changed while the title runs; whether `text` names a way.
pub fn ask(text: &str) -> bool {
    let n = match text {
        "title" => 1,
        "whole" => 2,
        "turn" => 3,
        _ => return false,
    };
    LIVE.store(n, Relaxed);
    true
}

/// The way in force: a trial's while it runs, else the one asked for.
pub(super) fn mode() -> Fade {
    if crate::trial::flag("fade_whole") {
        Fade::Whole
    } else if crate::trial::flag("fade_turn") {
        Fade::Turn
    } else {
        match LIVE.load(Relaxed) {
            1 => Fade::Title,
            2 => Fade::Whole,
            3 => Fade::Turn,
            _ => asked(),
        }
    }
}

/// A draw whose pattern enables `pixels` of the quad was bound.
pub(super) fn count(pixels: u32) {
    DRAWS[pixels.count_ones().min(4) as usize].fetch_add(1, Relaxed);
}

/// The pixels of the quad a draw gets in frame `frame`, its pattern enabling `pixels`; none: all
/// of them, with the pipeline as the title made it.
pub(super) fn drawn(mode: Fade, pixels: u32, frame: u64) -> Option<u32> {
    let pixels = pixels & 0xf;
    match mode {
        Fade::Title => Some(pixels),
        Fade::Whole if pixels.count_ones() >= 2 => None,
        Fade::Whole => Some(0),
        Fade::Turn => {
            let by = (frame & 3) as u32;
            Some((pixels << by | pixels >> (4 - by)) & 0xf)
        }
    }
}

/// The report's line, over `frames` frames; none when no draw had a pattern.
pub(crate) fn line(frames: f64) -> Option<String> {
    let n = DRAWS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    if n.iter().all(|&v| v == 0.0) {
        return None;
    }
    Some(format!(
        "fade pattern: {:.1} draws a frame had one, by pixels of four drawn 0: {:.1}, 1: {:.1}, 2: {:.1}, 3: {:.1}, 4: {:.1} \
         (fade = {:?})",
        n.iter().sum::<f64>(),
        n[0],
        n[1],
        n[2],
        n[3],
        n[4],
        mode()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_s_pattern_stays_as_set() {
        for pixels in 0..16 {
            assert_eq!(drawn(Fade::Title, pixels, 7), Some(pixels));
        }
    }

    #[test]
    fn whole_draws_half_or_more_and_drops_less() {
        assert_eq!(drawn(Fade::Whole, 0b0000, 0), Some(0));
        assert_eq!(drawn(Fade::Whole, 0b0100, 0), Some(0));
        assert_eq!(drawn(Fade::Whole, 0b1001, 0), None);
        assert_eq!(drawn(Fade::Whole, 0b0111, 0), None);
    }

    #[test]
    fn turn_keeps_the_share_and_reaches_every_pixel_in_four_frames() {
        for pixels in 0..16u32 {
            let mut times = [0u32; 4];
            for frame in 0..4 {
                let got = drawn(Fade::Turn, pixels, frame).unwrap();
                assert_eq!(got.count_ones(), pixels.count_ones());
                for (i, t) in times.iter_mut().enumerate() {
                    *t += got >> i & 1;
                }
            }
            assert!(times.iter().all(|&t| t == pixels.count_ones()), "{pixels:04b}: {times:?}");
        }
        assert_eq!(drawn(Fade::Turn, 0b1001, 0), Some(0b1001));
        assert_eq!(drawn(Fade::Turn, 0b1001, 1), Some(0b0011));
    }
}
