//! geneva (24 Dec 2026): the screen at a quicker refresh while the game runs (`screen_hz`).
//!
//! A picture can only appear when the screen refreshes. At 60 a second a frame that needs 74 ms stands there for 67
//! or for 83, by turns, and the motion jerks although every frame took the same. At 120 a second the steps are half
//! as long: a frame that just misses one waits 8 ms for the next and not 17, and a scene that cannot hold 20 frames a
//! second goes to 17 and not to 15 (`crate::steady`).
//!
//! The change is a temporary one (`CDS_FULLSCREEN`): the size and everything else stay, nothing is written to the
//! user's settings, and Windows puts the old rate back when the process ends, however it ends.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::*;
use windows::core::PCWSTR;

/// Refreshes a second of the window's screen, 0 before it was asked.
static NOW: AtomicU32 = AtomicU32::new(0);

/// The refreshes a second the window's screen makes, once [`raise`] has asked.
pub(crate) fn now() -> Option<u32> {
    Some(NOW.load(Relaxed)).filter(|&hz| hz > 1)
}

fn modes(device: PCWSTR) -> impl Iterator<Item = DEVMODEW> {
    (0..).map_while(move |i| mode(device, ENUM_DISPLAY_SETTINGS_MODE(i)))
}

fn mode(device: PCWSTR, which: ENUM_DISPLAY_SETTINGS_MODE) -> Option<DEVMODEW> {
    let mut m = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: the name of a screen the system gave, and a structure whose size is said.
    unsafe { EnumDisplaySettingsW(device, which, &mut m) }.as_bool().then_some(m)
}

/// The rate to go to from `was`: the quickest offered at this size that is no quicker than `wanted`, if it is quicker
/// than what the screen runs at.
fn better(was: u32, wanted: u32, offered: impl Iterator<Item = u32>) -> Option<u32> {
    offered.filter(|hz| (was + 1..=wanted).contains(hz)).max()
}

/// The screen `window` is on goes to `screen_hz`, if that is set and the screen has it at the size it runs at. On a
/// thread of its own: every window on the desktop is told of the change, the title's too.
pub(crate) fn raise(window: HWND) {
    let Some(wanted) = larp_core::config::active().screen_hz else { return };
    let window = window.0 as usize;
    std::thread::spawn(move || {
        let mut screen = MONITORINFOEXW::default();
        screen.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: plain queries about a live window's screen, into a structure whose size is said.
        let known = unsafe {
            let at = MonitorFromWindow(HWND(window as *mut _), MONITOR_DEFAULTTONEAREST);
            GetMonitorInfoW(at, (&raw mut screen).cast())
        };
        let device = PCWSTR(screen.szDevice.as_ptr());
        let Some(m) = known.as_bool().then(|| mode(device, ENUM_CURRENT_SETTINGS)).flatten() else {
            tracing::warn!("the screen's refresh: the system does not say it; left as it is");
            return;
        };
        let was = m.dmDisplayFrequency;
        let same = |o: &DEVMODEW| (o.dmPelsWidth, o.dmPelsHeight, o.dmBitsPerPel) == (m.dmPelsWidth, m.dmPelsHeight, m.dmBitsPerPel);
        let now = better(was, wanted, modes(device).filter(same).map(|o| o.dmDisplayFrequency)).filter(|&hz| {
            let mut to = m;
            to.dmDisplayFrequency = hz;
            to.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY;
            // SAFETY: a mode the screen offers, for as long as this process lives.
            unsafe { ChangeDisplaySettingsExW(device, Some(&to), None, CDS_FULLSCREEN, None) == DISP_CHANGE_SUCCESSFUL }
        });
        NOW.store(now.unwrap_or(was), Relaxed);
        tracing::info!(
            was,
            now = now.unwrap_or(was),
            wanted,
            width = m.dmPelsWidth,
            height = m.dmPelsHeight,
            "the screen's refresh while the game runs (screen_hz); Windows puts the old one back at the end"
        );
    });
}

#[test]
fn the_screen_only_goes_to_a_quicker_rate_it_has() {
    assert_eq!(better(60, 120, [60, 120].into_iter()), Some(120));
    assert_eq!(better(60, 120, [48, 60, 90, 165].into_iter()), Some(90));
    assert_eq!(better(60, 120, [60].into_iter()), None);
    assert_eq!(better(120, 120, [60, 120].into_iter()), None);
    assert_eq!(better(165, 120, [60, 120, 165].into_iter()), None);
}
