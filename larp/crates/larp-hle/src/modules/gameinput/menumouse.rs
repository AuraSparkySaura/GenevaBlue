//! geneva (24 Dec 2026): the mouse's cursor on the title's menus and map, with `rico = 1`
//! (`menu_mouse = 1`): the system cursor shows, the item under it is selected, and on the map
//! the map's cursor follows it, a drag pans, the wheel zooms about it and a click (no drag) sets a
//! waypoint. Adapted from Darner's `gameinput/menumouse.rs` (GPL-3.0-or-later), by way of the sister project.
//!
//! What differs from there: which screen this is comes from RICO ([`keys_of::IN_MENU`] and the rest); a
//! click stays RICO's own key (left click accepts and right click cancels there already), so only the
//! map's left button is held back until it is known not to be a drag; the pad is not pressed.
//!
//! The window's thread feeds it ([`window_message`]), the poll asks it for the mode ([`refresh`]) and for
//! the keys ([`buttons`], [`wheel_key`]), and the title's map and menu threads take the cursor, the drag
//! and the zoom (`menuhooks`). With the hooks not in, the mode stays [`Mode::None`] and nothing changes.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use rico::keyboard_events as keys_of;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// What the mouse is for now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    /// The world, a wheel, a minigame, or no hooks: not the cursor's.
    #[default]
    None,
    Menu,
    Map,
}

/// What is on the screen, as RICO reads it from the title.
#[derive(Clone, Copy, Debug, Default)]
struct Screen {
    menu: bool,
    map: bool,
    wheel: bool,
    minigame: bool,
    /// A shop's preview: the mouse turns what is shown.
    preview: bool,
    /// A menu the player walks in: the mouse turns the camera.
    free_move: bool,
    /// The layer's or RICO's own menu is open.
    overlay: bool,
}

fn mode_for(s: Screen) -> Mode {
    if !s.menu || s.wheel || s.minigame || s.preview || s.free_move || s.overlay {
        Mode::None
    } else if s.map {
        Mode::Map
    } else {
        Mode::Menu
    }
}

/// How long a screen must read as a menu before the mouse is let go: a single odd reading in play must
/// not free the cursor (with a button held it would not be taken again until the button is let go).
const SETTLE: Duration = Duration::from_millis(150);

/// The mode to be in: leaving, and menu to map, at once; from the world only after [`SETTLE`].
fn settle(current: Mode, seen: Mode, since: &mut Option<Instant>, now: Instant) -> Mode {
    if seen == Mode::None || current != Mode::None {
        *since = None;
        return seen;
    }
    if now.duration_since(*since.get_or_insert(now)) >= SETTLE { seen } else { Mode::None }
}

/// Drag past this (squared pixels) before the map pans.
const DRAG_THRESHOLD_SQ: i32 = 16;
/// How long the map's click holds its key.
const CLICK_US: u64 = 80_000;
/// A wheel notch on a menu: pressed this long, then let go this long. (The gap is longer than the sister
/// project's 40 ms, so that two notches stay two presses at 20 frames a second.)
const WHEEL_PULSE_US: u64 = 70_000;
const WHEEL_GAP_US: u64 = 70_000;
/// Notches waiting at most, either way.
const WHEEL_MOST: i32 = 16;

/// One drag step since the map last took one: where the cursor was and is (normalized to the client
/// area), and by how many pixels it moved.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct DragStep {
    pub(super) prev_norm: [f32; 2],
    pub(super) cur_norm: [f32; 2],
    pub(super) dx_px: i32,
    pub(super) dy_px: i32,
}

/// The left button on the map.
#[derive(Clone, Copy, Debug, Default)]
struct Held {
    down: bool,
    origin: (i32, i32),
    last: (i32, i32),
    origin_norm: [f32; 2],
    last_norm: [f32; 2],
    dragged: bool,
}

impl Held {
    fn press(&mut self, at: (i32, i32), norm: [f32; 2]) {
        *self = Held { down: true, origin: at, last: at, origin_norm: norm, last_norm: norm, dragged: false };
    }

    /// The pixels moved and the step's start, `None` short of a drag.
    fn moved(&mut self, at: (i32, i32), norm: [f32; 2]) -> Option<((i32, i32), [f32; 2])> {
        if !self.down {
            return None;
        }
        let from = if self.dragged {
            (self.last, self.last_norm)
        } else {
            let (dx, dy) = (at.0 - self.origin.0, at.1 - self.origin.1);
            if dx * dx + dy * dy < DRAG_THRESHOLD_SQ {
                return None;
            }
            self.dragged = true;
            (self.origin, self.origin_norm)
        };
        self.last = at;
        self.last_norm = norm;
        Some(((at.0 - from.0.0, at.1 - from.0.1), from.1))
    }
}

/// The wheel on a menu: one press a notch, a gap between.
#[derive(Clone, Copy, Debug, Default)]
struct WheelQueue {
    steps: i32,
    rest: i32,
    /// The press under way: up or down, and since when.
    now: Option<(bool, u64)>,
    free_at: u64,
}

impl WheelQueue {
    /// `delta` in the system's units, 120 a notch, up positive.
    fn scroll(&mut self, delta: i32) {
        self.rest += delta;
        let notches = self.rest / 120;
        self.rest %= 120;
        self.steps = (self.steps + notches).clamp(-WHEEL_MOST, WHEEL_MOST);
    }

    /// The press at `now` (microseconds): up, down, or none.
    fn poll(&mut self, now: u64) -> Option<bool> {
        if let Some((_, since)) = self.now
            && now.saturating_sub(since) >= WHEEL_PULSE_US
        {
            self.now = None;
            self.free_at = now + WHEEL_GAP_US;
        }
        if self.now.is_none() && self.steps != 0 && now >= self.free_at {
            let up = self.steps > 0;
            self.steps -= self.steps.signum();
            self.now = Some((up, now));
        }
        self.now.map(|(up, _)| up)
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Ui {
    left: Held,
    /// The map was clicked: its key is still to be pressed.
    clicked: bool,
    click_until: u64,
    /// The left button was the map's drag or click: it is no key until let go.
    swallow: bool,
    wheel: WheelQueue,
}

impl Ui {
    /// The mouse's buttons (bit 0 left) as the title is to have them.
    fn buttons(&mut self, mode: Mode, mut buttons: u8, now: u64) -> u8 {
        let left = buttons & 1 != 0;
        if mode == Mode::Map {
            self.swallow = left;
            buttons &= !1;
            if std::mem::take(&mut self.clicked) {
                self.click_until = now + CLICK_US;
            }
            if now < self.click_until {
                buttons |= 1;
            }
        } else {
            self.swallow &= left;
            if self.swallow {
                buttons &= !1;
            }
        }
        buttons
    }

    /// A new mode starts clean; a button held back stays held back.
    fn restart(&mut self) {
        *self = Ui { swallow: self.swallow, ..Ui::default() };
    }
}

static HOOKED: AtomicBool = AtomicBool::new(false);
static MODE: AtomicU8 = AtomicU8::new(0);
static CURSOR_X: AtomicU32 = AtomicU32::new(0x3f00_0000);
static CURSOR_Y: AtomicU32 = AtomicU32::new(0x3f00_0000);
static HOVER_SEQ: AtomicU64 = AtomicU64::new(0);
static HOVER_TAKEN: AtomicU64 = AtomicU64::new(0);
static MAP_CURSOR_ACTIVE: AtomicBool = AtomicBool::new(false);
static ZOOM_WHEEL: AtomicI32 = AtomicI32::new(0);
static DRAG: Mutex<Option<DragStep>> = Mutex::new(None);
static UI: Mutex<Option<Ui>> = Mutex::new(None);
static SINCE: Mutex<Option<Instant>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn with_ui<R>(f: impl FnOnce(&mut Ui) -> R) -> R {
    f(lock(&UI).get_or_insert_with(Ui::default))
}

/// Puts the title's hooks in (`menuhooks`), or says once why not.
///
/// # Safety
/// `base` is the mapped title image of the retail build RICO's places are for, and no title thread runs.
pub unsafe fn install(base: usize) -> bool {
    // SAFETY: the caller's promise.
    match unsafe { super::menuhooks::install(base) } {
        Ok(()) => {
            HOOKED.store(true, Ordering::Release);
            true
        }
        Err(why) => {
            tracing::warn!("menu mouse: off, {why}");
            false
        }
    }
}

pub(super) fn mode() -> Mode {
    match MODE.load(Ordering::Acquire) {
        1 => Mode::Menu,
        2 => Mode::Map,
        _ => Mode::None,
    }
}

fn set_mode(mode: Mode) {
    let was = self::mode();
    if was == mode {
        return;
    }
    MODE.store(mode as u8, Ordering::Release);
    with_ui(Ui::restart);
    ZOOM_WHEEL.store(0, Ordering::Relaxed);
    *lock(&DRAG) = None;
    if mode != Mode::Map {
        set_map_cursor_active(false);
    }
    // A menu just shown: its item is selected only once the mouse moves.
    HOVER_TAKEN.store(HOVER_SEQ.load(Ordering::Acquire), Ordering::Release);
}

/// The mode for this poll; `wanted`: the mouse would be taken now.
pub(super) fn refresh(wanted: bool) -> Mode {
    let seen = if wanted && HOOKED.load(Ordering::Acquire) && super::rico_pad::on() {
        mode_for(Screen {
            menu: keys_of::IN_MENU.load(Ordering::Relaxed),
            map: keys_of::IN_MAP.load(Ordering::Relaxed),
            wheel: keys_of::IN_WHEEL.load(Ordering::Relaxed),
            minigame: keys_of::IN_MINIGAME.load(Ordering::Relaxed),
            preview: keys_of::IN_SHOP_PREVIEW.load(Ordering::Relaxed),
            free_move: keys_of::IN_FREE_MOVE.load(Ordering::Relaxed),
            overlay: keys_of::SETTINGS_MENU_OPEN.load(Ordering::Relaxed),
        })
    } else {
        Mode::None
    };
    set_mode(settle(mode(), seen, &mut lock(&SINCE), Instant::now()));
    mode()
}

/// The mouse's buttons (bit 0 left) as RICO is to have them; `now` in microseconds.
pub(super) fn buttons(buttons: u8, now: u64) -> u8 {
    let mode = mode();
    with_ui(|ui| ui.buttons(mode, buttons, now))
}

/// The wheel's key on a menu now: up (true) or down.
pub(super) fn wheel_key(now: u64) -> Option<bool> {
    if mode() != Mode::Menu {
        return None;
    }
    with_ui(|ui| ui.wheel.poll(now))
}

/// The cursor, normalized to the client area (0..1 each way).
pub(super) fn cursor_norm() -> [f32; 2] {
    [f32::from_bits(CURSOR_X.load(Ordering::Relaxed)), f32::from_bits(CURSOR_Y.load(Ordering::Relaxed))]
}

/// The cursor, if it moved since a menu last took it.
pub(super) fn take_hover_if_moved() -> Option<[f32; 2]> {
    let seq = HOVER_SEQ.load(Ordering::Acquire);
    (HOVER_TAKEN.swap(seq, Ordering::AcqRel) != seq).then(cursor_norm)
}

/// The map's cursor follows the mouse (it moved, clicked or scrolled on the map).
pub(super) fn map_cursor_active() -> bool {
    MAP_CURSOR_ACTIVE.load(Ordering::Relaxed)
}

pub(super) fn set_map_cursor_active(on: bool) {
    MAP_CURSOR_ACTIVE.store(on, Ordering::Relaxed);
}

/// The wheel's delta on the map since it was last taken (positive: in).
pub(super) fn take_zoom_wheel() -> i32 {
    ZOOM_WHEEL.swap(0, Ordering::AcqRel)
}

/// The drag since it was last taken.
pub(super) fn take_drag() -> Option<DragStep> {
    lock(&DRAG).take()
}

fn add_drag((dx, dy): (i32, i32), prev: [f32; 2], cur: [f32; 2]) {
    let mut drag = lock(&DRAG);
    match drag.as_mut() {
        Some(s) => {
            s.cur_norm = cur;
            s.dx_px = s.dx_px.saturating_add(dx);
            s.dy_px = s.dy_px.saturating_add(dy);
        }
        None => *drag = Some(DragStep { prev_norm: prev, cur_norm: cur, dx_px: dx, dy_px: dy }),
    }
}

/// A pixel of the client area (`size` wide and high) as 0..1 each way of the picture, which stands in the area at `place` (left, top,
/// right, bottom, as parts of it: where the window has another shape there is black beside it). What is beside it counts as its edge.
fn norm_at(x: i32, y: i32, size: (i32, i32), [left, top, right, bottom]: [f32; 4]) -> [f32; 2] {
    let at = |p: i32, of: i32, from: f32, to: f32| ((p as f32 / of as f32 - from) / (to - from)).clamp(0.0, 1.0);
    [at(x, size.0, left, right), at(y, size.1, top, bottom)]
}

/// A pixel of the window as one of a screen without a scale (`dpi`: the window's own, 96 where it has none): a drag begins and pans
/// the map alike on every screen.
fn unscaled(at: (i32, i32), dpi: u32) -> (i32, i32) {
    let dpi = dpi.max(96) as i32;
    (at.0 * 96 / dpi, at.1 * 96 / dpi)
}

fn client(hwnd: *mut std::ffi::c_void) -> Option<(i32, i32)> {
    let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a plain query on a window of this process.
    (unsafe { wm::GetClientRect(hwnd, &mut rect) } != 0 && rect.right > 0 && rect.bottom > 0)
        .then_some((rect.right, rect.bottom))
}

/// A title window's message (on its thread): the cursor's place, the map's drag and click, the wheel.
/// Only looks: the message goes on as before.
pub(crate) fn window_message(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) {
    /// `MK_LBUTTON` in a move's `wparam`.
    const LEFT_DOWN: usize = 0x1;
    let mode = mode();
    if mode == Mode::None {
        return;
    }
    let map = mode == Mode::Map;
    if message == wm::WM_MOUSEWHEEL {
        // (Its position is the screen's, not the client's: not read.)
        let delta = i32::from((wparam >> 16) as u16 as i16);
        if map {
            set_map_cursor_active(true);
            ZOOM_WHEEL.fetch_add(delta, Ordering::Relaxed);
        } else {
            with_ui(|ui| ui.wheel.scroll(delta));
        }
        return;
    }
    if !matches!(message, wm::WM_MOUSEMOVE | wm::WM_LBUTTONDOWN | wm::WM_LBUTTONUP | wm::WM_RBUTTONDOWN) {
        return;
    }
    let Some(size) = client(hwnd) else { return };
    let at = ((lparam & 0xffff) as u16 as i16 as i32, ((lparam >> 16) & 0xffff) as u16 as i16 as i32);
    let norm = norm_at(at.0, at.1, size, larp_gpu::picture_in_the_window());
    if cursor_norm() != norm {
        CURSOR_X.store(norm[0].to_bits(), Ordering::Relaxed);
        CURSOR_Y.store(norm[1].to_bits(), Ordering::Relaxed);
        HOVER_SEQ.fetch_add(1, Ordering::AcqRel);
    }
    if !map {
        return;
    }
    set_map_cursor_active(true);
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDpiForWindow(hwnd: *mut std::ffi::c_void) -> u32;
    }
    // SAFETY: a plain query on a window of this process.
    let at = unscaled(at, unsafe { GetDpiForWindow(hwnd) });
    match message {
        wm::WM_MOUSEMOVE => {
            let step = with_ui(|ui| {
                // Let go outside the window: the release never came.
                if wparam & LEFT_DOWN == 0 {
                    ui.left = Held::default();
                }
                ui.left.moved(at, norm)
            });
            if let Some((by, prev)) = step {
                add_drag(by, prev, norm);
            }
        }
        wm::WM_LBUTTONDOWN => with_ui(|ui| ui.left.press(at, norm)),
        wm::WM_LBUTTONUP => with_ui(|ui| {
            let was = std::mem::take(&mut ui.left);
            ui.clicked |= was.down && !was.dragged;
        }),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_menu_or_the_map_takes_the_cursor() {
        let menu = Screen { menu: true, ..Screen::default() };
        assert_eq!(mode_for(Screen::default()), Mode::None);
        assert_eq!(mode_for(menu), Mode::Menu);
        assert_eq!(mode_for(Screen { map: true, ..menu }), Mode::Map);
        for other in [
            Screen { wheel: true, ..menu },
            Screen { minigame: true, ..menu },
            Screen { preview: true, ..menu },
            Screen { free_move: true, ..menu },
            Screen { overlay: true, ..menu },
        ] {
            assert_eq!(mode_for(other), Mode::None, "{other:?}");
        }
    }

    #[test]
    fn a_drag_is_as_long_on_a_screen_with_a_scale() {
        assert_eq!(unscaled((225, 90), 216), (100, 40));
        assert_eq!(unscaled((225, 90), 96), (225, 90));
        assert_eq!(unscaled((225, 90), 0), (225, 90));
    }

    #[test]
    fn a_menu_must_last_before_the_cursor_is_freed() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let mut since = None;
        assert_eq!(settle(Mode::None, Mode::Menu, &mut since, t), Mode::None);
        assert_eq!(settle(Mode::None, Mode::None, &mut since, t + ms(50)), Mode::None);
        assert_eq!(settle(Mode::None, Mode::Menu, &mut since, t + ms(160)), Mode::None, "started again");
        assert_eq!(settle(Mode::None, Mode::Menu, &mut since, t + ms(310)), Mode::Menu);
        assert_eq!(settle(Mode::Menu, Mode::Map, &mut since, t + ms(320)), Mode::Map);
        assert_eq!(settle(Mode::Map, Mode::None, &mut since, t + ms(330)), Mode::None);
    }

    #[test]
    fn a_drag_starts_past_the_threshold_and_then_steps() {
        let mut held = Held::default();
        assert_eq!(held.moved((50, 50), [0.5; 2]), None, "no button");
        held.press((10, 10), [0.1, 0.1]);
        assert_eq!(held.moved((13, 12), [0.13, 0.12]), None);
        assert!(!held.dragged, "still a click");
        assert_eq!(held.moved((14, 10), [0.14, 0.1]), Some(((4, 0), [0.1, 0.1])), "the whole way from the press");
        assert_eq!(held.moved((14, 11), [0.14, 0.11]), Some(((0, 1), [0.14, 0.1])), "then each step");
        assert!(held.dragged);
    }

    #[test]
    fn each_notch_is_one_press_with_a_gap() {
        let mut q = WheelQueue::default();
        assert_eq!(q.poll(1_000), None);
        q.scroll(60);
        assert_eq!(q.poll(2_000), None, "half a notch");
        q.scroll(60);
        q.scroll(120);
        assert_eq!(q.poll(10_000), Some(true));
        assert_eq!(q.poll(79_999), Some(true));
        assert_eq!(q.poll(80_000), None);
        assert_eq!(q.poll(149_999), None);
        assert_eq!(q.poll(150_000), Some(true));
        assert_eq!(q.poll(220_000), None);
        assert_eq!(q.poll(1_000_000), None, "two notches, two presses");
        q.scroll(-120);
        assert_eq!(q.poll(1_000_001), Some(false));
        q.scroll(120 * 100);
        assert_eq!(q.steps, WHEEL_MOST);
    }

    #[test]
    fn a_pixel_is_a_part_of_the_picture() {
        let all = [0.0, 0.0, 1.0, 1.0];
        assert_eq!(norm_at(0, 0, (1920, 1080), all), [0.0, 0.0]);
        assert_eq!(norm_at(960, 270, (1920, 1080), all), [0.5, 0.25]);
        assert_eq!(norm_at(-5, 2000, (1920, 1080), all), [0.0, 1.0]);
        // A whole screen of 16:10 has 60 black rows above the picture and 60 below.
        let barred = [0.0, 0.05, 1.0, 0.95];
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4;
        for ((x, y), of) in [((960, 600), [0.5, 0.5]), ((0, 60), [0.0, 0.0]), ((1920, 1140), [1.0, 1.0]), ((480, 330), [0.25, 0.25]), ((960, 20), [0.5, 0.0])] {
            assert!(near(norm_at(x, y, (1920, 1200), barred), of), "{x} {y} {:?}", norm_at(x, y, (1920, 1200), barred));
        }
    }

    #[test]
    fn the_left_button_is_a_key_on_a_menu_and_only_a_click_on_the_map() {
        let mut ui = Ui::default();
        assert_eq!(ui.buttons(Mode::None, 0b11, 0), 0b11, "the world is as before");
        assert_eq!(ui.buttons(Mode::Menu, 0b01, 0), 0b01);
        assert_eq!(ui.buttons(Mode::Map, 0b11, 0), 0b10, "held on the map: no key, the right one stays");
        ui.clicked = true;
        assert_eq!(ui.buttons(Mode::Map, 0, 1_000), 0b01);
        assert_eq!(ui.buttons(Mode::Map, 0, 80_999), 0b01);
        assert_eq!(ui.buttons(Mode::Map, 0, 81_000), 0);
        // A drag still held as the map closes does not fire until pressed again.
        ui.buttons(Mode::Map, 1, 90_000);
        ui.restart();
        assert_eq!(ui.buttons(Mode::None, 1, 100_000), 0);
        assert_eq!(ui.buttons(Mode::None, 0, 110_000), 0);
        assert_eq!(ui.buttons(Mode::None, 1, 120_000), 1);
    }
}
