//! geneva (24 Dec 2026): what the system's D3D12 checker (`d3d12_debug`, `d3d12_debug`) says over a whole run.
//!
//! It knows of what loses a card at random: memory of commands taken again before the card is through with it, objects
//! let go while a list still names them, a root parameter never set, a wait that names the wrong layout. In a street it
//! says the same a thousand times a frame, so a message is logged by its kind (its number, and its text without the
//! numbers in it): the first with the stack it was caused in, the 2nd, 4th, 8th ... with their count.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// The kinds told apart; those past it are not logged.
const KINDS: usize = 2048;

static SEEN: Mutex<BTreeMap<(i32, String), u64>> = Mutex::new(BTreeMap::new());
/// Whether the messages come to [`said`].
static CALLED: AtomicBool = AtomicBool::new(false);

/// Whether each message is logged where it is caused, and none is to be logged from the queue.
pub(crate) fn called() -> bool {
    CALLED.load(Relaxed)
}

/// `text` with every number in it (a word of digits, or of hexadecimal ones behind 0x) as `#`.
fn kind(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !c.is_ascii_digit() {
            out.push(c);
            continue;
        }
        let hex = c == '0' && chars.next_if_eq(&'x').is_some();
        while chars.next_if(|c| if hex { c.is_ascii_hexdigit() } else { c.is_ascii_digit() }).is_some() {}
        out.push('#');
    }
    out
}

/// How often a message of its kind has come, where this time is one to log.
pub(crate) fn times(id: i32, text: &str) -> Option<u64> {
    let key = (id, kind(text));
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.len() >= KINDS && !seen.contains_key(&key) {
        return None;
    }
    let n = seen.entry(key).or_insert(0);
    *n += 1;
    n.is_power_of_two().then_some(*n)
}

/// A message, on the thread that caused it.
unsafe extern "system" fn said(
    _: D3D12_MESSAGE_CATEGORY,
    severity: D3D12_MESSAGE_SEVERITY,
    id: D3D12_MESSAGE_ID,
    text: windows::core::PCSTR,
    _: *mut core::ffi::c_void,
) {
    if severity.0 > D3D12_MESSAGE_SEVERITY_WARNING.0 || text.is_null() {
        return;
    }
    // (A slower clear, and nothing else: the title gives no clear value on the console.)
    if id == D3D12_MESSAGE_ID_CLEARDEPTHSTENCILVIEW_MISMATCHINGCLEARVALUE || id == D3D12_MESSAGE_ID_CLEARRENDERTARGETVIEW_MISMATCHINGCLEARVALUE {
        return;
    }
    // SAFETY: a string that lives through the call.
    let text = String::from_utf8_lossy(unsafe { text.as_bytes() });
    match times(id.0, &text) {
        Some(1) => {
            let stack = std::backtrace::Backtrace::force_capture().to_string();
            // (What stands between the message and the layer: the runtime's own.)
            let ours: Vec<&str> = stack.lines().map(str::trim).filter(|l| l.contains("larp")).take(24).collect();
            tracing::warn!(id = id.0, severity = severity.0, "checker: {text} | {}", ours.join(" < "));
        }
        Some(n) => tracing::warn!(id = id.0, severity = severity.0, times = n, "checker: {text}"),
        None => {}
    }
}

/// The checker's messages of `device` logged from here on.
pub(crate) fn listen(device: &ID3D12Device) {
    let Ok(queue) = device.cast::<ID3D12InfoQueue1>() else {
        tracing::warn!("checker: its messages cannot be heard as they come");
        return;
    };
    let mut cookie = 0;
    // SAFETY: a function that lives as long as the program, with no state of its own.
    let on = unsafe { queue.RegisterMessageCallback(Some(said), D3D12_MESSAGE_CALLBACK_FLAG_NONE, std::ptr::null_mut(), &mut cookie) };
    CALLED.store(on.is_ok(), Relaxed);
    tracing::info!(?on, "checker: the system's D3D12 checker is on, much slower than without");
}

#[test]
fn a_message_is_said_by_its_kind_the_first_time_and_by_powers_of_two() {
    assert_eq!(kind("list (0x000001A0:'Unnamed') draws 12 of 0x4"), "list (#:'Unnamed') draws # of #");
    let of = |at: u64| times(-7, &format!("resource 0x{at:x} (subresource: {at}) is in the wrong layout"));
    assert_eq!((0..8).map(of).collect::<Vec<_>>(), [Some(1), Some(2), None, Some(4), None, None, None, Some(8)]);
    assert_eq!(times(-8, "resource 0x1 (subresource: 1) is in the wrong layout"), Some(1));
}
