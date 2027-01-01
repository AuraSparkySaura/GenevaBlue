//! geneva (26 Dec 2026): what every thread does while the picture stands.
//!
//! In an hour of the run of 26 December the picture stood 59 times for 130 to 540 ms, and no line said for whom:
//! `crate::stall` counts whole seconds and knows only the layer's own noted waits. A thread of ours looks here every few
//! milliseconds whether a submission has been under way for [`SEND_MS`] or no frame has begun for [`FRAME_MS`]. Then it
//! takes the state of every thread of the process from the system's list (it runs; it could, and has no processor; it
//! waits, and for what) and the calls of those that did anything in the last moments, and again while it lasts. The
//! lines are written once the freeze is over: `freeze <n>: ..`, and a line a thread.
//!
//! Twice a second it also counts the threads that could run and have no processor, by priority: whether the title's job
//! threads keep the others from running (`crate::prio`) is then a number, said once a minute.
//!
//! Started with `stall_s` asked for, as the stacks of a stall are.

use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use crate::looks::Reader;

/// How long a submission is under way, or no frame begins, before the threads are looked at; again at twice, four and
/// eight times that.
const SEND_MS: f64 = 25.0;
const FRAME_MS: f64 = 110.0;
const SHOTS: usize = 4;
/// The freezes looked at in a run: a frame that stands with the world on the screen, anything on a menu or a loading
/// picture, a submission that stands with the world on the screen.
const MOST: [u32; 3] = [200, 15, 40];
const EVERY: Duration = Duration::from_millis(5);
const COUNTED: Duration = Duration::from_millis(500);
const SAID: Duration = Duration::from_secs(60);
/// geneva (1 Jan 2027): a freeze is written once it is over, or after so many milliseconds: one that never ends was never written.
const LASTS: f64 = 5_000.0;
/// Calls of a thread that are written; more of them, up to [`DEEPEST`], until [`OURS`] of the layer's own stand among them.
const DEEP: usize = 16;
const DEEPEST: usize = 48;
const OURS: usize = 6;

/// How many of a thread's calls are written: `ours` says of each whether it is the layer's own.
fn written(ours: impl Iterator<Item = bool>) -> usize {
    let mut found = 0;
    let mut n = 0;
    for own in ours.take(DEEPEST) {
        if n >= DEEP && found >= OURS {
            break;
        }
        n += 1;
        found += usize::from(own);
    }
    n
}

/// A thread as the system's list has it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Thread {
    id: u32,
    state: u32,
    reason: u32,
    priority: i32,
    base: i32,
    switches: u32,
    /// Its processor time, in 100 ns.
    ran: u64,
}

const READY: [u32; 3] = [1, 3, 7];
const RUNS: u32 = 2;
const WAITS: u32 = 5;

/// `state` and what it waits for, in words (`KTHREAD_STATE`, `KWAIT_REASON`).
fn state_of(t: &Thread) -> &'static str {
    match (t.state, t.reason) {
        (RUNS, _) => "runs",
        (1 | 3 | 7, _) => "READY, no processor",
        (WAITS, 2 | 9 | 39) => "waits: a page from the disk",
        (WAITS, 4 | 11) => "sleeps",
        (WAITS, 5 | 12) => "suspended",
        (WAITS, 1 | 3 | 8 | 10 | 18 | 19) => "waits: the system's memory",
        (WAITS, 15) => "waits: a queue",
        (WAITS, 27) => "waits: a lock of the system's (resource)",
        (WAITS, 28 | 34 | 35) => "waits: a lock of the system's",
        (WAITS, 0 | 7 | 26) => "waits: in the system",
        (WAITS, 37) => "waits: a lock or a condition",
        (WAITS, 6 | 13) => "waits: an event",
        (WAITS, _) => "waits",
        _ => "?",
    }
}

type Query = unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;

/// `NtQuerySystemInformation`.
fn query() -> Option<Query> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    static QUERY: std::sync::OnceLock<Option<Query>> = std::sync::OnceLock::new();
    *QUERY.get_or_init(|| {
        // SAFETY: names of a module that is always loaded and of a function of it, whose type is the system's.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            let found = GetProcAddress(ntdll, c"NtQuerySystemInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(found))
        }
    })
}

/// This process's threads out of the system's list (`SYSTEM_PROCESS_INFORMATION` and the
/// `SYSTEM_THREAD_INFORMATION`s behind it), read into `list` (kept by the caller: it is some hundred KB).
fn threads(list: &mut Vec<u64>) -> Vec<Thread> {
    const PROCESSES: u32 = 5;
    const TOO_SMALL: i32 = 0xC000_0004_u32 as i32;
    /// The process's part before its threads, and a thread's.
    const HEAD: usize = 0x100;
    const THREAD: usize = 0x50;
    let Some(query) = query() else { return Vec::new() };
    if list.is_empty() {
        list.resize(1 << 17, 0);
    }
    let bytes = loop {
        let mut needed = 0;
        // SAFETY: writes at most the bytes of `list`.
        let status = unsafe { query(PROCESSES, list.as_mut_ptr().cast(), (list.len() * 8) as u32, &mut needed) };
        match status {
            0 => break needed as usize,
            TOO_SMALL if list.len() < 1 << 22 => list.resize((needed as usize / 8 + (1 << 13)).max(list.len() * 2), 0),
            _ => return Vec::new(),
        }
    };
    // SAFETY: the vector's own memory as bytes.
    let all = unsafe { std::slice::from_raw_parts(list.as_ptr().cast::<u8>(), bytes.min(list.len() * 8)) };
    let word = |at: usize| all.get(at..at + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap_or_default()));
    let long = |at: usize| u64::from(word(at)) | u64::from(word(at + 4)) << 32;
    let me = std::process::id();
    let mut at = 0;
    loop {
        if word(at + 0x50) == me {
            return (0..word(at + 4) as usize)
                .map(|i| at + HEAD + i * THREAD)
                .take_while(|t| t + THREAD <= all.len())
                .map(|t| Thread {
                    id: word(t + 0x30),
                    state: word(t + 0x44),
                    reason: word(t + 0x48),
                    priority: word(t + 0x38) as i32,
                    base: word(t + 0x3C) as i32,
                    switches: word(t + 0x40),
                    ran: long(t) + long(t + 8),
                })
                .collect();
        }
        match word(at) as usize {
            0 => return Vec::new(),
            next => at += next,
        }
    }
}

/// What stands: the submission that began at that microsecond, or the frame of that number.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Stands {
    Send(u64),
    Frame(u64),
}

/// What stands now, for how many milliseconds, and from how many on it is looked at. `sending`: the submission under
/// way (when it began, for how long, in microseconds).
fn stands(sending: Option<(u64, u64)>, frame: u64, frame_ms: f64) -> Option<(Stands, f64, f64)> {
    match sending {
        Some((since, us)) if us as f64 >= SEND_MS * 1e3 => Some((Stands::Send(since), us as f64 / 1e3, SEND_MS)),
        _ => (frame_ms >= FRAME_MS).then_some((Stands::Frame(frame), frame_ms, FRAME_MS)),
    }
}

/// The threads at one moment of a freeze.
struct Shot {
    after_ms: f64,
    stage: &'static str,
    all: usize,
    /// Those that did anything lately, with their calls.
    seen: Vec<(Thread, Vec<u64>)>,
    took_ms: f64,
}

struct Freeze {
    what: Stands,
    longest: f64,
    shots: Vec<Shot>,
    /// It was written while it lasted ([`LASTS`]).
    written: bool,
}

/// The threads that could run and had no processor, over the looks since the last line.
#[derive(Default)]
struct Counted {
    looks: u32,
    /// Looks at which one waited so: of any, at 11 and above, at 10, at 8 and 9, below.
    short: [u32; 5],
    most: usize,
    ran: u64,
}

impl Counted {
    fn add(&mut self, threads: &[Thread]) {
        let ready: Vec<i32> = threads.iter().filter(|t| READY.contains(&t.state)).map(|t| t.base).collect();
        self.looks += 1;
        self.most = self.most.max(ready.len());
        self.ran += threads.iter().filter(|t| t.state == RUNS).count() as u64;
        let any = |f: fn(i32) -> bool| u32::from(ready.iter().any(|&p| f(p)));
        let now = [any(|_| true), any(|p| p > 10), any(|p| p == 10), any(|p| p == 8 || p == 9), any(|p| p < 8)];
        for (sum, n) in self.short.iter_mut().zip(now) {
            *sum += n;
        }
    }

    fn line(&self) -> String {
        let share = |n: u32| 100.0 * f64::from(n) / f64::from(self.looks.max(1));
        let [any, top, jobs, plain, below] = self.short.map(share);
        format!(
            "processors: at {any:.0}% of {} looks a thread of ours could run and had none (above 10: {top:.0}%, at 10: {jobs:.0}%, at 8 \
             and 9: {plain:.0}%, below: {below:.0}%), at most {} at once; {:.1} ran on average",
            self.looks,
            self.most,
            self.ran as f64 / f64::from(self.looks.max(1))
        )
    }
}

/// The threads now, and the calls of those that did anything since `before` was taken.
fn look(reader: &Reader, list: &mut Vec<u64>, before: &HashMap<u32, (u32, u64)>, after_ms: f64) -> Shot {
    let began = Instant::now();
    // SAFETY: a plain query.
    let me = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
    let all = threads(list);
    let stage = crate::submitzones::stage_now();
    let seen = all
        .iter()
        .filter(|t| t.id != me && (t.state != WAITS || before.get(&t.id) != Some(&(t.switches, t.ran))))
        .map(|t| {
            let mut calls = (reader.calls)(t.id);
            calls.truncate(DEEPEST);
            (*t, calls)
        })
        .collect();
    Shot { after_ms, stage, all: all.len(), seen, took_ms: began.elapsed().as_secs_f64() * 1e3 }
}

impl Freeze {
    fn say(&self, n: u32, reader: &Reader, frame: u64) {
        let what = match self.what {
            Stands::Send(_) => "a submission stood",
            Stands::Frame(_) => "no frame began",
        };
        tracing::info!("freeze {n}: {what} for about {:.0} ms (frame {frame}); {} looks follow", self.longest, self.shots.len());
        let mut names: HashMap<u32, String> = HashMap::new();
        let mut places: HashMap<u64, String> = HashMap::new();
        for shot in &self.shots {
            let count = |states: &[u32]| shot.seen.iter().filter(|(t, _)| states.contains(&t.state)).count();
            tracing::info!(
                "freeze {n}: after {:.0} ms, the last stage of a submission \"{}\": {} threads, {} run, {} could and have no processor \
                 (looked for {:.1} ms)",
                shot.after_ms,
                shot.stage,
                shot.all,
                count(&[RUNS]),
                count(&READY),
                shot.took_ms
            );
            for (t, calls) in &shot.seen {
                let name = names.entry(t.id).or_insert_with(|| crate::stall::name_of(t.id));
                let mut said = String::new();
                for &at in calls {
                    places.entry(at).or_insert_with(|| (reader.place)(at as usize));
                }
                for at in &calls[..written(calls.iter().map(|at| places[at].starts_with("larp.exe")))] {
                    said.push(' ');
                    said += &places[at];
                }
                tracing::info!("freeze {n}:  {} \"{name}\" {}/{} {}:{said}", t.id, t.priority, t.base, state_of(t));
            }
        }
    }
}

/// Starts the thread that looks (`stall_s` asked for).
pub(crate) fn start(reader: Reader) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    crate::stall::reads_with(reader);
    if larp_core::config::active().stall_s.is_none_or(|s| s == 0) {
        return;
    }
    ONCE.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("larp-freeze".into()).spawn(move || watch(reader)) {
            tracing::warn!(error = %e, "no thread to look at the others while the picture stands");
        }
    });
}

fn watch(reader: Reader) {
    crate::prio::helper();
    let mut list = Vec::new();
    let mut before: HashMap<u32, (u32, u64)> = HashMap::new();
    let (mut frame, mut since) = (crate::frame::current(), Instant::now());
    let (mut counted, mut said) = (Instant::now(), Instant::now());
    let mut sums = Counted::default();
    let mut freeze: Option<Freeze> = None;
    // The world has been on the screen; the freezes looked at in it and elsewhere.
    let (mut begun, mut looked) = (false, [0u32; 3]);
    loop {
        std::thread::sleep(EVERY);
        let (now, current) = (Instant::now(), crate::frame::current());
        if current != frame {
            (frame, since) = (current, now);
        }
        let at = stands(crate::host::sending_for(), frame, now.duration_since(since).as_secs_f64() * 1e3);
        if freeze.as_ref().is_some_and(|f| at.is_none_or(|a| a.0 != f.what))
            && let Some(over) = freeze.take()
            && !over.written
        {
            over.say(looked.iter().sum(), &reader, frame);
        }
        if let Some((what, ms, from)) = at {
            if freeze.is_none() {
                let place = match what {
                    _ if crate::frame::flat() => 1,
                    Stands::Frame(_) => 0,
                    Stands::Send(_) => 2,
                };
                if !begun || looked[place] >= MOST[place] {
                    continue;
                }
                looked[place] += 1;
                freeze = Some(Freeze { what, longest: ms, shots: Vec::new(), written: false });
            }
            if let Some(f) = &mut freeze {
                f.longest = ms;
                if f.shots.len() < SHOTS && ms >= from * f64::from(1u32 << f.shots.len()) {
                    f.shots.push(look(&reader, &mut list, &before, ms));
                }
                if ms >= LASTS && !f.written {
                    f.written = true;
                    f.say(looked.iter().sum(), &reader, frame);
                }
            }
            continue;
        }
        if now.duration_since(counted) >= COUNTED {
            counted = now;
            let all = threads(&mut list);
            before = all.iter().map(|t| (t.id, (t.switches, t.ran))).collect();
            if !crate::frame::flat() {
                begun = true;
                sums.add(&all);
            }
            if now.duration_since(said) >= SAID {
                said = now;
                if sums.looks > 0 {
                    tracing::info!("{}", std::mem::take(&mut sums).line());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_submission_is_seen_before_the_frame_it_holds_up() {
        assert_eq!(stands(None, 7, 60.0), None);
        assert_eq!(stands(Some((5, 24_000)), 7, 60.0), None);
        assert_eq!(stands(Some((5, 26_000)), 7, 130.0), Some((Stands::Send(5), 26.0, SEND_MS)));
        assert_eq!(stands(Some((5, 2_000)), 7, 130.0), Some((Stands::Frame(7), 130.0, FRAME_MS)));
    }

    #[test]
    fn the_calls_are_written_until_ours_are_among_them() {
        let after = |theirs: usize| (0..60).map(move |i| i >= theirs);
        assert_eq!(written([true; 5].into_iter()), 5);
        assert_eq!(written(after(3)), DEEP);
        assert_eq!(written(after(20)), 20 + OURS);
        assert_eq!(written([false; 60].into_iter()), DEEPEST);
    }

    /// The system's list has this process's threads: the one that asks runs, one that sleeps sleeps.
    #[test]
    fn the_threads_of_the_process_are_found_with_what_they_do() {
        let (send, receive) = std::sync::mpsc::channel();
        let sleeper = std::thread::spawn(move || {
            // SAFETY: a plain query.
            send.send(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }).unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let id = receive.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let mut list = Vec::new();
        let began = Instant::now();
        let all = threads(&mut list);
        larp_core::outln!("{} threads in {:?}", all.len(), began.elapsed());
        // SAFETY: as above.
        let me = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let of = |id| *all.iter().find(|t: &&Thread| t.id == id).unwrap();
        assert_eq!(state_of(&of(me)), "runs");
        assert_eq!(of(id).state, WAITS, "{:?} {}", of(id), state_of(&of(id)));
        assert!((1..=31).contains(&of(me).base));
        sleeper.join().unwrap();
    }

    #[test]
    fn the_short_of_a_processor_are_counted_by_priority() {
        let t = |state, base| Thread { id: 1, state, reason: 0, priority: base, base, switches: 0, ran: 0 };
        let mut c = Counted::default();
        c.add(&[t(RUNS, 10), t(1, 8), t(7, 8), t(WAITS, 10)]);
        c.add(&[t(RUNS, 10), t(RUNS, 15)]);
        assert_eq!((c.looks, c.short, c.most, c.ran), (2, [1, 0, 0, 1, 0], 2, 3));
        assert!(c.line().contains("at 50% of 2 looks"), "{}", c.line());
    }
}
