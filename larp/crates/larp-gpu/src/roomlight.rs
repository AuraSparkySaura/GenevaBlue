//! geneva (24 Dec 2026): the light in rooms without ray tracing.
//!
//! The title lights what the sun does not reach by rays. Where none is traced, all of them miss, and a
//! surface then got one of two wrong answers indoors: walls and people the light their room's own cells
//! hold, which only rays fill (none), and what mirrors, the whole open sky. A room was black walls around a
//! white floor. The two programs for the rays that miss, of the light and of the reflections
//! (`b48d48f8304e5bd3`, `06bb6e728c7c99bf`), give a surface the title marks as inside a share of the open
//! sky instead, the same for both (`larp_shader`'s `emit/touch.rs`). This is that share: `room_light = 0.08`,
//! or none given and the programs do as the title's own do. F2 and F3 make it less and more while the title runs.
//!
//! A replacement asks for it by a line `room-light <user number>` in its `.views` file
//! (`crate::shader_replace`); the number is one the program does not use, and holds a float.
//!
//! geneva (31 Dec 2026): a hall without windows was burnt out white by day. The title holds its camera there at what a dark
//! place wants, and the share of a noon sky is a hundred times what the lamps of such a place give. So the share goes down by
//! what the camera cannot take ([`taken`]). That is worked out from the camera's own settings and the sky's strength, never
//! from the exposure as it stands: that one follows the light, and a room would have two answers.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

pub use larp_shader::emit::USER_ROOM_LIGHT;

/// As the title has it.
const OFF: f32 = -1.0;
const LEAST: f32 = 0.005;
const MOST: f32 = 1.0;
const STEP: f32 = 1.25;

/// The title's program that sets its exposure, once a frame, and where its settings stand: the root parameter of the table,
/// the byte of the entry in it, the first byte; so many words.
pub(crate) const CAMERA: &str = "00fae01469d3945d";
pub(crate) const CAMERA_AT: (usize, u64, u64) = (1, 0xA0, CAMERA_FIRST as u64);
const CAMERA_FIRST: usize = 0x360;
pub(crate) const CAMERA_WORDS: usize = 52;
/// A program of the title's haze that runs every frame, and where it finds the sky's light: a colour of length 1, then its
/// strength. (The place is good for this program alone: the title lays out the same table anew for each.)
pub(crate) const SKY: &str = "915ed81ea580a276";
pub(crate) const SKY_AT: (usize, u64, u64) = (0, 0x160, 0x90);
/// What a surface under the whole sky gets of a strength of 1 (worked out from pictures of 31 December).
const OF_THE_SKY: f32 = 0.0744;
/// Light so bright behind the camera is about white: from there on the share goes down.
const WHITE: f32 = 1.3;
/// How fast the share follows, in seconds.
const FOLLOWS: f32 = 0.3;

/// The settings of the title's camera.
struct Camera<'a>(&'a [u32]);

impl Camera<'_> {
    fn at(&self, byte: usize) -> f32 {
        f32::from_bits(self.0[(byte - CAMERA_FIRST) / 4])
    }

    fn set(&self, byte: usize) -> bool {
        self.0[(byte - CAMERA_FIRST) / 4] != 0
    }

    /// Whether the words are what they are taken for.
    fn sound(&self) -> bool {
        self.0.len() == CAMERA_WORDS && {
            let (least, most) = (self.at(0x420), self.at(0x424));
            (-40.0..=20.0).contains(&least) && (least..=40.0).contains(&most)
        }
    }

    /// The exposure the title's program goes to for a picture of this brightness, as a power of two; without the curve it may
    /// read from a picture.
    fn stops(&self, average: f32) -> f32 {
        let at = |byte| self.at(byte);
        let hold = |v: f32| v.max(at(0x420)).min(at(0x424));
        let wanted = if self.set(0x410) {
            (at(0x400) / average.max(1e-6)).log2()
        } else {
            let curve = |start: usize, by: usize, bend: usize, from: usize| at(start) - 10.0 + at(by) * average + at(bend) * (at(from) + average).ln();
            let (one, other) = (curve(0x368, 0x378, 0x360, 0x370), curve(0x36C, 0x37C, 0x364, 0x374));
            one + at(0x380) * (other - one)
        };
        let more = if self.set(0x40C) { at(0x408) } else { 0.0 };
        hold(at(0x428) + hold(wanted + more) * (1.0 + at(0x42C)))
    }
}

/// How bright a room lit by `light` alone would be behind the camera, and how much of that light it gets.
fn taken(camera: &Camera, light: f32) -> (f32, f32) {
    let average = 0.18 * light;
    // (1 where the camera gives way to a brighter picture, 0 where it is held. One that gives way looks after itself, and what
    // is worked out of it here, without its curve, counts for less.)
    let gives = ((camera.stops(average / 4.0) - camera.stops(average * 4.0)) / 4.0).clamp(0.0, 1.0);
    let bright = light * camera.stops(average).exp2() * (1.0 - 0.7 * gives);
    let part = 1.0 / (1.0 + (bright / WHITE).powi(4)).sqrt();
    if light > 0.0 && bright.is_finite() && part.is_finite() { (bright, part) } else { (0.0, 1.0) }
}

/// The part of the share the programs are given now.
static PART: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

struct Now {
    /// The sky's strength, and how many readings far below it there were in a row.
    sky: f32,
    low: u32,
    at: Option<Instant>,
    said: Option<(Instant, Vec<u32>, f32)>,
}

static NOW: Mutex<Now> = Mutex::new(Now { sky: 0.0, low: 0, at: None, said: None });

pub(crate) fn wanted() -> bool {
    f32::from_bits(share().load(Relaxed)) > 0.0
}

/// The strength in these four words, if they are the light of a sky. Its colour is of length 1; a noon was 99,500.
fn strength(words: &[u32]) -> Option<f32> {
    let &[r, g, b, strength] = words else { return None };
    let [r, g, b, strength] = [r, g, b, strength].map(f32::from_bits);
    ((0.98..=1.02).contains(&(r * r + g * g + b * b)) && (0.0..=1e6).contains(&strength)).then_some(strength)
}

/// The sky's light as the title's haze reads it, a few times a second.
pub(crate) fn sky(words: &[u32]) {
    let Some(strength) = strength(words) else { return };
    let mut now = NOW.lock().unwrap_or_else(PoisonError::into_inner);
    // (A sky that is suddenly far darker is believed when it stays.)
    now.low = if strength < 0.05 * now.sky { now.low + 1 } else { 0 };
    if now.low == 0 || now.low > 8 {
        now.sky = strength;
    }
}

/// The camera's settings, as the title's program is about to read them: once a frame.
pub(crate) fn camera(words: &[u32]) {
    let camera = Camera(words);
    if !camera.sound() {
        return;
    }
    let mut now = NOW.lock().unwrap_or_else(PoisonError::into_inner);
    let given = f32::from_bits(share().load(Relaxed));
    let light = given.max(0.0) * OF_THE_SKY * now.sky;
    let (bright, wanted) = taken(&camera, light);
    let at = Instant::now();
    let since = now.at.replace(at).map_or(0.0, |t| at.duration_since(t).as_secs_f32().min(1.0));
    let was = f32::from_bits(PART.load(Relaxed));
    let part = was * (wanted / was).powf(1.0 - (-since / FOLLOWS).exp());
    PART.store(if part.is_finite() { part.clamp(1e-4, 1.0) } else { 1.0 }.to_bits(), Relaxed);
    let new = now.said.as_ref().is_none_or(|(then, before, part)| {
        at.duration_since(*then) > Duration::from_secs(1)
            && (before.iter().zip(words).any(|(a, b)| (f32::from_bits(*a) - f32::from_bits(*b)).abs() > 0.01) || (part - wanted).abs() > 0.05)
    });
    if new {
        now.said = Some((at, words.to_vec(), wanted));
        let all: Vec<String> = words.iter().map(|&w| if w < 0x100 { w.to_string() } else { format!("{:.4}", f32::from_bits(w)) }).collect();
        tracing::info!(
            least = camera.at(0x420),
            most = camera.at(0x424),
            at = camera.stops(0.18 * light),
            sky = now.sky,
            light,
            bright,
            part = wanted,
            "light in rooms: what the title's camera can take of it; its settings from byte 0x360: {}",
            all.join(" ")
        );
    }
}

static SHARE: OnceLock<AtomicU32> = OnceLock::new();
/// A key has changed it: the window's title says it from then on.
static CHANGED: AtomicBool = AtomicBool::new(false);

fn share() -> &'static AtomicU32 {
    SHARE.get_or_init(|| {
        AtomicU32::new(larp_core::config::active().room_light.map_or(OFF, |s| s as f32).to_bits())
    })
}

/// What a program that asks for it reads.
pub(crate) fn bits() -> u32 {
    if crate::trial::flag("no_room_light") {
        return OFF.to_bits();
    }
    let given = share().load(Relaxed);
    if f32::from_bits(given) <= 0.0 || crate::trial::flag("room_light_free") {
        return given;
    }
    (f32::from_bits(given) * f32::from_bits(PART.load(Relaxed))).to_bits()
}

fn next(now: f32, more: bool) -> f32 {
    if now < 0.0 {
        return now;
    }
    (if more { now.max(LEAST) * STEP } else { now / STEP }).clamp(LEAST, MOST)
}

/// A press of the key for more or for less. Nothing without `room_light`.
pub fn key(more: bool) {
    let now = f32::from_bits(share().load(Relaxed));
    let new = next(now, more);
    if new != now {
        share().store(new.to_bits(), Relaxed);
        CHANGED.store(true, Relaxed);
        tracing::info!(share = new, "room light: changed by a key");
    }
}

/// For the window's title.
pub(crate) fn note() -> String {
    if !CHANGED.load(Relaxed) {
        return String::new();
    }
    format!(" | rooms {:.1}% of the sky's light", 100.0 * f32::from_bits(share().load(Relaxed)))
}

#[cfg(test)]
fn settings(of: &[(usize, f32)]) -> Vec<u32> {
    let mut words = vec![0; CAMERA_WORDS];
    for &(byte, v) in of {
        words[(byte - CAMERA_FIRST) / 4] = v.to_bits();
    }
    words
}

/// The light a noon sky gives a room at the share of 0.08.
#[cfg(test)]
const NOON: f32 = 0.08 * OF_THE_SKY * 87_340.0;

#[test]
fn a_camera_that_gives_way_keeps_the_light() {
    // (Exposed for .18: the exposure goes down as the light goes up, between wide limits.)
    let words = settings(&[(0x400, 0.18), (0x410, 1.0), (0x420, -16.0), (0x424, 2.0)]);
    let camera = Camera(&words);
    assert!(camera.sound());
    for light in [NOON, NOON / 30.0, NOON / 1e4] {
        let (bright, part) = taken(&camera, light);
        assert!(bright < 0.4 && part > 0.99, "{light}: {bright} {part}");
    }
}

#[test]
fn a_camera_held_for_the_dark_gets_less_light() {
    // (As the hall of 31 December was seen: 2^-7.1 whatever comes, and 2^-5.1 in the scene played there.)
    let by = |least: f32, light: f32| taken(&Camera(&settings(&[(0x400, 0.18), (0x410, 1.0), (0x420, least), (0x424, 2.0)])), light);
    let (bright, part) = by(-7.1, NOON);
    assert!((3.0..4.5).contains(&bright) && (0.3..0.6).contains(&(bright * part)), "{bright} {part}");
    let (bright, part) = by(-5.1, NOON);
    assert!(bright > 12.0 && (0.05..0.2).contains(&(bright * part)), "{bright} {part}");
    // (At dusk and at night nothing is taken off.)
    assert!(by(-7.1, NOON / 100.0).1 > 0.99 && by(-7.1, 0.0).1 == 1.0);
    // And settings that are none change nothing.
    assert!(!Camera(&settings(&[(0x420, 3.0), (0x424, -3.0)])).sound() && !Camera(&[]).sound());
    let odd = settings(&[(0x400, f32::NAN), (0x410, 1.0), (0x420, f32::NAN), (0x424, f32::NAN)]);
    assert!(!Camera(&odd).sound() && taken(&Camera(&odd), NOON) == (0.0, 1.0));
}

#[test]
fn only_a_sky_is_taken_for_one() {
    let read = |v: [f32; 4]| strength(&v.map(f32::to_bits));
    // (Noon and night as they were read on 31 December.)
    assert_eq!(read([0.57522, 0.58508, 0.57166, 87_340.27]), Some(87_340.27));
    assert_eq!(read([0.64012, 0.27784, 0.71628, 0.00015]), Some(0.00015));
    // (A view that is lit for itself, and what stands at other places.)
    assert_eq!(read([1.0; 4]), None);
    assert_eq!(read([0.57522, 0.58508, 0.57166, 3.2e13]), None);
    assert_eq!(read([f32::NAN, 0.0, 1.0, 5.0]), None);
    assert_eq!(strength(&[]), None);
}

#[test]
fn a_key_s_step_stays_within_the_sky() {
    assert_eq!(next(OFF, true), OFF);
    assert_eq!(next(OFF, false), OFF);
    assert_eq!(next(0.0, true), LEAST * STEP);
    assert_eq!(next(0.9, true), MOST);
    assert_eq!(next(LEAST, false), LEAST);
    assert!((next(next(0.08, true), false) - 0.08).abs() < 1e-6);
}
