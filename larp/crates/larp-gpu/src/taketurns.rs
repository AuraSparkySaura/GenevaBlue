//! geneva (2 Jan 2027): Intel's two libraries, the upscaler ([`crate::xess`]) and the frame generation ([`crate::xefg`]), one at a time
//! where they make their programs. Each has the card's driver make them by a way of its own into it, and the driver does not stand both at
//! once (32.0.101.9261: `igd12um64xeh.dll+0x15884f`, memory used after it was given away). A start ended so: since the frame
//! generation sets itself up beside the title (1.0.1), the title asks for its upscaler in the midst of that, for some 50 ms. Made again and
//! again at the same time the two end a test within ten seconds; in turns they do not (`its_programs_beside_others`). Our own threads,
//! which make the title's programs by Direct3D's common way, did no harm beside it: 196 set ups while all of those were loaded.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The number of the last turn given, and since when its library is at it. None: it was let go.
static AT_IT: Mutex<(u64, Option<Instant>)> = Mutex::new((0, None));
static FREE: Condvar = Condvar::new();

/// So long at it, a library is taken to hang, and the other one goes on beside it. (A run does without the frame generation after 180 s.)
const HANGS: Duration = Duration::from_secs(240);

/// (The card test: as it was without turns.)
#[cfg(test)]
pub(crate) static OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn at_it() -> MutexGuard<'static, (u64, Option<Instant>)> {
    AT_IT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A library's turn, until it is let go. (Not to be asked for again by the thread that has it.)
pub(crate) struct Turn(u64);

/// The next turn. None: the other library has been at it for longer than `patience`. Who can do without for now then asks again at a
/// later picture, for the frame generation takes half a minute and more the first time on a PC, and the title does not wait for that.
pub(crate) fn turn(patience: Duration) -> Option<Turn> {
    next(patience, HANGS)
}

fn next(patience: Duration, hangs: Duration) -> Option<Turn> {
    #[cfg(test)]
    if OFF.load(std::sync::atomic::Ordering::Relaxed) {
        return Some(Turn(0));
    }
    let mut at = at_it();
    while let Some(since) = at.1 {
        let had = since.elapsed();
        if had >= hangs {
            tracing::warn!("one of Intel's two libraries has been at its programs for {} s; the other goes on beside it", had.as_secs());
            break;
        }
        let left = patience.saturating_sub(had);
        if left.is_zero() {
            return None;
        }
        at = FREE.wait_timeout(at, left).unwrap_or_else(PoisonError::into_inner).0;
    }
    *at = (at.0 + 1, Some(Instant::now()));
    Some(Turn(at.0))
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut at = at_it();
        // (Not where it was taken to hang and comes back after all: the turn is another's by then.)
        if at.0 == self.0 {
            at.1 = None;
            FREE.notify_one();
        }
    }
}

#[test]
fn one_has_it_at_a_time() {
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
    let (at_it, had) = (AtomicU32::new(0), AtomicU32::new(0));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for _ in 0..50 {
                    let turn = turn(Duration::from_secs(60)).unwrap();
                    assert_eq!(at_it.fetch_add(1, SeqCst), 0);
                    std::thread::sleep(Duration::from_micros(100));
                    at_it.fetch_sub(1, SeqCst);
                    had.fetch_add(1, SeqCst);
                    drop(turn);
                }
            });
        }
    });
    assert_eq!(had.load(SeqCst), 200);
    // No wait beyond the patience: None, and the one that has it keeps it.
    let first = turn(Duration::ZERO).unwrap();
    assert!(turn(Duration::from_millis(5)).is_none() && turn(Duration::ZERO).is_none());
    // One that hangs is gone by, and takes nothing from the other when it comes back.
    let other = next(Duration::ZERO, Duration::from_millis(1)).unwrap();
    drop(first);
    assert!(turn(Duration::ZERO).is_none());
    drop(other);
    assert!(turn(Duration::ZERO).is_some());
}
