//! The submit path's zones in the profiler (builds that are its client,
//! `larp_tracy::ON`; nothing otherwise): the title's queue calls and
//! present, the frame event wait, the layer's places around a submission
//! ([`enter`]), the stages of a submission one after another inside it
//! ([`submission`], [`to`]), and the waits and host calls inside those
//! ([`within`], [`host`]).
//!
//! A place entered is a zone until its guard goes; a stage is a zone from
//! its [`to`] until the next one or the end of the place it is in. A place
//! entered inside a stage is a zone inside the stage's, its own stages end
//! with it, and the stage goes on after it: zones end in the order they
//! began.
//! A reader of the trace finds the frames by "the title's present".
//!
//! The stages of a submission are timed in every build too ([`spent_line`]).

use std::cell::{Cell, RefCell};
use larp_tracy::Zone;

/// A place or stage that has a zone.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    // `Host::submit`, stage by stage.
    /// Waiting for the submission lock.
    Lock,
    /// `plan_card_order`.
    Plan,
    /// `late_blocked` and the settle or wait it asks for.
    Blocked,
    /// The sweep, with the settle made for it.
    Sweep,
    /// `make_waiting`, `shadow::preparing`.
    Begin,
    /// The one write-watch asking, its rechecks and the settles they ask for.
    AskOnce,
    /// `run_deferred` of each list (with its planned fills' wait).
    Steps,
    /// `prelude` of each list.
    Preludes,
    /// `Batch::flush`.
    Flush,
    /// `ask_once_end`, `take_snapshots`, the settle for card results.
    Snapshots,
    PiecesSend,
    /// The streamed levels' copies (`Host::mips_send`).
    TextureSend,
    /// The events' uploads taken, those read here that nobody had read.
    TextureRead,
    /// Their copies.
    TextureCopy,
    /// The slots made again, and those made null.
    TextureSlots,
    /// The buffers a list used under an open write.
    OpenUses,
    SmallSend,
    CardBefore,
    /// The host's `ExecuteCommandLists` of the lists, its `Signal`, the
    /// card clock's signal.
    Execute,
    /// After the send: the ranges the flight declares, until the return.
    After,
    /// A submission that is waited for: from its execute to the return.
    Sync,
    // Outside `Host::submit`.
    /// The title's `ExecuteCommandLists`, outside what is below.
    Queue,
    /// `execute_late` around its submission: joining the line of flights.
    Join,
    /// `execute_late` after the join: the settle or wait it asks for
    /// (fewer than 256 lists in the air; bottom-of-pipe writes).
    Most,
    /// `land`: landed flights' lists reset and kept.
    Land,
    /// `queue::release_held`, outside the submissions it makes.
    Release,
    /// The title's present, outside the above.
    Present,
    /// The title's queue `Signal`.
    Signal,
    /// The title's queue `Wait`.
    Wait,
    /// The frame event wait (`frame::wait`, sleeping to the tick).
    FrameWait,
}

/// A wait or host call inside a place ([`within`]).
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// Waiting for flights to land, or for the card.
    Landings,
    /// Waiting for the submission lock outside a submission.
    Lock,
    /// A host call of the layer's own: list resets and closes,
    /// `ExecuteCommandLists`, `UpdateTileMappings`, signals.
    Host,
}

thread_local! {
    /// The zone of the stage this thread is in.
    static STAGE: RefCell<Option<Zone>> = const { RefCell::new(None) };
    /// The submission this thread is in, timed ([`spent_line`]).
    static TIMED: Cell<Option<Timed>> = const { Cell::new(None) };
}

/// The stages of `Host::submit`, by their number in [`Place`].
const STAGES: usize = Place::Sync as usize + 1;

/// A submission so far: the stage it is in, since when, and what each stage took in nanoseconds.
#[derive(Clone, Copy)]
struct Timed {
    stage: usize,
    since: std::time::Instant,
    took: [u64; STAGES],
}

/// The stages by their names in the log.
const SAID: [&str; STAGES] = [
    "the lock", "the plan", "blocked writes", "the sweep", "the waiting lists", "the look at written memory",
    "copies and fills", "the lists' preludes", "flushes", "snapshots", "geometry pieces", "textures",
    "textures read", "textures copied", "texture slots", "open buffers", "small buffers", "the jobs ahead", "the send itself", "after the send", "a waited-for submission",
];

/// The stage a submission entered last, for whoever looks from outside ([`stage_now`]).
static NOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The stage a submission entered last, by its name in the log.
pub(crate) fn stage_now() -> &'static str {
    SAID.get(NOW.load(std::sync::atomic::Ordering::Relaxed)).copied().unwrap_or("?")
}

impl Timed {
    fn to(&mut self, stage: usize) {
        NOW.store(stage, std::sync::atomic::Ordering::Relaxed);
        let now = std::time::Instant::now();
        self.took[self.stage] += now.duration_since(self.since).as_nanos() as u64;
        (self.stage, self.since) = (stage, now);
    }
}

/// The submissions since the last line: how many, what their stages took together, and the stages of the longest. Its
/// wait for the lock does not make one the longest: another submission had it, and that one is what took long.
struct Spent {
    submissions: u64,
    took: [u64; STAGES],
    longest: [u64; STAGES],
}

static SPENT: std::sync::Mutex<Spent> =
    std::sync::Mutex::new(Spent { submissions: 0, took: [0; STAGES], longest: [0; STAGES] });

/// A submission ended that took `took`.
fn spent(took: &[u64; STAGES]) {
    let mut all = SPENT.lock().unwrap_or_else(|e| e.into_inner());
    all.submissions += 1;
    for (sum, stage) in all.took.iter_mut().zip(took) {
        *sum += stage;
    }
    let own = |took: &[u64; STAGES]| took.iter().sum::<u64>() - took[Place::Lock as usize];
    if own(took) > own(&all.longest) {
        all.longest = *took;
    }
}

/// For the log, once a second: what the title's submissions cost the thread that sends them, per real frame, by
/// stage, and the longest of them. The card stands empty when one comes late (up to 16 ms at a time in a street,
/// 24 Dec 2026), and until then no line said which stage had kept it.
pub(crate) fn spent_line(frames: f64) -> Option<String> {
    let Spent { submissions, took, longest } = std::mem::replace(
        &mut *SPENT.lock().unwrap_or_else(|e| e.into_inner()),
        Spent { submissions: 0, took: [0; STAGES], longest: [0; STAGES] },
    );
    if submissions == 0 {
        return None;
    }
    // The stages by their time, the longest first; those of under a hundredth of a millisecond left out.
    let said = |took: &[u64; STAGES], per: f64, most: usize| {
        let mut order: Vec<usize> = (0..STAGES).collect();
        order.sort_by_key(|&s| std::cmp::Reverse(took[s]));
        let parts: Vec<String> = order
            .iter()
            .take(most)
            .map(|&s| (SAID[s], took[s] as f64 / per / 1e6))
            .filter(|(_, ms)| *ms >= 0.01)
            .map(|(what, ms)| format!("{what} {ms:.2}"))
            .collect();
        format!("{:.2} ms ({})", took.iter().sum::<u64>() as f64 / per / 1e6, parts.join(", "))
    };
    Some(format!(
        "sending per real frame: {:.1} submissions, {}; the longest one {}",
        submissions as f64 / frames,
        said(&took, frames, 6),
        said(&longest, 1.0, 4),
    ))
}

#[cfg(test)]
#[test]
fn the_longest_submission_is_said_by_its_stages() {
    let mut one = [0; STAGES];
    one[Place::TextureSend as usize] = 9_000_000;
    one[Place::Lock as usize] = 1_000_000;
    spent(&one);
    let mut two = [0; STAGES];
    two[Place::Steps as usize] = 2_000_000;
    spent(&two);
    // (It only waited for another one.)
    let mut waited = [0; STAGES];
    waited[Place::Lock as usize] = 30_000_000;
    waited[Place::Steps as usize] = 500_000;
    spent(&waited);
    let line = spent_line(2.0).unwrap_or_default();
    assert_eq!(
        line,
        "sending per real frame: 1.5 submissions, 21.25 ms (the lock 15.50, textures 4.50, copies and fills 1.25); \
         the longest one 10.00 ms (textures 9.00, the lock 1.00)"
    );
    assert_eq!(spent_line(1.0), None);
}

fn of(place: Place) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match place {
        Place::Lock => at!("submit: the submission lock"),
        Place::Plan => at!("submit: plan_card_order"),
        Place::Blocked => at!("submit: late_blocked"),
        Place::Sweep => at!("submit: sweep"),
        Place::Begin => at!("submit: make_waiting"),
        Place::AskOnce => at!("submit: the write-watch asking"),
        Place::Steps => at!("submit: steps (copies, refreshes, fills)"),
        Place::Preludes => at!("submit: preludes"),
        Place::Flush => at!("submit: flushes"),
        Place::Snapshots => at!("submit: snapshots"),
        Place::PiecesSend => at!("submit: pieces_send"),
        Place::TextureSend => at!("submit: texture_send"),
        Place::TextureRead => at!("submit: textures read"),
        Place::TextureCopy => at!("submit: textures copied"),
        Place::TextureSlots => at!("submit: texture slots"),
        Place::OpenUses => at!("submit: buffers used under an open write"),
        Place::SmallSend => at!("submit: small_send"),
        Place::CardBefore => at!("submit: card_before"),
        Place::Execute => at!("submit: execute and signal"),
        Place::After => at!("submit: after the send"),
        Place::Sync => at!("submit: waited-for submission"),
        Place::Queue => at!("the title's ExecuteCommandLists"),
        Place::Join => at!("execute_late: join the line"),
        Place::Most => at!("execute_late: the wait under 256 lists"),
        Place::Land => at!("land: lists reset"),
        Place::Release => at!("release_held"),
        Place::Present => at!("the title's present"),
        Place::Signal => at!("the title's queue Signal"),
        Place::Wait => at!("the title's queue Wait"),
        Place::FrameWait => at!("frame event wait"),
    })
}

/// A place's zone and the stage it interrupts, until the guard goes.
#[must_use]
pub(crate) struct Opened {
    zone: Option<Zone>,
    outer: Option<Zone>,
    /// It is a submission, timed ([`spent_line`]).
    timed: bool,
}

/// In `place` until the guard goes.
pub(crate) fn enter(place: Place) -> Opened {
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, timed: false };
    }
    let zone = of(place);
    let outer = STAGE.with(|s| s.take());
    Opened { zone: Some(zone), outer, timed: false }
}

/// `Host::submit` until the guard goes: its first stage is the lock.
pub(crate) fn submission() -> Opened {
    TIMED.set(Some(Timed { stage: Place::Lock as usize, since: std::time::Instant::now(), took: [0; STAGES] }));
    if !larp_tracy::ON {
        return Opened { zone: None, outer: None, timed: true };
    }
    let zone = larp_tracy::zone!("submission");
    let outer = STAGE.with(|s| s.replace(Some(of(Place::Lock))));
    Opened { zone: Some(zone), outer, timed: true }
}

impl Drop for Opened {
    fn drop(&mut self) {
        if self.timed && let Some(mut timed) = TIMED.take() {
            timed.to(Place::Lock as usize);
            spent(&timed.took);
        }
        if !larp_tracy::ON {
            return;
        }
        // Its last stage, then itself, then the stage it interrupted
        // goes on: zones end in the order they began.
        drop(STAGE.with(|s| s.take()));
        drop(self.zone.take());
        let outer = self.outer.take();
        STAGE.with(|s| *s.borrow_mut() = outer);
    }
}

/// The next stage of a submission (or the next part of a place).
pub(crate) fn to(place: Place) {
    if (place as usize) < STAGES && let Some(mut timed) = TIMED.get() {
        timed.to(place as usize);
        TIMED.set(Some(timed));
    }
    if !larp_tracy::ON {
        return;
    }
    drop(STAGE.with(|s| s.take()));
    let next = of(place);
    STAGE.with(|s| *s.borrow_mut() = Some(next));
}

/// A wait or host call, a zone until it goes.
pub(crate) fn within(kind: Kind) -> Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return Zone::off();
    }
    Zone::at(match kind {
        Kind::Landings => at!("wait: landings or the card"),
        Kind::Lock => at!("wait: the submission lock"),
        Kind::Host => at!("host call"),
    })
}

/// `f`, a host call of the layer's own ([`Kind::Host`]).
pub(crate) fn host<R>(f: impl FnOnce() -> R) -> R {
    let _host = within(Kind::Host);
    f()
}
