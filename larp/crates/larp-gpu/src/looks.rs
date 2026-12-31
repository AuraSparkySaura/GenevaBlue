//! geneva (25 Dec 2026): where the title's threads are, again and again (`thread_looks = <seconds>`, for test runs).
//!
//! In a light place one picture in 24 came 35 ms late, and now and then one half a second, while the card had nothing
//! to run and none of our submissions took long: the title's own threads had not come that far, and no line could say
//! why. With this setting a thread of ours looks every few milliseconds where the threads that make a frame and the
//! busiest others are, and writes it to `looks.tsv` beside `card-marks.tsv`, whose `F` lines say when each picture was
//! shown. What a late one waited for is then read from the looks before it.
//!
//! A thread stands still while it is read, for some tens of microseconds. That is why it is no setting to play with,
//! and why it looks only while the test flag `look` is on (`flags_live` turns it on and off as the title runs).
//!
//! The lines: `P number place` (once an address), `T thread role` (what a thread of a frame does), `L microseconds`
//! and then `thread:thousands of cycles since the look before:places`, the innermost call first.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What reads the threads: the loader's, which this crate does not know.
#[derive(Clone, Copy)]
pub struct Reader {
    /// This process's threads but the caller's.
    pub threads: fn() -> Vec<u32>,
    /// The cycles a thread has used since its start; none once it has ended.
    pub cycles: fn(u32) -> Option<u64>,
    /// The calls a thread is in, the innermost first.
    pub calls: fn(u32) -> Vec<u64>,
    /// The module an address is in, and where in it.
    pub place: fn(usize) -> String,
}

/// The threads that make a frame, as [`here`] is told.
#[derive(Clone, Copy)]
pub(crate) enum Role {
    Update,
    Render,
    Submit,
}
const ROLES: [&str; 3] = ["update", "render", "submit"];
static OF_A_FRAME: [AtomicU32; 3] = [const { AtomicU32::new(0) }; 3];
static ON: AtomicBool = AtomicBool::new(false);

/// How many of the busiest others are looked at, and how many calls of each are written.
const BUSIEST: usize = 13;
const DEEP: usize = 14;
/// From one look to the next; and no look takes more than a third of the time.
const EVERY: Duration = Duration::from_millis(4);
/// From one choice of the busiest to the next.
const CHOOSE: Duration = Duration::from_secs(5);

/// The calling thread does `role`'s part of a frame.
pub(crate) fn here(role: Role) {
    if ON.load(Relaxed) {
        // SAFETY: a plain query.
        let id = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
        OF_A_FRAME[role as usize].store(id, Relaxed);
    }
}

/// The threads that used the most cycles since the last call, which `used` remembers; none at the first.
fn busiest(reader: &Reader, used: &mut HashMap<u32, u64>, most: usize) -> Vec<u32> {
    let now: HashMap<u32, u64> = (reader.threads)().into_iter().filter_map(|id| Some((id, (reader.cycles)(id)?))).collect();
    let mut by: Vec<(u64, u32)> =
        now.iter().filter_map(|(id, n)| Some((n.saturating_sub(*used.get(id)?), *id))).filter(|(n, _)| *n > 0).collect();
    by.sort_unstable_by(|a, b| b.cmp(a));
    *used = now;
    by.into_iter().take(most).map(|(_, id)| id).collect()
}

/// What is written, with the numbers of the places so far.
struct Looks {
    reader: Reader,
    places: HashMap<u64, usize>,
    cycles: HashMap<u32, u64>,
    text: String,
}

impl Looks {
    fn new(reader: Reader) -> Looks {
        Looks { reader, places: HashMap::new(), cycles: HashMap::new(), text: String::new() }
    }

    /// One look at `threads` at `us` microseconds, its new places ahead of it.
    fn look(&mut self, us: u128, threads: &[u32]) -> &str {
        self.text.clear();
        let mut row = format!("L\t{us}");
        for &id in threads {
            let Some(cycles) = (self.reader.cycles)(id) else { continue };
            let before = self.cycles.insert(id, cycles).unwrap_or(cycles);
            let _ = write!(row, "\t{id}:{}:", cycles.saturating_sub(before) / 1000);
            for (i, at) in (self.reader.calls)(id).into_iter().take(DEEP).enumerate() {
                let next = self.places.len();
                let number = *self.places.entry(at).or_insert_with(|| {
                    let _ = writeln!(self.text, "P\t{next}\t{}", (self.reader.place)(at as usize));
                    next
                });
                let _ = write!(row, "{}{number}", if i == 0 { "" } else { "," });
            }
        }
        self.text.push_str(&row);
        self.text.push('\n');
        &self.text
    }
}

/// Looks for `most` in all while the flag `look` is on, in the world and with nothing being compared.
fn watch(reader: Reader, most: Duration, mut out: impl Write) -> std::io::Result<()> {
    let (mut looks, mut used, mut others) = (Looks::new(reader), HashMap::new(), Vec::new());
    let (mut looked, mut chosen, mut told) = (Duration::ZERO, None::<Instant>, [0; 3]);
    while looked < most {
        static LOOK: crate::trial::Quick = crate::trial::Quick::new("look");
        if !LOOK.on() || !crate::frame::settled() || crate::trial::running() {
            chosen = None;
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let began = Instant::now();
        if chosen.is_none_or(|at| at.elapsed() >= CHOOSE) {
            others = busiest(&reader, &mut used, BUSIEST);
            chosen = Some(began);
            out.flush()?;
        }
        let of_a_frame = OF_A_FRAME.each_ref().map(|id| id.load(Relaxed));
        for (role, id) in of_a_frame.into_iter().enumerate() {
            if told[role] != id {
                told[role] = id;
                writeln!(out, "T\t{id}\t{}", ROLES[role])?;
            }
        }
        let mut threads: Vec<u32> = of_a_frame.into_iter().filter(|id| *id != 0).collect();
        threads.extend(others.iter().filter(|id| !of_a_frame.contains(id)));
        let us = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_micros());
        out.write_all(looks.look(us, &threads).as_bytes())?;
        let took = began.elapsed();
        std::thread::sleep(EVERY.saturating_sub(took).max(took * 2));
        looked += began.elapsed();
    }
    out.flush()
}

/// Starts the looks if `thread_looks` asks for them, into the run's folder (where the journal of its compiles is).
pub fn start(reader: Reader) {
    crate::freeze::start(reader);
    let config = larp_core::config::active();
    let Some(seconds) = config.thread_looks.filter(|s| *s > 0) else { return };
    let Some(path) = config.compile_journal.as_ref().and_then(|p| Some(p.parent()?.join("looks.tsv"))) else { return };
    let file = match std::fs::File::create(&path) {
        Ok(file) => std::io::BufWriter::with_capacity(1 << 20, file),
        Err(e) => return tracing::warn!(error = %e, path = %path.display(), "thread looks: not written"),
    };
    ON.store(true, Relaxed);
    let watching = move || {
        let end = watch(reader, Duration::from_secs(seconds.into()), file);
        ON.store(false, Relaxed);
        tracing::info!(error = ?end.err(), "thread looks: ended");
    };
    if std::thread::Builder::new().name("thread looks".to_owned()).spawn(watching).is_ok() {
        tracing::info!(seconds, path = %path.display(), "thread looks: where the title's threads are, every few milliseconds (thread_looks)");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    static ROUND: AtomicU64 = AtomicU64::new(0);

    fn reader() -> Reader {
        Reader {
            threads: || vec![7, 8, 9],
            cycles: |id| (id != 9).then(|| 1_000_000 + u64::from(id) * 1_000 * ROUND.fetch_add(1, Relaxed)),
            calls: |id| if id == 7 { vec![0x10, 0x20] } else { vec![0x20] },
            place: |at| format!("m+{at:#x}"),
        }
    }

    #[test]
    fn a_place_is_written_once_and_a_thread_that_ended_is_left_out() {
        let reader = Reader { cycles: |id| (id != 9).then_some(5_000_000), ..reader() };
        let mut looks = Looks::new(reader);
        assert_eq!(looks.look(100, &[7, 8, 9]), "P\t0\tm+0x10\nP\t1\tm+0x20\nL\t100\t7:0:0,1\t8:0:1\n");
        assert_eq!(looks.look(104, &[8]), "L\t104\t8:0:1\n");
    }

    #[test]
    fn the_busiest_are_those_that_used_the_most_since_the_last_choice() {
        let (reader, mut used) = (reader(), HashMap::new());
        assert!(busiest(&reader, &mut used, 2).is_empty(), "nothing to compare with yet");
        assert_eq!(busiest(&reader, &mut used, 1).len(), 1);
        let both = busiest(&reader, &mut used, 2);
        assert!(both.len() == 2 && !both.contains(&9), "{both:?}");
    }
}
