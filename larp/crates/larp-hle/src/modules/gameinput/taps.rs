//! Presses the title would otherwise never see.
//!
//! The stand-in pad is made from the keys and mouse buttons that are down at the moment the
//! title polls, once a frame. A tap that begins and ends between two polls was down at
//! neither, and at twelve frames a second that is most quick taps: "press LB" did nothing, a
//! click did not shoot. So every press is taken from the window's own messages as it happens
//! ([`pressed`], from the window procedure), and for [`HOLD`] after it the key counts as down
//! whether or not it still is ([`recent`]). A key still held is down as before.
//!
//! [`HOLD`] is longer than a slow frame, so the tap is in at least one poll, and short enough
//! that a tap stays a tap for the title's own timing (a hold opens the weapon wheel).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// How long a press counts as down.
pub(super) const HOLD: Duration = Duration::from_millis(150);

/// When each virtual key was last pressed: microseconds since [`epoch`], plus one (0: never).
static PRESSED_AT: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];

fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn now_us() -> u64 {
    epoch().elapsed().as_micros() as u64
}

/// The key or mouse button `vk` went down (a message of the title's window said so).
pub(crate) fn pressed(vk: u8) {
    PRESSED_AT[usize::from(vk)].store(now_us() + 1, Relaxed);
}

/// Whether `vk` was pressed within [`HOLD`] of now.
pub(super) fn recent(vk: u8) -> bool {
    within(PRESSED_AT[usize::from(vk)].load(Relaxed), now_us(), HOLD)
}

/// Whether a press stored as `pressed_at` (0: never) still counts at `now_us`.
fn within(pressed_at: u64, now_us: u64, hold: Duration) -> bool {
    pressed_at != 0 && now_us.saturating_sub(pressed_at - 1) < hold.as_micros() as u64
}

/// The virtual key a key message names, as the polls name keys: a message says "Shift", "Ctrl" or
/// "Alt" for either side, and its bit 24 (an extended key) tells the right one; the polls know the
/// sides only.
pub(crate) fn key_of(wparam: usize, lparam: isize) -> Option<u8> {
    let vk = u8::try_from(wparam).ok()?;
    let right = lparam & (1 << 24) != 0;
    Some(match vk {
        0x10 => 0xA0, // Shift: a message cannot tell the sides apart here; the left one is the one mapped
        0x11 if right => 0xA3,
        0x11 => 0xA2,
        0x12 if right => 0xA5,
        0x12 => 0xA4,
        other => other,
    })
}

/// Whether a key-down message is a new press, not the keyboard's repeat of a held key (bit 30).
pub(crate) fn new_press(lparam: isize) -> bool {
    lparam & (1 << 30) == 0
}

#[cfg(test)]
mod tests {
    use super::{HOLD, key_of, new_press, within};

    #[test]
    fn a_tap_counts_for_the_hold_and_then_no_more() {
        let hold = HOLD.as_micros() as u64;
        // Pressed at 1,000,000 us (stored plus one).
        assert!(within(1_000_001, 1_000_000, HOLD), "the moment it is pressed");
        assert!(within(1_000_001, 1_000_000 + hold - 1, HOLD), "a slow frame later");
        assert!(!within(1_000_001, 1_000_000 + hold, HOLD));
        assert!(!within(0, 5, HOLD), "never pressed");
        assert!(within(1, 0, HOLD), "pressed at the very start");
    }

    #[test]
    fn the_hold_is_longer_than_a_slow_frame_and_shorter_than_a_deliberate_hold() {
        assert!(HOLD.as_millis() > 100 && HOLD.as_millis() < 300);
    }

    #[test]
    fn a_message_names_the_key_the_polls_would() {
        assert_eq!(key_of(0x09, 0), Some(0x09), "Tab");
        assert_eq!(key_of(0x10, 0), Some(0xA0), "Shift is the left one");
        assert_eq!(key_of(0x11, 0), Some(0xA2));
        assert_eq!(key_of(0x11, 1 << 24), Some(0xA3), "right Ctrl is an extended key");
        assert_eq!(key_of(0x12, 1 << 24), Some(0xA5));
        assert_eq!(key_of(0x1_0009, 0), None, "not a virtual key");
    }

    #[test]
    fn a_held_keys_repeats_are_not_new_presses() {
        assert!(new_press(0x0001_0001));
        assert!(!new_press(0x4001_0001));
    }
}
