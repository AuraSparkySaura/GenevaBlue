//! geneva (12 Dec 2026): even frames.
//!
//! - `steady=<the screen's refreshes a second>`: where frames come a little faster than a whole
//!   number of the screen's refreshes, each is held back to that number. On the laptop's 60 Hz screen a
//!   47 ms scene shows as frames of 50 ms with one of 33 among every six: uneven motion, and the title
//!   moves its world by the time its frame before took, which follows the same steps. Held to 50 ms
//!   every one is alike, for 5% of the frames. Nothing is held where that would cost more than
//!   [`DEAR`], where frames come at two refreshes or less (the title's own cap is there), or for a
//!   frame that is late already. Unset: nothing is held.
//! - `steady_lock=<refreshes>`: up to that many a frame is held whatever it costs (4 at 60 Hz: 15 frames a
//!   second where 20 are not reached, and never something between that changes from frame to frame). Unset: none.
//! - `steady_beat = 1`: the title's ticks come at an even beat in place of all of this ([`crate::beat`]); nothing is held
//!   at the end of a frame then.
//! - `steady_beat_free = 1`: that beat follows the card all the way to the cap, and not in one step from the cap to 20 a
//!   second.
//! - `fps_cap`: with the world on the screen no frame comes sooner than that many a second would; menus keep the
//!   title's own cap.
//! - On a screen that refreshes more than 60 times a second (`crate::refresh`) every count of refreshes given here is
//!   one of a sixtieth of a second, and is made of the screen's shorter ones: a lock of 4 holds frames of 50, 58 or
//!   67 ms at 120.
//! - `target_ms=<milliseconds>`: the world's ranges follow the frame time: while frames need more
//!   than that, what `far_drop` and `fog` name comes nearer together ([`world`]), to
//!   [`NEAREST`] of it at the least; while they need clearly less it goes back out, slowly. Unset: the
//!   ranges stay as they are given.
//! - With `target_min_pct`, use the busy part of the frame and change the ranges gradually,
//!   never below that percentage of the configured distances. Requires `target_ms` to have an effect.
//! - Diagnostics builds: a line for each frame that took far longer than those around it, with what
//!   the layer did in it.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// Microseconds the card has had nothing of ours to run, since the start (`host`'s card clock).
pub(crate) static CARD_IDLE_US: AtomicU64 = AtomicU64::new(0);

/// Storage requests served and their destination bytes, since the start (the title's reads).
pub static STREAMED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Frames looked at.
const FRAMES: usize = 24;
/// The most refreshes a frame is held to. A stall (a load, a long job on the card) puts frames of
/// seconds among the last ones; held to their length, the next frames would each wait seconds too.
/// That happened: one frame was held 600 refreshes after a stall and nothing was shown for 6 s.
/// Past this many (133 ms at 60 Hz) nothing is held: frames that slow are not made even by waiting.
const MOST_HELD: u32 = 8;
/// What holding may cost, as a share of the frame: to begin, and to go on.
const DEAR: [f64; 2] = [1.10, 1.18];
/// The same past the lock: a scene the card has no time to spare in is held only where that is next to free (it cost
/// 5 ms of the 98 of a full street on 24 December).
const DEAR_PAST_LOCK: [f64; 2] = [1.015, 1.03];

/// What each of the last frames needed (microseconds), and to how many refreshes they are held.
struct Pace {
    refresh: f64,
    needed: VecDeque<u32>,
    held: u32,
    three_only: bool,
    lock: u32,
    /// The screen's refreshes in a sixtieth of a second: what [`Pace::lock`] and the bounds here are counted in.
    fine: u32,
    /// The fewest refreshes a frame is held to (0: no cap), told by who calls: the world is on the screen or not.
    least: u32,
}

impl Pace {
    fn new(hertz: f64) -> Pace {
        let fine = ((hertz / 60.0).round() as u32).max(1);
        Pace { refresh: 1e6 / hertz, needed: VecDeque::new(), held: 0, three_only: false, lock: 0, fine, least: 0 }
    }

    /// The refreshes of a cap of `fps` frames a second.
    fn cap(&self, fps: u32) -> u32 {
        (1e6 / f64::from(fps) / self.refresh).round() as u32
    }

    /// A frame needed `us`: the refreshes the one now waiting is held to (0: none).
    fn after(&mut self, us: u32) -> u32 {
        if self.needed.len() == FRAMES {
            self.needed.pop_front();
        }
        self.needed.push_back(us);
        if self.needed.len() < FRAMES / 2 {
            return 0;
        }
        let mut sorted: Vec<u32> = self.needed.iter().copied().collect();
        sorted.sort_unstable();
        let at = |share: f64| f64::from(sorted[((sorted.len() - 1) as f64 * share) as usize]);
        // (A frame of 50.2 ms is one of three refreshes.)
        let slack = self.refresh * 0.03;
        let mut steps = (((at(0.75) - slack) / self.refresh).ceil().max(1.0) as u32).max(self.least);
        let (first, lock) = (3 * self.fine, self.lock * self.fine);
        if (first..=lock).contains(&steps) || steps == self.least {
            // (Back to fewer only where nearly every frame fits them with some room: it must not go to and fro.)
            if steps < self.held && self.held <= lock && at(0.9) > f64::from(steps) * self.refresh * 0.96 {
                steps = self.held;
            }
            self.held = steps;
            return steps;
        }
        let dear = if self.lock > 0 { DEAR_PAST_LOCK } else { DEAR }[usize::from(self.held == steps)];
        let bounds = steps > 2 * self.fine && steps <= MOST_HELD * self.fine && (!self.three_only || steps == first);
        self.held = if bounds && f64::from(steps) * self.refresh <= at(0.5) * dear { steps } else { 0 };
        self.held
    }
}

/// What the world's ranges are multiplied by now ([`Governor`]), an f32's bits.
static WORLD: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

/// What the ranges of `far_drop` and `fog` are multiplied by: 1 without `target_ms`. The trial flag
/// `nearer` has them at seven tenths of that, to say what it would bring a full street, and `farther` at ten
/// sevenths, to say what the longer ones would cost where the shorter are given.
pub fn world() -> f32 {
    static NEARER: crate::trial::Quick = crate::trial::Quick::new("nearer");
    static FARTHER: crate::trial::Quick = crate::trial::Quick::new("farther");
    f32::from_bits(WORLD.load(Relaxed)) * if NEARER.on() { 0.7 } else if FARTHER.on() { 1.0 / 0.7 } else { 1.0 }
}

/// geneva (1 Jan 2027), `far_least = <0 to 1>`: the share of it that is drawn however busy the card is. Without it the far world stood at its
/// thinnest nine tenths of the time once pictures took over 50 ms, and came and went with the load. The flag `far_follows` leaves it out.
fn far_least() -> f32 {
    static FOLLOWS: crate::trial::Quick = crate::trial::Quick::new("far_follows");
    if FOLLOWS.on() { 0.0 } else { larp_core::config::active().far_least.unwrap_or(0.0) }
}

/// How much of the far world the card has time for now ([`crate::beat::Room`]), an f32's bits.
static FAR_ROOM: AtomicU32 = AtomicU32::new(0.5f32.to_bits());

/// geneva (26 Dec 2026): that, 0 (none to spare) to 1 (plenty), for `far_view`. It stands still while trials run; the
/// flags `far_full` and `far_none` have it at its ends, to say what the far world costs.
pub fn far_room() -> f32 {
    static FULL: crate::trial::Quick = crate::trial::Quick::new("far_full");
    static NONE: crate::trial::Quick = crate::trial::Quick::new("far_none");
    if FULL.on() {
        1.0
    } else if NONE.on() {
        0.0
    } else {
        f32::from_bits(FAR_ROOM.load(Relaxed)).max(far_least())
    }
}

/// The nearest the world comes: this share of the ranges given.
const NEAREST: f32 = 0.5;
/// How often the ranges move.
const EVERY: Duration = Duration::from_millis(500);

/// `target_ms`.
struct Governor {
    target: f32,
    floor: Option<f32>,
    world: f32,
    needed: VecDeque<u32>,
    moved: Instant,
}

impl Governor {
    fn new(target: f32, floor_pct: Option<u32>) -> Governor {
        let floor = floor_pct.map(|pct| pct as f32 / 100.0);
        Governor { target, floor, world: 1.0, needed: VecDeque::new(), moved: Instant::now() }
    }

    fn observe(&mut self, us: u32, busy: u32, now: Instant) {
        const SAMPLES: usize = 15;
        if self.needed.len() == SAMPLES {
            self.needed.pop_front();
        }
        // Drawing less cannot make up for time with neither queue fed. Keep the old
        // wall-clock policy for profiles that did not request a visibility floor.
        self.needed.push_back(if self.floor.is_some() { busy } else { us });
        let elapsed = now.duration_since(self.moved);
        if self.needed.len() < 8 || (self.floor.is_none() && elapsed < EVERY) {
            return;
        }
        self.moved = now;
        let mut samples = [0; SAMPLES];
        let sorted = &mut samples[..self.needed.len()];
        for (dst, &src) in sorted.iter_mut().zip(&self.needed) {
            *dst = src;
        }
        let middle = sorted.len() / 2;
        let median = *sorted.select_nth_unstable(middle).1;
        let next = Self::next(self.world, median as f32 / 1e3 / self.target);
        self.world = if let Some(floor) = self.floor {
            // Move in at most four percentage points per second, out at most two.
            // A loading pause must not buy one large jump on the first frame back.
            let seconds = elapsed.as_secs_f32().min(0.15);
            next.clamp(self.world - 0.04 * seconds, self.world + 0.02 * seconds).max(floor)
        } else {
            next
        };
    }

    /// The ranges after `world` where frames need `over` times the target: in by 6% a step at the most,
    /// out by 1%, and nothing within a band below the target, or they would go in and out for ever.
    fn next(world: f32, over: f32) -> f32 {
        let step = match over {
            o if o > 1.02 => 1.0 - ((o - 1.0) * 0.25).clamp(0.005, 0.06),
            o if o < 0.92 => 1.01,
            _ => 1.0,
        };
        (world * step).clamp(NEAREST, 1.0)
    }
}

/// [`Pace`] with when the frame before was let go and what [`CARD_IDLE_US`] said then.
struct Steady {
    pace: Option<Pace>,
    /// The refreshes a second [`Steady::pace`] was made for.
    hertz: u32,
    governor: Option<Governor>,
    last: Option<(Instant, u64)>,
    frames: [u64; 2],
    said: Instant,
}

/// The pace on a screen of `hz` refreshes a second, as the settings ask for it.
fn pace_at(hz: f64) -> Pace {
    let mut p = Pace::new(hz);
    p.three_only = larp_core::config::active().steady_three.unwrap_or(false);
    p.lock = larp_core::config::active().steady_lock.unwrap_or(0);
    tracing::info!(hz, three_only = p.three_only, lock = p.lock, in_a_sixtieth = p.fine, "steady: pacing policy");
    p
}

/// Called right before the swap chain's `Present`: returns when the frame is due.
pub(crate) fn hold() {
    static STEADY: std::sync::LazyLock<Option<Mutex<Steady>>> = std::sync::LazyLock::new(|| {
        let hertz = larp_core::config::active().steady.filter(|_| !late::beats());
        let target = larp_core::config::active().target_ms;
        if hertz.is_none() && target.is_none() {
            return None;
        }
        tracing::info!(?hertz, "steady: frames are held to whole refreshes where that costs little (steady)");
        tracing::info!(target_ms = ?target, nearest = NEAREST, "steady: the world's ranges follow the frame time (target_ms)");
        Some(Mutex::new(Steady {
            pace: hertz.map(pace_at),
            hertz: hertz.unwrap_or(0.0) as u32,
            governor: target.map(|t| Governor::new(t as f32, larp_core::config::active().target_min_pct)),
            last: None,
            frames: [0; 2],
            said: Instant::now(),
        }))
    });
    let Some(steady) = STEADY.as_ref() else { return };
    let mut s = steady.lock().unwrap_or_else(|e| e.into_inner());
    // (The screen says its rate a moment after the first picture.)
    if let Some(hz) = crate::refresh::now()
        && s.pace.is_some()
        && s.hertz != hz
    {
        (s.pace, s.hertz) = (Some(pace_at(f64::from(hz))), hz);
    }
    if let Some(p) = s.pace.as_mut() {
        static CAP: std::sync::LazyLock<Option<u32>> = std::sync::LazyLock::new(|| larp_core::config::active().fps_cap);
        p.least = CAP.filter(|_| !crate::frame::flat()).map_or(0, |fps| p.cap(fps));
    }
    let idle = CARD_IDLE_US.load(Relaxed);
    if let Some((before, idle_before)) = s.last {
        let now = Instant::now();
        let took = (now - before).as_micros().min(10_000_000) as u32;
        // What the frame needed: the title's and the layer's side came this far in `took`; the card
        // was at work for the time of the frame before less what it stood idle. A frame held back
        // gives the card that time, so the first alone would say a held scene had become quick.
        let (refresh, steps_before) = s.pace.as_ref().map_or((0.0, 0), |p| (p.refresh, p.held));
        let held = (f64::from(steps_before) * refresh) as u64;
        let card = u64::from(took).max(held).saturating_sub(idle - idle_before) as u32;
        let needed = took.max(card);
        let trial = crate::trial::running();
        let steps = s.pace.as_mut().filter(|_| !trial).map_or(0, |p| p.after(needed));
        if let Some(g) = s.governor.as_mut().filter(|_| !trial) {
            let previous = g.world;
            g.observe(needed, card, now);
            if g.world != previous {
                WORLD.store(g.world.to_bits(), Relaxed);
            }
        }
        s.frames[usize::from(steps != 0)] += 1;
        late::HOLDING.store(steps != 0, Relaxed);
        if steps != 0 {
            let due = before + Duration::from_micros((f64::from(steps) * refresh) as u64);
            if let Some(left) = due.checked_duration_since(Instant::now()) {
                // (A sleep comes back late by up to a millisecond; the rest is waited out awake.)
                if left > Duration::from_millis(2) {
                    std::thread::sleep(left - Duration::from_millis(2));
                }
                while Instant::now() < due {
                    std::hint::spin_loop();
                }
            }
        }
        if s.said.elapsed() >= Duration::from_secs(5) {
            let [free, kept] = std::mem::take(&mut s.frames);
            tracing::info!(
                "steady: {kept} frames held to whole refreshes, {free} let go as they came; now {steps} refreshes a frame; the \
                 world's ranges at {:.2} of what was given",
                world()
            );
            s.said = Instant::now();
        }
    }
    s.last = Some((Instant::now(), CARD_IDLE_US.load(Relaxed)));
}

/// geneva (24 Dec 2026): a late start, as a graphics driver's low latency mode does it (`input_late`).
///
/// The title reads the pad at the start of a game tick, updates the game and only then waits for its render
/// thread; the card is the limit, so that wait lies between the reading and the picture. The tick is held
/// back before it starts, a millisecond more each frame for as long as the card still has plenty of the
/// frame before left when the processor is done with it, and less at once when it has little or ran dry.
/// The wait is a plain sleep on the title's update thread, of at most `input_late_ms` (15 when not given): it waits
/// for nothing.
///
/// `input_late = 1` waits; `input_late = 0` only measures; absent: nothing. The test flag `no_input_late`
/// leaves the wait out, `later` lets it grow to [`LATER_US`], four times as fast. A line every 5 s: from the reading to the card done with that frame's picture.
pub mod late {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
    use std::time::{Duration, Instant};

    /// Card work that stays ahead of the processor: with less, a heavier frame would leave the card waiting.
    const MARGIN_US: u32 = 15_000;
    /// The longest a tick is ever held, where `input_late_ms` does not say.
    const MOST_US: u32 = 15_000;
    /// The same under the test flag `later`.
    const LATER_US: u32 = 40_000;
    /// What the wait grows by from one picture to the next.
    const STEP_US: u32 = 1_000;
    /// The card with nothing to run for so long between two ticks ran dry.
    const DRY_US: u64 = 3_000;
    /// Pictures and frames followed.
    const FOLLOWED: usize = 8;

    /// Frames are being held to whole refreshes ([`super::hold`]).
    pub(super) static HOLDING: AtomicBool = AtomicBool::new(false);

    static SET: LazyLock<Option<bool>> = LazyLock::new(|| larp_core::config::active().input_late);
    /// `steady_beat`: the ticks come at an even beat ([`crate::beat`]), `fps_cap` being the shortest.
    static BEAT: LazyLock<bool> = LazyLock::new(|| larp_core::config::active().steady_beat.unwrap_or(false));
    static SHORTEST_US: LazyLock<u32> = LazyLock::new(|| larp_core::config::active().fps_cap.map_or(0, |fps| 1_000_000 / fps.max(1)));
    /// The shortest beat. Under the test flag `slow_beat` a fifteenth of a second at the least: any place then leaves
    /// the card time to spare, as a light one does at the usual cap, and what comes late is the title's or ours.
    /// The test flag `two_rates` has `steady_beat_free` off.
    fn shortest() -> crate::beat::Shortest {
        static SLOW: crate::trial::Quick = crate::trial::Quick::new("slow_beat");
        static TWO: crate::trial::Quick = crate::trial::Quick::new("two_rates");
        static FREE: LazyLock<bool> = LazyLock::new(|| larp_core::config::active().steady_beat_free.unwrap_or(false));
        let cap = if SLOW.on() { SHORTEST_US.max(66_667) } else { *SHORTEST_US };
        crate::beat::Shortest { cap, free: *FREE && !TWO.on() }
    }
    static MOST: LazyLock<u32> = LazyLock::new(|| larp_core::config::active().input_late_ms.map_or(MOST_US, |ms| ms * 1000));

    /// Whether frames are followed from their reading to their picture.
    pub(crate) fn on() -> bool {
        SET.is_some() || *BEAT
    }

    /// Whether the ticks have a beat, so that nothing is held at the end of a frame.
    pub(super) fn beats() -> bool {
        *BEAT
    }

    /// When a frame's pad was read, and how its tick was started: 0 at once, 1 late, 2 late under `later`.
    #[derive(Clone, Copy)]
    struct Read {
        at: Instant,
        how: u8,
    }

    #[derive(Default)]
    struct State {
        wait: u32,
        /// [`super::CARD_IDLE_US`] at the last tick.
        idle: u64,
        /// Card work left, in microseconds, when the last pictures were ready.
        left: VecDeque<u32>,
        /// A picture has landed since the last tick.
        fresh: bool,
        /// The tick under way has not had its first reading.
        unread: bool,
        /// Frames read and not presented yet, by their numbers (`crate::reflex`).
        read: VecDeque<(u64, Read)>,
        presenting: Option<Read>,
        /// Pictures on the card: the submission, when it was ready, its reading.
        flying: VecDeque<(u64, Instant, Option<Read>)>,
        /// Reading to picture since the last line, in microseconds, by [`Read::how`].
        took: [Vec<u32>; 3],
        beat: crate::beat::Beat,
        room: crate::beat::Room,
    }

    impl State {
        /// The card has copied a picture that was ready at `ready`.
        fn done(&mut self, ready: Instant, read: Option<Read>) {
            let us = |since: Instant| since.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;
            if self.left.len() == FOLLOWED {
                self.left.pop_front();
            }
            self.left.push_back(us(ready));
            self.fresh = true;
            if let Some(read) = read {
                let took = &mut self.took[usize::from(read.how)];
                if took.len() < 4096 {
                    took.push(us(read.at));
                }
            }
        }
    }

    static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

    fn state() -> MutexGuard<'static, State> {
        STATE.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next wait: `latest` and `least` of the card work left at the last pictures, `dry` where it ran out; it
    /// grows by `step` to `most`.
    fn next(wait: u32, latest: u32, least: u32, dry: bool, (step, most): (u32, u32)) -> u32 {
        let next = if dry {
            wait / 2
        } else if latest < MARGIN_US {
            wait.saturating_sub(MARGIN_US - latest)
        } else if least > MARGIN_US + step {
            wait + step
        } else {
            wait
        };
        next.min(most)
    }

    /// The title's update thread is about to run the tick of frame `frame`: holds it back.
    pub(crate) fn start(frame: u64) {
        static OFF: crate::trial::Quick = crate::trial::Quick::new("no_input_late");
        static LATER: crate::trial::Quick = crate::trial::Quick::new("later");
        if !on() {
            return;
        }
        let late = SET.unwrap_or(false) && !OFF.on();
        // (Beside a beat `later` is a test and nothing else: kept on, it would end the beat for good.)
        let later = late && LATER.on() && (!*BEAT || crate::trial::running());
        // (Trials compare the times of frames: a beat made from the last ones would hide what they gain.)
        // (Pictures shown by a frame generator do not come by [`sent`]: the card's time would stay what it was.)
        let generated = crate::dlssfg::generated_each() != 0;
        let beat = *BEAT && !OFF.on() && !generated && !crate::trial::running() && !crate::frame::flat();
        let grows = if later { (4 * STEP_US, LATER_US.max(*MOST)) } else { (STEP_US, *MOST) };
        let wait = {
            let s = &mut *state();
            let idle = super::CARD_IDLE_US.load(Ordering::Relaxed);
            let between = idle.saturating_sub(std::mem::replace(&mut s.idle, idle));
            if beat {
                s.wait = 0;
            } else {
                s.beat.rest();
            }
            if late && !beat && std::mem::take(&mut s.fresh) {
                let dry = between > DRY_US;
                let latest = s.left.back().copied().unwrap_or(0);
                let least = if s.left.len() < FOLLOWED { 0 } else { s.left.iter().copied().min().unwrap_or(0) };
                // (While frames are held to whole refreshes the hold is a wait already, and the card stands in each: two
                // waits on top of each other would push the frame past the refresh it is held to.)
                s.wait = if HOLDING.load(Ordering::Relaxed) { 0 } else { next(s.wait, latest, least, dry, grows) };
                if dry {
                    s.left.clear();
                }
            }
            if !late {
                s.wait = 0;
            }
            if beat {
                let budget = s.beat.budget(shortest());
                // (Without what made-up pictures take: the far world is to be the same with them and without.)
                let need = s.beat.need().map(|us| (us - crate::xefg::cost_us()).max(0.0));
                let room = s.room.follow(need, budget);
                super::FAR_ROOM.store(room.to_bits(), Ordering::Relaxed);
                s.beat.tick(Instant::now(), shortest())
            } else {
                Duration::from_micros(u64::from(s.wait))
            }
        };
        // (No lock of ours is held over the sleep.)
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
        let mut s = state();
        if s.read.len() == FOLLOWED {
            s.read.pop_front();
        }
        s.read.push_back((frame, Read { at: Instant::now(), how: u8::from(late || beat) + u8::from(later) }));
        s.unread = true;
    }

    /// The title takes an input reading: a tick's first one is what its frame is made from. Gives when that tick started
    /// (its place on the beat, where the ticks have one); `None` for the readings after it.
    pub fn reading() -> Option<Instant> {
        if !on() {
            return None;
        }
        let mut s = state();
        if !std::mem::take(&mut s.unread) {
            return None;
        }
        let now = Instant::now();
        if let Some((_, read)) = s.read.back_mut() {
            read.at = now;
        }
        Some(s.beat.place().unwrap_or(now))
    }

    /// The submit thread begins a tick's frame, posted at `posted`.
    pub(crate) fn begun(posted: Instant) {
        if *BEAT {
            state().beat.turn(Instant::now(), posted);
        }
    }

    /// The submit thread is done with a present.
    pub(crate) fn freed() {
        if *BEAT {
            state().beat.free(Instant::now());
        }
    }

    /// The title presents frame `frame` (0: a frame no tick built).
    pub(crate) fn presenting(frame: u64) {
        if !on() {
            return;
        }
        let mut s = state();
        s.presenting = None;
        while s.read.front().is_some_and(|r| r.0 <= frame) {
            if let Some((number, read)) = s.read.pop_front()
                && number == frame
            {
                s.presenting = Some(read);
            }
        }
    }

    /// The picture's copy went to the card as submission `flown`; `finished`: the last one landed.
    pub(crate) fn sent(flown: u64, finished: &AtomicU64) {
        if !on() {
            return;
        }
        let mut s = state();
        let read = s.presenting.take();
        let now = Instant::now();
        // (Looked at under the lock: the landing cannot slip in between.)
        if flown <= finished.load(Ordering::Acquire) {
            s.done(now, read);
            s.beat.done(now, super::CARD_IDLE_US.load(Ordering::Relaxed), 1);
        } else {
            s.flying.push_back((flown, now, read));
        }
    }

    /// Submissions up to `last` have landed.
    pub(crate) fn landed(last: u64) {
        if !on() {
            return;
        }
        let mut s = state();
        let mut pictures = 0;
        while s.flying.front().is_some_and(|f| f.0 <= last) {
            if let Some((_, ready, read)) = s.flying.pop_front() {
                s.done(ready, read);
                pictures += 1;
            }
        }
        s.beat.done(Instant::now(), super::CARD_IDLE_US.load(Ordering::Relaxed), pictures);
    }

    /// The 5 s line.
    pub(crate) fn line() {
        if !on() {
            return;
        }
        let (took, wait, left) = {
            let mut s = state();
            (std::mem::take(&mut s.took), s.wait, s.left.back().copied().unwrap_or(0))
        };
        let [without, with, later] = took.map(|mut t| {
            t.sort_unstable();
            let ms = |v: Option<&u32>| f64::from(v.copied().unwrap_or(0)) / 1e3;
            (t.len(), ms(t.get(t.len() / 2)), ms(t.last()))
        });
        tracing::info!(
            "input late: pad reading to the card done with that frame's picture since the last line: without the late \
             start {} frames, middle {:.1} ms, longest {:.1} ms; with it {} frames, middle {:.1} ms, longest {:.1} ms; \
             under `later` {} frames, middle {:.1} ms, longest {:.1} ms; a tick is held {:.1} ms now; card work left at \
             the last picture {:.1} ms",
            without.0,
            without.1,
            without.2,
            with.0,
            with.1,
            with.2,
            later.0,
            later.1,
            later.2,
            f64::from(wait) / 1e3,
            f64::from(left) / 1e3
        );
        let beat = state().beat.line(shortest());
        if let Some(beat) = beat {
            tracing::info!("{beat}");
        }
    }

    #[test]
    fn the_wait_grows_slowly_and_gives_way_at_once() {
        let (short, long) = ((STEP_US, MOST_US), (4 * STEP_US, LATER_US));
        assert_eq!(next(0, 48_000, 44_000, false, short), STEP_US);
        assert_eq!(next(MOST_US, 48_000, 44_000, false, short), MOST_US);
        assert_eq!(next(30_000, 5_000, 5_000, false, long), 20_000);
        assert_eq!(next(30_000, 40_000, 14_000, false, long), 30_000);
        assert_eq!(next(30_000, 48_000, 44_000, true, long), 15_000);
        // The longer wait: in larger steps, never past its own end; back to the short one at once.
        assert_eq!(next(30_000, 48_000, 44_000, false, long), 34_000);
        assert_eq!(next(38_000, 48_000, 44_000, false, long), LATER_US);
        assert_eq!(next(38_000, 48_000, 44_000, false, short), MOST_US);
    }
}

/// The slow-frame lines.
#[cfg(feature = "diagnostics")]
pub(crate) mod slow {
    use super::*;
    use crate::copystat::{C, count};

    /// The counters of the layer's work a line names: (name, what to divide by for ms).
    const TIMES: [(&str, C, f64); 14] = [
        ("waiting for pipelines", C::PipelineWaitUs, 1e3),
        ("copy runs", C::RunUs, 1e3),
        ("memory queries", C::QueryUs, 1e3),
        ("moves", C::MoveUs, 1e3),
        ("write watch", C::WatchUs, 1e3),
        ("snapshots", C::SnapshotUs, 1e3),
        ("sparse reads", C::SparseUs, 1e3),
        ("guards", C::GuardUs, 1e3),
        ("back scan", C::BackScanUs, 1e3),
        ("back sync", C::BackSyncUs, 1e3),
        ("whole copies", C::WholeUs, 1e3),
        ("recording (all threads)", C::RecordNs, 1e6),
        ("new lists", C::HostListNs, 1e6),
        ("list resets", C::ResetNs, 1e6),
    ];
    const COUNTS: [(&str, C, f64); 5] = [
        ("copies", C::Copies, 1.0),
        ("MB copied", C::CopyBytes, 1e6),
        ("MB refreshed", C::RefreshBytes, 1e6),
        ("submissions", C::Submissions, 1.0),
        ("pace ms", C::PaceUs, 1e3),
    ];
    const N: usize = TIMES.len() + COUNTS.len() + 4;

    pub(crate) struct Slow {
        last: [u64; N],
        /// A running average of each per frame, and of the frame's microseconds.
        usual: [f64; N],
        took: f64,
        said: (Instant, u32),
    }

    fn read(host: [u64; 2]) -> [u64; N] {
        let mut v = [0; N];
        for (i, (_, c, _)) in TIMES.into_iter().chain(COUNTS).enumerate() {
            v[i] = count(c);
        }
        v[N - 4] = CARD_IDLE_US.load(Relaxed);
        v[N - 3] = STREAMED[0].load(Relaxed);
        v[N - 2] = STREAMED[1].load(Relaxed);
        v[N - 1] = host[0];
        v
    }

    impl Slow {
        pub(crate) fn new() -> Slow {
            Slow { last: [0; N], usual: [0.0; N], took: 0.0, said: (Instant::now(), 0) }
        }

        /// A frame was presented `us` after the one before; `host`: microseconds the submitting thread
        /// has worked, and pipelines being made now.
        pub(crate) fn frame(&mut self, us: u32, host: [u64; 2]) {
            let now = read(host);
            // (A counter a line took counts from 0 again.)
            let d: [f64; N] = std::array::from_fn(|i| {
                (if now[i] >= self.last[i] { now[i] - self.last[i] } else { now[i] }) as f64
            });
            self.last = now;
            let us = f64::from(us);
            let slow = self.took > 0.0 && us > 70_000.0 && us > self.took * 1.45;
            if slow {
                if self.said.0.elapsed() >= Duration::from_secs(5) {
                    self.said = (Instant::now(), 0);
                }
                self.said.1 += 1;
                if self.said.1 <= 12 {
                    self.say(us, &d, host[1]);
                }
            }
            // A slow frame moves the average little, or a run of them would hide itself at once.
            let share = if slow { 0.02 } else { 0.1 };
            self.took += (us - self.took) * if self.took == 0.0 { 1.0 } else { share };
            for i in 0..N {
                self.usual[i] += (d[i] - self.usual[i]) * share;
            }
        }

        fn say(&self, us: f64, d: &[f64; N], making: u64) {
            let mut parts: Vec<(f64, String)> = Vec::new();
            for (i, (name, _, per)) in TIMES.into_iter().enumerate() {
                let over = (d[i] - self.usual[i]) / per;
                if over > 2.0 {
                    parts.push((over, format!("{name} {:.1} ms ({:.1})", d[i] / per, self.usual[i] / per)));
                }
            }
            parts.sort_by(|a, b| b.0.total_cmp(&a.0));
            let mut text: Vec<String> = parts.into_iter().take(8).map(|p| p.1).collect();
            for (j, (name, _, per)) in COUNTS.into_iter().enumerate() {
                let i = TIMES.len() + j;
                text.push(format!("{name} {:.1} ({:.1})", d[i] / per, self.usual[i] / per));
            }
            tracing::info!(
                "slow frame: {:.1} ms (usual {:.1}); the card idle {:.1} ms of it ({:.1}); submitting thread at work \
                 {:.1} ms ({:.1}); storage reads {:.0}, {:.1} MB ({:.0}, {:.1}); pipelines being made {making}; {}",
                us / 1e3,
                self.took / 1e3,
                d[N - 4] / 1e3,
                self.usual[N - 4] / 1e3,
                d[N - 1] / 1e3,
                self.usual[N - 1] / 1e3,
                d[N - 3],
                d[N - 2] / 1e6,
                self.usual[N - 3],
                self.usual[N - 2] / 1e6,
                text.join(", ")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A card that needs `card` ms a frame behind a title that needs `title` ms, two frames deep, shown
    /// with `hold`'s arithmetic: the times between frames let go, and the refreshes held to at the end.
    fn run(title: f64, card: impl Fn(usize) -> f64) -> (Vec<f64>, u32, usize) {
        let mut p = Pace::new(60.0);
        let (mut last, mut card_free, mut idle, mut changes) = (0.0f64, 0.0f64, 0.0f64, 0);
        let mut ends = VecDeque::from([0.0f64, 0.0]);
        let mut gaps = Vec::new();
        for n in 0..600 {
            // The title goes on once the card is done with the frame before the last one.
            let arrive = (last + title).max(ends.pop_front().unwrap());
            let idle_now = (arrive - card_free).max(0.0);
            let took = arrive - last;
            let held = f64::from(p.held) * 1000.0 / 60.0;
            let before = p.held;
            let steps = p.after((took.max(took.max(held) - idle) * 1e3) as u32);
            changes += usize::from(before != steps && n > 100);
            let go = arrive.max(last + f64::from(steps) * 1000.0 / 60.0);
            idle = idle_now;
            card_free = card_free.max(arrive) + card(n);
            ends.push_back(card_free);
            gaps.push(go - last);
            last = go;
        }
        (gaps, p.held, changes)
    }

    #[test]
    fn existing_range_targets_keep_their_original_steps_and_floor() {
        let mut g = Governor::new(120.0, None);
        let start = g.moved;
        for i in 1..=8 {
            g.observe(240_000, 0, start + Duration::from_millis(240 * i));
        }
        assert_eq!(g.world, 0.94);
        g.observe(240_000, 0, g.moved + Duration::from_millis(499));
        assert_eq!(g.world, 0.94);
        g.observe(240_000, 0, g.moved + EVERY);
        assert_eq!(g.world, 0.94 * 0.94);
        assert_eq!(Governor::next(0.5, 2.0), 0.5);
        assert_eq!(Governor::next(0.8, 1.0), 0.8);
        assert_eq!(Governor::next(0.8, 0.5), 0.8 * 1.01);
    }

    #[test]
    fn bounded_ranges_move_gradually_and_recover_without_crossing_the_limits() {
        let mut g = Governor::new(120.0, Some(88));
        let mut now = g.moved;
        for (us, end) in [(160_000, 0.88), (120_000, 0.88), (90_000, 1.0)] {
            for _ in 0..90 {
                let old = g.world;
                now += Duration::from_micros(us);
                g.observe(us as u32, us as u32, now);
                assert!((0.88..=1.0).contains(&g.world));
                assert!((g.world - old).abs() <= 0.00601);
            }
            assert_eq!(g.world, end);
        }
    }

    #[test]
    fn a_hitch_or_a_wait_with_an_idle_card_does_not_cut_visibility() {
        let mut g = Governor::new(120.0, Some(88));
        let mut now = g.moved;
        for i in 0..40 {
            let (us, busy) = match i {
                0..=14 => (119_000, 119_000),
                15 => (481_000, 481_000),
                _ => (180_000, 119_000),
            };
            now += Duration::from_micros(us);
            g.observe(us as u32, busy, now);
            assert_eq!(g.world, 1.0);
        }
    }

    #[test]
    fn the_world_comes_nearer_until_the_frame_fits_and_stays() {
        // A frame of 35 ms and 30 more that go with the range squared.
        let need = |world: f32| (35.0 + 30.0 * world * world) / 50.0;
        let mut world = 1.0;
        let mut path = Vec::new();
        for _ in 0..80 {
            world = Governor::next(world, need(world));
            path.push(world);
        }
        assert!((0.92..=1.02).contains(&need(world)), "{world}");
        assert!(path[40..].iter().all(|&w| w == world), "it goes on moving: {:?}", &path[40..50]);
        assert_eq!((0..200).fold(1.0, |w, _| Governor::next(w, 2.0)), NEAREST);
        assert_eq!((0..200).fold(NEAREST, |w, _| Governor::next(w, 0.5)), 1.0);
    }

    #[test]
    fn a_scene_just_under_three_refreshes_is_held_to_three() {
        let (gaps, held, changes) = run(35.0, |_| 47.5);
        assert_eq!((held, changes), (3, 0));
        assert!(gaps[200..].iter().all(|g| (g - 50.0).abs() < 0.2), "{:?}", &gaps[200..230]);
    }

    #[test]
    fn a_scene_that_would_pay_much_is_left_alone() {
        assert_eq!(run(30.0, |_| 40.0).1, 0); // 50 would cost a quarter
        assert_eq!(run(30.0, |_| 53.0).1, 0); // 66.7 would cost a quarter
        assert_eq!(run(20.0, |_| 30.0).1, 0); // the title's own cap is there
    }

    #[test]
    fn a_lock_holds_whatever_it_costs_and_does_not_go_to_and_fro() {
        let mut p = Pace::new(60.0);
        p.lock = 4;
        let last = |p: &mut Pace, us: &[u32]| (0..3 * FRAMES).map(|i| p.after(us[i % us.len()])).last().unwrap();
        assert_eq!(last(&mut p, &[55_000]), 4, "15 frames a second, not 18 now and then");
        assert_eq!(last(&mut p, &[49_000, 47_000, 49_500]), 4, "just inside three: no room, it stays");
        assert_eq!(last(&mut p, &[46_000, 44_000]), 3);
        assert_eq!(last(&mut p, &[49_000, 49_500]), 3, "and there it holds as long as it fits");
        assert_eq!(last(&mut p, &[58_000]), 4);
        assert_eq!(last(&mut p, &[72_000]), 0, "more than the lock: as without it");
        assert_eq!(last(&mut p, &[79_000]), 0, "five refreshes would cost it 4 ms");
        assert_eq!(last(&mut p, &[82_500]), 5, "next to free");
        assert_eq!(last(&mut p, &[30_000]), 0);
    }

    #[test]
    fn a_quicker_screen_has_finer_steps_and_a_cap_keeps_a_light_scene_at_twenty() {
        let last = |p: &mut Pace, us: u32| (0..3 * FRAMES).map(|_| p.after(us)).last().unwrap();
        let mut p = Pace::new(120.0);
        p.lock = 4;
        assert_eq!((p.fine, p.cap(20), p.cap(30)), (2, 6, 4));
        assert_eq!(last(&mut p, 49_000), 6);
        assert_eq!(last(&mut p, 55_000), 7, "17 frames a second, not 15");
        assert_eq!(last(&mut p, 63_000), 8);
        assert_eq!(last(&mut p, 72_000), 0, "more than the lock");
        assert_eq!(last(&mut p, 74_500), 9, "next to free");
        assert_eq!(last(&mut p, 30_000), 0, "no cap told");
        p.least = p.cap(20);
        assert_eq!(last(&mut p, 30_000), 6);
        assert_eq!(last(&mut p, 55_000), 7);
        let mut p = Pace::new(60.0);
        p.least = p.cap(20);
        assert_eq!((last(&mut p, 20_000), last(&mut p, 53_000)), (3, 0), "a cap alone holds nothing slower");
    }

    #[test]
    fn a_heavy_scene_is_held_too_where_it_costs_little() {
        assert_eq!(run(60.0, |_| 79.0).1, 5);
    }

    #[test]
    fn a_stall_is_never_held_to() {
        // Frames of seconds (a load, a stuck job) among the last ones: no frame waits for their length.
        let mut p = Pace::new(60.0);
        for _ in 0..FRAMES {
            assert_eq!(p.after(6_000_000), 0);
        }
        // Slow play just past the bound is left alone too; just inside it is held as before.
        let mut p = Pace::new(60.0);
        for _ in 0..FRAMES {
            p.after(140_000);
        }
        assert_eq!(p.held, 0, "nine refreshes: more than is held");
        let mut p = Pace::new(60.0);
        for _ in 0..FRAMES {
            p.after(129_000);
        }
        assert_eq!(p.held, MOST_HELD);
    }

    #[test]
    fn three_only_releases_slow_scenes() {
        let mut p = Pace::new(60.0);
        p.three_only = true;
        for (ms, expected) in [(47,3),(64,0),(70,0),(79,0),(98,0),(115,0),(129,0),(47,3)] {
            for _ in 0..FRAMES { p.after(ms*1000); }
            assert_eq!(p.held, expected);
        }
    }

    #[test]
    fn spikes_do_not_end_the_hold() {
        let (gaps, held, changes) = run(35.0, |n| if n % 40 == 0 { 110.0 } else { 47.0 });
        assert_eq!((held, changes), (3, 0));
        let even = gaps[200..].iter().filter(|g| (**g - 50.0).abs() < 0.2).count();
        assert!(even * 100 >= 400 * 85, "{even} of 400");
    }
}
