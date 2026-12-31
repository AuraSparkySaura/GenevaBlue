//! geneva (28 Dec 2026): how much of a far thing the title's own haze lets through, for `far_view` (`apps/larp` `hooks.rs`).
//!
//! What stays past its range stays by the size it has in the picture. A group of trees that the haze has taken nearly
//! all of was drawn like one in clear air: here is what tells them apart. The numbers are the title's, taken from the
//! constants its own jobs work the haze out with ([`PROGRAMS`], table 0, the entry at 0xca0), a few times a second and
//! without a wait (`draw/values.rs` `note_haze`). Of its haze only the two layers by height are reckoned with, which lie over the
//! whole land; mist in hollows, clouds and smoke would take more. So a thing is never held to be fainter than it is.
//!
//! A metre at height `h` takes away `share * (d1 * s1^3 + d2 * s2^3)` of the light, `s` of a layer being
//! `1 - (h - start) * slope`, kept between 0 and 1. Along a straight line that has a sum in closed form.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// The title's jobs that have these constants bound: the one that measures the haze around the camera, once a frame, and the
/// one that works out the light in rooms. The second is asked only while the first does not run.
pub(crate) const PROGRAMS: [&str; 2] = ["136986812880cead", "915ed81ea580a276"];
/// Where the numbers begin in its constants, and how many words are taken: the shares of red, green and blue at the
/// first, the layers at 0x420 and 0x430.
pub(crate) const FIRST: u64 = 0x380;
pub(crate) const WORDS: usize = 48;
const LAYERS: [usize; 2] = [(0x420 - 0x380) / 4, (0x430 - 0x380) / 4];
/// And one word of the same: how far out the title reckons its haze.
pub(crate) const REACH: u64 = 0x808;

/// One of the two layers: the height it begins to thin out at, by how much of itself a metre, and its density below.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layer {
    start: f32,
    slope: f32,
    density: f32,
}

impl Layer {
    /// What there is of it between the heights `a` and `b`, as a share of its density.
    fn mean(&self, a: f32, b: f32) -> f32 {
        let at = |h: f32| (1.0 - (h - self.start) * self.slope).clamp(0.0, 1.0);
        if (b - a).abs() < 0.5 {
            return at((a + b) * 0.5).powi(3);
        }
        // (The sum from `start` up to `h`: whole below it, then a fourth power, then nothing more.)
        let sum = |h: f32| {
            if h <= self.start || self.slope <= 0.0 { h - self.start } else { (1.0 - at(h).powi(4)) / (4.0 * self.slope) }
        };
        ((sum(b) - sum(a)) / (b - a)).clamp(0.0, 1.0)
    }
}

/// The title's haze as it was last read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Haze {
    /// What a metre at full density takes away, by the eye's share of red, green and blue.
    share: f32,
    layers: [Layer; 2],
    /// Metres; what is further off loses no more than one there.
    reach: f32,
}

impl Haze {
    /// From the words of the title's constants and how far it goes; `None`: they are not what they are taken for.
    pub(crate) fn of(words: &[u32], reach: f32) -> Option<Haze> {
        let n = |at: usize| words.get(at).map(|&w| f32::from_bits(w)).filter(|v| v.is_finite());
        let share = 0.2126 * n(0)? + 0.7152 * n(1)? + 0.0722 * n(2)?;
        let layer = |at: usize| Some(Layer { start: n(at)?, slope: n(at + 1)?, density: n(at + 2)? });
        let layers = [layer(LAYERS[0])?, layer(LAYERS[1])?];
        let sound = |l: &Layer| l.start.abs() < 1e5 && (0.0..10.0).contains(&l.slope) && (0.0..1e3).contains(&l.density);
        // (Air that takes half of the light within ten metres is no weather of the title's.)
        // (A reach of any length is one, an endless one too.)
        ((0.0..0.07).contains(&share) && layers.iter().all(sound) && reach >= 1.0).then_some(Haze { share, layers, reach })
    }

    /// The share of its light, 0 to 1, that comes through from a thing `away` metres off, from the height `there` to `here`.
    pub fn through(&self, here: f32, there: f32, away: f32) -> f32 {
        let dense: f32 = self.layers.iter().map(|l| l.density * l.mean(here, there)).sum();
        let through = (-self.share * dense * away.min(self.reach)).exp();
        // (Nothing known: nothing taken away.)
        if through.is_finite() { through.clamp(0.0, 1.0) } else { 1.0 }
    }
}

/// The words of the haze now, as floats' bits: the share, each layer, how far it goes; the last word says that they are there.
static NOW: [AtomicU32; 9] = [const { AtomicU32::new(0) }; 9];

/// The haze has these words from now on, and goes so far; whether it is one.
pub(crate) fn set(words: &[u32], reach: f32) -> bool {
    let haze = Haze::of(words, reach);
    if let Some(Haze { share, layers: [a, b], reach }) = haze {
        for (to, v) in NOW.iter().zip([share, a.start, a.slope, a.density, b.start, b.slope, b.density, reach]) {
            to.store(v.to_bits(), Relaxed);
        }
    }
    NOW[8].store(u32::from(haze.is_some()), Relaxed);
    haze.is_some()
}

/// The title's haze now; `None`: not read yet, or with the test flag `no_haze`. (A read while it is written takes some of
/// the words from before: it moves little from one to the next.)
pub fn now() -> Option<Haze> {
    if NOW[8].load(Relaxed) == 0 || crate::trial::flag("no_haze") {
        return None;
    }
    let n = |i: usize| f32::from_bits(NOW[i].load(Relaxed));
    let layer = |i: usize| Layer { start: n(i), slope: n(i + 1), density: n(i + 2) };
    Some(Haze { share: n(0), layers: [layer(1), layer(4)], reach: n(7) })
}

impl Haze {
    /// Metres it goes, for the log.
    pub fn reach(&self) -> f32 {
        self.reach
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(share: f32, a: [f32; 3], b: [f32; 3]) -> Vec<u32> {
        let mut words = vec![0u32; WORDS];
        words[..3].fill(share.to_bits());
        for (at, l) in LAYERS.into_iter().zip([a, b]) {
            for (i, v) in l.into_iter().enumerate() {
                words[at + i] = v.to_bits();
            }
        }
        words
    }

    /// The same by many small steps along the line.
    fn stepped(h: &Haze, here: f32, there: f32, away: f32) -> f32 {
        let steps = 20_000;
        let sum: f64 = (0..steps)
            .map(|i| {
                let z = here + (there - here) * (i as f32 + 0.5) / steps as f32;
                h.layers.iter().map(|l| f64::from(l.density * (1.0 - (z - l.start) * l.slope).clamp(0.0, 1.0).powi(3))).sum::<f64>()
            })
            .sum::<f64>()
            / f64::from(steps);
        (-f64::from(h.share) * sum * f64::from(away)).exp() as f32
    }

    #[test]
    fn what_comes_through_is_the_sum_along_the_line() {
        let h = Haze::of(&made(0.002, [20.0, 0.01, 0.6], [100.0, 0.001, 0.2]), 9e3).unwrap();
        for (here, there, away) in [(2.0, 2.0, 500.0), (2.0, 60.0, 900.0), (150.0, 3.0, 2500.0), (900.0, 0.0, 4000.0), (2000.0, 1800.0, 3000.0), (-5.0, 400.0, 1000.0)] {
            let (a, b) = (h.through(here, there, away), stepped(&h, here, there, away));
            assert!((a - b).abs() < 2e-3, "{here} {there} {away}: {a} {b}");
        }
        // Further is fainter, higher is clearer, and above all of it nothing is taken away.
        assert!(h.through(2.0, 2.0, 2000.0) < h.through(2.0, 2.0, 1000.0));
        assert!(h.through(500.0, 500.0, 1000.0) > h.through(2.0, 2.0, 1000.0));
        assert_eq!(h.through(1200.0, 1200.0, 5000.0), 1.0);
        assert_eq!(h.through(2.0, 2.0, 0.0), 1.0);
        // What lies past the title's own end of it is as clear as a thing there.
        let near = Haze { reach: 700.0, ..h };
        assert_eq!(near.through(2.0, 2.0, 5000.0), h.through(2.0, 2.0, 700.0));
        assert_eq!(near.through(2.0, 2.0, 600.0), h.through(2.0, 2.0, 600.0));
    }

    #[test]
    fn a_layer_without_a_slope_is_the_same_at_every_height() {
        let h = Haze::of(&made(0.001, [0.0, 0.0, 1.0], [0.0, 0.0, 0.0]), 9e3).unwrap();
        for there in [0.3, 50.0, 3000.0] {
            assert!((h.through(0.0, there, 1000.0) - (-1.0f32).exp()).abs() < 1e-4);
        }
    }

    #[test]
    fn words_that_are_no_haze_are_not_taken() {
        let good = made(0.002, [20.0, 0.01, 0.6], [100.0, 0.001, 0.2]);
        assert!(Haze::of(&good, 9e3).is_some());
        for reach in [0.0, -5.0, f32::NAN, f32::NEG_INFINITY] {
            assert_eq!(Haze::of(&good, reach), None, "{reach}");
        }
        for reach in [1e7, f32::MAX, f32::INFINITY] {
            let h = Haze::of(&good, reach).unwrap();
            assert_eq!(h.through(2.0, 2.0, 8e3), Haze::of(&good, 9e3).unwrap().through(2.0, 2.0, 8e3), "{reach}");
        }
        for (share, a) in [(0.5, [0.0; 3]), (-0.1, [0.0; 3]), (f32::NAN, [0.0; 3]), (0.001, [1e9, 0.0, 0.0]), (0.001, [0.0, -1.0, 0.0]), (0.001, [0.0, 0.0, f32::INFINITY])] {
            assert_eq!(Haze::of(&made(share, a, [0.0; 3]), 9e3), None, "{share} {a:?}");
        }
        assert_eq!(Haze::of(&[0; 8], 9e3), None, "too few");
        assert_eq!(Haze::of(&[0; WORDS], 9e3).map(|h| h.through(0.0, 0.0, 9e3)), Some(1.0), "no haze at all");
    }

    #[test]
    fn the_haze_is_kept_until_another_is_read() {
        assert!(set(&made(0.002, [20.0, 0.01, 0.6], [100.0, 0.001, 0.2]), 4e3));
        let now = now().unwrap();
        assert_eq!(Some(now), Haze::of(&made(0.002, [20.0, 0.01, 0.6], [100.0, 0.001, 0.2]), 4e3));
        assert_eq!(now.reach(), 4e3);
        assert!(!set(&[u32::MAX; WORDS], 4e3));
        assert_eq!(super::now(), None);
    }
}
