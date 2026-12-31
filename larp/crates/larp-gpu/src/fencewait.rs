//! geneva (27 Dec 2026): the title's wait for a fence's value in memory, slept for real.
//!
//! The title waits for a fence by reading the value at the fence's address in a loop around
//! `monitorx` and `mwaitx`. This processor has neither, so each raised an exception that did
//! nothing, and one title thread spent most of a fast core in exception dispatch while it waited.
//! Now `monitorx` on a fence notes the value, and the `mwaitx` after it sleeps until
//! [`crate::fence::set`] stores another (`WaitOnAddress`), or [`MOST_MS`] at most.
//!
//! No wake is lost: the value is noted before the title looks at it, and `WaitOnAddress` does not
//! sleep when the value is no longer the noted one. The time limit covers a store that does not
//! come through `set`, and a thread that the title wants to look at something else.
//!
//! `spin_waits` (a trial flag) keeps the old behaviour.
//!
//! Tried apart from the layer: a thread asleep in a vectored handler holds up no other thread's exceptions (0.8 us each
//! beside three such threads, 0.3 alone), and from the store to the woken thread it is 11 us, 160 in the slowest hundredth.
//! What the title's loop does besides (its image +0x4fb0bd0) is a yield and a look at whether the card hangs.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::System::Threading::{WaitOnAddress, WakeByAddressAll};

/// The fences that can be slept for at once. One made beyond them is waited for as before.
const FENCES: usize = 1024;
/// The longest sleep, in milliseconds.
const MOST_MS: u32 = 1;
/// The counts from which every power of two is reported.
const REPORT_FROM: u64 = 1 << 16;

/// The addresses of the live fences' values (0: free). A table of atomics, because it is read
/// inside an exception handler, where nothing should take a lock.
static ADDRESSES: [AtomicU64; FENCES] = [const { AtomicU64::new(0) }; FENCES];
/// The slots ever taken: no look goes further.
static USED: AtomicUsize = AtomicUsize::new(0);
/// Sleeps, those of them that ran into the time limit, and `monitorx` on other addresses.
static SLEPT: AtomicU64 = AtomicU64::new(0);
static TIMED_OUT: AtomicU64 = AtomicU64::new(0);
static ELSEWHERE: AtomicU64 = AtomicU64::new(0);
/// Sleeps at whose time limit the value was another: a store that nobody woke for.
static MISSED: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// The fence's address this thread watches (0: none) and the value it had then.
    static WATCHED: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

fn used() -> &'static [AtomicU64] {
    ADDRESSES.get(..USED.load(Ordering::Acquire)).unwrap_or(&ADDRESSES)
}

/// A fence was made with its value here.
pub(crate) fn add(value: &AtomicU64) {
    let address = value.as_ptr() as u64;
    for (i, slot) in ADDRESSES.iter().enumerate() {
        if slot.compare_exchange(0, address, Ordering::AcqRel, Ordering::Relaxed).is_ok() {
            USED.fetch_max(i + 1, Ordering::AcqRel);
            return;
        }
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| tracing::warn!("fence waits: more fences than the table holds; the rest are spun on"));
}

/// The fence whose value is here is gone.
pub(crate) fn remove(value: &AtomicU64) {
    let address = value.as_ptr() as u64;
    for slot in used() {
        let _ = slot.compare_exchange(address, 0, Ordering::AcqRel, Ordering::Relaxed);
    }
}

/// The value here was stored: whoever sleeps for it looks again.
pub(crate) fn wake(value: &AtomicU64) {
    // SAFETY: the address of a live atomic; waking reads nothing through it.
    unsafe { WakeByAddressAll(value.as_ptr().cast_const().cast::<c_void>()) };
}

/// A word was stored here for a list of the title's (at the bottom of its pipe): it may be a fence's value.
pub(crate) fn written(at: *const u8) {
    let address = at as u64 & !7;
    if used().iter().any(|s| s.load(Ordering::Acquire) == address) {
        // SAFETY: the address of a live fence's value (it is in the table); waking reads nothing through it.
        unsafe { WakeByAddressAll(address as *const c_void) };
    }
}

/// The title's `monitorx` on `address`.
pub fn monitor(address: u64) {
    let watched = if address != 0 && used().iter().any(|s| s.load(Ordering::Acquire) == address) {
        // SAFETY: the value of a live fence (it is in the table), eight aligned bytes that are
        // only ever stored atomically. The title reads it itself in the next instruction.
        let value = unsafe { &*(address as *const AtomicU64) };
        (address, value.load(Ordering::Acquire))
    } else {
        if ELSEWHERE.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::info!(address = format_args!("{address:#x}"), "fence waits: monitorx on an address that is no fence");
        }
        (0, 0)
    };
    let _ = WATCHED.try_with(|w| w.set(watched));
}

/// The title's `mwaitx`: sleeps until the watched fence's value changes. False when there is
/// nothing to sleep for, the caller then doing what it did before.
pub fn wait() -> bool {
    let Ok((address, seen)) = WATCHED.try_with(|w| w.replace((0, 0))) else {
        return false;
    };
    static SPIN: crate::trial::Quick = crate::trial::Quick::new("spin_waits");
    if address == 0 || SPIN.on() {
        return false;
    }
    // The instruction leaves the thread's last error alone, and a wait that times out sets it.
    // SAFETY: reads this thread's last error.
    let error = unsafe { GetLastError() };
    // SAFETY: `address` is a fence's value, eight aligned bytes (see `monitor`), and `seen`
    // outlives the call. A title that released the fence in between would have read freed
    // memory itself.
    let woken = unsafe {
        WaitOnAddress(address as *const c_void, (&raw const seen).cast::<c_void>(), size_of::<u64>(), MOST_MS)
    };
    if woken == 0 {
        TIMED_OUT.fetch_add(1, Ordering::Relaxed);
        // SAFETY: as in `monitor`; the title reads it in its next instruction.
        if unsafe { &*(address as *const AtomicU64) }.load(Ordering::Acquire) != seen {
            MISSED.fetch_add(1, Ordering::Relaxed);
        }
    }
    let slept = SLEPT.fetch_add(1, Ordering::Relaxed) + 1;
    if slept == 1 || (slept >= REPORT_FROM && slept.is_power_of_two()) {
        tracing::info!(
            slept,
            timed_out = TIMED_OUT.load(Ordering::Relaxed),
            changed_without_a_wake = MISSED.load(Ordering::Relaxed),
            elsewhere = ELSEWHERE.load(Ordering::Relaxed),
            "fence waits: slept for the title"
        );
    }
    // SAFETY: gives this thread its last error back.
    unsafe { SetLastError(error) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleeps_only_for_a_known_fence_until_it_changes() {
        let value = Box::new(AtomicU64::new(3));
        let address = value.as_ptr() as u64;
        monitor(address);
        assert!(!wait(), "not a fence yet");
        add(&value);
        monitor(address);
        value.store(4, Ordering::Release);
        assert!(wait(), "changed since the look: returns at once");
        assert!(!wait(), "one mwaitx a monitorx");
        monitor(address);
        std::thread::scope(|s| {
            s.spawn(|| {
                value.store(5, Ordering::Release);
                wake(&value);
            });
            assert!(wait());
        });
        // A word stored for a list wakes as well: with no wake the sleep would end at its limit, and be counted.
        let missed = MISSED.load(Ordering::Relaxed);
        for n in 6..40u64 {
            monitor(address);
            std::thread::scope(|s| {
                s.spawn(|| crate::queue::Written::Value(n).write(value.as_ptr().cast(), 8));
                while value.load(Ordering::Acquire) != n {
                    monitor(address);
                    if value.load(Ordering::Acquire) != n {
                        assert!(wait());
                    }
                }
            });
        }
        assert!(MISSED.load(Ordering::Relaxed) - missed <= 1, "a store at the very end of a sleep is all that can go by");
        remove(&value);
        monitor(address);
        assert!(!wait(), "released");
    }
}
