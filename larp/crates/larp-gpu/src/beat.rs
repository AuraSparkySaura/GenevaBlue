//! geneva (24 Dec 2026): the title's ticks at an even beat (`steady_beat = 1`).
//!
//! The card is the limit, so the title's threads stand in a row behind it: the tick waits for the render
//! thread, that one for the card and the submit thread for its turn. The pad, read at the start of a tick,
//! shows nearly three frames later, and the ticks come as unevenly as the card is done with its pictures.
//! A hold of the pictures to whole refreshes (`steady_lock`) moves that wait to the end and lets the card
//! run dry behind it: of 88 minutes played on 24 December half were held at 66.7 ms, the card needing 58
//! to 63 of them in most, and the pad took 190 ms to the picture.
//!
//! Here nothing is held at the end. The tick itself starts on a beat that is as long as the card needs for a
//! picture ([`Beat::need`]), a little longer while the posted frames still wait long for the submit thread
//! and shorter where that thread stood waiting for one ([`Beat::length`]). The frame's time stays the
//! card's; what goes is the queue in front of it, and the title moves its world by equal steps.
//!
//! The wait is a sleep on the title's update thread, by the clock: it waits for nothing. `fps_cap` is the
//! shortest beat. There is none in menus, while trials run, before the first pictures and where a picture
//! takes longer than [`LONGEST_US`]; the test flag `no_input_late` leaves it out as well.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Pictures the card's time is taken from, and how many there have to be.
const PICTURES: usize = 16;
const LEAST: usize = 8;
/// Frames whose turns are looked at.
const TURNS: usize = 4;
/// How long a posted frame should wait for the submit thread: what a slower tick may take unnoticed. Every
/// millisecond less is a millisecond less from the pad to the picture, and a millisecond less for a slow tick to
/// take before the card runs dry; `steady_beat_turn_ms` says (18 when not given).
fn turn_us() -> f32 {
    static TURN: std::sync::LazyLock<f32> =
        std::sync::LazyLock::new(|| larp_core::config::active().steady_beat_turn_ms.map_or(18_000.0, |ms| ms as f32 * 1e3));
    *TURN
}
/// The share of what that is off by that a beat makes up for, and the most it is made shorter and longer by.
const PULL: f32 = 0.12;
const SHORTER_US: f32 = 6_000.0;
const LONGER_US: f32 = 3_000.0;
/// A tick that comes later than its beat by no more than this leaves the beat where it is.
const LATE: Duration = Duration::from_millis(6);
/// No beat is longer.
const LONGEST_US: f32 = 130_000.0;
/// geneva (27 Dec 2026): a cap quicker than this beat (20 a second) is used only while the card has time to spare
/// in it; else this is the shortest beat. So the rate is one of two, and does not swing between them.
///
/// geneva (28 Dec 2026): with `steady_beat_free = 1` ([`Shortest::free`]) the cap is the shortest beat always, and between
/// the two the ticks follow the card as they do past 50 ms: of the frames of the runs up to then a third to a half needed
/// less than 50 ms and were held at it, and nothing saved below that was to be seen.
const EVEN_US: u32 = 50_000;
/// How much of the far world is drawn ([`Room`]) goes by the time the card has to spare in one of the two rates of a cap of
/// 24 a second. A free beat leaves that as it is: a quicker one is not to take anything out of the picture.
const LOOK_US: u32 = 41_666;
/// The cap is taken where the card needs this much less than its beat for [`SPARE_TICKS`] ticks, and left at once
/// where it needs more than the beat less [`LEFT_US`].
const TAKEN_US: f32 = 2_500.0;
const LEFT_US: f32 = 500.0;
const SPARE_TICKS: u32 = 72;

fn push<T>(queue: &mut VecDeque<T>, value: T, most: usize) {
    if queue.len() == most {
        queue.pop_front();
    }
    queue.push_back(value);
}

fn us(time: Duration) -> u32 {
    time.as_micros().min(10_000_000) as u32
}

/// What no beat is shorter than.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shortest {
    /// The cap's (0: no cap).
    pub(crate) cap: u32,
    /// `steady_beat_free`: down to the cap the beat is what the card needs.
    pub(crate) free: bool,
}

impl Shortest {
    /// The cap the two rates are made of.
    fn stepped(self) -> u32 {
        if self.free && self.cap > 0 { self.cap.max(LOOK_US) } else { self.cap }
    }
}

/// What the beat is made from, and where it is.
#[derive(Default)]
pub(crate) struct Beat {
    /// The card's time for each of the last pictures, microseconds, without what it had nothing to run in.
    took: VecDeque<u32>,
    /// When the last picture was done, and the card's idle microseconds since the start by then.
    done: Option<(Instant, u64)>,
    /// How long each of the last frames waited for the submit thread; below 0: that thread for the frame.
    turns: VecDeque<i32>,
    /// When the submit thread was done with its last present.
    free: Option<Instant>,
    /// The last tick's place on the beat.
    at: Option<Instant>,
    /// The beat is the cap's (see [`EVEN_US`]), and the ticks so far that had the time for it.
    quick: bool,
    spare: u32,
    /// For the line: the waits since the last one, and the shortest turn.
    waits: Vec<u32>,
    least_turn: Option<i32>,
}

impl Beat {
    /// The card was done with `pictures` more at `now`; it had nothing to run for `idle` microseconds since
    /// the start.
    pub(crate) fn done(&mut self, now: Instant, idle: u64, pictures: u32) {
        if pictures == 0 {
            return;
        }
        if let Some((before, idle_before)) = self.done.replace((now, idle)) {
            let stood = idle.saturating_sub(idle_before).min(10_000_000) as u32;
            let each = us(now.saturating_duration_since(before)).saturating_sub(stood) / pictures;
            for _ in 0..pictures.min(PICTURES as u32) {
                push(&mut self.took, each, PICTURES);
            }
        }
    }

    /// The submit thread is done with a present.
    pub(crate) fn free(&mut self, now: Instant) {
        self.free = Some(now);
    }

    /// The submit thread begins the frame the render thread posted at `posted`.
    pub(crate) fn turn(&mut self, now: Instant, posted: Instant) {
        let turn = match self.free {
            Some(free) if posted > free => -(us(posted - free) as i32),
            _ => us(now.saturating_duration_since(posted)) as i32,
        };
        push(&mut self.turns, turn, TURNS);
        self.least_turn = Some(self.least_turn.map_or(turn, |least| least.min(turn)));
    }

    /// How long the card needs for a picture: the mean of the last ones without the longest and the shortest.
    pub(crate) fn need(&self) -> Option<f32> {
        if self.took.len() < LEAST {
            return None;
        }
        let mut sorted: Vec<u32> = self.took.iter().copied().collect();
        sorted.sort_unstable();
        let cut = sorted.len().div_ceil(10);
        let middle = &sorted[cut..sorted.len() - cut];
        Some(middle.iter().map(|&us| us as f32).sum::<f32>() / middle.len() as f32)
    }

    /// Takes the cap's beat or leaves it.
    fn level(&mut self, shortest: Shortest) {
        let shortest = shortest.stepped();
        let Some(need) = self.need() else { return };
        if shortest == 0 || shortest >= EVEN_US || need > shortest as f32 - LEFT_US {
            (self.quick, self.spare) = (false, 0);
        } else if need < shortest as f32 - TAKEN_US {
            self.spare = self.spare.saturating_add(1);
            self.quick |= self.spare >= SPARE_TICKS;
        } else {
            self.spare = 0;
        }
    }

    /// The shorter or the longer of the two rates, whichever is in use now: what the card's time is to fit into.
    pub(crate) fn budget(&self, shortest: Shortest) -> u32 {
        let shortest = shortest.stepped();
        if shortest == 0 || self.quick { shortest } else { shortest.max(EVEN_US) }
    }

    /// The beat, microseconds, `shortest` at the least.
    fn length(&self, shortest: Shortest) -> Option<f32> {
        let need = self.need().filter(|&us| us <= LONGEST_US)?;
        if !shortest.free && self.quick && shortest.cap > 0 && shortest.cap < EVEN_US {
            return Some(shortest.cap as f32);
        }
        let shortest = if shortest.free { shortest.cap } else { self.budget(shortest) };
        let off = match self.turns.len() {
            0 => 0.0,
            n => self.turns.iter().map(|&us| us as f32).sum::<f32>() / n as f32 - turn_us(),
        };
        Some((need + (off * PULL).clamp(-SHORTER_US, LONGER_US)).max(shortest as f32))
    }

    /// The title is ready to start a tick at `now`: how long the beat still is.
    pub(crate) fn tick(&mut self, now: Instant, shortest: Shortest) -> Duration {
        self.level(shortest);
        let Some(beat) = self.length(shortest) else {
            self.at = None;
            return Duration::ZERO;
        };
        let Some(due) = self.at.map(|at| at + Duration::from_micros(beat as u64)) else {
            self.at = Some(now);
            return Duration::ZERO;
        };
        self.at = Some(if now > due + LATE { now } else { due });
        let wait = due.saturating_duration_since(now);
        if self.waits.len() < 4096 {
            self.waits.push(us(wait));
        }
        wait
    }

    /// Where the last tick lies on the beat; `None` without one.
    pub(crate) fn place(&self) -> Option<Instant> {
        self.at
    }

    /// No beat for now: the next tick begins one.
    pub(crate) fn rest(&mut self) {
        self.at = None;
    }

    /// The line of what went on since the last one.
    pub(crate) fn line(&mut self, shortest: Shortest) -> Option<String> {
        let mut waits = std::mem::take(&mut self.waits);
        let least = self.least_turn.take();
        if waits.is_empty() {
            return None;
        }
        waits.sort_unstable();
        let ms = |us: f32| us / 1e3;
        Some(format!(
            "beat: {} ticks on it, held {:.1} ms at the middle, {:.1} the longest; it is {:.1} ms long, the card needs {:.1} \
             a picture; a posted frame waits {:.1} ms for its turn, {:.1} the least",
            waits.len(),
            ms(waits[waits.len() / 2] as f32),
            ms(waits.last().copied().unwrap_or(0) as f32),
            ms(self.length(shortest).unwrap_or(0.0)),
            ms(self.need().unwrap_or(0.0)),
            ms(self.turns.iter().map(|&us| us as f32).sum::<f32>() / self.turns.len().max(1) as f32),
            ms(least.unwrap_or(0) as f32),
        ))
    }
}

/// geneva (26 Dec 2026): how much of the far world the card has time for, 0 (none to spare) to 1 (plenty): what
/// `far_view` goes by. It is told the card's time for a picture at every tick, gives way in one to two seconds where that
/// leaves the beat no slack, comes back over five to fifteen, and stands still in between: what is far off is not to come
/// and go.
pub(crate) struct Room(f32);

impl Default for Room {
    fn default() -> Room {
        Room(0.5)
    }
}

impl Room {
    /// The shares of the shortest beat past which a picture takes too long, and under which there is time to spare.
    const LONG: f32 = 0.955;
    const SHORT: f32 = 0.885;

    /// A picture needs `need` microseconds where the shortest beat is `shortest`: the room then.
    pub(crate) fn follow(&mut self, need: Option<f32>, shortest: u32) -> f32 {
        if let Some(need) = need
            && shortest > 0
        {
            let used = need / shortest as f32;
            self.0 += if used > Self::LONG {
                -(0.01 + (used - Self::LONG) * 0.5).min(0.05)
            } else if used < Self::SHORT {
                (0.003 + (Self::SHORT - used) * 0.1).min(0.012)
            } else {
                0.0
            };
            self.0 = self.0.clamp(0.0, 1.0);
        }
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The far world costs 4 ms at its widest and the card's time is known as the mean of the last 16 pictures.
    #[test]
    fn the_far_world_takes_what_the_card_has_to_spare_and_does_not_swing() {
        let run = |base: f32, from: f32| {
            let (mut room, mut took) = (Room(from), VecDeque::from([base * 1e3 + from * 4e3; 16]));
            let mut all = Vec::new();
            for n in 0..900 {
                let need = took.iter().sum::<f32>() / 16.0;
                let share = room.follow(Some(need), 50_000);
                took.pop_front();
                took.push_back((base + 4.0 * share) * 1e3 + about(n, 1.5) as f32 * 1e3);
                all.push(share);
            }
            all
        };
        let light = run(38.0, 0.0);
        assert!(light[299] == 1.0 && light[30] < 0.5, "{} {}", light[299], light[30]);
        let heavy = run(52.0, 1.0);
        assert!(heavy[40] == 0.0 && heavy[899] == 0.0, "{}", heavy[40]);
        // In between it settles, with a picture that fits the beat, and stays where it is.
        let between = run(45.5, 1.0);
        let last = &between[400..];
        let (least, most) = last.iter().fold((1.0f32, 0.0f32), |(a, b), &s| (a.min(s), b.max(s)));
        assert!(most - least < 0.12 && (45.5 + 4.0 * most) < 48.4, "{least} {most}");
        assert_eq!(Room(0.4).follow(None, 50_000), 0.4, "nothing known: as it was");
        assert_eq!(Room(0.4).follow(Some(60_000.0), 0), 0.4);
    }

    /// A cap as it was before the free beat.
    const fn capped(cap: u32) -> Shortest {
        Shortest { cap, free: false }
    }

    #[test]
    fn a_free_beat_is_the_card_s_down_to_the_cap_and_the_far_world_goes_by_the_same_times() {
        let at = |need: u32| Beat { took: VecDeque::from([need; PICTURES]), ..Beat::default() };
        let (free, before) = (Shortest { cap: 33_333, free: true }, capped(41_666));
        for (need, beat) in [(25_000, 33_333.0), (33_000, 33_333.0), (36_000, 36_000.0), (44_000, 44_000.0), (49_500, 49_500.0), (58_000, 58_000.0)] {
            let (mut a, mut b) = (at(need), at(need));
            for n in 0..200 {
                a.level(free);
                b.level(before);
                assert_eq!((a.length(free), a.budget(free)), (Some(beat), b.budget(before)), "{need} after {n}");
            }
        }
        // Between the two rates a frame takes as long as without a beat (the threads' own way is the longer one with a card
        // of less than 40 ms), the ticks come evenly and the pad is there sooner.
        for card in [36.0, 41.0, 45.0, 49.0] {
            let [none, ran] = [None, Some(free)].map(|beat| run(beat, |_| 20.0, |n| card + about(n * 3, 2.0)));
            assert!((ran.frame - none.frame).abs() < 0.5 && ran.ticks < 0.3 && ran.pad < none.pad - 8.0, "{card}: {} {} {}, {} {}", ran.frame, ran.ticks, ran.pad, none.frame, none.pad);
        }
        let ran = run(Some(free), |_| 16.0, |n| 27.0 + about(n, 1.5));
        assert!((ran.frame - 33.33).abs() < 0.3, "{}", ran.frame);
    }

    #[test]
    fn a_cap_past_20_is_taken_after_a_while_and_left_at_once() {
        let at = |need: u32| Beat { took: VecDeque::from([need; PICTURES]), ..Beat::default() };
        let cap = capped(41_666);
        let mut b = at(38_000);
        for n in 1..SPARE_TICKS {
            b.level(cap);
            assert!(!b.quick, "{n}");
        }
        assert_eq!((b.length(cap), b.budget(cap)), (Some(50_000.0), EVEN_US));
        b.level(cap);
        assert_eq!((b.length(cap), b.budget(cap)), (Some(41_666.0), 41_666));
        // Between the two marks it stays where it is; past the upper one it goes at once.
        b.took = VecDeque::from([40_500; PICTURES]);
        b.level(cap);
        assert!(b.quick);
        b.took = VecDeque::from([41_400; PICTURES]);
        b.level(cap);
        assert_eq!((b.quick, b.spare, b.length(cap)), (false, 0, Some(50_000.0)));
        // A card that needs more than 50 ms sets the beat, as before.
        assert_eq!(at(56_000).length(cap), Some(56_000.0));
        // A cap of 20 or less, or none: nothing changes.
        for shortest in [0, 50_000, 66_667] {
            let (mut b, cap) = (at(30_000), capped(shortest));
            (0..200).for_each(|_| b.level(cap));
            assert_eq!((b.quick, b.budget(cap), b.length(cap)), (false, shortest, Some(30_000f32.max(shortest as f32))));
        }
    }

    const MS: fn(f64) -> Duration = |ms| Duration::from_secs_f64(ms.max(0.0) / 1e3);

    /// What came of a run: the frame's time, how uneven ticks came, from the pad to the picture, the least and
    /// the middle of the turns; all in ms.
    struct Ran {
        frame: f64,
        ticks: f64,
        pad: f64,
        turn: f64,
        empty: f64,
    }

    /// The title's four stages as the log of 24 December has them. A tick works `tick` ms, waits for the
    /// render thread to be done with the frame before, and draws up its own for 8 more. The render thread waits
    /// for the card to be done with the frame before. The submit thread has the picture ready 33 ms after.
    /// The card needs `card` ms.
    fn run(beat: Option<Shortest>, tick: impl Fn(usize) -> f64, card: impl Fn(usize) -> f64) -> Ran {
        let zero = Instant::now();
        let at = |ms: f64| zero + MS(ms);
        let mut b = Beat::default();
        let (mut tick_end, mut render_end, mut shown, mut idle) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut done: Vec<f64> = vec![0.0];
        // (What the layer learns, by when: a picture done, a turn.)
        let mut pictures = VecDeque::from([(0.0, 0.0)]);
        let mut turns: VecDeque<(f64, f64, f64)> = VecDeque::new();
        let (mut starts, mut pads, mut waited, mut stood) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for n in 0..900 {
            let mut start = tick_end;
            while pictures.front().is_some_and(|p| p.0 <= start) {
                let (when, idle) = pictures.pop_front().unwrap();
                b.done(at(when), (idle * 1e3) as u64, 1);
            }
            while turns.front().is_some_and(|t| t.0 <= start) {
                let (begun, posted, free) = turns.pop_front().unwrap();
                b.free(at(free));
                b.turn(at(begun), at(posted));
            }
            if let Some(shortest) = beat {
                start += b.tick(at(start), shortest).as_secs_f64() * 1e3;
            }
            let posted = (start + tick(n)).max(render_end);
            tick_end = posted + 8.0;
            let card_before = *done.last().unwrap();
            render_end = (posted + 30.0).max(card_before) + 2.0;
            let begun = posted.max(shown);
            turns.push_back((begun, posted, shown));
            waited.push(shown - posted);
            let first = begun.max(posted + 5.0) + 5.0;
            let gap = (first - card_before).max(0.0);
            idle += gap;
            stood.push(gap);
            shown = (begun + 24.0).max(render_end + 31.0);
            done.push((card_before + gap + card(n)).max(shown + 0.5));
            pictures.push_back((*done.last().unwrap(), idle));
            starts.push(start);
            pads.push(done.last().unwrap() - start);
        }
        let from = 200;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let gaps: Vec<f64> = starts[from..].windows(2).map(|w| w[1] - w[0]).collect();
        let middle = mean(&gaps);
        waited.drain(..from);
        waited.sort_by(f64::total_cmp);
        Ran {
            frame: middle,
            ticks: mean(&gaps.iter().map(|g| (g - middle).powi(2)).collect::<Vec<_>>()).sqrt(),
            pad: mean(&pads[from..]),
            turn: waited[waited.len() / 2],
            empty: mean(&stood[from..]),
        }
    }

    /// Up to `most` ms to either side, never the same twice in a row.
    fn about(n: usize, most: f64) -> f64 {
        ((n * 7919 % 101) as f64 / 50.0 - 1.0) * most
    }

    #[test]
    fn the_beat_keeps_the_cards_pace_shortens_the_way_and_evens_the_ticks() {
        let card = |n: usize| if n % 2 == 0 { 52.0 } else { 68.0 };
        let free = run(None, |n| 24.0 + about(n, 3.0), card);
        let beat = run(Some(capped(50_000)), |n| 24.0 + about(n, 3.0), card);
        assert!((free.frame - 60.0).abs() < 0.2 && (beat.frame - 60.0).abs() < 0.2, "{} {}", free.frame, beat.frame);
        assert!(free.ticks > 7.0 && beat.ticks < 1.5, "{} {}", free.ticks, beat.ticks);
        assert!(beat.pad < free.pad - 25.0, "{} {}", free.pad, beat.pad);
        assert!((10.0..28.0).contains(&beat.turn) && beat.empty < 0.1, "{} {}", beat.turn, beat.empty);
    }

    #[test]
    fn a_long_tick_is_not_made_the_limit() {
        // 24 ms of a tick beside 8 of drawing up; then 46, more than the card leaves it: the beat takes nothing on top.
        for tick in [26.0, 46.0, 60.0] {
            let free = run(None, |n| tick + about(n, 2.0), |n| 60.0 + about(n * 3, 4.0));
            let beat = run(Some(capped(50_000)), |n| tick + about(n, 2.0), |n| 60.0 + about(n * 3, 4.0));
            assert!(beat.frame < free.frame + 0.3, "{tick}: {} {}", free.frame, beat.frame);
        }
    }

    #[test]
    fn a_scene_that_changes_is_followed() {
        let card = |n: usize| if n / 150 % 2 == 0 { 55.0 } else { 78.0 };
        let (free, beat) = (run(None, |_| 24.0, card), run(Some(capped(50_000)), |_| 24.0, card));
        assert!(beat.frame < free.frame + 0.6, "{} {}", free.frame, beat.frame);
        // Single long pictures and long ticks: next to nothing lost.
        let free = run(None, |n| if n % 50 == 25 { 59.0 } else { 24.0 }, |n| if n % 60 == 30 { 130.0 } else { 60.0 });
        let beat = run(Some(capped(50_000)), |n| if n % 50 == 25 { 59.0 } else { 24.0 }, |n| if n % 60 == 30 { 130.0 } else { 60.0 });
        assert!(beat.frame < free.frame + 0.4, "{} {}", free.frame, beat.frame);
    }

    #[test]
    fn the_cap_is_the_shortest_beat() {
        let beat = run(Some(capped(50_000)), |_| 20.0, |n| 38.0 + about(n, 4.0));
        assert!((beat.frame - 50.0).abs() < 0.05 && beat.ticks < 0.1, "{} {}", beat.frame, beat.ticks);
        let open = run(Some(capped(0)), |_| 20.0, |n| 45.0 + about(n, 1.0));
        assert!((open.frame - 45.0).abs() < 0.5, "{}", open.frame);
    }

    #[test]
    fn there_is_none_without_pictures_or_with_very_long_ones() {
        let now = Instant::now();
        let mut b = Beat::default();
        assert_eq!((b.tick(now, capped(50_000)), b.at), (Duration::ZERO, None));
        for n in 0..20 {
            b.done(now + MS(200.0 * f64::from(n)), 0, 1);
        }
        assert_eq!((b.length(capped(50_000)), b.tick(now + MS(4000.0), capped(50_000))), (None, Duration::ZERO));
        assert!(b.line(capped(0)).is_none());
        // Pictures that land together share the time; the card's idle time is no part of it.
        let mut b = Beat::default();
        for n in 0..12u32 {
            b.done(now + MS(150.0 * f64::from(n)), u64::from(n) * 30_000, 2);
        }
        assert_eq!(b.need(), Some(60_000.0));
    }

    #[test]
    fn a_late_tick_keeps_the_beat_and_a_very_late_one_begins_it_anew() {
        let now = Instant::now();
        let mut b = Beat::default();
        for n in 0..10 {
            b.done(now + MS(60.0 * f64::from(n)), 0, 1);
        }
        let (from, none) = (now + MS(600.0), capped(0));
        assert_eq!(b.tick(from, none), Duration::ZERO);
        assert_eq!(b.tick(from + MS(20.0), none), MS(40.0));
        assert_eq!(b.tick(from + MS(124.0), none), Duration::ZERO);
        assert_eq!(b.tick(from + MS(150.0), none), MS(30.0), "4 ms late: the beat stays");
        assert_eq!(b.tick(from + MS(300.0), none), Duration::ZERO);
        assert_eq!(b.tick(from + MS(310.0), none), MS(50.0), "60 ms late: from there");
        // Frames that wait long for their turn make it longer, a submit thread that waits shorter.
        b.free(from);
        b.turn(from + MS(60.0), from - MS(8.0));
        assert_eq!(b.length(none), Some(63_000.0));
        b.turns.clear();
        b.turn(from + MS(60.0), from + MS(10.0));
        assert!((b.length(none).unwrap() - 56_640.0).abs() < 1.0);
        assert_eq!(b.length(capped(58_000)), Some(58_000.0));
    }
}
