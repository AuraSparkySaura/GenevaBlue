//! Who runs first when every processor is taken.
//!
//! geneva (26 Dec 2026). The title's thirteen job threads run at priority 10, its five recording threads at 8, the ones
//! that place what streams in at 7 and below, and the layer's helpers and storage workers at 8. On the console those
//! groups have processors of their own; here they share fourteen. When the job threads fill them, whoever runs at 8 or
//! below stops where it is, a lock in its hand or not, and the title's sending thread (15) waits for that lock until
//! the burst is over: the run of 26 December has 27 submissions that stood for 40 ms and more in an hour, some of them
//! for the views of one or two slots ("4 streamed changes 0.2; 30 slots 106.6 ms"). In the lab (`texheap_cost.rs`,
//! `holder_cost`: bursts of 40 ms) a lock whose holders run at 8 was waited for 40 ms, at 10 27 ms, and 0.5 ms where
//! its holder runs before them for as long as it holds it.
//!
//! - [`Named::lock`], [`hold`]: a thread runs before the job threads while it holds one of the locks the sending thread
//!   takes: the view table's, the texture registry's, the streamed levels', the write watch's, the placed heaps'.
//! - [`recorder`]: a thread that records the title's lists at the ordinary priority runs before them always, as it does
//!   on processors of its own.
//! - [`helper`]: so do the layer's helpers that the sending thread waits for. Together they need a sixth of one core.
//!
//! Test flag `plain_turns`: as before (the helpers keep their turn).
//!
//! geneva (27 Dec 2026): the processor takes most of the watts the chip has, and the graphics part runs below its top
//! clock. Threads no frame waits for can be put into Windows' efficiency mode (`ThreadPowerThrottling`):
//! - [`helper_low`]: writers and watchers of the layer's own. On unless `plain_power`.
//! - [`storage_low`], [`audio_low`]: the storage workers and the audio threads, for a test only: flags `eco_storage`
//!   and `eco_audio`. (A late audio block is heard, a late read is seen.)
//! - [`title_thread_made`]: the title's job threads (those at the highest ordinary priority), for a test only: flag
//!   `eco_jobs` for efficiency mode, `small_jobs` for the efficient cores. A job thread on a slow core that holds a
//!   lock holds it longer, so a worse frame is a result to be expected, not a fault of the test.
//!
//! The flags are looked at each frame, so a trial or `flags_live` compares with and without inside one run.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, GetThreadId, GetThreadPriority, OpenThread, SetThreadAffinityMask,
    SetThreadInformation, SetThreadPriority, THREAD_POWER_THROTTLING_CURRENT_VERSION,
    THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE, THREAD_PRIORITY_HIGHEST,
    THREAD_PRIORITY_NORMAL, THREAD_PRIORITY_TIME_CRITICAL, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SET_INFORMATION,
    ThreadPowerThrottling,
};

const TOP: i32 = THREAD_PRIORITY_TIME_CRITICAL;
/// A thread's own priority is asked for again after so many uses: the title's never change theirs once they run.
const ASK_AFTER: u32 = 1024;

static PLAIN: crate::trial::Quick = crate::trial::Quick::new("plain_turns");

thread_local! {
    /// The thread's own priority, and the uses left before it is asked for again.
    static OWN: Cell<(i32, u32)> = const { Cell::new((TOP, 0)) };
    /// How many [`Hold`]s of the thread live.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// The thread is a [`recorder`] that was given its turn.
    static RECORDS: Cell<bool> = const { Cell::new(false) };
}

/// Since the last line: holds that gave a thread its turn; recording threads that have theirs.
static GIVEN: AtomicU64 = AtomicU64::new(0);
static RECORDERS: AtomicU32 = AtomicU32::new(0);

fn asked() -> i32 {
    // SAFETY: a plain query of the calling thread.
    unsafe { GetThreadPriority(GetCurrentThread()) }
}

fn set(level: i32) -> bool {
    // SAFETY: the calling thread's own priority.
    unsafe { SetThreadPriority(GetCurrentThread(), level) != 0 }
}

fn own() -> i32 {
    let (level, left) = OWN.get();
    if left > 0 {
        OWN.set((level, left - 1));
        return level;
    }
    let level = asked();
    OWN.set((level, ASK_AFTER));
    level
}

/// While it lives, the calling thread runs before the title's job threads ([`hold`]).
#[must_use]
pub(crate) struct Hold {
    back: Option<i32>,
    /// (The thread's that made it.)
    _here: PhantomData<*const ()>,
}

/// The calling thread runs before the title's job threads until what this returns is dropped: to be made before a lock
/// is taken and dropped after it is let go. Costs a look at a thread's own word where it does so anyway or one is held
/// already, else 0.4 us.
pub(crate) fn hold() -> Hold {
    let depth = DEPTH.get();
    DEPTH.set(depth + 1);
    let mut back = None;
    if depth == 0 {
        let own = own();
        if own < TOP && !PLAIN.on() && set(TOP) {
            GIVEN.fetch_add(1, Relaxed);
            back = Some(own);
        }
    }
    Hold { back, _here: PhantomData }
}

impl Drop for Hold {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get().saturating_sub(1));
        if let Some(level) = self.back {
            set(level);
        }
    }
}

/// The calling thread begins to record one of the title's lists: at the ordinary priority it is one of the five that do
/// nothing else, and runs before the job threads from now on.
pub(crate) fn recorder() {
    let (plain, has) = (PLAIN.on(), RECORDS.get());
    if has && plain {
        if set(THREAD_PRIORITY_NORMAL) {
            RECORDS.set(false);
            OWN.set((THREAD_PRIORITY_NORMAL, ASK_AFTER));
            RECORDERS.fetch_sub(1, Relaxed);
        }
    } else if !plain && DEPTH.get() == 0 && (!has || own() < TOP) && asked() == THREAD_PRIORITY_NORMAL && set(TOP) {
        OWN.set((TOP, ASK_AFTER));
        if !has {
            RECORDS.set(true);
            RECORDERS.fetch_add(1, Relaxed);
        }
    }
}

/// Whose a thread is that may run at lower power.
#[derive(Clone, Copy, PartialEq)]
enum Work {
    Helper,
    Storage,
    Audio,
    Title,
}

/// What the flags ask for now.
#[derive(Clone, Copy, PartialEq, Default)]
struct Power {
    helpers: bool,
    storage: bool,
    audio: bool,
    jobs: bool,
    small: bool,
}

/// A thread that may run at lower power, and what has been done to it.
struct Low {
    /// A handle of our own, kept for good, so that a number used again can not be taken for it.
    thread: usize,
    work: Work,
    /// The processors it is bound to and the efficient ones (0: it is never moved).
    bound: usize,
    small: usize,
    eco: bool,
    moved: bool,
}

/// The most threads kept (a title that made threads without end would otherwise fill the list).
const MOST_LOW: usize = 256;
/// Every so many frames all are looked at again: a job thread that held a lock at the last look had another priority.
const LOOK_AGAIN: u64 = 64;

static LOW: Mutex<Vec<Low>> = Mutex::new(Vec::new());

fn wanted() -> Power {
    use crate::trial::flag;
    Power {
        helpers: !flag("plain_power"),
        storage: flag("eco_storage"),
        audio: flag("eco_audio"),
        jobs: flag("eco_jobs"),
        small: flag("small_jobs"),
    }
}

/// Whether a thread of `work` at `priority` is in efficiency mode and on the efficient cores under `power`, where `eco`
/// and `moved` say what it is now. One of the title's becomes so only as a job thread, and stays so while the flag is on.
fn decide(work: Work, power: Power, priority: i32, eco: bool, moved: bool) -> (bool, bool) {
    match work {
        Work::Helper => (power.helpers, false),
        Work::Storage => (power.storage, false),
        Work::Audio => (power.audio, false),
        Work::Title => {
            let job = priority == THREAD_PRIORITY_HIGHEST;
            (power.jobs && (eco || job), power.small && (moved || job))
        }
    }
}

/// Puts `thread` into Windows' efficiency mode, or gives the choice back to Windows.
fn efficiency(thread: HANDLE, on: bool) -> bool {
    let mask = if on { THREAD_POWER_THROTTLING_EXECUTION_SPEED } else { 0 };
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: mask,
        StateMask: mask,
    };
    // SAFETY: a thread handle and a record of the class and size said, read during the call only.
    unsafe {
        SetThreadInformation(
            thread,
            ThreadPowerThrottling,
            (&raw const state).cast(),
            size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        ) != 0
    }
}

fn apply(low: &mut Low, power: Power) {
    let thread = low.thread as HANDLE;
    let priority = if low.work == Work::Title && (power.jobs || power.small) {
        // SAFETY: a plain query of a thread by our own handle.
        unsafe { GetThreadPriority(thread) }
    } else {
        0
    };
    let (eco, moved) = decide(low.work, power, priority, low.eco, low.moved);
    if eco != low.eco && efficiency(thread, eco) {
        low.eco = eco;
    }
    let moved = moved && low.small != 0;
    // SAFETY: our own handle; a mask the system refuses changes nothing.
    if moved != low.moved && unsafe { SetThreadAffinityMask(thread, if moved { low.small } else { low.bound }) } != 0 {
        low.moved = moved;
    }
}

fn register(work: Work, id: u32, bound: usize, small: usize) {
    // SAFETY: a plain request for a handle; null where refused.
    let thread = unsafe { OpenThread(THREAD_SET_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION, 0, id) };
    if thread.is_null() {
        return;
    }
    let mut all = LOW.lock().unwrap_or_else(|e| e.into_inner());
    if all.len() >= MOST_LOW {
        // SAFETY: the handle opened above, used nowhere else.
        unsafe { CloseHandle(thread) };
        return;
    }
    let mut low = Low { thread: thread as usize, work, bound, small, eco: false, moved: false };
    apply(&mut low, wanted());
    all.push(low);
}

fn register_here(work: Work) {
    // SAFETY: a plain query.
    register(work, unsafe { GetCurrentThreadId() }, 0, 0);
}

/// The calling thread is one of the layer's that nothing a frame needs ever waits for, and that holds no lock a frame
/// takes for longer than to take an entry off a list.
pub fn helper_low() {
    register_here(Work::Helper);
}

/// The calling thread is a storage worker (`eco_storage`).
pub fn storage_low() {
    register_here(Work::Storage);
}

/// The calling thread computes for the title's mixer (`eco_audio`).
pub fn audio_low() {
    register_here(Work::Audio);
}

/// The title made the thread of the handle `thread`, bound to the processors `bound`; `small` are the efficient ones.
pub fn title_thread_made(thread: usize, bound: usize, small: usize) {
    // SAFETY: a plain query of a handle the caller holds.
    let id = unsafe { GetThreadId(thread as HANDLE) };
    if id != 0 {
        register(Work::Title, id, bound, small);
    }
}

/// Once a frame: does what the flags ask where they have changed, and every [`LOOK_AGAIN`] frames anyway.
pub(crate) fn power_frame() {
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    static SAID: Mutex<Option<(Power, usize, usize)>> = Mutex::new(None);
    let now = wanted();
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    // (Every frame while a job flag is on: a test's blocks are shorter than that.)
    let due = FRAMES.fetch_add(1, Relaxed).is_multiple_of(LOOK_AGAIN) || now.jobs || now.small;
    if !due && said.is_some_and(|s| s.0 == now) {
        return;
    }
    let (mut eco, mut moved) = (0, 0);
    for low in LOW.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
        apply(low, now);
        eco += usize::from(low.eco);
        moved += usize::from(low.moved);
    }
    if *said != Some((now, eco, moved)) {
        *said = Some((now, eco, moved));
        tracing::info!("power: {eco} threads in efficiency mode, {moved} of the title's on the efficient cores");
    }
}

/// The calling thread is one of the layer's that the title's sending thread waits for: it runs before the job threads
/// for good.
pub(crate) fn helper() {
    if set(TOP) {
        OWN.set((TOP, ASK_AFTER));
    }
}

/// A lock the title's sending thread takes, by its name in the log.
pub(crate) struct Named {
    name: &'static str,
    /// The thread that took it last.
    holder: AtomicU32,
}

/// A guard whose holder runs before the title's job threads until it is dropped.
pub(crate) struct Kept<'a, T> {
    // (Dropped in this order: let go, then the thread's own priority.)
    guard: MutexGuard<'a, T>,
    _hold: Hold,
}

impl<T> std::ops::Deref for Kept<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> std::ops::DerefMut for Kept<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

impl<'a, T> Kept<'a, T> {
    /// `guard`, taken with `hold` already made.
    pub(crate) fn of(guard: MutexGuard<'a, T>, hold: Hold) -> Self {
        Kept { guard, _hold: hold }
    }
}

/// A wait that is said, and the most of them kept for the next line.
const LONG: Duration = Duration::from_millis(8);
const SAID: usize = 8;

/// The long waits since the last line: the lock, milliseconds, who waited, who had it; and how many there were.
static WAITS: Mutex<(Vec<(&'static str, f64, u32, u32)>, u64)> = Mutex::new((Vec::new(), 0));

impl Named {
    pub(crate) const fn new(name: &'static str) -> Named {
        Named { name, holder: AtomicU32::new(0) }
    }

    /// `lock`'s guard, its holder ahead of the job threads ([`hold`]) until it is dropped. A long wait is said by
    /// [`line`].
    pub(crate) fn lock<'a, T>(&'static self, lock: &'a Mutex<T>) -> Kept<'a, T> {
        let hold = hold();
        let guard = match lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let began = Instant::now();
                let holder = self.holder.load(Relaxed);
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                self.waited(began.elapsed(), holder);
                guard
            }
        };
        // SAFETY: a plain query.
        self.holder.store(unsafe { GetCurrentThreadId() }, Relaxed);
        Kept { guard, _hold: hold }
    }

    fn waited(&self, took: Duration, holder: u32) {
        if took < LONG {
            return;
        }
        // SAFETY: a plain query.
        let here = unsafe { GetCurrentThreadId() };
        let mut waits = WAITS.lock().unwrap_or_else(|e| e.into_inner());
        waits.1 += 1;
        if waits.0.len() < SAID {
            waits.0.push((self.name, took.as_secs_f64() * 1e3, here, holder));
        }
    }
}

/// For the log, once a second: the locks waited for longer than [`LONG`] since the last time, if any.
pub(crate) fn line() -> Option<String> {
    let (waits, all) = std::mem::take(&mut *WAITS.lock().unwrap_or_else(|e| e.into_inner()));
    (all > 0).then(|| {
        let said: Vec<String> =
            waits.iter().map(|(name, ms, who, holder)| format!("{name} {ms:.1} ms by {who} (last taken by {holder})")).collect();
        format!("locks waited for long: {all}: {}", said.join(", "))
    })
}

/// For the log, every so many calls (one a second): recording threads that have their turn, and turns given to holders
/// of a lock a frame.
pub(crate) fn turns_line(frames: f64) -> Option<String> {
    const CALLS: u64 = 30;
    static CALLED: AtomicU64 = AtomicU64::new(0);
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    let frames = FRAMES.fetch_add(frames as u64, Relaxed) + frames as u64;
    if (CALLED.fetch_add(1, Relaxed) + 1) % CALLS != 0 {
        return None;
    }
    FRAMES.store(0, Relaxed);
    Some(format!(
        "turns: {} recording threads run before the title's job threads, and holders of a lock {:.0} times a frame",
        RECORDERS.load(Relaxed),
        GIVEN.swap(0, Relaxed) as f64 / (frames as f64).max(1.0)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a thread of its own (the test's own priority stays as it is).
    fn apart(f: impl FnOnce() + Send) {
        std::thread::scope(|s| s.spawn(f).join().unwrap());
    }

    #[test]
    fn a_holder_runs_first_and_has_its_own_priority_back() {
        static VIEWS: Named = Named::new("the test's table");
        let table = Mutex::new(1);
        apart(|| {
            assert!(set(-1));
            {
                let mut outer = VIEWS.lock(&table);
                *outer += 1;
                assert_eq!(asked(), TOP);
                // (One inside another: still first when the inner one is let go.)
                drop(hold());
                assert_eq!(asked(), TOP);
            }
            assert_eq!(asked(), -1);
            assert_eq!(*table.lock().unwrap(), 2);
        });
    }

    #[test]
    fn one_that_runs_first_anyway_is_left_alone() {
        apart(|| {
            assert!(set(TOP));
            drop(hold());
            assert_eq!(asked(), TOP);
        });
    }

    #[test]
    fn only_a_thread_of_the_ordinary_priority_becomes_a_recorder() {
        apart(|| {
            recorder();
            assert_eq!(asked(), TOP);
            // (The title sets it back: noticed after some uses.)
            assert!(set(0));
            for _ in 0..=ASK_AFTER {
                recorder();
            }
            assert_eq!(asked(), TOP);
        });
        apart(|| {
            // A job thread that records a list now and then stays what it is.
            assert!(set(2));
            recorder();
            assert_eq!(asked(), 2);
        });
    }

    #[test]
    fn a_title_thread_is_lowered_only_as_a_job_thread_and_stays_so() {
        let all = Power { helpers: true, storage: true, audio: true, jobs: true, small: true };
        assert_eq!(decide(Work::Title, all, THREAD_PRIORITY_HIGHEST, false, false), (true, true));
        assert_eq!(decide(Work::Title, all, THREAD_PRIORITY_NORMAL, false, false), (false, false));
        // (One that holds a lock at this look has another priority.)
        assert_eq!(decide(Work::Title, all, TOP, true, true), (true, true));
        assert_eq!(decide(Work::Title, Power::default(), THREAD_PRIORITY_HIGHEST, true, true), (false, false));
        assert_eq!(decide(Work::Helper, all, 0, false, false), (true, false));
        assert_eq!(decide(Work::Audio, Power { helpers: true, ..Power::default() }, 0, false, false), (false, false));
    }

    #[test]
    fn windows_takes_efficiency_mode_and_gives_it_back() {
        apart(|| {
            // SAFETY: the calling thread's own handle.
            let here = unsafe { GetCurrentThread() };
            assert!(efficiency(here, true));
            assert!(efficiency(here, false));
        });
    }

    #[test]
    fn a_long_wait_is_said_with_who_had_the_lock() {
        static LEVELS: Named = Named::new("the test's levels");
        let levels = Mutex::new(());
        let (taken, wait) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| {
                let _levels = LEVELS.lock(&levels);
                taken.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(40));
            });
            wait.recv().unwrap();
            drop(LEVELS.lock(&levels));
        });
        let said = line().unwrap();
        assert!(said.contains("the test's levels"), "{said}");
    }
}
