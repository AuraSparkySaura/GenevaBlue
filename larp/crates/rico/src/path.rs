//! geneva (26 Dec 2026): the mouse's way over time, and the moments between which a tick of the title takes it.
//!
//! The title turns its camera once a tick, by what the mouse moved since the tick before. "Since" used to be whatever
//! had come in by then: the reports went to the title's window, which looks for messages when it likes, a thread of the
//! layer passed them on every 8 ms or later, and the camera's update asked at a moment of its own in every tick. A hand
//! that moved evenly turned the camera by steps that went up and down by a tenth to a half (measured in the player's own
//! clips: 7 7 8 6 16 15 11 9 pixels), while the title moves everything else by even steps (`crate::beat` of the gpu
//! crate) and the pictures are shown at an even distance. So the view shook as soon as the mouse moved, at any speed.
//!
//! Here every report has the time it came at ([`Path::came`]), a tick's turn is the way between two moments
//! ([`Path::take`]), and those moments lie as evenly as the ticks do ([`Moments::next`]). Not a count is lost: what came
//! after the moment is the next tick's.
//!
//! Times are milliseconds from any start.

use std::collections::VecDeque;

/// Where the mouse was: the counts since the start, by then.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Place {
    at: f64,
    x: f64,
    y: f64,
}

#[derive(Default)]
pub struct Path {
    places: VecDeque<Place>,
    /// How far reports of a moving mouse are apart, by the last twenty or so; 0 before the first.
    every: f64,
    /// Up to where it was taken.
    taken: Place,
}

impl Path {
    /// That distance before any report has come (most mice report 125 times a second).
    const EVERY: f64 = 8.0;
    /// Reports further apart than this many of those: the mouse stood still between them.
    const STOOD: f64 = 2.5;
    /// A second of the quickest mouse.
    const KEPT: usize = 1024;

    pub fn every(&self) -> f64 {
        if self.every == 0.0 { Self::EVERY } else { self.every }
    }

    fn push(&mut self, place: Place) {
        if self.places.len() == Self::KEPT {
            self.places.pop_front();
        }
        self.places.push_back(place);
    }

    /// A report of the mouse came at `at`: it moved by that much since the one before.
    pub fn came(&mut self, at: f64, dx: f64, dy: f64) {
        let every = self.every();
        let last = self.places.back().copied().unwrap_or(Place { at: f64::NEG_INFINITY, ..self.taken });
        let at = at.max(last.at);
        let gap = at - last.at;
        if gap > every * Self::STOOD {
            // It began to move about one report ago, not when it last stood.
            self.push(Place { at: at - every, ..last });
        } else {
            self.every = (every + (gap - every) * 0.05).clamp(0.5, 16.0);
        }
        self.push(Place { at, x: last.x + dx, y: last.y + dy });
    }

    /// Where the mouse was at `at`: between two reports on the line from one to the other; after the last where that was.
    fn place(&self, at: f64) -> Place {
        let after = self.places.partition_point(|p| p.at <= at);
        let before = after.checked_sub(1).map_or(Place { at, ..self.taken }, |i| self.places[i]);
        let Some(next) = self.places.get(after).filter(|_| after > 0) else { return Place { at, ..before } };
        let share = (at - before.at) / (next.at - before.at);
        Place { at, x: before.x + (next.x - before.x) * share, y: before.y + (next.y - before.y) * share }
    }

    /// The counts from where the last call ended to `to`.
    pub fn take(&mut self, to: f64) -> (f64, f64) {
        if to <= self.taken.at {
            return (0.0, 0.0);
        }
        let here = self.place(to);
        let from = std::mem::replace(&mut self.taken, here);
        while self.places.get(1).is_some_and(|p| p.at <= to) {
            self.places.pop_front();
        }
        (here.x - from.x, here.y - from.y)
    }
}

/// Up to which moment of the mouse's way each tick goes.
///
/// The camera asks some milliseconds after its tick has started, never the same twice. The moment is as long after the
/// start as the camera always leaves ([`Moments::room`]), less one report of the mouse, so that the reports on both sides
/// of it are there. Where the ticks themselves come unevenly it follows them as the pictures' own clock follows the card
/// (`Clock` in the gpu crate's `pacer`, the same numbers): the pictures are shown by that.
#[derive(Default)]
pub struct Moments {
    at: f64,
    /// The time between two ticks, by the last sixteen or so.
    step: f64,
    tick: f64,
    /// How long after its tick's start the camera asks at the least.
    room: f64,
    runs: bool,
}

impl Moments {
    const SLOW: f64 = 16.0;
    const PULL: f64 = 0.2;
    /// A distance longer than this counts as this long, and a moment this far off its place begins anew.
    const LONGEST: f64 = 110.0;
    const JUMP: f64 = 60.0;
    /// The camera asks no later than this in a tick, as far as this goes.
    const MOST: f64 = 60.0;
    /// Ticks further apart than this: a pause, a loading, a film.
    const PAUSE: f64 = 400.0;
    /// What the room grows by from tick to tick at the most: 0.25 ms of a turn is not seen.
    const GROWS: f64 = 0.25;

    /// The tick that started at `tick` asks at `asked`; reports of the mouse are `every` apart.
    pub fn next(&mut self, tick: f64, asked: f64, every: f64) -> f64 {
        let room = (asked - tick).clamp(0.0, Self::MOST);
        if !self.runs || !(0.0..=Self::PAUSE).contains(&(tick - self.tick)) {
            *self = Moments { at: self.at, step: 0.0, tick, room, runs: true };
            self.at = self.aim(every).min(asked).max(self.at);
            return self.at;
        }
        let off = room - self.room;
        self.room += if off < 0.0 { off * 0.5 } else { (off * 0.05).min(Self::GROWS) };
        let gap = (tick - self.tick).min(Self::LONGEST);
        self.step = if self.step == 0.0 { gap } else { self.step + (gap - self.step) / Self::SLOW };
        self.tick = tick;
        let on = self.at + self.step;
        let off = self.aim(every) - on;
        let next = if off.abs() > Self::JUMP { on + off } else { on + off * Self::PULL };
        // Never past now, and never back.
        self.at = next.min(asked).max(self.at);
        self.at
    }

    fn aim(&self, every: f64) -> f64 {
        self.tick + self.room - every - 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any number from 0 to 1, the same every time.
    fn any(n: usize, salt: usize) -> f64 {
        ((n.wrapping_mul(7919).wrapping_add(salt.wrapping_mul(104_729)) % 1009) as f64) / 1008.0
    }

    /// How far steps lie off the line through their neighbours: the middle, and one in ten.
    fn off(steps: &[f64]) -> [f64; 2] {
        let mut off: Vec<f64> = steps.windows(3).map(|w| (w[1] * 2.0 / (w[0] + w[2]) - 1.0).abs()).collect();
        off.sort_by(f64::total_cmp);
        [off[off.len() / 2], off[off.len() * 9 / 10]]
    }

    /// A hand that turns `speed` counts a millisecond, a mouse that reports every `every` ms, ticks at `tick(n)`, the
    /// camera asking `room(n)` later: the steps of the turn as they were, and as they are now.
    fn turns(every: f64, tick: impl Fn(usize) -> f64, room: impl Fn(usize) -> f64) -> (Vec<f64>, Vec<f64>) {
        let speed = |t: f64| 2.0 + (t / 700.0).sin();
        let mut reports = Vec::new();
        let (mut t, mut n) = (0.0, 0);
        while t < 16_000.0 {
            let next = t + every * (0.85 + 0.3 * any(n, 1));
            reports.push((next, (speed(t) * (next - t)).round()));
            (t, n) = (next, n + 1);
        }
        // As it was: passed on by a thread that looks every 8 ms and a little, taken when the camera asks.
        let (mut old, mut seen) = (Vec::new(), 0);
        let mut looked = 0.0;
        let mut looks = Vec::new();
        for n in 0.. {
            looked += 8.3 + 1.5 * any(n, 5);
            if looked > 16_000.0 {
                break;
            }
            looks.push(looked);
        }
        let (mut path, mut moments, mut new) = (Path::default(), Moments::default(), Vec::new());
        let mut told = 0;
        for n in 0..280 {
            let (start, asked) = (tick(n), tick(n) + room(n));
            let last = looks[looks.partition_point(|&l| l <= asked).saturating_sub(1)];
            let upto = reports.partition_point(|r| r.0 <= last);
            old.push(reports[seen..upto.max(seen)].iter().map(|r| r.1).sum());
            seen = upto.max(seen);
            while reports.get(told).is_some_and(|r| r.0 <= asked) {
                path.came(reports[told].0, reports[told].1, 0.0);
                told += 1;
            }
            let at = moments.next(start, asked, path.every());
            new.push(path.take(at).0);
        }
        // (The first ticks find the room.)
        (old.split_off(60), new.split_off(60))
    }

    #[test]
    fn an_even_hand_turns_the_camera_evenly() {
        // The player's mouse: a report every 7 ms or so. 20 ticks a second on the beat, the camera asks 8 to 24 ms in.
        let (old, new) = turns(7.0, |n| 100.0 + 50.0 * n as f64, |n| 8.0 + 16.0 * any(n, 3));
        let (was, is) = (off(&old), off(&new));
        assert!(was[0] > 0.10 && was[1] > 0.30, "{was:?}");
        assert!(is[0] < 0.015 && is[1] < 0.04, "{is:?}");
    }

    #[test]
    fn ticks_off_the_beat_are_followed_smoothly() {
        // One tick in nine 25 ms late, and those after it from there; a mouse that reports a thousand times a second.
        let tick = |n: usize| 100.0 + 52.0 * n as f64 + 25.0 * (n / 9) as f64;
        let (old, new) = turns(1.0, tick, |n| 10.0 + 6.0 * any(n, 3));
        let (was, is) = (off(&old), off(&new));
        assert!(is[0] < 0.03 && is[1] < 0.09 && is[1] < was[1] / 3.0, "{was:?} {is:?}");
    }

    #[test]
    fn nothing_is_lost_or_made_up() {
        let mut path = Path::default();
        path.came(100.0, 5.0, -2.0);
        path.came(108.0, 7.0, 0.0);
        // Before it moved, half of the first report, the rest, and then nothing more.
        assert_eq!(path.take(90.0), (0.0, 0.0));
        assert_eq!(path.take(96.0), (2.5, -1.0));
        assert_eq!(path.take(120.0), (9.5, -1.0));
        assert_eq!(path.take(110.0), (0.0, 0.0), "never back");
        assert_eq!(path.take(300.0), (0.0, 0.0));
        // After a rest the move begins one report before the first that tells of it.
        path.came(500.0, 8.0, 0.0);
        assert_eq!(path.take(491.0), (0.0, 0.0));
        assert_eq!(path.take(496.0), (4.0, 0.0));
        assert_eq!(path.take(500.0), (4.0, 0.0));
        // Far more reports than are kept, never taken: the sum stays right.
        for n in 0..5000 {
            path.came(501.0 + f64::from(n), 1.0, 2.0);
        }
        assert_eq!(path.take(1e6), (5000.0, 10_000.0));
    }

    #[test]
    fn the_moment_never_goes_back_or_past_now_and_a_pause_begins_it_anew() {
        let mut m = Moments::default();
        let mut last = 0.0;
        for n in 0..200 {
            let tick = 1000.0 + 50.0 * n as f64 + if n % 13 == 5 { 40.0 } else { 0.0 };
            let asked = tick + 30.0 * any(n, 9);
            let at = m.next(tick, asked, 7.0);
            assert!(at >= last && at <= asked && asked - at < 110.0, "{n}: {last} {at} {asked}");
            last = at;
        }
        let at = m.next(60_000.0, 60_010.0, 7.0);
        assert_eq!(at, 60_002.5);
        // Two reports a tick late cost no more than a few ms of the way: the room is found again.
        let at = m.next(60_050.0, 60_053.0, 7.0);
        assert!((60_045.0..60_053.0).contains(&at), "{at}");
    }
}
