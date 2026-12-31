//! An integrated card shares physical pages with the CPU. The system
//! already sees committed host buffers, arena pages and resident heaps.
//! Never add a device usage counter or logical suballocations to that
//! measurement. Hold one snapshot across overlapping allocation requests.
//! A completed request remains charged until the last peer leaves the
//! batch, when the next request will see a fresh system measurement.
//!
//! A card with memory of its own is another matter ([`card_apart`]): what
//! is made in it takes none of the PC's, the system bounds it by the card's
//! budget (`super::figures`), and a request for it ([`reserve_on_card`])
//! is not measured here. Counted against the PC's memory, a PC short of RAM
//! had its textures made coarser with the card half empty.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

const SPARE: u64 = 256 << 20;
const RETRIES: usize = 4;

/// What is left for new memory. Windows gives memory up to the commit limit and makes room in RAM
/// by writing other pages out, so only the commit limit refuses. In 18 of 198 sessions less than
/// 256 MiB of RAM was free at some point, and they went on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Room {
    ram: u64,
    commit: u64,
}

#[derive(Default)]
struct Batch {
    left: Room,
    active: usize,
}

/// The answer to one request.
enum Claim<'a> {
    /// It fits in free RAM.
    Fits(Request<'a>),
    /// Granted, but Windows has to make room for it first.
    Short(Request<'a>),
    /// Past the commit limit: what is left of it.
    Refused(u64),
}

pub(super) struct Budget {
    batch: Mutex<Batch>,
    reduce_until: AtomicU64,
}

/// (None: nothing was measured, for memory that is not the PC's.)
pub(crate) struct Request<'a>(Option<&'a Budget>);

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if let Some(budget) = self.0 {
            budget.batch.lock().unwrap_or_else(|e| e.into_inner()).active -= 1;
        }
    }
}

/// The card has memory of its own. Until the card is known: no, which measures everything.
static APART: AtomicBool = AtomicBool::new(false);

/// Says whether the card has memory of its own. Call once, when the card is known.
pub(crate) fn card_apart(apart: bool) {
    APART.store(apart, Relaxed);
}

/// Whether it has.
pub(crate) fn apart() -> bool {
    APART.load(Relaxed)
}

fn available(free: u64, commit: u64) -> Room {
    Room { ram: free.min(commit).saturating_sub(SPARE), commit }
}

pub(crate) fn status() -> std::io::Result<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: caller-owned structure with the exact size of this ABI.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(m)
}

fn measure() -> std::io::Result<Room> {
    let m = status()?;
    // The pagefile grows when commit reaches its limit; that growth counts as room.
    let growth = crate::pipeline::commit_growth(m.ullTotalPageFile, m.ullTotalPhys);
    // (What the cushion holds goes back before anything of ours is made: `crate::cushion`.)
    let held = crate::cushion::held();
    Ok(available(m.ullAvailPhys + held, m.ullAvailPageFile.saturating_add(growth) + held))
}

impl Budget {
    pub(super) const fn new() -> Self {
        Self {
            batch: Mutex::new(Batch { left: Room { ram: 0, commit: 0 }, active: 0 }),
            reduce_until: AtomicU64::new(0),
        }
    }

    fn try_batch(&self, bytes: u64, sample: &mut impl FnMut() -> std::io::Result<Room>)
        -> std::io::Result<Claim<'_>> {
        let mut b = self.batch.lock().unwrap_or_else(|e| e.into_inner());
        if b.active == 0 {
            b.left = sample()?;
        }
        if bytes > b.left.commit {
            return Ok(Claim::Refused(b.left.commit));
        }
        let short = bytes > b.left.ram;
        b.left.commit -= bytes;
        b.left.ram = b.left.ram.saturating_sub(bytes);
        b.active += 1;
        Ok(if short { Claim::Short(Request(Some(self))) } else { Claim::Fits(Request(Some(self))) })
    }

    fn admit(&self, bytes: u64, mut sample: impl FnMut() -> std::io::Result<Room>,
             frame: u64, mut wait: impl FnMut(usize)) -> std::io::Result<Request<'_>> {
        for attempt in 0..=RETRIES {
            match self.try_batch(bytes, &mut sample)? {
                Claim::Fits(permit) => return Ok(permit),
                Claim::Short(permit) => {
                    // Less detail and no spare buffers for the next second. The one short wait
                    // is at the start of a shortage: a wait at every request would stop the frame.
                    if self.reduce_until.fetch_max(frame.saturating_add(60), Relaxed) <= frame {
                        wait(0);
                    }
                    return Ok(permit);
                }
                Claim::Refused(left) if attempt == RETRIES => {
                    return Err(std::io::Error::new(std::io::ErrorKind::OutOfMemory,
                        format!("need {bytes} bytes, {left} available after reducing texture detail and {RETRIES} waits")));
                }
                Claim::Refused(_) => {
                    // Never call the texture or submit locks from the allocator.
                    self.reduce_until.fetch_max(frame.saturating_add(60), Relaxed);
                    wait(attempt);
                }
            }
        }
        unreachable!("the final refusal returns its cause")
    }

    pub(super) fn pressure(&self, frame: u64) -> bool {
        frame < self.reduce_until.load(Relaxed)
    }
}

/// A void callback has no channel for refusal. Fail without unwinding
/// across the ABI and without reporting a fictitious device removal.
pub(crate) fn stop(reason: std::fmt::Arguments<'_>) -> ! {
    if tracing::enabled!(tracing::Level::ERROR) {
        tracing::error!("memory: {reason}");
    } else {
        larp_core::errln!("memory: {reason}");
    }
    std::process::exit(1)
}

/// Only a new physical allocation comes here, never a view or heap piece.
pub(crate) fn reserve(bytes: u64, owner: &'static str) -> Option<Request<'static>> {
    let size = bytes.max(1).checked_next_multiple_of(65536).unwrap_or(u64::MAX);
    let result = super::MEMORY.shared.admit(size, measure, crate::frame::current(), |i| {
        if i == 0 { crate::shadow::shed_snapshots(); }
        std::thread::sleep(Duration::from_millis(1 << i));
    });
    match result {
        Ok(r) => Some(r),
        Err(error) => {
            tracing::error!(owner, %error, "shared memory request refused");
            None
        }
    }
}

/// As [`reserve`], for memory made in the card's: on an integrated card that is the PC's.
pub(crate) fn reserve_on_card(bytes: u64, owner: &'static str) -> Option<Request<'static>> {
    if apart() {
        return Some(Request(None));
    }
    // geneva (28 Dec 2026): of whole pieces of the PC's memory, as far as there are any.
    crate::cushion::give(bytes);
    reserve(bytes, owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same room in RAM and in commit.
    fn all(n: u64) -> Room {
        Room { ram: n, commit: n }
    }

    #[test]
    fn short_ram_is_granted_and_waits_once_a_shortage() {
        let budget = Budget::new();
        let mut waits = 0;
        for frame in [10, 10, 11, 69] {
            let got = budget.admit(8, || Ok(Room { ram: 0, commit: 100 }), frame, |_| waits += 1);
            assert!(got.is_ok());
            assert!(budget.pressure(frame));
        }
        assert_eq!(waits, 1);
        // Over once RAM is free again, and then a new shortage.
        assert!(!budget.pressure(129));
        assert!(budget.admit(8, || Ok(Room { ram: 0, commit: 100 }), 200, |_| waits += 1).is_ok());
        assert_eq!(waits, 2);
        assert!(budget.admit(101, || Ok(Room { ram: 0, commit: 100 }), 300, |_| {}).is_err());
    }

    #[test]
    fn pressure_before_wait_and_bounded_refusal() {
        let budget = Budget::new();
        let mut waits = 0;
        let result = budget.admit(8, || Ok(all(7)), 10, |i| {
            assert!(budget.pressure(10));
            assert_eq!(waits, i);
            waits += 1;
        });
        assert_eq!(result.err().unwrap().kind(), std::io::ErrorKind::OutOfMemory);
        assert_eq!(waits, RETRIES);
        assert!(!budget.pressure(70));
        assert_eq!(available(300 << 20, u64::MAX).ram, 44 << 20);
        assert_eq!(available(32 << 30, SPARE), Room { ram: 0, commit: SPARE });
        // (64 GB in the PC with 20 in use: 44 are free, not 12.)
        assert_eq!(available(44 << 30, u64::MAX).ram, (44 << 30) - SPARE);
    }

    #[test]
    fn a_request_that_was_not_measured_gives_nothing_back() {
        let budget = Budget::new();
        let held = budget.admit(5, || Ok(all(7)), 1, |_| panic!()).unwrap();
        drop(Request(None));
        assert_eq!(budget.batch.lock().unwrap().active, 1);
        drop(held);
        assert_eq!(budget.batch.lock().unwrap().active, 0);
    }

    #[test]
    fn concurrent_claims_share_one_measurement_and_retry_after_release() {
        let budget = Budget::new();
        let mut first = Some(budget.admit(5, || Ok(all(7)), 1, |_| panic!()).unwrap());
        let mut samples = 0;
        let second = budget.admit(3, || { samples += 1; Ok(all(7)) }, 1, |_| {
            drop(first.take());
        }).unwrap();
        assert_eq!(samples, 1);
        let last = budget.admit(4, || panic!(), 1, |_| panic!()).unwrap();
        drop((last, second));
        assert!(budget.admit(7, || Ok(all(7)), 1, |_| panic!()).is_ok());
    }

    #[test]
    fn random_interleaved_claims_match_remaining_bytes() {
        let budget = Budget::new();
        let mut requests = Vec::new();
        let mut remaining = 0;
        let mut seed = 89u64;
        for _ in 0..100_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            if !requests.is_empty() && seed >> 63 == 1 {
                requests.pop();
                continue;
            }
            if requests.is_empty() { remaining = 127; }
            let n = 1 + (seed >> 24) % 64;
            let r = budget.try_batch(n, &mut || Ok(all(127))).unwrap();
            assert_eq!(matches!(r, Claim::Fits(_)), remaining >= n);
            if let Claim::Fits(permit) = r {
                requests.push(permit);
                remaining -= n;
            }
        }
    }
}
