//! geneva (26 Dec 2026): pages the process touched and does not touch any more, given back to the PC.
//!
//! In the run of 25 December 15 to 17 GB of the process stood in place for the first quarter of an hour and
//! 5 GB an hour later, with the same amount promised: what loading had touched once. Windows took it back
//! only when the PC was down to 1.3 GB free, page by page and in the middle of play. Here the process gives
//! it back by itself, `give_back_mb = <n>`: once a world has been up for ten seconds, and again when n MB more
//! stand in place than the least since: at the next menu or map, and in the world only while the PC is short.
//!
//! What goes is a page's place among the process's own, not what is in it: a page asked for again is put
//! back in about a microsecond, one nobody asks for is packed together or written out by Windows as it
//! needs the room. (Offline, 8 GB of cold pages beside 3.5 GB in use by six threads: 2.9 s of one thread's
//! time, 4.4 GB more free at once, the longest any of the six stood still was 14 ms, once. What the card
//! holds stays where it is.) A thread of its own does it, so that no frame waits.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Looks (one a second) a world must have been up before the first time: by then the place is loaded, and most of
/// what that took is not asked for again.
const UP: u32 = 10;
/// Bytes free in the PC under which it is done in the middle of play as well: at 1.3 GB Windows did it.
const SHORT: u64 = 3 << 30;
/// Looks after which what is in use has come back, and the least in place says how much that is.
const SETTLED: u32 = 20;
/// The least number of looks from one time to the next.
const REST: u32 = 180;

struct Watch {
    /// Looks in a row with a world up.
    up: u32,
    /// Looks since the last time, none before the first.
    since: Option<u32>,
    /// The least in place since then, bytes.
    least: u64,
}

impl Watch {
    /// One look: whether the pages are to be let go now. `present`: bytes in place; `free`: bytes free in the
    /// PC; `step`: how much more than the least makes it worth it. No world on the screen is a menu, the map or
    /// a loading picture, where nobody sees anything of it.
    fn due(&mut self, world: bool, present: u64, free: u64, step: u64) -> bool {
        self.up = if world { self.up.saturating_add(1) } else { 0 };
        let due = match &mut self.since {
            None => self.up >= UP,
            Some(n) => {
                *n = n.saturating_add(1);
                if *n >= SETTLED {
                    self.least = self.least.min(present);
                }
                *n >= REST && present >= self.least.saturating_add(step) && (!world || free < SHORT)
            }
        };
        if due {
            self.since = Some(0);
            self.least = u64::MAX;
        }
        due
    }
}

/// Once a second (`hostmem::second`).
pub(crate) fn second() {
    static WATCH: Mutex<Watch> = Mutex::new(Watch { up: 0, since: None, least: u64::MAX });
    static AT_IT: AtomicBool = AtomicBool::new(false);
    let Some(step) = larp_core::config::active().give_back_mb else { return };
    let [_, present] = crate::host::private_memory();
    let world = !crate::frame::flat();
    let free = crate::host::available_physical_ram().unwrap_or(u64::MAX);
    let due = WATCH.lock().unwrap_or_else(|e| e.into_inner()).due(world, present, free, step << 20);
    if !due || AT_IT.swap(true, Relaxed) {
        return;
    }
    let made = std::thread::Builder::new().name("larp-give-back".into()).spawn(|| {
        let free = || crate::host::available_physical_ram().unwrap_or(0) >> 20;
        let (before, began, was) = (free(), std::time::Instant::now(), crate::host::private_memory()[1] >> 20);
        // SAFETY: our own process; what is let go is only the pages' place among its own.
        let done = unsafe {
            windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
            )
        } != 0;
        let took = began.elapsed().as_millis();
        std::thread::sleep(std::time::Duration::from_secs(10));
        tracing::info!(
            "memory given back: {} in {took} ms; of the process's own in place {was} MB before, {} MB ten seconds later; free \
             in the PC {before} MB before, {} MB ten seconds later",
            if done { "done" } else { "refused" },
            crate::host::private_memory()[1] >> 20,
            free()
        );
        AT_IT.store(false, Relaxed);
    });
    if made.is_err() {
        AT_IT.store(false, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn once_when_the_world_is_up_and_not_while_it_loads() {
        let mut w = Watch { up: 0, since: None, least: u64::MAX };
        assert!(!(0..100).any(|_| w.due(false, 15 * GB, 9 * GB, 3 * GB)), "a loading picture");
        assert!(!(1..UP).any(|_| w.due(true, 15 * GB, 9 * GB, 3 * GB)) && !w.due(false, 15 * GB, 9 * GB, 3 * GB));
        assert_eq!((1..).find(|_| w.due(true, 15 * GB, 9 * GB, 3 * GB)), Some(UP), "from the start again");
        assert!(!(0..5_000).any(|n| w.due(n % 7 != 0, 5 * GB, GB, 3 * GB)), "nothing more has come");
    }

    #[test]
    fn again_where_nobody_sees_it_and_in_the_world_only_when_the_pc_is_short() {
        let after_the_first = || {
            let mut w = Watch { up: 0, since: None, least: u64::MAX };
            assert_eq!((1..).find(|_| w.due(true, 15 * GB, 9 * GB, 3 * GB)), Some(UP));
            assert!(!(0..100).any(|_| w.due(true, 5 * GB, 9 * GB, 3 * GB)));
            w
        };
        let looks = |w: &mut Watch, world: bool, free: u64| (1..5_000).find(|_| w.due(world, 9 * GB, free, 3 * GB));
        assert_eq!(looks(&mut after_the_first(), true, 9 * GB), None, "there is room");
        assert_eq!(looks(&mut after_the_first(), true, 2 * GB), Some(REST - 100));
        assert_eq!(looks(&mut after_the_first(), false, 9 * GB), Some(REST - 100));
        // What came back in the first seconds is what is in use, not something new.
        let mut w = Watch { up: 0, since: None, least: u64::MAX };
        assert_eq!((1..).find(|_| w.due(true, 15 * GB, 9 * GB, 3 * GB)), Some(UP));
        (0..10).for_each(|_| assert!(!w.due(true, GB, GB, 3 * GB)));
        assert!(!(0..5_000).any(|_| w.due(false, 5 * GB, GB, 3 * GB)));
    }
}
