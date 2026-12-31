//! geneva (24 Dec 2026): whose turn it is on the card's compute queue.
//!
//! The title has compute queues of its own that the console runs side by side: what one holds waits for another only
//! where the title says so, by a value in memory. The host has one compute queue, and runs what they are given in
//! the order it comes. In the street the culling for the lamps' shadows (render phase 84, 2.0 ms on the Arc 140T)
//! comes just before the water's simulation (17, 3.9 ms). Nobody reads that culling for another 25 ms, but the
//! drawing queue stands still for the water in 92% of the frames, 3.0 ms each (23 December, before phase 66).
//!
//! So the culling stays on the processor until the water was sent. The title is most of a
//! frame ahead of the card there, so the card has other work meanwhile. It stays [`LONGEST`] at the most, never over
//! a present, never while another queue stands at something it gives, and not at all for a while where the water did
//! not come some frames in a row ([`Turns`]). By default since 29 Dec 2026: in five runs' timed frames near the sea the
//! drawing queue stands .2 to 1.1 ms a frame less for the water that way. Test flag `culling_first`: as the title gives them.
//!
//! geneva (28 Dec 2026): the water is two submissions, so the culling stays until a while after the last one
//! ([`AFTER`]), or it would go between them. Each of the title's five render workers records into a compute list of its
//! own and takes whichever phase comes next, so both may stand in one line: there the culling does not stay.
//!
//! geneva (28 Dec 2026): but only the ripples (66) read what the simulation makes. The title has them wait for it in the
//! middle of their phase, and as its drawing queue has one line, the whole street behind them (phases 67 to 75) stands
//! too, which reads nothing of it. So such a submission goes in two ([`apart`]): the street first, behind what the
//! compute queue was given before the water; then the ripples, behind the water, and what the title stores at the end,
//! so that whoever waits for that waits for all of it as before. Only with the test flag `water_split`: the street's
//! programs take pictures by an index the layer does not see, and that none of them is one the ripples write is not shown.
//!
//! geneva (28 Dec 2026): in phase 11 the title gives its compute queue the wind and then the light under water, whose last
//! job sorts the water's tiles; the drawing queue stands for that one at once, 1.5 ms a timed frame, 1.2 of it the wind's,
//! which nobody reads for another 10 ms. So the light goes ahead of the wind ([`sorting`]) where the two share nothing.
//! Test flag `wind_first`: as the title has it.
//!
//! geneva (28 Dec 2026): wherever an order changes, this holds. Two rows of lists change places only if the layer finds nothing
//! that ties them: pictures they name or turn, what their programs store, what the processor copies and reads for them at
//! their submission (`crate::host::Host::tied`). What a title list keeps for its commands stays with its part that runs
//! last (`crate::list::stays_with`). Inside one submission the title's barriers order what stands ahead of them, so where
//! that is another now all before is waited for (`crate::host::HostList::stop_ahead`); between submissions everything is
//! ordered. And who waits for the value of what went ahead no longer waits for what it passed: so what the drawing queue is
//! given behind the light of other phases, or of anything the wind uses, goes behind the wind ([`owed`]).
//!
//! geneva (30 Dec 2026): for the particles' light and the light under water the drawing queue stands from their start to
//! their end: they go behind what it was given last, and what it is given next goes behind them. To hand over to the other
//! queue and back costs 100 to 300 us each way, and the same programs take 1.5 to 2 times as long there. In 72 timed frames of
//! 65 ms and more in a street that was .77 ms a frame for the first, whose work is often only 20 us, and by the
//! sea 1.78 ms for the second. So the drawing queue runs them itself ([`in_line`]): behind all the compute queue was
//! given before them, and what that is given next goes behind them ([`behind_line`]), as if it had run them. But for the wind:
//! the light need not wait for it now that it is on the other queue, if the two share nothing (`crate::host::Host::past_sent`),
//! so the wind is not kept back for the light either: it goes as soon as it may (test flag `wind_waited`: both as before,
//! which left 31% of the frames of that run with the wind sent first and the light behind it). Test flags
//! `jobs_beside`: on the compute queue as before; `one_line`: everything on the drawing queue.
//!
//! geneva (30 Dec 2026): the water's simulation too. The drawing queue stood for it before the ripples, 1.2 ms a timed frame
//! in a street, 4.2 to 4.8 by the sea, as the second queue takes so much longer for it. So the drawing queue runs
//! it, and right there: the water stays at the head of its line until the drawing queue stands for it ([`water_stays`]), or it
//! would come before work that has nothing to wait for. It goes behind what its own queue ran before it, not behind what the
//! others were given meanwhile. Water nobody stands for in time goes to the compute queue. Only with the test flag
//! `water_line`; without it all of the water goes to the compute queue, and at once. For the run of that evening said:
//! the stand was gone, .4 ms a timed frame where it had been 2.6, and no picture came sooner (-.69 +- .91 ms a frame, then .14
//! +- .55, and nothing in twelve rounds more): the drawing queue works as long as it stood.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::{Acquire, Relaxed, Release}};

/// What a host list holds work of, a bit each (`HostList::of_steps`).
pub(crate) const CULLING: u8 = 1;
pub(crate) const WATER: u8 = 2;
pub(crate) const RIPPLES: u8 = 4;
/// The wind and the sorting out of the water's tiles, by their programs ([`of_program`]).
pub(crate) const WIND: u8 = 8;
pub(crate) const SORTING: u8 = 16;
/// Any work of the phase those two are of (11).
pub(crate) const LIT: u8 = 32;
/// The particles' light, by its programs.
pub(crate) const PARTICLES: u8 = 64;
/// Any other phase of the title's, or none.
pub(crate) const OTHER: u8 = 128;

/// The longest the culling stays without the water (microseconds). Between the two the title's thread may have to wait
/// until there is room for more lists in the air (`crate::host`'s `LATE_MOST`), so this is not short.
const LONGEST: u64 = 20_000;
/// How long it stays behind the last of the water that was sent: more of it may come.
const AFTER: u64 = 2_000;
/// So many frames in a row without the water behind the culling, and it is not waited for in the next [`REST`].
const MISSES: u32 = 4;
const REST: u64 = 240;

thread_local! {
    /// The bit of the render phase the title records on this thread.
    static STEP: Cell<u8> = const { Cell::new(OTHER) };
}

/// The title records render phase `id` on this thread from here on (`None`: none).
pub(crate) fn records(id: Option<u8>) {
    STEP.set(match id {
        // (The sun's, 85, since 28 Dec 2026: its shadows are drawn behind the whole g-buffer like the lamps'.)
        Some(84 | 85) => CULLING,
        Some(17) => WATER,
        Some(66) => RIPPLES,
        Some(11) => LIT,
        _ => OTHER,
    });
}

/// The bit of what the title records on this thread now.
#[inline(always)]
pub(crate) fn step() -> u8 {
    STEP.get()
}

/// The bit of the compute program `hash`; 0: none of its own.
pub(crate) fn of_program(hash: &str) -> u8 {
    match hash {
        // (The wind's first job: one of the two.)
        "627936a28dc0045d" | "2c21eabe9e9c0bd4" => WIND,
        "0e366d15868e17bd" => SORTING,
        // (Of sprites, of those that light themselves, of trails.)
        "2561af9577c47289" | "cabb87599722e59a" | "c06aa62112ffba4c" => PARTICLES,
        _ => 0,
    }
}

/// Whether the culling is to stay behind the water at all.
pub(crate) fn asked() -> bool {
    static AS_GIVEN: crate::trial::Quick = crate::trial::Quick::new("culling_first");
    !AS_GIVEN.on()
}

/// The frame under way: since when the culling stays (none: it does not), when the last of the water was sent
/// meanwhile, and whether it may go (behind the water, or it stayed long enough, or somebody waits for it); how many
/// frames in a row the water did not come, and until which frame it is not waited for.
#[derive(Default)]
struct Turns {
    frame: u64,
    since: Option<u64>,
    water: Option<u64>,
    free: bool,
    /// It went behind some of the water.
    behind: bool,
    misses: u32,
    rests: u64,
}

impl Turns {
    fn at(&mut self, frame: u64) {
        if self.frame != frame {
            *self = Turns { frame, misses: self.misses, rests: self.rests, ..Default::default() };
        }
    }

    /// The culling is at the head of its queue in `frame`, at `now`: whether it stays there.
    fn stays(&mut self, frame: u64, now: u64) -> bool {
        self.at(frame);
        if self.free || frame < self.rests {
            return false;
        }
        if self.since.is_none() {
            self.since = Some(now);
        }
        if !self.due(now) {
            return true;
        }
        if self.water.is_some() {
            self.goes();
            self.behind = true;
        } else {
            self.missed(0);
        }
        false
    }

    /// Whether the culling that stays has stayed long enough: behind the water, or without it.
    fn due(&self, now: u64) -> bool {
        match (self.since, self.water) {
            (None, _) => false,
            (_, Some(water)) => now.saturating_sub(water) >= AFTER,
            (Some(since), None) => now.saturating_sub(since) >= LONGEST,
        }
    }

    /// The culling goes, in all of its parts.
    fn goes(&mut self) {
        (self.free, self.since, self.water) = (true, None, None);
    }

    /// The water did not come in time, or cannot (`how`: [`SAID`]'s place).
    fn missed(&mut self, how: usize) {
        SAID[1 + how].fetch_add(1, Relaxed);
        self.goes();
        self.misses += 1;
        if self.misses >= MISSES {
            // (One more miss after the rest is enough for the next.)
            (self.misses, self.rests) = (MISSES - 1, self.frame + REST);
        }
    }

    /// Some of the water was sent in `frame`.
    fn water(&mut self, frame: u64, now: u64) {
        self.at(frame);
        self.misses = 0;
        // (No culling stays: it comes behind, or went already: too early, if it went behind the first of the water.)
        let Some(since) = self.since else {
            self.free = true;
            SAID[6].fetch_add(u64::from(self.behind), Relaxed);
            return;
        };
        if self.water.is_none() {
            SAID[0].fetch_add(1, Relaxed);
            SAID[4].fetch_add(now.saturating_sub(since), Relaxed);
        }
        self.water = Some(now);
    }
}

/// geneva (28 Dec 2026): how a submission of `n` lists that the title has behind the water goes in two: how many lists at
/// its head read the water, and how far those behind them go ahead of them (the place of the first that does not). None:
/// it does not begin with the ripples, or nothing with work would go ahead.
/// `of`: the steps a list holds work of; `stays`: from this list on all stays behind the head (a list that stores a value,
/// or uses something the head or the water writes).
pub(crate) fn apart(n: usize, of: impl Fn(usize) -> u8, stays: impl Fn(usize) -> bool) -> Option<(usize, usize)> {
    // (Lists without work may stand between those of the ripples.)
    let mine = (0..n).take_while(|&i| of(i) & !RIPPLES == 0).count();
    let head = (0..mine).rev().find(|&i| of(i) == RIPPLES)? + 1;
    let end = (head..n).find(|&i| stays(i)).unwrap_or(n);
    (head..end).any(|i| of(i) != 0).then_some((head, end))
}

/// Whether the street is not to wait for the water ([`apart`]). (Not where the title's resources share memory on the card:
/// what ties two that have nothing else in common is not known there.)
pub(crate) fn parted() -> bool {
    static SPLIT: crate::trial::Quick = crate::trial::Quick::new("water_split");
    SPLIT.on() && !crate::cardmem::share_pool()
}

/// Submissions that went in two ([`apart`]) and the lists that went ahead in them; those with the ripples at their head
/// that did not: the water had run, or the compute queue's work there was not the water's alone; nothing could go ahead.
static PARTED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// What became of a submission with the ripples at its head.
#[derive(Clone, Copy)]
pub(crate) enum Went {
    Apart(usize),
    NoWater,
    Nothing,
}

pub(crate) fn went(how: Went) {
    let (place, lists) = match how {
        Went::Apart(lists) => (0, lists),
        Went::NoWater => (2, 0),
        Went::Nothing => (3, 0),
    };
    PARTED[place].fetch_add(1, Relaxed);
    PARTED[1].fetch_add(lists as u64, Relaxed);
}

/// A line for the log about [`apart`]; none where nothing was to be said.
pub(crate) fn parted_said(frames: f64) -> Option<String> {
    let s = PARTED.each_ref().map(|c| c.swap(0, Relaxed) as f64);
    (s.iter().sum::<f64>() > 0.0).then(|| {
        format!(
            "the water, of {frames:.0} frames: in {:.0} the street did not wait for it ({:.0} lists each went ahead of the \
             ripples); in {:.0} there was no such wait or it was for other work too; in {:.0} nothing could go ahead{}",
            s[0],
            s[1] / s[0].max(1.0),
            s[2],
            s[3],
            reasons(0, "the first list that stayed behind them did so for"),
        )
    })
}

/// geneva (28 Dec 2026): in a row of `n` with the wind and, behind it, the sorting out of the water's tiles: where the wind
/// begins, where the sorting's list stands and the place behind the last that goes with it (the first from there on that
/// stores a value, which is what the drawing queue waits for). None: there is no such row.
pub(crate) fn sorting(n: usize, of: impl Fn(usize) -> u8, stores: impl Fn(usize) -> bool) -> Option<(usize, usize, usize)> {
    let sorts = (0..n).find(|&i| of(i) & SORTING != 0)?;
    let wind = (0..sorts).find(|&i| of(i) & WIND != 0)?;
    let end = (sorts..n).find(|&i| stores(i)).unwrap_or(sorts) + 1;
    Some((wind, sorts, end))
}

/// Whether the light under water goes ahead of the wind ([`sorting`]). (As [`parted`].)
pub(crate) fn sorted() -> bool {
    static AS_GIVEN: crate::trial::Quick = crate::trial::Quick::new("wind_first");
    !AS_GIVEN.on() && !crate::cardmem::share_pool()
}

/// What stands ahead of the light under water in its line ([`light`]).
#[derive(Clone, Copy)]
pub(crate) enum Ahead {
    /// A wait that is met, by what these values of the host queues' fences are behind.
    Wait([u64; 2]),
    /// A submission, which goes behind these.
    Run([u64; 2]),
    Signal,
}

/// The light goes first: what it goes behind (all that the line waited for up to there), and what each submission does that
/// it passes, whose waits do not stand ahead of it any more.
pub(crate) fn light(ahead: &[Ahead]) -> ([u64; 2], Vec<[u64; 2]>) {
    let mut so_far = [0u64; 2];
    let mut runs = Vec::new();
    for a in ahead {
        let (Ahead::Wait(after) | Ahead::Run(after)) = *a else { continue };
        for (s, a) in so_far.iter_mut().zip(after) {
            *s = (*s).max(a);
        }
        if matches!(a, Ahead::Run(_)) {
            runs.push(so_far);
        }
    }
    (so_far, runs)
}

/// The light went ahead of the wind. As the title has it, who is behind the light's value is behind the wind: that may be all
/// the title asks for, even where the wind stores a value of its own. The phase that stands for the light has work for four
/// times as long as the wind takes, so that goes at once; what the drawing queue is given of other phases behind the light, or
/// of anything the wind uses, goes behind the wind here.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Owed {
    /// The values of the compute queue's fence: the last before the light, and the wind's (0: it is being sent).
    before: u64,
    wind: u64,
    /// Where the drawing queue ran the light itself ([`in_line`]): the last value of its fence before that.
    line: Option<u64>,
    /// The drawing queue was given what stands for the light.
    seen: bool,
}

impl Owed {
    /// A submission goes to the drawing queue, behind the compute queue's value `stands` and its own `drawn`; `other`: some of it
    /// has to go behind the wind once the light was waited for; `sent`: the value signalled last on the compute queue. The value that part goes
    /// behind (0: none), and whether nothing is owed any more.
    fn asked(&mut self, [drawn, stands]: [u64; 2], sent: u64, other: bool) -> (u64, bool) {
        if self.wind != 0 && stands >= self.wind {
            return (0, true);
        }
        self.seen |= stands > self.before || self.line.is_some_and(|line| drawn > line);
        if !(self.seen && other) {
            return (0, false);
        }
        // (While it is being sent: in one submission with the light, or nobody could stand for that yet.)
        if self.wind == 0 { (sent, false) } else { (self.wind, true) }
    }
}

static OWED: Mutex<Option<Owed>> = Mutex::new(None);
/// Submissions to the drawing queue that went behind the wind so, those of them that went in two, and how often it was
/// waited for or had run anyway. Since the last report.
static OWING: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// The light goes ahead of the wind behind the compute queue's value `before`; `wind`: the value behind the wind, 0 before it
/// was sent.
pub(crate) fn owes(before: u64, wind: u64) {
    let mut owed = OWED.lock().unwrap_or_else(|e| e.into_inner());
    let same = owed.filter(|o| o.before == before);
    let (seen, line) = same.map_or((false, None), |o| (o.seen, o.line));
    *owed = Some(Owed { before, wind, line, seen });
}

/// Submissions of the title's compute queues the drawing queue ran, since the last report: the light of the particles and under
/// water, the water, others; and those it was to run and could not, as a list of theirs was no recording any more.
static IN_LINE: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// The drawing queue's fence value behind the last of them.
static LINE_AT: AtomicU64 = AtomicU64::new(0);

/// Whether the drawing queue runs a submission of the title's compute queues. `of`: whether that holds work of one of these
/// steps; `movable`: whether its lists are recordings still (`crate::onelist::movable`).
pub(crate) fn in_line(of: impl Fn(u8) -> bool, movable: impl FnOnce() -> bool) -> bool {
    in_line_with(of, movable, water_line)
}

/// [`in_line`], where `water` says whether the water may be.
fn in_line_with(of: impl Fn(u8) -> bool, movable: impl FnOnce() -> bool, water: impl FnOnce() -> bool) -> bool {
    use crate::trial::Quick;
    static ALL: Quick = Quick::new("one_line");
    let which = if of(PARTICLES | SORTING) && !of(WIND | WATER | CULLING) && !beside() {
        0
    } else if of(WATER) && WANTED.take() && water() {
        1
    } else if ALL.on() {
        2
    } else {
        return false;
    };
    // (The water with other work in one submission: that may be long, and nobody stands for it.)
    let runs = (which != 1 || !of(!WATER)) && movable();
    IN_LINE[if runs { which } else { 3 }].fetch_add(1, Relaxed);
    runs
}

/// Whether the drawing queue runs the water (a test only: it brought nothing).
fn water_line() -> bool {
    static LINE: crate::trial::Quick = crate::trial::Quick::new("water_line");
    LINE.on()
}

/// Whether the water goes by its queue's line, where it stays until the drawing queue stands for it ([`water_stays`]).
pub(crate) fn water_waits() -> bool {
    water_line() && stay(&WATER_STAYS, |w, frame, _| frame >= w.rests)
}

thread_local! {
    /// The drawing queue stands for the water this thread sends next.
    static WANTED: Cell<bool> = const { Cell::new(false) };
}

/// The water is at the head of its line: whether it stays there. `wanted`: the drawing queue stands for the water; `behind`: for
/// something else that comes behind it: that would begin only when the drawing queue has run the water, so it goes at once, to
/// the compute queue.
pub(crate) fn water_stays(wanted: bool, behind: bool) -> bool {
    WANTED.set(wanted);
    stay(&WATER_STAYS, |w, frame, now| {
        if wanted {
            w.came(frame, now);
            // (There may be more of it, which stays anew.)
            (w.since, w.free) = (None, false);
        }
        !wanted && !hurried() && w.stays(frame, now, behind)
    })
}

/// It ran one: `value` is its fence's behind it.
pub(crate) fn went_in_line(value: u64) {
    LINE_AT.fetch_max(value, Release);
}

/// It is about to run the light under water behind its fence's value `drawn`. (Said before it does: who is given to it right
/// behind the light has to find it.)
pub(crate) fn light_in_line(drawn: u64) {
    if let Some(owed) = OWED.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        owed.line = Some(drawn);
    }
}

/// Why the light, run by the drawing queue, waits for a wind the compute queue was given before.
#[derive(Clone, Copy)]
pub(crate) enum Waits {
    /// There is none it could go past.
    NoWind,
    /// The compute queue was given something else behind the wind.
    Others,
    /// The two share something.
    Tied,
}

/// The light did not wait for the wind; and by [`Waits`]. Since the last report.
static PASSES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Whether the compute queue runs all the title gives its compute queues, as before.
fn beside() -> bool {
    static BESIDE: crate::trial::Quick = crate::trial::Quick::new("jobs_beside");
    BESIDE.on()
}

/// Whether the light under water, which the drawing queue runs, does not wait for the wind sent to the compute queue before it:
/// the wind is not kept back for it then ([`wind_waits`]).
pub(crate) fn light_beside() -> bool {
    static WAITED: crate::trial::Quick = crate::trial::Quick::new("wind_waited");
    sorted() && !beside() && !WAITED.on()
}

/// Whether the light may go past the wind that was sent last. (Not where one it goes past is being sent still, [`owes`].)
pub(crate) fn passes_sent() -> bool {
    light_beside() && !OWED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|o| o.wind == 0)
}

pub(crate) fn passed_sent(how: Result<(), Waits>) {
    PASSES[how.map_or_else(|why| 1 + why as usize, |()| 0)].fetch_add(1, Relaxed);
}

/// The drawing queue's fence value that what the compute queue is given goes behind: that of the last submission of the title's
/// compute queues the drawing queue ran.
pub(crate) fn behind_line() -> u64 {
    LINE_AT.load(Acquire)
}

/// A line for the log about [`in_line`]; none where nothing was to be said.
pub(crate) fn in_line_said(frames: f64) -> Option<String> {
    let [light, water, other, not] = IN_LINE.each_ref().map(|c| c.swap(0, Relaxed));
    let [past, none, others, tied] = PASSES.each_ref().map(|c| c.swap(0, Relaxed));
    let [until, nobody, behind] = WATER_SAID.each_ref().map(|c| c.swap(0, Relaxed));
    (light + water + other + not > 0).then(|| {
        format!(
            "work of the title's compute queues run by the drawing queue, of {frames:.0} frames: {light} times the light of the \
             particles or under water, {water} times the water, {other} times other work; {not} times it could not or was not alone. The light under water did not \
             wait for a wind sent before it {past} times, and did {tied} times as the two share something, {others} times as the \
             compute queue had been given more; {none} times there was none. The water stayed {:.2} ms a frame on the processor until \
             the drawing queue stood for it; {nobody} times it did not, {behind} times it stood for other work behind it",
            until as f64 / 1000.0 / frames.max(1.0)
        )
    })
}

/// Whether the drawing queue may owe the wind something.
pub(crate) fn owing() -> bool {
    OWED.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The compute queue's value that part of a submission to the drawing queue goes behind ([`Owed::asked`]); 0: none. `stands`:
/// what it is behind already, by queue.
pub(crate) fn owed(stands: [u64; 2], sent: u64, other: bool) -> u64 {
    let mut owed = OWED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(o) = owed.as_mut() else { return 0 };
    let (value, done) = o.asked(stands, sent, other);
    if done {
        *owed = None;
    }
    if value > 0 || done {
        OWING[if value > 0 { 0 } else { 2 }].fetch_add(1, Relaxed);
    }
    value
}

/// Such a submission went in two: what stands for the light first.
pub(crate) fn owed_in_two() {
    OWING[1].fetch_add(1, Relaxed);
}

/// Why lists stayed behind the ripples ([`apart`]) and why the light did not go ahead of the wind ([`sorting`]), each with how
/// often, since the last report.
static BECAUSE: [Mutex<Vec<(Box<str>, u32)>>; 2] = [const { Mutex::new(Vec::new()) }; 2];

fn because(of: usize, why: &str) {
    let mut all = BECAUSE[of].lock().unwrap_or_else(|e| e.into_inner());
    match all.iter().position(|(w, _)| **w == *why) {
        Some(at) => all[at].1 += 1,
        None if all.len() < 16 => all.push((why.into(), 1)),
        None => {}
    }
}

/// The first list that stayed behind the ripples did so for `why`.
pub(crate) fn stayed(why: &str) {
    because(0, why);
}

/// The light and the wind keep their order for `why`.
pub(crate) fn tied_by(why: &str) {
    because(1, why);
}

/// For the log: the reasons of `of`, the most frequent first; nothing where there are none.
fn reasons(of: usize, what: &str) -> String {
    let mut all = std::mem::take(&mut *BECAUSE[of].lock().unwrap_or_else(|e| e.into_inner()));
    if all.is_empty() {
        return String::new();
    }
    all.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let said: Vec<String> = all.iter().take(4).map(|(why, n)| format!("{why} ({n})")).collect();
    format!("; {what}: {}", said.join("; "))
}

/// What became of the light under water that came behind the wind.
#[derive(Clone, Copy)]
pub(crate) enum Sorted {
    /// It went ahead: of an earlier submission in the queue's line, or inside one submission.
    Line,
    Row,
    /// The two use something in common, or something else stands between.
    Tied,
    /// The wind had been sent before it came.
    Late,
}

/// By [`Sorted`], then the microseconds of the last kind.
static SORTED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Of the wind that stayed for the light, and of the water that stayed for the drawing queue ([`Stay`]): the microseconds until
/// that came, how often it did not, and how often another queue stood at what the line gives.
static WIND_SAID: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static WATER_SAID: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The frame the wind was last sent in, and when.
static WIND_SENT: Mutex<(u64, u64)> = Mutex::new((0, 0));

pub(crate) fn sorted_how(how: Sorted) {
    SORTED[how as usize].fetch_add(1, Relaxed);
}

/// The longest the wind stays for the light (microseconds on the processor; the card is some 30 ms behind).
const WIND_LONGEST: u64 = 3_000;
/// And the water for the drawing queue.
const WATER_LONGEST: u64 = 8_000;

/// The wind at the head of its line without the light behind it, in the frame under way (or the water, and nobody stands for
/// it): since when, and whether it may go; how many frames in a row it stayed for nothing, and until which frame it does not
/// stay. `longest`: how long it stays; `said`: where that is counted.
struct Stay {
    longest: u64,
    said: &'static [AtomicU64; 3],
    frame: u64,
    since: Option<u64>,
    free: bool,
    misses: u32,
    rests: u64,
}

impl Stay {
    const fn new(longest: u64, said: &'static [AtomicU64; 3]) -> Self {
        Stay { longest, said, frame: 0, since: None, free: false, misses: 0, rests: 0 }
    }

    fn at(&mut self, frame: u64) {
        if self.frame != frame {
            *self = Stay { frame, misses: self.misses, rests: self.rests, ..Stay::new(self.longest, self.said) };
        }
    }

    /// Whether it stays: until what it stays for comes, `longest`, or somebody stands at what its line gives (`wanted`).
    fn stays(&mut self, frame: u64, now: u64, wanted: bool) -> bool {
        self.at(frame);
        if self.free || frame < self.rests {
            return false;
        }
        let since = *self.since.get_or_insert(now);
        if !wanted && now.saturating_sub(since) < self.longest {
            return true;
        }
        self.missed(if wanted { 2 } else { 1 });
        false
    }

    fn missed(&mut self, how: usize) {
        self.said[how].fetch_add(1, Relaxed);
        self.free = true;
        self.misses += 1;
        if self.misses >= MISSES {
            // (One more after the rest is enough for the next.)
            (self.misses, self.rests) = (MISSES - 1, self.frame + REST);
        }
    }

    /// What it stayed for came, and what is to be done is known.
    fn came(&mut self, frame: u64, now: u64) {
        self.at(frame);
        if let Some(since) = self.since.filter(|_| !self.free) {
            self.said[0].fetch_add(now.saturating_sub(since), Relaxed);
        }
        (self.free, self.misses) = (true, 0);
    }

    fn due(&self, now: u64) -> bool {
        !self.free && self.since.is_some_and(|since| now.saturating_sub(since) >= self.longest)
    }

    /// It goes, if it is still there.
    fn let_go(&mut self, frame: u64) {
        self.at(frame);
        if self.since.is_some() && !self.free {
            self.missed(1);
        }
    }
}

static WIND_STAYS: Mutex<Stay> = Mutex::new(Stay::new(WIND_LONGEST, &WIND_SAID));
static WATER_STAYS: Mutex<Stay> = Mutex::new(Stay::new(WATER_LONGEST, &WATER_SAID));

fn stay<R>(of: &Mutex<Stay>, f: impl FnOnce(&mut Stay, u64, u64) -> R) -> R {
    f(&mut of.lock().unwrap_or_else(|e| e.into_inner()), crate::queue::presented(), now())
}

fn wind<R>(f: impl FnOnce(&mut Stay, u64, u64) -> R) -> R {
    stay(&WIND_STAYS, f)
}

/// A submission with the wind and without the light is about to go to its queue: whether it goes by the queue's line.
pub(crate) fn wind_waits() -> bool {
    sorted() && !light_beside() && wind(|w, frame, _| frame >= w.rests)
}

/// The wind is at the head of its line and the light not behind it: whether it stays.
pub(crate) fn wind_stays(wanted: bool) -> bool {
    !hurried() && wind(|w, frame, now| w.stays(frame, now, wanted))
}

/// The light stands behind the wind in the same line, and goes ahead of it or cannot.
pub(crate) fn light_came() {
    wind(|w, frame, now| w.came(frame, now));
}

/// The wind goes to the card, and the water's light is not with it.
pub(crate) fn wind_sent() {
    *WIND_SENT.lock().unwrap_or_else(|e| e.into_inner()) = (crate::queue::presented() + 1, now());
}

/// The water's light goes to the card, and the wind is not with it: whether it went before in this frame.
pub(crate) fn light_sent() {
    let (frame, at) = *WIND_SENT.lock().unwrap_or_else(|e| e.into_inner());
    if frame == crate::queue::presented() + 1 {
        sorted_how(Sorted::Late);
        SORTED[4].fetch_add(now().saturating_sub(at), Relaxed);
    }
}

/// A line for the log about [`sorting`]; none where nothing was to be said.
pub(crate) fn sorted_said(frames: f64) -> Option<String> {
    let s = SORTED.each_ref().map(|c| c.swap(0, Relaxed) as f64);
    let stayed = WIND_SAID.each_ref().map(|c| c.swap(0, Relaxed) as f64);
    let owing = OWING.each_ref().map(|c| c.swap(0, Relaxed));
    (s.iter().sum::<f64>() > 0.0).then(|| {
        format!(
            "the light under water, of {frames:.0} frames: ahead of the wind in {:.0} (in the queue's line in {:.0}, inside one \
             submission in {:.0}); tied to it in {:.0}; the wind was sent already in {:.0} ({:.2} ms before on the processor); \
             it stayed for the light for {:.2} ms where that came, for nothing in {:.0}, and in {:.0} another queue stood at \
             what its line gives; what the drawing queue was given behind the light went behind the wind for it in {} ({} of \
             them in two), and the wind was waited for or had run anyway in {}{}",
            s[0] + s[1],
            s[0],
            s[1],
            s[2],
            s[3],
            s[4] / 1000.0 / s[3].max(1.0),
            stayed[0] / 1000.0 / (s[0] + s[2]).max(1.0),
            stayed[1],
            stayed[2],
            owing[0],
            owing[1],
            owing[2],
            reasons(1, "tied by"),
        )
    })
}

static TURNS: Mutex<Option<Turns>> = Mutex::new(None);

/// Frames the culling stayed in until the water was sent; until it had stayed long enough; not at all, as the water
/// stands behind it on its own queue; until the present; the microseconds of the first; frames it went early in, as
/// another queue stood at what it gives; and submissions of the water that came when it had gone behind the ones before
/// ([`AFTER`] is too short). Since the last report.
static SAID: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

fn with<R>(f: impl FnOnce(&mut Turns, u64, u64) -> R) -> R {
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    f(turns.get_or_insert_default(), crate::queue::presented(), now())
}

fn now() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// The head of a compute queue of the title's holds the culling: whether it stays. `barred`: the water stands behind
/// it on the same queue; `wanted`: another queue stands at something this one gives.
pub(crate) fn stays(barred: bool, wanted: bool) -> bool {
    asked()
        && !hurried()
        && with(|t, frame, now| {
            t.at(frame);
            if !t.free && frame >= t.rests {
                if wanted {
                    SAID[5].fetch_add(1, Relaxed);
                    t.goes();
                } else if barred {
                    t.missed(1);
                }
            }
            t.stays(frame, now)
        })
}

/// The water was sent to the card's compute queue.
pub(crate) fn water_sent() {
    if asked() {
        with(|t, frame, now| t.water(frame, now));
    }
}

/// Whether the culling has stayed long enough, or is not to stay any more: the queues are to be looked at.
pub(crate) fn over() -> bool {
    if [&WIND_STAYS, &WATER_STAYS].into_iter().any(|of| stay(of, |w, _, now| w.due(now))) {
        return true;
    }
    let asked = asked();
    with(|t, _, now| {
        if asked {
            return !t.free && t.due(now);
        }
        t.water = None;
        t.since.take().is_some() && !t.free
    })
}

/// How many threads wait for something that may stand behind what stays for its turn: nothing stays meanwhile.
static HURRIED: AtomicU64 = AtomicU64::new(0);

/// [`hurry`], until it is dropped.
pub(crate) struct Hurry(());

impl Drop for Hurry {
    fn drop(&mut self) {
        HURRIED.fetch_sub(1, Relaxed);
    }
}

fn hurried() -> bool {
    HURRIED.load(Relaxed) > 0
}

/// The title presents, or waits with nothing that would wake it: the culling, the wind and the water go where they stay, and nothing
/// stays until this is dropped.
pub(crate) fn hurry() -> Hurry {
    HURRIED.fetch_add(1, Relaxed);
    let_go();
    Hurry(())
}

/// The culling goes, if it is still there, and the wind and the water.
fn let_go() {
    for of in [&WIND_STAYS, &WATER_STAYS] {
        stay(of, |w, frame, _| w.let_go(frame));
    }
    if asked() {
        with(|t, frame, _| {
            t.at(frame);
            if t.since.is_some() && !t.free {
                if t.water.is_some() {
                    t.goes();
                } else {
                    t.missed(2);
                }
            }
        });
    }
}

/// A line for the log; none where nothing was asked.
pub(crate) fn said(frames: f64) -> Option<String> {
    let s = SAID.each_ref().map(|c| c.swap(0, Relaxed) as f64);
    (s.iter().sum::<f64>() > 0.0).then(|| {
        format!(
            "turns, of {frames:.0} frames: the lamps' and the sun's culling went behind the water in {:.0} ({:.2} ms on the \
             processor until it came); it did not come in time in {:.0}, stood behind it on its own queue for good in {:.0}, \
             came after the present in {:.0}; another queue stood at what it gives in {:.0}; {:.0} submissions of the water \
             came after it had gone",
            s[0],
            s[4] / 1000.0 / s[0].max(1.0),
            s[1],
            s[2],
            s[3],
            s[5],
            s[6],
        )
    })
}

#[test]
fn who_is_behind_the_lights_value_is_behind_the_wind_but_for_the_lights_own_phase() {
    // The light has 11, the wind 12.
    let owed = |wind: u64| Owed { before: 10, wind, line: None, seen: false };
    let by = |stands: u64| [0, stands];
    let mut o = owed(12);
    // From before the light was sent; what stands for the light, of its phase alone; more of that; the next phase.
    assert_eq!(o.asked(by(9), 12, true), (0, false));
    assert_eq!(o.asked(by(11), 12, false), (0, false));
    assert_eq!(o.asked(by(0), 12, false), (0, false));
    assert_eq!(o.asked(by(0), 12, true), (12, true));
    // Both in one submission.
    assert_eq!(owed(12).asked(by(11), 12, true), (12, true));
    // Behind the wind, or behind more, by a wait of its own, or it has run.
    assert_eq!(owed(12).asked(by(12), 13, true), (0, true));
    // The wind is being sent, in one submission with the light: behind what was signalled last, and it stays owed.
    let mut o = owed(0);
    assert_eq!((o.asked(by(11), 12, true), o.asked(by(0), 12, true)), ((12, false), (12, false)));
    // The drawing queue ran the light itself, behind its own value 30: what it is given behind that stands for the light, what was
    // given to it before does not; the wind is the compute queue's first value behind 10 now.
    let mut o = Owed { line: Some(30), ..owed(11) };
    assert_eq!(o.asked([30, 9], 11, true), (0, false));
    assert_eq!(o.asked([31, 9], 11, false), (0, false));
    assert_eq!(o.asked([0, 9], 11, true), (11, true));
    // It did not wait for a wind sent before it, the compute queue's 11 to 12: the light's own phase goes at once, the next waits.
    let mut o = Owed { line: Some(30), ..owed(12) };
    assert_eq!((o.asked([30, 9], 12, true), o.asked([31, 9], 12, false)), ((0, false), (0, false)));
    assert_eq!((o.asked([31, 9], 12, true), o.asked([0, 12], 12, true)), ((12, true), (0, true)));
    // Its value was not kept: as before, by the compute queue's alone.
    assert_eq!(owed(11).asked([31, 9], 11, true), (0, false));
}

#[test]
fn what_the_drawing_queue_stands_for_from_start_to_end_it_runs_itself() {
    let runs = |bits: u8, movable: bool| in_line_with(|of| bits & of != 0, || movable, || true);
    assert_eq!(["2561af9577c47289", "cabb87599722e59a", "c06aa62112ffba4c"].map(of_program), [PARTICLES; 3]);
    assert!(runs(PARTICLES | OTHER, true) && runs(SORTING | LIT, true));
    // Not where the wind is in the same submission, nor what nobody stands for, nor lists that are no recordings.
    assert!(!runs(SORTING | WIND | LIT, true) && !runs(CULLING, true) && !runs(OTHER, true));
    assert!(!runs(PARTICLES, false));
    // The water by itself, and only where the drawing queue stands for it: said of each part again.
    assert!(!runs(WATER, true));
    for (bits, movable, goes) in [(WATER, true, true), (WATER, false, false), (WATER | OTHER, true, false), (WATER | CULLING, true, false)] {
        assert!(!water_stays(true, true));
        assert_eq!((runs(bits, movable), runs(bits, movable)), (goes, false));
    }
    // And that with the test flag alone.
    assert!(!water_stays(true, true) && !in_line(|of| of == WATER, || true));
}

#[test]
fn what_the_light_goes_past_keeps_the_waits_that_stood_ahead_of_it() {
    use Ahead::{Run, Signal, Wait};
    let (first, runs) = light(&[Wait([3, 0]), Run([0, 7]), Signal, Wait([5, 0]), Wait([4, 2]), Run([0, 0]), Wait([0, 9])]);
    assert_eq!(runs, [[3, 7], [5, 7]]);
    assert_eq!(first, [5, 9]);
    assert_eq!(light(&[]), ([0, 0], vec![]));
}

#[test]
fn the_light_under_water_goes_ahead_of_the_wind_with_the_value_behind_it() {
    let row = |of: &[u8], stores: &[usize]| sorting(of.len(), |i| of[i] | OTHER, |i| stores.contains(&i));
    assert_eq!((of_program("627936a28dc0045d"), of_program("0e366d15868e17bd"), of_program("9a33a94e")), (WIND, SORTING, 0));
    // The value in a list of its own behind it goes along; a value of the wind's own does not matter.
    assert_eq!(row(&[0, WIND, 0, SORTING, 0, 0], &[1, 4]), Some((1, 3, 5)));
    assert_eq!(row(&[WIND, SORTING, 0], &[1]), Some((0, 1, 2)));
    // No value: the list alone.
    assert_eq!(row(&[WIND, SORTING, 0], &[]), Some((0, 1, 2)));
    // One of them alone, or the light first: as it is.
    assert_eq!(row(&[WIND, 0], &[]), None);
    assert_eq!(row(&[0, SORTING], &[1]), None);
    assert_eq!(row(&[SORTING, WIND], &[0]), None);
    assert_eq!(row(&[WIND | SORTING], &[0]), None);
}

#[test]
fn the_wind_stays_for_the_light_and_never_long() {
    static SAID: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
    let mut w = Stay::new(WIND_LONGEST, &SAID);
    // The light comes a millisecond later: the wind stayed until then, and is free for the rest of the frame.
    assert!(w.stays(1, 5_000, false) && w.stays(1, 5_900, false) && !w.due(5_900));
    w.came(1, 6_000);
    assert!(!w.stays(1, 6_001, false) && !w.due(99_000));
    // Somebody stands at what it gives: it goes at once.
    assert!(!w.stays(2, 10_000, true) && !w.stays(2, 10_001, false));
    w.came(3, 11_000);
    // Without the light it goes after the longest stay, and after some such frames it does not stay for a while.
    for frame in 4..4 + u64::from(MISSES) {
        let at = frame * 100_000;
        assert!(w.stays(frame, at, false) && w.stays(frame, at + WIND_LONGEST - 1, false), "frame {frame}");
        assert!(w.due(at + WIND_LONGEST) && !w.stays(frame, at + WIND_LONGEST, false), "frame {frame}");
    }
    let last = 3 + u64::from(MISSES);
    assert!(!w.stays(last + 1, 9_000_000, false) && !w.due(9_900_000));
    assert!(w.stays(last + REST, 9_900_000, false));
}

#[test]
fn the_culling_goes_behind_the_water_and_never_waits_long_for_it() {
    let mut t = Turns::default();
    // The water comes 2 ms later, in two parts: the culling stays until a while after the second, and goes in all of
    // its parts.
    assert!(t.stays(1, 1_000) && t.stays(1, 2_900) && !t.due(2_900));
    t.water(1, 3_000);
    assert!(t.stays(1, 3_001) && !t.due(4_500));
    t.water(1, 4_500);
    assert!(t.stays(1, 4_500 + AFTER - 1) && t.due(4_500 + AFTER));
    assert!(!t.stays(1, 4_500 + AFTER) && !t.stays(1, 50_000) && !t.due(50_000));
    // The water first: nothing stays.
    t.water(2, 100);
    assert!(!t.stays(2, 200));
    // No water: it goes after the longest stay, and after some such frames there is no waiting for a while.
    for frame in 3..3 + u64::from(MISSES) {
        let at = frame * 100_000;
        assert!(t.stays(frame, at) && t.stays(frame, at + LONGEST - 1), "frame {frame}");
        assert!(!t.stays(frame, at + LONGEST) && !t.stays(frame, at + LONGEST + 1), "frame {frame}");
    }
    let last = 2 + u64::from(MISSES);
    assert!(!t.stays(last + 1, 9_000_000) && !t.stays(last + REST - 1, 9_000_000));
    // Then one try; without the water the next rest begins at once, with it all is as at the start.
    assert!(t.stays(last + REST, 9_000_000) && !t.stays(last + REST, 9_000_000 + LONGEST));
    assert!(!t.stays(last + REST + 1, 9_100_000));
    assert!(t.stays(last + 2 * REST, 9_200_000));
    t.water(last + 2 * REST, 9_201_000);
    assert_eq!(t.misses, 0);
    assert!(t.stays(last + 2 * REST + 1, 9_300_000));
    // Somebody waits for it: it goes, and that is no miss.
    t.goes();
    assert!(!t.stays(last + 2 * REST + 1, 9_300_001) && !t.due(9_900_000));
    assert_eq!(t.misses, 0);
}

#[test]
fn the_street_goes_ahead_of_the_ripples_up_to_what_has_to_stay_behind_them() {
    // r: a list of the ripples; -: one without work; g: the street; m: ripples and something else in one list; s: one that
    // has to stay behind them.
    let look = |lists: &str| {
        let lists = lists.as_bytes();
        let of = |i: usize| match lists[i] {
            b'r' => RIPPLES,
            b'-' => 0,
            b'm' => RIPPLES | OTHER,
            _ => OTHER,
        };
        apart(lists.len(), of, |i| lists[i] == b's')
    };
    assert_eq!(look("r-ggg-s"), Some((1, 6)));
    assert_eq!(look("rggg"), Some((1, 4)));
    // Lists without work before and among the ripples stay with them; those behind the last go ahead.
    assert_eq!(look("-r-r--gsg"), Some((4, 7)));
    // Nothing of the ripples at the head, or not alone.
    assert_eq!(look("ggr"), None);
    assert_eq!(look("mgg"), None);
    assert_eq!(look("--gg"), None);
    assert_eq!(look(""), None);
    // Nothing with work would go ahead.
    assert_eq!(look("r--"), None);
    assert_eq!(look("r-sgg"), None);
    assert_eq!(look("r"), None);
}
