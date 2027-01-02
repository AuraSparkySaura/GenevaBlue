//! geneva (10 Dec 2026): keyboard and mouse play, `mouse=1`. The title asks for gamepads and
//! the keyboard only (its device callbacks: kinds 0x40000 and 0x10, no mouse), so the mouse drives
//! the keyboard's stand-in pad: its moves turn the right stick, its buttons press pad buttons or
//! triggers, and a layout of keys (below, or the file `keys` names) presses the rest. WASD stay
//! the left stick and I/J/K/L the right one.
//!
//! The mouse is taken while the title's window has the focus, its world runs (the layer no longer
//! holds it at its menu) and the layer's menu (F12) is shut: the cursor is kept inside the window,
//! put back in its middle after every poll and hidden there (`lifecycle`'s window procedure asks
//! [`captured`]). F6 lets it go and takes it again; leaving the window lets it go too.
//!
//! The right stick is a speed, the mouse a distance: the stick's value is the mouse's speed over
//! the last [`WINDOW`] (so a turn is about as long as the move), scaled so that `FULL_SPEED`
//! screen pixels a second (divided by `mouse_speed`, 1 by default) is a full push, and lifted
//! past a dead zone of `mouse_dead` (0.25 by default, about where titles start reading a right
//! stick) so the smallest move turns the camera at all.
//!
//! Positions are the screen's own pixels: the reading thread asks as a per-monitor DPI aware one
//! ([`PerMonitor`]). Where larp could not say that it knows the scale (`lifecycle`), the system scales every position
//! by the display's scale (225% on a small screen of many pixels) and rounds it. The cursor's place after it is
//! put back in the middle is read back too and moves are measured from there, so a cursor that lands
//! a pixel off the middle is not taken for a move every poll (which would turn the camera forever).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ClipCursor, GetCursorPos, GetForegroundWindow, GetWindowInfo, GetWindowThreadProcessId, IsIconic, SetCursorPos,
    WINDOWINFO,
};

use crate::player::In;

use super::{A, B, DOWN, KeyState, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER, RIGHT_STICK, UP, VIEW, X, Y};

/// The switch.
pub(super) static ON: LazyLock<bool> = LazyLock::new(|| {
    let on = larp_core::config::active().mouse.unwrap_or(false);
    if on {
        let layout = &*LAYOUT;
        tracing::info!(
            speed = *SPEED,
            dead = *DEAD,
            keys = layout.len(),
            "input: keyboard and mouse play (mouse): the mouse turns the right stick, F6 lets it go or takes it"
        );
    }
    on
});

/// How long the mouse's speed is measured over: about one frame at 15 to 20 frames a second.
const WINDOW: Duration = Duration::from_millis(60);
/// Screen pixels a second that push the stick all the way, at speed 1.
const FULL_SPEED: f32 = 2500.0;
/// The key that lets the mouse go or takes it again.
const F6: u8 = 0x75;

static SPEED: LazyLock<f32> =
    LazyLock::new(|| larp_core::config::active().mouse_speed.filter(|v: &f32| *v > 0.0).unwrap_or(1.0));
static DEAD: LazyLock<f32> = LazyLock::new(|| {
    larp_core::config::active().mouse_dead.filter(|v: &f32| (0.0..0.9).contains(v)).unwrap_or(0.25)
});

/// The mouse is taken now: the window procedure hides the cursor over the window's inside.
static CAPTURED: AtomicBool = AtomicBool::new(false);
/// F6 let it go.
static FREED: AtomicBool = AtomicBool::new(false);
/// F6 held at the last poll.
static F6_HELD: AtomicBool = AtomicBool::new(false);

pub(crate) fn captured() -> bool {
    CAPTURED.load(Ordering::Relaxed)
}

/// Keyboard and mouse play is on (the window procedure then shows an arrow when the mouse is free).
pub(crate) fn on() -> bool {
    *ON
}

/// geneva (12 Dec 2026): what the title is given of the keyboard in keyboard and mouse play,
/// `keys_mode`. The title reads both the stand-in pad and the keyboard each frame, and its
/// prompts follow the device last pressed: with both (as before) a key pressed the layout's pad
/// button and the title's own key at once, so its prompts went between pad buttons and keys.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum KeysMode {
    /// The layout presses the pad and the title also reads every key (as before).
    Both,
    /// The layout presses the pad; the title reads no key while the mouse is taken: pad prompts.
    Pad,
    /// The title reads the keys and plays by its own keyboard controls; the pad has the mouse
    /// alone (its moves the right stick, its buttons what the layout gives them): key prompts.
    Native,
}

/// `keys_mode`: `pad`, `native`, else both.
pub(crate) static KEYS_MODE: LazyLock<KeysMode> = LazyLock::new(|| {
    let mode = match larp_core::config::active().keys_mode.as_deref() {
        Some("pad") => KeysMode::Pad,
        Some("native") => KeysMode::Native,
        _ => KeysMode::Both,
    };
    if *ON {
        tracing::info!(?mode, "input: what the title reads of the keyboard (keys_mode: both, pad, native)");
    }
    mode
});

/// Lets the mouse go and gives Sticky Keys back; for the title's end.
pub(crate) fn let_go() {
    if *ON {
        release(&mut TRACK.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    }
}

/// Sticky Keys' shortcut (Shift pressed five times) opens a system dialog that takes the focus,
/// and Shift is sprint, which is tapped. While the mouse is taken the shortcut is off for this
/// session only (not written to the user's settings), and put back as it was on release.
#[repr(C)]
struct StickyKeys {
    size: u32,
    flags: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    #[link_name = "SystemParametersInfoW"]
    fn system_parameters(action: u32, param: u32, data: *mut std::ffi::c_void, ini: u32) -> i32;
}

const SPI_GETSTICKYKEYS: u32 = 0x3A;
const SPI_SETSTICKYKEYS: u32 = 0x3B;
const SKF_HOTKEYACTIVE: u32 = 0x4;
/// The flags before we turned the shortcut off, while it is off.
static STICKY_WAS: Mutex<Option<u32>> = Mutex::new(None);

fn sticky_shortcut(off: bool) {
    let mut was = STICKY_WAS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut keys = StickyKeys { size: size_of::<StickyKeys>() as u32, flags: 0 };
    let data = (&raw mut keys).cast();
    // SAFETY: the structure the calls read and write, with its size set.
    unsafe {
        if off && was.is_none() {
            if system_parameters(SPI_GETSTICKYKEYS, keys.size, data, 0) != 0 && keys.flags & SKF_HOTKEYACTIVE != 0 {
                let old = keys.flags;
                keys.flags &= !SKF_HOTKEYACTIVE;
                if system_parameters(SPI_SETSTICKYKEYS, keys.size, data, 0) != 0 {
                    *was = Some(old);
                }
            }
        } else if !off && let Some(old) = was.take() {
            if system_parameters(SPI_GETSTICKYKEYS, keys.size, data, 0) != 0 {
                keys.flags = old;
                system_parameters(SPI_SETSTICKYKEYS, keys.size, data, 0);
            }
        }
    }
}

/// The wheel on the full map. The map zooms with the pad's triggers (right in, left out), which
/// shoot and aim in the world, so a notch only counts while no world is drawn
/// ([`larp_gpu::frame::flat`]). Each notch holds the trigger for [`NOTCH`].
#[derive(Default)]
struct Wheel {
    closer: bool,
    until: Option<Instant>,
}

const NOTCH: Duration = Duration::from_millis(120);
/// What a fast spin adds up to at most, so that the zoom stops soon after the wheel.
const SPIN: Duration = Duration::from_millis(480);
static WHEEL: Mutex<Wheel> = Mutex::new(Wheel { closer: false, until: None });

impl Wheel {
    /// `delta`: 120 a notch, up (away from the hand) positive.
    fn turn(&mut self, delta: i16, now: Instant) {
        if delta == 0 {
            return;
        }
        let closer = delta > 0;
        let from = self.until.filter(|&t| t > now && self.closer == closer).unwrap_or(now);
        let more = NOTCH.mul_f32(f32::from(delta).abs() / 120.0);
        *self = Wheel { closer, until: Some((from + more).min(now + SPIN)) };
    }

    fn press(&mut self, mut pad: PadState, flat: bool, now: Instant) -> PadState {
        if !flat || self.until.is_none_or(|t| t <= now) {
            self.until = None;
            return pad;
        }
        if self.closer {
            pad.right_trigger = 1.0;
        } else {
            pad.left_trigger = 1.0;
        }
        pad
    }
}

/// geneva (20 Dec 2026): the mouse's own counts (raw input), for `rico_pad`.
///
/// The cursor's position is not the mouse: Windows speeds it up with the hand's speed, stops it at the
/// window's edge (ours keeps it inside), and between two polls at 8 frames a second a quick turn runs
/// into that edge and is cut short. So with the cursor's moves a turn of the camera depended on how
/// fast the hand went and on the frame rate. The counts
/// come with `WM_INPUT` to the title's window, every one of them, whenever the window is in front.
static COUNTS_X: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static COUNTS_Y: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// A count has come: from then on the counts are used, not the cursor's moves.
static COUNTS_COME: AtomicBool = AtomicBool::new(false);

/// geneva (26 Dec 2026): the counts come to a window of ours on a thread that does nothing else, so that each report has
/// the time it came at (`rico::path`: the camera turns by the mouse's way between two even moments). The title looks into
/// its own window when it likes. `false`: Windows gave no such window or refused it the counts.
fn listen() -> bool {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RIDEV_INPUTSINK, RegisterRawInputDevices};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, WM_INPUT,
    };
    use std::ptr::{null, null_mut};
    let (say, heard) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new().name("mouse reports".to_owned()).spawn(move || {
        larp_tracy::thread_name("gameinput: mouse reports");
        // SAFETY: a window of a system class, for messages alone (never shown), owned by this thread.
        let window = unsafe {
            CreateWindowExW(0, windows_sys::w!("STATIC"), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null())
        };
        // Usage page 1, usage 2: the mouse. (A window that is never in front has to say that it wants them all the same;
        // what comes while the mouse is not taken is dropped, [`counts_in`].)
        let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RIDEV_INPUTSINK, hwndTarget: window };
        // SAFETY: one device record of the size given.
        let ok = !window.is_null()
            && unsafe { RegisterRawInputDevices(&mouse, 1, size_of::<RAWINPUTDEVICE>() as u32) } != 0;
        let _ = say.send(ok);
        if !ok {
            return;
        }
        // SAFETY: this thread; all-zero is a valid message; the loop of the window made above.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                if message.message == WM_INPUT {
                    counts_in(message.lParam);
                }
                DispatchMessageW(&message);
            }
        }
    });
    let ok = thread.is_ok() && heard.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
    if ok {
        tracing::info!("input: the mouse's own counts come to a thread of their own, each with its time (raw input)");
    }
    ok
}

/// Asks Windows for the mouse's counts: for [`listen`], or where that is not to be had at `window` (the title's, as it is
/// made).
pub(crate) fn counts_to(window: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::Input::{RAWINPUTDEVICE, RegisterRawInputDevices};
    static OWN: LazyLock<bool> = LazyLock::new(listen);
    if *OWN {
        return;
    }
    // Usage page 1, usage 2: the mouse. No flags: only while the window is in front, and the usual
    // mouse messages stay.
    let mouse = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: 0, hwndTarget: window };
    // SAFETY: one device record of the size given.
    let ok = unsafe { RegisterRawInputDevices(&mouse, 1, size_of::<RAWINPUTDEVICE>() as u32) } != 0;
    if ok {
        tracing::info!("input: the mouse's own counts are asked for (raw input)");
    } else {
        tracing::warn!("input: the mouse's own counts were refused (raw input); the cursor's moves stand in for them");
    }
}

/// A `WM_INPUT` message's `lparam`: a move of the mouse is added to the counts.
pub(crate) fn counts_in(lparam: isize) {
    use windows_sys::Win32::UI::Input::{GetRawInputData, RAWINPUT, RAWINPUTHEADER, RID_INPUT, RIM_TYPEMOUSE};
    // SAFETY: all-zero is a valid value of this plain structure.
    let mut input: RAWINPUT = unsafe { std::mem::zeroed() };
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: the message's handle, and a buffer of the size said; a mouse's record fits a RAWINPUT.
    let got = unsafe { GetRawInputData(lparam as _, RID_INPUT, (&raw mut input).cast(), &mut size, size_of::<RAWINPUTHEADER>() as u32) };
    if got == u32::MAX || input.header.dwType != RIM_TYPEMOUSE {
        return;
    }
    // SAFETY: the record is a mouse's (checked above).
    let mouse = unsafe { input.data.mouse };
    // Bit 0 of the flags: positions, as a tablet or a remote session gives, not moves.
    if mouse.usFlags & 1 != 0 {
        return;
    }
    COUNTS_COME.store(true, Ordering::Relaxed);
    if captured() {
        rico::turn::moved(Instant::now(), mouse.lLastX, mouse.lLastY);
        COUNTS_X.fetch_add(mouse.lLastX, Ordering::Relaxed);
        COUNTS_Y.fetch_add(mouse.lLastY, Ordering::Relaxed);
    }
}

/// The counts since the last call, if any ever came.
fn counts() -> Option<(i32, i32)> {
    let moved = (COUNTS_X.swap(0, Ordering::Relaxed), COUNTS_Y.swap(0, Ordering::Relaxed));
    COUNTS_COME.load(Ordering::Relaxed).then_some(moved)
}

/// Wheel turns not yet read by a poll, in the system's units (120 a notch), for `rico_pad`.
static NOTCHES: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// The wheel was turned over the title's window.
pub(crate) fn wheel(delta: i16) {
    if captured() {
        NOTCHES.fetch_add(i32::from(delta), Ordering::Relaxed);
    }
    if captured() && larp_gpu::frame::flat() {
        WHEEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner).turn(delta, Instant::now());
    }
}

/// The stand-in pad with the wheel's trigger held, on the map.
pub(super) fn zoomed(pad: PadState) -> PadState {
    let mut wheel = WHEEL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if wheel.until.is_none() {
        return pad;
    }
    wheel.press(pad, larp_gpu::frame::flat(), Instant::now())
}

/// What a press gives the stand-in pad.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Out {
    Button(u32),
    LeftTrigger,
    RightTrigger,
}

/// The layout when `keys` names no file: `key = button` a line, `;` or `#` starts a comment.
const DEFAULT_LAYOUT: &str = "\
mouse1 = rt       ; left button: shoot, drive forward
mouse2 = lt       ; right button: aim, brake and reverse
mouse3 = r3       ; middle button
lshift = a        ; sprint (tap)
space = x         ; jump
f = y             ; get in or out of a vehicle
r = b             ; reload, melee
q = rb            ; cover
tab = lb          ; weapon wheel (hold, choose with the mouse)
lctrl = l3        ; crouch, sneak
c = r3            ; look behind
e = right         ; d-pad right
up = up           ; d-pad up (phone)
down = down
left = left
right = right
v = view          ; camera view
esc = menu        ; pause
enter = a         ; menus: choose
backspace = b     ; menus: back
z = lt
x = rt
";

static LAYOUT: LazyLock<Vec<(u8, Out)>> = LazyLock::new(|| {
    let (text, from) = match larp_core::config::active().keys.as_deref().filter(|p| *p != std::path::Path::new("driving")) {
        Some(path) => match std::fs::read_to_string(&path) {
            Ok(text) => (text, path.to_string_lossy().into_owned()),
            Err(e) => {
                tracing::warn!("input: keys={} not read ({e}); the built-in layout is used", path.to_string_lossy());
                (DEFAULT_LAYOUT.to_owned(), "built in".to_owned())
            }
        },
        None => (DEFAULT_LAYOUT.to_owned(), "built in".to_owned()),
    };
    let mut layout = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split([';', '#']).next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let parsed = line.split_once('=').and_then(|(k, b)| Some((key(k.trim())?, button(b.trim())?)));
        match parsed {
            Some(entry) => layout.push(entry),
            None => tracing::warn!("input: layout ({from}) line {}: \"{line}\" not understood, left out", n + 1),
        }
    }
    tracing::info!("input: key layout ({from}): {} keys", layout.len());
    layout
});

/// A key's virtual key code, by name.
fn key(name: &str) -> Option<u8> {
    let name = name.to_ascii_lowercase();
    let named = match name.as_str() {
        "mouse1" => 0x01,
        "mouse2" => 0x02,
        "mouse3" => 0x04,
        "mouse4" => 0x05,
        "mouse5" => 0x06,
        "backspace" => 0x08,
        "tab" => 0x09,
        "enter" => 0x0D,
        "esc" | "escape" => 0x1B,
        "space" => 0x20,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "end" => 0x23,
        "home" => 0x24,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "insert" => 0x2D,
        "delete" => 0x2E,
        "lshift" => 0xA0,
        "rshift" => 0xA1,
        "lctrl" => 0xA2,
        "rctrl" => 0xA3,
        "lalt" => 0xA4,
        "ralt" => 0xA5,
        "capslock" => 0x14,
        // F2, F3, F5, F6, F7, F8, F11 and F12 are the layer's.
        "f1" => 0x70,
        "f4" => 0x73,
        "f9" => 0x78,
        "f10" => 0x79,
        _ => {
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => c.to_ascii_uppercase() as u8,
                _ => return None,
            }
        }
    };
    Some(named)
}

/// A pad button or trigger, by name.
fn button(name: &str) -> Option<Out> {
    Some(match name.to_ascii_lowercase().as_str() {
        "a" => Out::Button(A),
        "b" => Out::Button(B),
        "x" => Out::Button(X),
        "y" => Out::Button(Y),
        "lb" => Out::Button(LEFT_SHOULDER),
        "rb" => Out::Button(RIGHT_SHOULDER),
        "l3" => Out::Button(LEFT_STICK),
        "r3" => Out::Button(RIGHT_STICK),
        "up" => Out::Button(UP),
        "down" => Out::Button(DOWN),
        "left" => Out::Button(LEFT),
        "right" => Out::Button(RIGHT),
        "menu" | "start" => Out::Button(MENU),
        "view" | "back" => Out::Button(VIEW),
        "lt" => Out::LeftTrigger,
        "rt" => Out::RightTrigger,
        _ => return None,
    })
}

/// The mouse this poll.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Mouse {
    right_x: f32,
    right_y: f32,
    /// Mouse buttons held (virtual keys 1, 2, 4, 5, 6), only while taken.
    buttons: Vec<u8>,
    /// The cursor's move since the last poll: pixels right, pixels down (`rico_pad`).
    raw: (i32, i32),
    /// Wheel notches since the last poll, up positive (`rico_pad`).
    wheel: i32,
    /// The window's width and height in pixels (`rico_pad`: the weapon wheel's pointer).
    window: (f32, f32),
}

impl Mouse {
    pub(super) fn button(&self, virtual_key: u8) -> bool {
        self.buttons.contains(&virtual_key)
    }

    pub(super) fn raw(&self) -> (i32, i32) {
        self.raw
    }

    pub(super) fn wheel(&self) -> i32 {
        self.wheel
    }

    pub(super) fn window(&self) -> (f32, f32) {
        self.window
    }

    /// The mouse speed of the settings (`mouse_speed`), 1 by default.
    pub(super) fn speed(&self) -> f32 {
        *SPEED
    }
}

#[derive(Default)]
struct Track {
    /// Moves since [`WINDOW`] ago: when, pixels right, pixels down.
    moves: VecDeque<(Instant, i32, i32)>,
    /// The cursor is kept in the window by us.
    clipped: bool,
    /// Where the cursor was read back after it was last put in the middle: moves count from here.
    home: (i32, i32),
}

/// This thread asks as a per-monitor DPI aware one while the value lives, then as before.
struct PerMonitor(isize);

#[link(name = "user32")]
unsafe extern "system" {
    fn SetThreadDpiAwarenessContext(context: isize) -> isize;
}

impl PerMonitor {
    fn new() -> PerMonitor {
        /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
        const PER_MONITOR: isize = -4;
        // SAFETY: a plain call; it fails (0) on a system without per-monitor V2, which keeps the
        // scaled positions (the read back below still keeps the camera from drifting).
        PerMonitor(unsafe { SetThreadDpiAwarenessContext(PER_MONITOR) })
    }
}

impl Drop for PerMonitor {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: the context the call above replaced.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// Where the cursor is, if the system says.
fn cursor() -> Option<(i32, i32)> {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: room for the point.
    (unsafe { GetCursorPos(&mut p) } != 0).then_some((p.x, p.y))
}

/// Lets the mouse go if we hold it.
fn release(track: &mut Track) {
    if track.clipped {
        // SAFETY: a null rectangle frees the cursor.
        unsafe { ClipCursor(std::ptr::null()) };
        track.clipped = false;
        track.moves.clear();
        CAPTURED.store(false, Ordering::Relaxed);
        sticky_shortcut(false);
    }
}

/// A mouse button is held (a window drag or a click that is still going on).
fn a_button_held() -> bool {
    // SAFETY: plain queries.
    [0x01, 0x02, 0x04].into_iter().any(|vk| unsafe { GetAsyncKeyState(vk) } < 0)
}

static TRACK: LazyLock<Mutex<Track>> = LazyLock::new(Default::default);

/// Takes F6 out of `keys` (a press toggles the mouse's capture).
pub(super) fn f6(mut keys: Vec<KeyState>) -> Vec<KeyState> {
    if !*ON {
        return keys;
    }
    let held = keys.iter().any(|k| k.virtual_key == F6);
    if F6_HELD.swap(held, Ordering::Relaxed) != held && held {
        let freed = !FREED.fetch_xor(true, Ordering::Relaxed);
        tracing::info!("input: F6: the mouse is {}", if freed { "let go" } else { "taken" });
    }
    keys.retain(|k| k.virtual_key != F6);
    keys
}

/// The inside of the foreground window, on the screen, when the window is ours and not minimized.
fn our_window() -> Option<RECT> {
    // SAFETY: plain queries; a null window gives process 0 and a failed info.
    unsafe {
        let window = GetForegroundWindow();
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        if window.is_null() || process != GetCurrentProcessId() || IsIconic(window) != 0 {
            return None;
        }
        let mut info = WINDOWINFO { cbSize: size_of::<WINDOWINFO>() as u32, ..std::mem::zeroed() };
        if GetWindowInfo(window, &mut info) == 0 {
            return None;
        }
        let r = info.rcClient;
        (r.right - r.left >= 16 && r.bottom - r.top >= 16).then_some(r)
    }
}

/// The mouse while it points: its buttons, those of a click over `r` (a click elsewhere is not the
/// title's, now that the cursor can leave it).
fn pointing(r: &RECT) -> Mouse {
    let over = cursor().is_some_and(|(x, y)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
    let buttons = [0x01_u8, 0x02, 0x04, 0x05, 0x06]
        .into_iter()
        // SAFETY: plain query.
        .filter(|&vk| over && (unsafe { GetAsyncKeyState(i32::from(vk)) } < 0 || super::taps::recent(vk)))
        .collect();
    // (Without what is black beside the picture.)
    let [left, top, right, bottom] = larp_gpu::picture_in_the_window();
    let window = ((r.right - r.left) as f32 * (right - left), (r.bottom - r.top) as f32 * (bottom - top));
    Mouse { buttons, window, ..Mouse::default() }
}

/// Reads the mouse once a poll. `wanted`: the title's world runs and the layer's menu is shut.
pub(super) fn read(wanted: bool) -> Mouse {
    if !*ON {
        return Mouse::default();
    }
    let mut track = TRACK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !wanted || FREED.load(Ordering::Relaxed) {
        super::menumouse::refresh(false);
        release(&mut track);
        return Mouse::default();
    }
    // Positions in the screen's pixels from here to the end of the poll's mouse work.
    let _pixels = PerMonitor::new();
    let Some(r) = our_window() else {
        super::menumouse::refresh(false);
        release(&mut track);
        return Mouse::default();
    };
    // geneva (24 Dec 2026): on the title's menus and map the cursor is free and points (`menumouse`,
    // adapted from Darner's, GPL-3.0-or-later): no moves, only the buttons pressed over the picture.
    if super::menumouse::refresh(true) != super::menumouse::Mode::None {
        release(&mut track);
        return pointing(&r);
    }
    // Not taken in the middle of a click or a window drag: the window's own frame would get it.
    if !track.clipped && a_button_held() {
        return Mouse::default();
    }
    let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let now = Instant::now();
    // Every poll: the system frees the cursor on some window changes of its own.
    // SAFETY: a valid rectangle.
    unsafe { ClipCursor(&r) };
    let middle = || {
        // SAFETY: a plain call; the cursor stays inside the rectangle above.
        unsafe { SetCursorPos(cx, cy) };
        cursor().unwrap_or((cx, cy))
    };
    if !track.clipped {
        track.clipped = true;
        track.moves.clear();
        CAPTURED.store(true, Ordering::Relaxed);
        sticky_shortcut(true);
        track.home = middle();
        // Counts from before the mouse was taken are not a turn.
        let _ = counts();
        return Mouse::default();
    }
    let mut raw = (0, 0);
    if let Some((x, y)) = cursor() {
        let (dx, dy) = (x - track.home.0, y - track.home.1);
        if dx != 0 || dy != 0 {
            raw = (dx, dy);
            track.moves.push_back((now, dx, dy));
            track.home = middle();
        }
    }
    while track.moves.front().is_some_and(|(at, ..)| now.duration_since(*at) > WINDOW) {
        track.moves.pop_front();
    }
    let (sx, sy) = track.moves.iter().fold((0, 0), |(x, y), (_, dx, dy)| (x + dx, y + dy));
    let full = FULL_SPEED / *SPEED;
    let buttons = [0x01_u8, 0x02, 0x04, 0x05, 0x06]
        .into_iter()
        // SAFETY: plain query. (Or clicked a moment ago and let go since: `taps`.)
        .filter(|&vk| unsafe { GetAsyncKeyState(i32::from(vk)) } < 0 || super::taps::recent(vk))
        .collect();
    let (x, y) = stick(sx, sy, full, *DEAD);
    // Screen down is the stick's down; the stick's up is positive.
    // The mouse's own counts where Windows gives them; the cursor's move otherwise.
    let raw = counts().unwrap_or(raw);
    let window = ((r.right - r.left) as f32, (r.bottom - r.top) as f32);
    Mouse { right_x: x, right_y: -y, buttons, raw, wheel: NOTCHES.swap(0, Ordering::Relaxed) / 120, window }
}

/// The stick for a move of (`dx`, `dy`) pixels over the last [`WINDOW`]: none for none; else the
/// move's direction, its length past the dead zone `dead` and rising with the speed to a full push
/// at `full` pixels a second. The length is lifted, not each axis, so a slanted move keeps its slant.
fn stick(dx: i32, dy: i32, full: f32, dead: f32) -> (f32, f32) {
    let (fx, fy) = (dx as f32, dy as f32);
    let length = fx.hypot(fy);
    if length == 0.0 {
        return (0.0, 0.0);
    }
    let m = (length / WINDOW.as_secs_f32() / full).min(1.0);
    let lifted = (dead + (1.0 - dead) * m).min(1.0);
    (fx / length * lifted, fy / length * lifted)
}

/// geneva (12 Dec 2026): `keys = driving`: the usual PC keys of driving games onto the title's pad layout (its
/// default Xbox controls: on foot A jump, B crouch, X melee, Y interact / enter, RB cover, LB
/// weapons, LT aim, RT shoot, left stick click run, right stick click look behind, View map;
/// in a vehicle RT accelerate, LT brake / reverse, A handbrake, B headlights, RB shoot, Y exit,
/// left stick click horn, D-pad left radio / indicate). Keys that mean one thing on foot and
/// another driving (W, S, the left button, Q, E) follow a vehicle mode: F (enter / exit) flips
/// it, the key left of 1 (` ~) flips it alone when it is wrong (F pressed with no vehicle near).
static DRIVING: LazyLock<bool> = LazyLock::new(|| {
    let on = larp_core::config::active().keys.as_deref() == Some(std::path::Path::new("driving"));
    if on {
        tracing::info!("input: driving keys (keys = driving): F enters and leaves vehicles and flips the driving keys, ` flips them alone");
    }
    on
});

/// [`DRIVING`]: driving keys on, and the toggles' last state (F, Caps Lock) for their presses.
static VEHICLE: AtomicBool = AtomicBool::new(false);
static TOGGLES_HELD: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// What the player is in ([`crate::player::now`]) once two polls in a row say the same; a change is said
/// in the log.
fn now_in() -> Option<In> {
    #[cfg(test)]
    if let Some(given) = *tests::GIVEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return given;
    }
    static LAST: Mutex<[Option<In>; 2]> = Mutex::new([None; 2]);
    let found = crate::player::now();
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if last[0] == found && last[1] != found {
        tracing::info!(before = ?last[1], now = ?found, "player: in (read from the title)");
        last[1] = found;
    }
    last[0] = found;
    last[1]
}

/// [`DRIVING`]'s stand-in pad.
fn pad_driving(keys: &[KeyState], mouse: &Mouse) -> PadState {
    pad_driving_at(keys, mouse, larp_gpu::frame::flat())
}

/// [`pad_driving`], `flat`: no world is drawn (the full map, a menu).
fn pad_driving_at(keys: &[KeyState], mouse: &Mouse, flat: bool) -> PadState {
    let down = |vk: u8| keys.iter().any(|k| k.virtual_key == vk) || mouse.buttons.contains(&vk);
    let on = |vk: u8| if down(vk) { 1.0 } else { 0.0 };
    // F and the key left of 1 (` ~) pressed since the last poll flip the driving keys (Caps Lock
    // has a use of its own, so not that).
    let held = u8::from(down(b'F')) | u8::from(down(0xC0)) << 1;
    let was = TOGGLES_HELD.swap(held, Ordering::Relaxed);
    if held & !was != 0 {
        let now = !VEHICLE.load(Ordering::Relaxed);
        VEHICLE.store(now, Ordering::Relaxed);
        tracing::debug!(driving = now, "input: driving keys: vehicle mode flipped");
    }
    // geneva (13 Dec 2026): what the player is in, as the title has it; the keys above count only while
    // that is not known. (They left the driving keys on for a player on foot: W and S did nothing.)
    let inside = now_in();
    if let Some(inside) = inside {
        VEHICLE.store(inside != In::OnFoot, Ordering::Relaxed);
    }
    // On the full map and in the menus (no world drawn) the keys are the on-foot ones whatever the
    // player sits in: W, A, S and D are the stick that moves the map's cursor, not the pedals.
    let driving = VEHICLE.load(Ordering::Relaxed) && !flat;
    let flying = !flat && matches!(inside, Some(In::Vehicle(class)) if crate::player::flies(class));
    let mut pad = PadState::default();
    let mut buttons = 0u32;
    let mut press = |vk: u8, bit: u32| {
        if down(vk) {
            buttons |= bit;
        }
    };
    // Both: menus, the camera, phone and map.
    press(0x0D, A); // Enter: choose
    press(0x08, B); // Backspace: back
    press(0x1B, MENU); // Esc: pause
    press(b'P', MENU);
    press(b'M', VIEW); // map
    press(b'Z', DOWN); // objective and minimap
    if !flying {
        press(0x26, UP); // arrows: the D-pad (up: the phone)
        press(0x28, DOWN);
        press(0x25, LEFT);
        press(0x27, RIGHT);
    }
    press(b'C', RIGHT_STICK); // look behind
    press(0x04, RIGHT_STICK); // middle button: zoom / look behind
    press(0x09, LEFT_SHOULDER); // Tab: weapons
    press(0x20, A); // Space: jump / handbrake
    press(b'F', Y); // F: enter / exit
    press(0xA0, LEFT_STICK); // Left Shift: run / sprint (driving: nitrous)
    press(0x10, LEFT_STICK);
    if flying {
        // W and S the throttle, A and D the rudder, the number pad tilts (8 nose down, 5
        // up, 4 and 6 roll); the arrows do the same, for a keyboard without one.
        pad.right_trigger = on(b'W');
        pad.left_trigger = on(b'S');
        press(b'A', LEFT_SHOULDER);
        press(b'D', RIGHT_SHOULDER);
        let either = |a: u8, b: u8| f32::max(on(a), on(b));
        pad.left_x = either(0x66, 0x27) - either(0x64, 0x25);
        pad.left_y = either(0x68, 0x26) - either(0x65, 0x28);
        press(b'G', LEFT_STICK); // landing gear
        press(0x01, A); // fire
    } else if driving {
        if down(b'W') {
            pad.right_trigger = 1.0;
        }
        // (the right button would aim; the title's vehicle layout has no aim
        // of its own, so it does nothing here, where its left trigger is the brake)
        if down(b'S') {
            pad.left_trigger = 1.0;
        }
        pad.left_x = on(b'D') - on(b'A');
        press(0x01, RIGHT_SHOULDER); // left button: shoot from the vehicle
        press(b'E', LEFT_STICK); // horn
        press(b'H', B); // headlights
        press(0xA2, B); // Left Ctrl: duck (hold)
        press(b'Q', LEFT); // radio / indicate left
    } else {
        pad.left_x = on(b'D') - on(b'A');
        pad.left_y = on(b'W') - on(b'S');
        // The left button attacks, as on PC: it shoots, and without the right button held (aiming)
        // it also strikes, the title's X, which asks for a button of its own when unarmed.
        if down(0x01) {
            pad.right_trigger = 1.0;
            if !down(0x02) {
                press(0x01, X);
            }
        }
        if down(0x02) {
            pad.left_trigger = 1.0; // aim
        }
        press(0xA2, B); // Left Ctrl: crouch
        press(b'E', Y); // interact
        press(b'Q', RIGHT_SHOULDER); // cover
        press(b'G', RIGHT_SHOULDER); // throw (hold)
        press(b'R', X); // melee
    }
    pad.buttons = buttons;
    let (kx, ky) = (on(b'L') - on(b'J'), on(b'I') - on(b'K'));
    pad.right_x = if kx != 0.0 { kx } else { mouse.right_x };
    pad.right_y = if ky != 0.0 { ky } else { mouse.right_y };
    pad
}

/// The stand-in pad of keyboard and mouse play.
pub(super) fn pad(keys: &[KeyState], mouse: &Mouse) -> PadState {
    if *DRIVING {
        return pad_driving(keys, mouse);
    }
    let down = |vk: u8| keys.iter().any(|k| k.virtual_key == vk) || mouse.buttons.contains(&vk);
    let on = |vk: u8| if down(vk) { 1.0 } else { 0.0 };
    let mut pad = PadState::default();
    for &(vk, out) in LAYOUT.iter() {
        if down(vk) {
            match out {
                Out::Button(bit) => pad.buttons |= bit,
                Out::LeftTrigger => pad.left_trigger = 1.0,
                Out::RightTrigger => pad.right_trigger = 1.0,
            }
        }
    }
    pad.left_x = on(b'D') - on(b'A');
    pad.left_y = on(b'W') - on(b'S');
    let (kx, ky) = (on(b'L') - on(b'J'), on(b'I') - on(b'K'));
    pad.right_x = if kx != 0.0 { kx } else { mouse.right_x };
    pad.right_y = if ky != 0.0 { ky } else { mouse.right_y };
    pad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_layout_reads_whole() {
        let lines = DEFAULT_LAYOUT.lines().filter(|l| !l.split(';').next().unwrap().trim().is_empty()).count();
        let parsed = DEFAULT_LAYOUT
            .lines()
            .filter_map(|l| {
                let l = l.split(';').next()?.trim();
                let (k, b) = l.split_once('=')?;
                Some((key(k.trim())?, button(b.trim())?))
            })
            .count();
        assert_eq!(lines, parsed);
    }

    #[test]
    fn the_wheel_zooms_the_map_and_never_shoots() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let triggers = |w: &mut Wheel, flat, at| {
            let p = w.press(PadState::default(), flat, at);
            (p.left_trigger, p.right_trigger)
        };
        let mut w = Wheel::default();
        assert_eq!(triggers(&mut w, true, t), (0.0, 0.0));
        w.turn(120, t);
        assert_eq!(triggers(&mut w, true, t + ms(100)), (0.0, 1.0));
        assert_eq!(triggers(&mut w, true, t + ms(130)), (0.0, 0.0));
        // The other way at once, and no more than the bound for a fast spin.
        w.turn(120, t);
        for _ in 0..20 {
            w.turn(-120, t);
        }
        assert_eq!(triggers(&mut w, true, t + ms(470)), (1.0, 0.0));
        assert_eq!(triggers(&mut w, true, t + ms(490)), (0.0, 0.0));
        // The map closes while the wheel still counts: nothing is pressed, also not later.
        w.turn(120, t);
        assert_eq!(triggers(&mut w, false, t + ms(10)), (0.0, 0.0));
        assert_eq!(triggers(&mut w, true, t + ms(20)), (0.0, 0.0));
    }

    #[test]
    fn the_stick() {
        let x = |dx| stick(dx, 0, 2500.0, 0.25).0;
        assert_eq!(stick(0, 0, 2500.0, 0.25), (0.0, 0.0));
        // One pixel in 60 ms: just past the dead zone, either way.
        assert!((x(1) - 0.255).abs() < 0.001);
        assert!((x(-1) + 0.255).abs() < 0.001);
        // 150 pixels in 60 ms is 2500 a second: a full push; more stays full.
        assert_eq!(x(150), 1.0);
        assert_eq!(x(-4000), -1.0);
        // Half the full speed: half way past the dead zone.
        assert!((x(75) - 0.625).abs() < 0.001);
        // A slanted move keeps its slant: 3 right, 4 down is 5 long.
        let (sx, sy) = stick(3, 4, 2500.0, 0.25);
        assert!((sx / sy - 0.75).abs() < 0.001);
        assert!((sx.hypot(sy) - (0.25 + 0.75 * (5.0 / 0.06 / 2500.0))).abs() < 0.001);
    }

    #[test]
    fn names() {
        assert_eq!(key("W"), Some(b'W'));
        assert_eq!(key("lshift"), Some(0xA0));
        assert_eq!(key("mouse2"), Some(0x02));
        assert_eq!(key("f9"), Some(0x78));
        assert_eq!(key("f11"), None);
        assert_eq!(button("RT"), Some(Out::RightTrigger));
        assert_eq!(button("r3"), Some(Out::Button(RIGHT_STICK)));
        assert_eq!(button("nope"), None);
    }

    #[test]
    fn a_pad_from_keys_and_mouse() {
        let keys = [KeyState { virtual_key: b'W', ..Default::default() }, KeyState { virtual_key: 0x20, ..Default::default() }];
        let mouse = Mouse { right_x: 0.5, right_y: -0.3, buttons: vec![0x01], ..Default::default() };
        let p = pad(&keys, &mouse);
        assert_eq!(p.left_y, 1.0);
        assert_eq!(p.right_trigger, 1.0);
        assert_eq!(p.buttons & X, X);
        assert_eq!((p.right_x, p.right_y), (0.5, -0.3));
    }

    /// What the tests say the player is in: nothing (the title is asked), or an answer.
    pub(super) static GIVEN: Mutex<Option<Option<In>>> = Mutex::new(None);
    /// One at a time: they share [`VEHICLE`] and [`GIVEN`].
    static TURN: Mutex<()> = Mutex::new(());

    fn in_a(inside: Option<In>) {
        *GIVEN.lock().unwrap() = Some(inside);
    }

    fn keys(held: &[u8]) -> PadState {
        let held: Vec<KeyState> = held.iter().map(|&k| KeyState { virtual_key: k, ..Default::default() }).collect();
        pad_driving(&held, &Mouse::default())
    }

    #[test]
    fn on_the_map_the_keys_move_the_cursor_whatever_the_player_sits_in() {
        let _turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = |held: &[u8], flat| {
            let held: Vec<KeyState> = held.iter().map(|&k| KeyState { virtual_key: k, ..Default::default() }).collect();
            pad_driving_at(&held, &Mouse::default(), flat)
        };
        // In a car, in the world: W is the accelerator, S the brake.
        in_a(Some(In::Vehicle(0)));
        let p = at(&[b'W'], false);
        assert_eq!((p.right_trigger, p.left_y), (1.0, 0.0));
        // The same car with the full map open: W, A, S and D are the stick, and no pedal is pressed.
        let p = at(&[b'W', b'D'], true);
        assert_eq!((p.left_y, p.left_x, p.right_trigger, p.left_trigger), (1.0, 1.0, 0.0, 0.0));
        let p = at(&[b'S', b'A'], true);
        assert_eq!((p.left_y, p.left_x, p.right_trigger, p.left_trigger), (-1.0, -1.0, 0.0, 0.0));
        // In a plane too: on the map W is not the throttle and A not the rudder.
        in_a(Some(In::Vehicle(1)));
        let p = at(&[b'W', b'A'], true);
        assert_eq!((p.left_y, p.left_x, p.right_trigger, p.buttons & LEFT_SHOULDER), (1.0, -1.0, 0.0, 0));
        // Back in the world the car's keys are the car's again.
        in_a(Some(In::Vehicle(0)));
        assert_eq!(at(&[b'S'], false).left_trigger, 1.0);
        *GIVEN.lock().unwrap() = None;
        VEHICLE.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_keys_follow_what_the_player_is_in() {
        let _turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // The fault of 12 Dec: driving keys left on, the player on foot.
        VEHICLE.store(true, Ordering::Relaxed);
        in_a(Some(In::OnFoot));
        let p = keys(&[b'W']);
        assert_eq!((p.left_y, p.right_trigger), (1.0, 0.0));
        // F on foot changes nothing by itself.
        keys(&[b'F']);
        assert_eq!(keys(&[b'W']).left_y, 1.0);
        for class in [0, 9] {
            in_a(Some(In::Vehicle(class)));
            let p = keys(&[b'W', b'A', 0x26]);
            assert_eq!((p.right_trigger, p.left_x, p.left_y, p.buttons & UP), (1.0, -1.0, 0.0, UP), "{class}");
        }
        for class in [1, 5] {
            in_a(Some(In::Vehicle(class)));
            let p = keys(&[b'W', b'A', 0x26, 0x27]);
            assert_eq!((p.right_trigger, p.left_x, p.left_y), (1.0, 1.0, 1.0), "{class}");
            assert_eq!(p.buttons & (LEFT_SHOULDER | UP | RIGHT), LEFT_SHOULDER, "{class}");
            assert_eq!(keys(&[0x65]).left_y, -1.0);
        }
        // Not known: the last answer stands until F or the key left of 1.
        in_a(None);
        assert_eq!(keys(&[b'W']).right_trigger, 1.0);
        keys(&[0xC0]);
        assert_eq!(keys(&[b'W']).left_y, 1.0);
        *GIVEN.lock().unwrap() = None;
        VEHICLE.store(false, Ordering::Relaxed);
    }

    #[test]
    fn the_left_button_attacks_as_on_pc() {
        let _turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let click = |buttons: &[u8]| pad_driving(&[], &Mouse { buttons: buttons.to_vec(), ..Default::default() });
        let strike = click(&[0x01]);
        assert_eq!((strike.buttons & X, strike.right_trigger, strike.left_trigger), (X, 1.0, 0.0));
        let aimed = click(&[0x01, 0x02]);
        assert_eq!((aimed.buttons & X, aimed.right_trigger, aimed.left_trigger), (0, 1.0, 1.0));
        VEHICLE.store(true, Ordering::Relaxed);
        let driving = click(&[0x01]);
        VEHICLE.store(false, Ordering::Relaxed);
        assert_eq!((driving.buttons & (X | RIGHT_SHOULDER), driving.right_trigger), (RIGHT_SHOULDER, 0.0));
    }
}

#[cfg(test)]
#[path = "mouse_baseline.rs"]
mod baseline;
