//! What our threads are waiting for when the title stops making frames.
//!
//! Each thread that waits at one of our locks or conditions notes what it
//! waits for in a slot of its own ([`doing`]: a word, an address or number,
//! and since when), and puts back what it noted before when the wait ends.
//! The noting is a few atomic stores, made only where a thread is about to
//! block (a lock found held, a condition waited on), so it costs nothing
//! on the paths that do not wait.
//!
//! A thread of ours ([`start`]) looks at the frame count once a second.
//! When no frame has begun for `stall_s` seconds (20 by default; 0
//! turns it off) it says, once per stall, every slot that is not idle: the
//! thread (its id and name), what it waits for, where, and for how long;
//! and the state of the locks it can look at without waiting (the guards'
//! and the journal's: held or free, and the thread that last took each).
//! One run stopped for 4 min 30 s with nothing said; this says who waits for
//! whom.
//!
//! geneva (22 Dec 2026): with `stall_s` asked for, every thread's stack comes with the first report of
//! a stall while the world is on the screen, for the first [`IN_WORLD`] of them: the title stood still
//! for 1 to 19 s eighteen times in a run of 43 min, and what it did meanwhile was not to be seen.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

/// What a thread is doing, as noted in its slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub(crate) enum Doing {
    /// Nothing noted (running, or never waited).
    Nothing = 0,
    /// A kept thread with nothing to do (`crate::shadow`'s wide refresh).
    Idle,
    /// Waiting for the guards' lock (`crate::watch`).
    GuardsLock,
    /// Waiting for the write-watch journal's lock.
    JournalLock,
    /// Waiting to read title memory in place while the runtime changes its
    /// mapping (argument: the address).
    ReadingWait,
    /// The runtime waiting to change title memory's mapping until reads in
    /// place end (argument: the address).
    ChangeWait,
    /// Our handler of a write to a guarded block (argument: the address).
    Handler,
    /// Waiting for the card (a fence).
    CardWait,
    /// Waiting for the line of submissions sent ahead to move (a flight
    /// landed, joined, or the relay moved).
    LineWait,
    /// Waiting for the other threads' jobs of a wide refresh.
    WideWait,
    /// Waiting for a pipeline another thread makes.
    PipelineWait,
    /// Making a pipeline on this thread (a draw or dispatch waits for it).
    PipelineMake,
}

impl Doing {
    fn from(n: u32) -> Doing {
        const ALL: [Doing; 12] = [
            Doing::Nothing,
            Doing::Idle,
            Doing::GuardsLock,
            Doing::JournalLock,
            Doing::ReadingWait,
            Doing::ChangeWait,
            Doing::Handler,
            Doing::CardWait,
            Doing::LineWait,
            Doing::WideWait,
            Doing::PipelineWait,
            Doing::PipelineMake,
        ];
        ALL.get(n as usize).copied().unwrap_or(Doing::Nothing)
    }
}

/// Threads with a slot at most; later ones note nothing.
const SLOTS: usize = 256;

/// A cache line of its own: only its thread writes it, and a slot shared
/// a line with two others before (each store of one thread took the line
/// from the others).
#[repr(align(64))]
struct Slot {
    /// The thread's id (0: free).
    thread: AtomicU32,
    what: AtomicU32,
    arg: AtomicU64,
    /// Milliseconds since the process's clock began, as [`COARSE`] had it.
    since: AtomicU64,
    /// Notes made ([`doing`]) and locks taken ([`took`]) by the thread
    /// (diagnostics; only the thread itself counts, with a plain store).
    #[cfg(feature = "diagnostics")]
    counts: [AtomicU64; 2],
}

static SLOT: [Slot; SLOTS] = [const {
    Slot {
        thread: AtomicU32::new(0),
        what: AtomicU32::new(0),
        arg: AtomicU64::new(0),
        since: AtomicU64::new(0),
        #[cfg(feature = "diagnostics")]
        counts: [const { AtomicU64::new(0) }; 2],
    }
}; SLOTS];

/// The process's clock in milliseconds ([`now_ms`]) as the thread that
/// watches for stalls last read it (every 100 ms): what a note stores,
/// with no clock read of its own. One run: 8,346 notes and 26,239 locks
/// taken a frame, each with a read of the clock.
static COARSE: AtomicU64 = AtomicU64::new(0);

/// [`COARSE`], or the clock itself while nothing keeps it (the watching
/// thread not started, or `stall_s=0`).
pub(crate) fn coarse() -> u64 {
    match COARSE.load(Relaxed) {
        0 => now_ms(),
        at => at,
    }
}
static TAKEN: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// This thread's slot (`u32::MAX`: none yet; `SLOTS`: none left).
    static MINE: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

fn now_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

fn slot() -> Option<&'static Slot> {
    let i = MINE.try_with(|m| {
        if m.get() == u32::MAX {
            let i = TAKEN.fetch_add(1, Relaxed).min(SLOTS as u32);
            if (i as usize) < SLOTS {
                SLOT[i as usize].thread.store(thread_id(), Relaxed);
            }
            m.set(i);
        }
        m.get()
    });
    i.ok().and_then(|i| SLOT.get(i as usize))
}

/// What [`doing`] returns: puts the slot back as it was when dropped.
pub(crate) struct Noted {
    before: Option<(u32, u64, u64)>,
    /// The profiler's zone of it (`larp_tracy`).
    #[allow(dead_code)]
    zone: larp_tracy::Zone,
}

/// The profiler's zone of `what`.
fn zone(what: Doing) -> larp_tracy::Zone {
    use larp_tracy::location as at;
    if !larp_tracy::connected() {
        return larp_tracy::Zone::off();
    }
    larp_tracy::Zone::at(match what {
        Doing::Nothing => return larp_tracy::Zone::off(),
        Doing::Idle => at!("idle"),
        Doing::GuardsLock => at!("wait: the guards' lock"),
        Doing::JournalLock => at!("wait: the write-watch journal's lock"),
        Doing::ReadingWait => at!("wait: reading in place while the mapping changes"),
        Doing::ChangeWait => at!("wait: a mapping change until reads in place end"),
        Doing::Handler => at!("guard fault: a write to a guarded block"),
        Doing::CardWait => at!("wait: the card (a fence)"),
        Doing::LineWait => at!("wait: the line of flights"),
        Doing::WideWait => at!("wait: the other threads' refresh jobs"),
        Doing::PipelineWait => at!("pipeline: wait for another thread's"),
        Doing::PipelineMake => at!("pipeline: make here"),
    })
}

impl Drop for Noted {
    fn drop(&mut self) {
        if let (Some((what, arg, since)), Some(s)) = (self.before, slot()) {
            s.what.store(what, Relaxed);
            s.arg.store(arg, Relaxed);
            s.since.store(since, Relaxed);
        }
    }
}

/// Notes in this thread's slot that it is doing `what` (at `arg`) until
/// what this returns is dropped: plain stores into the thread's own cache
/// line, the time from [`COARSE`].
pub(crate) fn doing(what: Doing, arg: u64) -> Noted {
    let zone = zone(what);
    let Some(s) = slot() else {
        return Noted { before: None, zone };
    };
    #[cfg(feature = "diagnostics")]
    s.counts[0].store(s.counts[0].load(Relaxed) + 1, Relaxed);
    let before = (s.what.load(Relaxed), s.arg.load(Relaxed), s.since.load(Relaxed));
    s.arg.store(arg, Relaxed);
    s.since.store(coarse(), Relaxed);
    s.what.store(what as u32, Relaxed);
    Noted { before: Some(before), zone }
}

/// Diagnostics: notes made ([`doing`]) and locks taken ([`took`]) since
/// the last call, all threads: summed from the slots.
#[cfg(feature = "diagnostics")]
pub(crate) fn notes() -> [u64; 2] {
    static LAST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let taken = (TAKEN.load(Relaxed) as usize).min(SLOTS);
    std::array::from_fn(|i| {
        let all: u64 = SLOT[..taken].iter().map(|s| s.counts[i].load(Relaxed)).sum();
        all.saturating_sub(LAST[i].swap(all, Relaxed))
    })
}

/// The thread that last took a lock of [`crate::watch`] (0 the guards', 1
/// the journal's), and when ([`COARSE`]).
pub(crate) static TAKER: [[AtomicU64; 2]; 2] = [const { [const { AtomicU64::new(0) }; 2] }; 2];

/// This thread took lock `which` of [`TAKER`]. Stored only where it
/// changes: a thread that takes the lock again and again within the same
/// tenth of a second reads the line and leaves it shared.
pub(crate) fn took(which: usize) {
    #[cfg(feature = "diagnostics")]
    if let Some(s) = slot() {
        s.counts[1].store(s.counts[1].load(Relaxed) + 1, Relaxed);
    }
    let (thread, at) = (u64::from(thread_id()), coarse());
    if TAKER[which][0].load(Relaxed) != thread {
        TAKER[which][0].store(thread, Relaxed);
    }
    if TAKER[which][1].load(Relaxed) != at {
        TAKER[which][1].store(at, Relaxed);
    }
}

/// The seconds without a new frame after which the stall is said
/// (`stall_s`, 20 by default; 0: never).
fn after_s() -> u64 {
    static S: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *S.get_or_init(|| larp_core::config::active().stall_s.unwrap_or(20))
}

/// geneva (1 Jan 2027): a stand that lasts is said again after so many seconds, with the calls of the threads that wait
/// ([`calls_of_the_waiting`]). A launcher passes on only a log's last lines, and those of the stand's beginning are far above
/// them by then: a title stood still for three and a half minutes on another PC, and nothing that came through said who held
/// the others up. The last is shortly before the title ends itself (`crate::pipeline` keeps its watchdog quiet for three
/// minutes, and it waits 30 s more).
const AGAIN: [u64; 3] = [15, 60, 200];

/// The seconds without a new frame after which a stall already said `said` times is said once more; `after`: [`after_s`].
fn due(said: usize, after: u64) -> Option<u64> {
    match said {
        0 => Some(after),
        1 => Some(3 * after),
        n => AGAIN.get(n - 2).map(|&at| at.max(3 * after + n as u64)),
    }
}

/// Seconds without a new frame after which a run may be lost ([`crate::xefg::stands`], [`crate::xefg::card_stands`]).
const LOST_S: u64 = 30;

/// Seconds after which the card's queues are looked at, to tell at [`LOST_S`] whether anything has ended since.
const LOOK_S: u64 = 15;

/// Starts the thread that watches for stalls, once.
pub(crate) fn start() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    if after_s() == 0 {
        return;
    }
    ONCE.call_once(|| {
        COARSE.store(now_ms(), Relaxed);
        let _ = std::thread::Builder::new().name("larp-stall".into()).spawn(|| {
            let mut frame = crate::frame::current();
            let mut since = std::time::Instant::now();
            // Said at the time, and once more at three times it (what
            // moved between the two tells a slow wait from a stuck one).
            let mut said = 0;
            // The world was on the screen when the frame under way began.
            let mut world = false;
            // The next start is told of this stand.
            let mut noted = false;
            // Where the card's queues stood when it had lasted for a while, and the passes of this loop since the last frame: each
            // takes a tenth of a second at least, and a clock would also count the time the PC slept.
            let mut card = None;
            let mut passes = 0;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(100));
                COARSE.store(now_ms(), Relaxed);
                crate::host::tick();
                let now = crate::frame::current();
                if now != frame {
                    (frame, since, said, card, passes) = (now, std::time::Instant::now(), 0, None, 0);
                    world = !crate::frame::flat();
                    if std::mem::take(&mut noted) {
                        crate::xefg::moves_again();
                    }
                    continue;
                }
                let s = since.elapsed().as_secs();
                passes += 1;
                if passes >= LOOK_S * 10 && card.is_none() {
                    card = crate::host::host().map(crate::host::Host::stands);
                }
                if passes >= LOST_S * 10 && !noted {
                    let stands = crate::host::host().map(crate::host::Host::stands);
                    let same = card.zip(stands).is_some_and(|(before, now)| now.same(&before));
                    noted = if same { crate::xefg::card_stands() } else { crate::xefg::stands() };
                    if same {
                        the_card_has_stopped();
                    }
                }
                if due(said, after_s()).is_some_and(|due| s >= due) {
                    said += 1;
                    say(&format!("no frame begun for {s} s (frame {frame})"));
                    if said == 1 && world && larp_core::config::active().stall_s.is_some() {
                        stacks_in_world();
                    }
                    if said == 2 {
                        stacks("still no frame");
                    }
                    if said > 2 {
                        how_busy();
                        calls_of_the_waiting();
                    }
                }
            }
        });
    });
}

/// It will not go on: the log gets its last words while whoever is there can still send them, and the player is asked whether to end
/// it. (The title ends itself only minutes later, with a fault that says nothing of this.)
fn the_card_has_stopped() {
    tracing::error!("the graphics card has stopped: it ended nothing for a quarter of a minute of what it was given");
    for line in std::iter::once(format!("this PC: {}", crate::thispc::said())).chain(crate::host::card_report()) {
        tracing::warn!("  stall: {line}");
    }
    how_busy();
    let _ = std::thread::Builder::new().name("larp-last-question".into()).spawn(|| {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW,
        };
        let safe = larp_core::config::active().one_queue == Some(true);
        let text = format!(
            "The picture stands still: the graphics chip has stopped and does not finish its work{}.\n\nClose geneva now? {}\0",
            if safe { ", although geneva is in safe mode" } else { "" },
            if crate::thispc::builds_quickly() {
                "Windows' developer mode is off on this computer, and geneva was only played with it on: the next start asks about it."
            } else if safe {
                "Its log says where the chip stood: please send it in."
            } else {
                "The next start goes into safe mode, which goes without the parts of its work that can wait for each other."
            }
        );
        let text: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: two texts that end in 0; no window it belongs to.
        let answer = unsafe { MessageBoxW(None, windows::core::PCWSTR(text.as_ptr()), windows::core::w!("geneva"), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST) };
        if answer == IDYES {
            crate::host::fail(format_args!("the graphics card ended nothing more of what it was given"));
        }
    });
}

/// Whether the card is at work or waits, and the memory there is, in a stand that lasts.
fn how_busy() {
    let parts = crate::thispc::busy().unwrap_or_else(|| "Windows has no count of it".to_owned());
    let [_, _, free, left] = crate::thispc::memory();
    let own = crate::host::host().and_then(|h| h.video_memory()).unwrap_or_default().map(|b| b >> 20);
    tracing::warn!(
        "  stall: card: at work for this program in the last second: {parts} (0% in every part: it waits; 100% in one: what it runs does \
         not end); its memory: {} of {} MB in use; the PC's: {free} MB free, {left} MB left to promise",
        own[1],
        own[0]
    );
}

/// What reads a thread's calls (`crate::freeze::start` is given it).
static READER: std::sync::OnceLock<crate::looks::Reader> = std::sync::OnceLock::new();

/// Keeps `reader` for [`calls_of_the_waiting`].
pub(crate) fn reads_with(reader: crate::looks::Reader) {
    let _ = READER.set(reader);
}

/// The calls of the threads that noted a wait and of the one that sends to the card, a line each.
fn calls_of_the_waiting() {
    let Some(reader) = READER.get() else { return };
    let taken = (TAKEN.load(Relaxed) as usize).min(SLOTS);
    let waits = |s: &&Slot| !matches!(Doing::from(s.what.load(Relaxed)), Doing::Nothing | Doing::Idle);
    let mut ids: Vec<u32> = SLOT[..taken].iter().filter(waits).map(|s| s.thread.load(Relaxed)).collect();
    ids.push(crate::host::submitter());
    ids.sort_unstable();
    ids.dedup();
    for id in ids.into_iter().filter(|&id| id != 0 && id != thread_id()) {
        let calls: String = (reader.calls)(id).iter().map(|&at| format!(" {}", (reader.place)(at as usize))).collect();
        tracing::warn!("  stall: thread {id} \"{}\" stands at:{calls}", name_of(id));
    }
}

/// What prints every thread's stack (`larp_loader::dump_stacks`,
/// [`stacks_with`]).
static STACKS: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Keeps `dump` for [`stacks`].
pub(crate) fn stacks_with(dump: fn()) {
    let _ = STACKS.set(dump);
}

/// The stalls in the world whose stacks are printed.
const IN_WORLD: u64 = 8;

/// Every thread's stack, for the first [`IN_WORLD`] stalls in the world. Each thread stands still only
/// while it is read, and no frame is being made.
fn stacks_in_world() {
    static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let Some(dump) = STACKS.get() else { return };
    let n = SAID.fetch_add(1, Relaxed) + 1;
    if n <= IN_WORLD {
        tracing::warn!("stall: in the world; every thread's stack follows ({n} of {IN_WORLD})");
        dump();
    }
}

/// Every thread's stack, once per run: where each thread waits during a
/// stall (at a lock of ours, the title's, or in the system). At the second
/// report of a stall, three times `stall_s` without a frame: a
/// title that has stopped for good says nothing else, and no debugger
/// attaches from outside under Proton. `stacks` (diagnostics
/// builds) prints them at set times instead.
fn stacks(why: &str) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(dump) = STACKS.get() else { return };
    if DONE.swap(true, Relaxed) {
        return;
    }
    tracing::warn!("stall: {why}; every thread's stack follows (said once)");
    dump();
}

/// The name a thread was given (`SetThreadDescription`), if any.
pub(crate) fn name_of(thread: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: a handle opened and closed here; the description is the
    // system's string, freed with `LocalFree`.
    unsafe {
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread);
        if handle.is_null() {
            return String::new();
        }
        let mut text: *mut u16 = std::ptr::null_mut();
        let ok = GetThreadDescription(handle, &mut text) >= 0 && !text.is_null();
        let mut name = String::new();
        if ok {
            let mut n = 0;
            while *text.add(n) != 0 && n < 256 {
                n += 1;
            }
            name = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            windows_sys::Win32::Foundation::LocalFree(text.cast());
        }
        CloseHandle(handle);
        name
    }
}

/// Says what every thread with a slot is waiting for, and the locks'
/// state, under `why`.
pub(crate) fn say(why: &str) {
    let now = now_ms();
    let taken = (TAKEN.load(Relaxed) as usize).min(SLOTS);
    let mut lines = Vec::new();
    let mut idle = 0;
    for s in &SLOT[..taken] {
        let what = Doing::from(s.what.load(Relaxed));
        match what {
            Doing::Nothing => continue,
            Doing::Idle => {
                idle += 1;
                continue;
            }
            _ => {}
        }
        let thread = s.thread.load(Relaxed);
        let arg = s.arg.load(Relaxed);
        let at = format!("at {arg:#x}");
        lines.push(format!(
            "thread {thread} \"{}\": {what:?} {at} for {} ms",
            name_of(thread),
            now.saturating_sub(s.since.load(Relaxed))
        ));
    }
    // What waiting queues hold: a title thread may wait for a fence whose
    // signal a queue holds behind a wait (`crate::queue::held_report`).
    let queues = crate::queue::held_report();
    let card = crate::host::card_report();
    let locks = crate::watch::locks_state();
    let taker = |w: usize| {
        let (t, at) = (TAKER[w][0].load(Relaxed), TAKER[w][1].load(Relaxed));
        format!("last taken by thread {t} \"{}\" {} ms ago", name_of(t as u32), now.saturating_sub(at))
    };
    let head = format!(
        "stall: {why}; {}{}; {} threads of ours noted a wait ({idle} more idle); guards' lock {} ({}), journal's {} ({}); {}",
        crate::host::submitting_now(),
        crate::xefg::state(),
        lines.len(),
        if locks.0 { "held" } else { "free" },
        taker(0),
        if locks.1 { "held" } else { "free" },
        taker(1),
        locks.2
    );
    // Into a file of its own first (`stalls.log` in `data_dir`):
    // if what stopped the title is the log itself (a writer that no
    // longer reads the output), the lines below never come out.
    if let Some(dir) = larp_core::config::active().data_dir.clone().map(std::path::PathBuf::into_os_string) {
        use std::io::Write;
        if let Ok(mut file) =
            std::fs::OpenOptions::new().create(true).append(true).open(std::path::Path::new(&dir).join("stalls.log"))
        {
            let _ = writeln!(file, "{head}");
            for line in lines.iter().chain(&queues).chain(&card) {
                let _ = writeln!(file, "  {line}");
            }
        }
    }
    tracing::warn!("{head}");
    for line in lines.iter().chain(&queues).chain(&card) {
        tracing::warn!("  stall: {line}");
    }
}

#[cfg(test)]
#[test]
fn a_stand_that_lasts_is_said_again() {
    assert_eq!((0..6).map(|said| due(said, 1)).collect::<Vec<_>>(), [Some(1), Some(3), Some(15), Some(60), Some(200), None]);
    // (Twenty seconds by default: the third is not said with the second.)
    assert_eq!((0..6).map(|said| due(said, 20)).collect::<Vec<_>>(), [Some(20), Some(60), Some(62), Some(63), Some(200), None]);
}
