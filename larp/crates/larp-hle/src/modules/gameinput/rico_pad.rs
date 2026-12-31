//! geneva (20 Dec 2026): the keys and the mouse as RICO wants them (`rico`, brought over from PengVIn).
//!
//! With RICO on, the title's own input system does the work: every key held goes to the title's keyboard
//! device, where RICO's relay gives each key the actions of its binds file, and the title picks the action
//! by what the player is doing. So the stand-in pad no longer carries buttons made from keys. It carries
//! only what a key cannot: the movement keys as a stick (`held_axes`), the mouse where the title wants a
//! stick (the map, the weapon wheel, a minigame, a shop's preview, the Alt view), the arrows as the d-pad,
//! the radio keys and the phone's zoom. In play the mouse does not go through a stick at all: its counts
//! go to `rico::turn`, which adds them to the title's own turn each frame.
//!
//! The mouse's buttons and wheel are keys to RICO: virtual keys 0x7C to 0x80 (left, right, middle, the two
//! side buttons) and 0x81 / 0x82 (wheel up / down, held for a moment a notch).
//!
//! THIS FILE FOLLOWS ITS AUTHOR. The owner's rule (20 Dec 2026): the controls were planned with a purpose,
//! so they are ported as they are, not replaced by simpler ones. Everything below is PengVIn's
//! `pengvin-hle` `gameinput.rs` (the keyboard and mouse branch of `State::poll`, `radio_tab_stick`,
//! `phone_zoom`, `arrows_dpad`, `with_held_axes`, `merged`) and `gameinput/mouse.rs` with
//! `mouse/native.rs` (`Motion`, `Preview`, `MenuStepper`, the weapon wheel's slots and pointer, the
//! minigame's point, `route_motion`, `menu_stick`, `frame_pad`), function for function and number for
//! number. A first version of this file (the same day) had its own shorter stand-ins for the minigame,
//! the wheel and the stick's feel; they are gone. What differs, and why:
//! - the mouse's counts, buttons and wheel come from our `mouse::read` (Windows raw input), not from its
//!   X11 / Wayland pointer; the pointer's capture and release stay ours (`mouse.rs`);
//! - over the weapon wheel the pointer stays hidden and ours alone, which is its own X11 mode (its
//!   `native.rs`, first line); the Wayland mode that shows a pointer confined to the window is not there;
//! - its mods, its real pads' remap and pad kinds, and the first-person view step lean on parts of that
//!   runtime not brought over;
//! - `menu_mouse_step` is its setting `rico.menu_mouse_step` (off unless asked), so `MenuStepper` runs
//!   only then.
//!
//! Change behaviour through the knobs its author gave (`rico_binds`, `rico_mouse_tune`), not here.

use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use rico::keyboard_events as keys_of;

use super::menumouse::{self, Mode};
use super::mouse::Mouse;
use super::{DOWN, KeyState, LEFT, PadState, RIGHT, RIGHT_STICK, UP};

/// Whether RICO has the keys: switched on (`rico = 1`), started on this title, and its relay placed on
/// the title's keyboard. Before that (the first seconds of a start) the layer's own keys work.
pub(super) fn on() -> bool {
    let on = rico::enabled() && keys_of::started() && keys_of::relayed();
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if on && !SAID.swap(true, Relaxed) {
        tracing::info!("input: the keys and the mouse are RICO's from here (rico = 1)");
    }
    on
}

/// PengVIn's `input.mouse_aim_sensitivity`, at its default. (Its `input.mouse_sensitivity` is our
/// `mouse_speed`, 1 by default as its is: `Mouse::speed`.)
const AIM_SENSITIVITY: f32 = 1.0;

fn aiming() -> bool {
    rico::turn::aiming_now()
}

fn in_wheel() -> bool {
    keys_of::IN_WHEEL.load(Relaxed)
}

fn aiming_cue() -> bool {
    keys_of::CUE_AIM_ACTIVE.load(Relaxed)
}

fn in_minigame() -> bool {
    keys_of::IN_MINIGAME.load(Relaxed)
}

fn menu_mouse_step() -> bool {
    rico::settings::settings().rico.menu_mouse_step
}

#[derive(Default)]
struct Motion {
    preview: Option<Preview>,
    pending: [f32; 2],
    velocity: [f32; 2],
    last_stick: [f32; 2],
    sampled: Option<Instant>,
    idle_frames: u8,
}

impl Motion {
    fn add(&mut self, dx: f32, dy: f32) {
        if dx != 0.0 || dy != 0.0 {
            self.pending[0] += dx;
            self.pending[1] -= dy;
        }
    }

    fn take_counts(&mut self) -> [f32; 2] {
        let [x, y] = std::mem::take(&mut self.pending);
        [x, -y]
    }

    fn sample_frame(&mut self, now: Instant, sens: f32) -> [f32; 2] {
        if let Some(prev) = self.sampled
            && now.duration_since(prev) < Duration::from_millis(4)
        {
            return self.last_stick;
        }
        let dt = self.sampled.replace(now).map_or(0.033, |t| now.duration_since(t).as_secs_f32()).clamp(0.008, 0.150);

        let mut deltas = std::mem::take(&mut self.pending);
        let t = rico::mouse_tune::current();
        let sens = t.sens.unwrap_or(sens);
        let aim_sens = t.aim_sens.unwrap_or(AIM_SENSITIVITY);
        let sens = if aiming() { sens * aim_sens } else { sens };
        deltas[0] *= sens;
        deltas[1] *= sens * t.y_ratio;

        let smooth = t.smoothing;
        let moved = deltas[0] != 0.0 || deltas[1] != 0.0;
        if !moved {
            self.idle_frames = self.idle_frames.saturating_add(1);
            if smooth == 0.0 || self.idle_frames >= 2 {
                self.velocity = [0.0; 2];
                self.last_stick = [0.0; 2];
                return [0.0; 2];
            }
            self.velocity[0] *= smooth;
            self.velocity[1] *= smooth;
        } else {
            self.idle_frames = 0;
            let target_x = deltas[0] / (dt * t.full_speed);
            let target_y = deltas[1] / (dt * t.full_speed);
            let blend = 1.0 - smooth;
            self.velocity[0] += blend * (target_x - self.velocity[0]);
            self.velocity[1] += blend * (target_y - self.velocity[1]);
        }

        let [x, y] = self.velocity;
        let len = x.hypot(y);
        if len < 0.004 {
            self.last_stick = [0.0; 2];
            return [0.0; 2];
        }
        let shaped = len.min(1.0).powf(1.0 / t.curve);
        let gain = (t.deadzone + (1.0 - t.deadzone) * shaped) / len;
        self.last_stick = [(x * gain).clamp(-1.0, 1.0), (y * gain).clamp(-1.0, 1.0)];
        self.last_stick
    }
}

#[derive(Default)]
struct MenuStepper {
    acc_x: i32,
    acc_y: i32,
    last_motion: u64,
}

impl MenuStepper {
    const STEP_X: i32 = 56;
    const STEP_Y: i32 = 42;
    const IDLE_US: u64 = 250_000;

    fn clear(&mut self) {
        self.acc_x = 0;
        self.acc_y = 0;
        self.last_motion = 0;
    }

    fn step(&mut self, now_us: u64, (dx, dy): (i32, i32)) -> u32 {
        if now_us.saturating_sub(self.last_motion) > Self::IDLE_US {
            self.acc_x = 0;
            self.acc_y = 0;
        }
        if dx != 0 || dy != 0 {
            self.acc_x = self.acc_x.saturating_add(dx);
            self.acc_y = self.acc_y.saturating_add(dy);
            self.last_motion = now_us;
        }
        let mut bits = 0u32;
        if self.acc_y <= -Self::STEP_Y {
            bits |= UP;
            self.acc_y += Self::STEP_Y;
            self.acc_x = 0;
        } else if self.acc_y >= Self::STEP_Y {
            bits |= DOWN;
            self.acc_y -= Self::STEP_Y;
            self.acc_x = 0;
        } else if self.acc_x <= -Self::STEP_X {
            bits |= LEFT;
            self.acc_x += Self::STEP_X;
            self.acc_y = 0;
        } else if self.acc_x >= Self::STEP_X {
            bits |= RIGHT;
            self.acc_x -= Self::STEP_X;
            self.acc_y = 0;
        }
        bits
    }
}

/// A shop preview springs back to the front on a neutral stick. Hold the
/// deflection between mouse events. Reversing passes through centre before
/// turning the other way, independent of how far the previous sweep went.
#[derive(Default)]
struct Preview {
    travel: f32,
    reverse: f32,
    vertical: f32,
}

impl Preview {
    const CENTRE: f32 = MenuStepper::STEP_X as f32;
    const SIDE: f32 = 4.0 * Self::CENTRE;

    fn move_by(&mut self, dx: i32, dy: i32, sensitivity: f32) {
        // A held horizontal stick prevents the title from recentring pitch
        // in the tattoo preview. Give a vertical sweep the whole stick.
        if dy.unsigned_abs() > dx.unsigned_abs() {
            self.vertical += dy as f32 * sensitivity;
            if self.vertical.abs() >= Self::CENTRE {
                *self = Self::default();
            }
            return;
        }
        if dx != 0 {
            self.vertical = 0.0;
        }
        self.step(dx, sensitivity);
    }

    fn step(&mut self, dx: i32, sensitivity: f32) {
        if dx == 0 {
            return;
        }
        // Measure the net retreat from the end of the sweep. A few counts of
        // jitter in either direction neither recenter nor restart the gesture.
        let delta = dx as f32 * sensitivity;
        let advance = self.reverse + delta;
        if self.travel * advance < 0.0 {
            self.reverse = advance;
            if advance.abs() < 12.0 {
                return;
            }
            self.travel = 0.0;
        }
        self.reverse = 0.0;
        self.travel = (self.travel + advance).clamp(-Self::SIDE, Self::SIDE);
    }

    fn stick(&self) -> f32 {
        // The title ignores small GameInput deflections. Start above its
        // dead zone and limit the speed so a sweep settles at the side.
        let distance = self.travel.abs() - Self::CENTRE;
        if distance <= 0.0 {
            return 0.0;
        }
        self.travel.signum() * (0.28 + 0.10 * distance / (Self::SIDE - Self::CENTRE))
    }
}

/// With RICO on only whether the wheel was just opened is kept of it (its `step` is the layout without RICO).
#[derive(Default)]
struct WheelStick {
    x: f32,
    y: f32,
}

impl WheelStick {
    fn clear(&mut self) {
        self.x = 0.0;
        self.y = 0.0;
    }

    fn is_clear(&self) -> bool {
        self.x == 0.0 && self.y == 0.0
    }

    fn mark_open(&mut self) {
        self.x = 1.0;
    }
}

struct NativeMouse {
    buttons: u8,
    wheel: i32,
    raw: (i32, i32),
    stick: [f32; 2],
}

const MINIGAME_COUNTS: f32 = 400.0;

fn minigame_edge(point: Option<(f32, f32)>) -> (f32, f32) {
    let (x, y) = point.unwrap_or_default();
    let r = x.hypot(y);
    if r < 0.2 { (0.0, 0.0) } else { (x / r, y / r) }
}

fn within_circle(x: f32, y: f32) -> (f32, f32) {
    let r = x.hypot(y);
    if r > 1.0 { (x / r, y / r) } else { (x, y) }
}

fn wheel_slot_stick(pointer: (f32, f32)) -> (f32, f32) {
    match wheel_slot_at(pointer) {
        Some(k) => {
            // Slot k at k·45° counter-clockwise from the right (stick: up is +y).
            let a = k as f32 * std::f32::consts::FRAC_PI_4;
            (a.cos(), a.sin())
        }
        None => (0.0, 0.0),
    }
}

fn wheel_layout(width: f32, height: f32, aspect: Option<f32>) -> (f32, f32, f32) {
    let (width, height) = (width.max(1.0), height.max(1.0));
    // The compositor fits the picture inside the window. The wheel then fits
    // inside a centred 16:9 area of that picture. The pointer spans the window.
    let aspect = aspect.unwrap_or(width / height);
    let picture_h = height.min(width / aspect);
    let unit = picture_h.min(picture_h * aspect * 9.0 / 16.0);
    (unit, width / unit / 2.0, height / unit / 2.0)
}

/// The mouse's motion: to the minigame's point in a minigame, else (out of the wheel and the menus) to
/// the camera.
fn route_motion(minigame: &mut Option<(f32, f32)>, dx: f32, dy: f32, sens: f32) {
    if in_minigame() {
        let (x, y) = minigame.unwrap_or_default();
        *minigame = Some(within_circle(x + dx / MINIGAME_COUNTS, y - dy / MINIGAME_COUNTS));
    } else if !in_wheel() && (!keys_of::IN_MENU.load(Relaxed) || keys_of::IN_FREE_MOVE.load(Relaxed)) {
        rico::turn::feed(if aiming_cue() { 0.0 } else { dx }, dy, sens, AIM_SENSITIVITY);
    }
}

/// The weapon wheel's eight slot boxes measured from the title's wheel (1999 x 1126): centres in window heights from the wheel's
/// middle, y down, k·45° counter-clockwise from the right; every box 0.175 x 0.112.
const WHEEL_SLOTS: [(f32, f32); 8] = [
    (0.269, 0.0),
    (0.214, -0.149),
    (0.0, -0.250),
    (-0.214, -0.149),
    (-0.269, 0.0),
    (-0.214, 0.150),
    (0.0, 0.252),
    (0.214, 0.150),
];
const WHEEL_BOX_HALF: (f32, f32) = (0.0875, 0.056);
const WHEEL_MIDDLE: (f32, f32) = (-0.0013, -0.0124);
const WHEEL_MARGIN: f32 = 0.015;
const WHEEL_COUNTS_PER_HEIGHT: f32 = 1000.0;

fn wheel_slot_at((x, y): (f32, f32)) -> Option<usize> {
    slot_at((x - WHEEL_MIDDLE.0, y - WHEEL_MIDDLE.1))
}

/// Inside this many window heights of the wheel's middle the pointer picks no slot (the boxes start
/// at about 0.16).
const WHEEL_INNER: f32 = 0.12;

/// The slot under a pointer `(x, y)` from the wheel's middle: the box it is in (with [`WHEEL_MARGIN`] around
/// each), else, past [`WHEEL_INNER`], the slot whose direction is nearest the pointer's: the boxes
/// leave gaps beside the diagonal slots and end at about 0.36, and a pointer in a gap or flung past
/// the wheel still picks the slot it points at.
fn slot_at((x, y): (f32, f32)) -> Option<usize> {
    let distance = |&(cx, cy): &(f32, f32)| (x - cx).hypot(y - cy);
    let boxed = WHEEL_SLOTS
        .iter()
        .enumerate()
        .filter(|&(_, &(cx, cy))| (x - cx).abs() <= WHEEL_BOX_HALF.0 + WHEEL_MARGIN && (y - cy).abs() <= WHEEL_BOX_HALF.1 + WHEEL_MARGIN)
        .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
        .map(|(k, _)| k);
    if boxed.is_some() || x.hypot(y) < WHEEL_INNER {
        return boxed;
    }
    let angle = y.atan2(x);
    let off = |&(cx, cy): &(f32, f32)| {
        let d = (cy.atan2(cx) - angle).abs();
        d.min(std::f32::consts::TAU - d)
    };
    WHEEL_SLOTS.iter().enumerate().min_by(|a, b| off(a.1).total_cmp(&off(b.1))).map(|(k, _)| k)
}

fn menu_stick(map: bool, preview: bool, step: bool, [x, y]: [f32; 2]) -> Option<PadState> {
    if map {
        Some(PadState { left_x: x, left_y: y, ..Default::default() })
    } else if preview && !step {
        Some(PadState { right_x: x, right_y: y, ..Default::default() })
    } else {
        None
    }
}

fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

/// The stand-in pad as the title takes it for a frame: the mouse's stick sampled then, where the mouse
/// is a stick at all.
fn frame_pad(motion: &mut Motion, base: PadState, sens: f32) -> PadState {
    if rico::turn::owns_mouse() && !keys_of::IN_MENU.load(Relaxed) && !in_wheel() {
        if aiming_cue() {
            // Only horizontal motion belongs to the cue. Vertical motion still goes to look.
            motion.pending[1] = 0.0;
            motion.velocity[1] = 0.0;
            let [x, _] = motion.sample_frame(Instant::now(), sens);
            let mut pad = base;
            if x.abs() > pad.right_x.abs() {
                pad.right_x = x;
            }
            return pad;
        }
        let _ = motion.take_counts();
        motion.last_stick = [0.0; 2];
        motion.velocity = [0.0; 2];
        return base;
    }
    let [right_x, right_y] = motion.sample_frame(Instant::now(), sens);
    let in_menu = keys_of::IN_MENU.load(Relaxed);
    let in_map = keys_of::IN_MAP.load(Relaxed);
    let mut pad = base;
    if in_wheel() {
        return pad;
    }
    if in_menu {
        let preview = keys_of::IN_SHOP_PREVIEW.load(Relaxed);
        let x = motion.preview.as_ref().map_or(right_x, Preview::stick);
        return menu_stick(in_map, preview, menu_mouse_step(), [x, right_y]).map_or(base, |stick| merged(base, stick));
    }
    // Never clobber an active physical gamepad's right stick with zero mouse delta.
    if right_x.abs() > pad.right_x.abs() {
        pad.right_x = right_x;
    }
    if right_y.abs() > pad.right_y.abs() {
        pad.right_y = right_y;
    }
    pad
}

fn with_held_axes(pad: PadState, [lx, ly, rx, ry, lt, rt]: [f32; 6]) -> PadState {
    let further = |a: f32, b: f32| if b.abs() > a.abs() { b } else { a };
    PadState {
        left_x: further(pad.left_x, lx),
        left_y: further(pad.left_y, ly),
        right_x: further(pad.right_x, rx),
        right_y: further(pad.right_y, ry),
        left_trigger: pad.left_trigger.max(lt),
        right_trigger: pad.right_trigger.max(rt),
        ..pad
    }
}

/// How long the last wheel notch holds the d-pad with the phone up. Notches do not add up: while
/// the wheel turns the d-pad stays held, and it lets go this long after the last notch (added up,
/// a quick spin kept the camera zooming for seconds after the wheel stopped).
const PHONE_WHEEL_NOTCH_US: u64 = 150_000;

fn phone_zoom(held: (u32, u64), active: bool, wheel: i32, now: u64) -> (u32, u64) {
    if !active {
        return (0, 0);
    }
    if wheel == 0 {
        return if now < held.1 { held } else { (0, 0) };
    }
    (if wheel > 0 { UP } else { DOWN }, now + PHONE_WHEEL_NOTCH_US)
}

fn arrows_dpad(keys: &[KeyState]) -> u32 {
    [(0x25u8, LEFT), (0x26, UP), (0x27, RIGHT), (0x28, DOWN)]
        .into_iter()
        .filter(|&(vk, _)| !keys_of::move_key(vk))
        .filter(|&(vk, _)| keys.iter().any(|k| k.virtual_key == vk))
        .fold(0, |bits, (_, bit)| bits | bit)
}

/// What PengVIn keeps in its capture (`native.rs` `Capture`) and in its hub's state for this branch.
#[derive(Default)]
struct Scheme {
    motion: Motion,
    /// The mouse speed of the last poll's settings, for the frame's sample.
    sens: f32,
    /// The pointer over the weapon wheel, in window heights from the window's middle, y down.
    wheel_ptr: (f32, f32),
    minigame: Option<(f32, f32)>,
    wheel_stick: WheelStick,
    menu_stepper: MenuStepper,
    wheel_hold: (u8, u64),
    zoom_hold: (u8, u64),
    phone_wheel: (u32, u64),
    radio_tabs: (i32, f32, u64, u64),
    flick: Option<rico::turn::Flick>,
    closed: Closed,
}

/// geneva (24 Dec 2026): the mouse's buttons pressed on a menu or a wheel and not let go since. They are no presses in the
/// world: the click that resumes the title would fire a shot. A button held since before the menu goes on as it was (aiming
/// through a wheel), and of a wheel only the left one counts.
#[derive(Default)]
struct Closed {
    last: u8,
    pressed_there: u8,
}

impl Closed {
    /// `buttons` (bit 0 left, 1 right, ..) as the title is to see them now.
    fn of(&mut self, buttons: u8, menu: bool, wheel: bool) -> u8 {
        let pressed = buttons & !std::mem::replace(&mut self.last, buttons);
        self.pressed_there &= buttons;
        self.pressed_there |= if menu { pressed } else if wheel { pressed & 1 } else { 0 };
        if menu || wheel { buttons } else { buttons & !self.pressed_there }
    }
}

impl Scheme {
    fn wheel_pointer_stick(&mut self, entering: bool) -> (f32, f32) {
        if entering {
            self.wheel_ptr = keys_of::wheel_start_slot()
                .and_then(|k| WHEEL_SLOTS.get(k))
                .map(|(x, y)| (x + WHEEL_MIDDLE.0, y + WHEEL_MIDDLE.1))
                .unwrap_or_default();
        }
        wheel_slot_stick(self.wheel_ptr)
    }

    fn radio_tab_stick(&mut self, wheel: i32, now: u64) -> Option<f32> {
        const RADIO_TAB_PUSH_US: u64 = 90_000;
        const RADIO_TAB_GAP_US: u64 = 70_000;
        let (pending, dir, push_end, gap_end) = &mut self.radio_tabs;
        *pending = (*pending + wheel).clamp(-4, 4);
        if now < *push_end {
            return Some(*dir);
        }
        if now < *gap_end || *pending == 0 {
            return None;
        }
        *dir = if *pending > 0 { 1.0 } else { -1.0 };
        *pending -= pending.signum();
        *push_end = now + RADIO_TAB_PUSH_US;
        *gap_end = *push_end + RADIO_TAB_GAP_US;
        Some(*dir)
    }

    /// Its `look` and `read_native`: this poll's motion goes where it belongs, and the mouse as its
    /// poll sees it.
    fn read_native(&mut self, mouse: &Mouse) -> NativeMouse {
        let sens = mouse.speed();
        self.sens = sens;
        let (dx, dy) = mouse.raw();
        let preview = keys_of::IN_SHOP_PREVIEW.load(Relaxed)
            && keys_of::IN_MENU.load(Relaxed)
            && !keys_of::IN_MAP.load(Relaxed)
            && !in_wheel()
            && !menu_mouse_step();
        if preview != self.motion.preview.is_some() {
            self.motion = Motion { preview: preview.then(Preview::default), ..Motion::default() };
        }
        if let Some(view) = &mut self.motion.preview {
            view.move_by(dx, dy, sens);
        }
        if (dx, dy) != (0, 0) {
            let (fx, fy) = (dx as f32, dy as f32);
            self.motion.add(if preview { 0.0 } else { fx }, fy);
            if in_wheel() {
                let (width, height) = mouse.window();
                let (_, half_w, half_h) = wheel_layout(width, height, None);
                let per = 1.0 / WHEEL_COUNTS_PER_HEIGHT;
                self.wheel_ptr =
                    ((self.wheel_ptr.0 + fx * per).clamp(-half_w, half_w), (self.wheel_ptr.1 + fy * per).clamp(-half_h, half_h));
            }
            route_motion(&mut self.minigame, fx, fy, sens);
        }
        if !in_minigame() {
            self.minigame = None;
        }
        // Its buttons: bit 0 left, 1 right, 2 middle, 3 and 4 the side buttons.
        let buttons = [0x01u8, 0x02, 0x04, 0x05, 0x06]
            .into_iter()
            .enumerate()
            .fold(0u8, |bits, (i, vk)| bits | (u8::from(mouse.button(vk)) << i));
        NativeMouse {
            buttons,
            wheel: mouse.wheel(),
            raw: (dx, dy),
            stick: [self.motion.preview.as_ref().map_or(self.motion.last_stick[0], Preview::stick), self.motion.last_stick[1]],
        }
    }
}

static SCHEME: Mutex<Option<Scheme>> = Mutex::new(None);

/// The stand-in pad as the title takes it for a frame (its `sample_for_frame`, at `current_reading`).
pub(super) fn sample_for_frame(base: PadState) -> PadState {
    let mut lock = SCHEME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(scheme) = lock.as_mut() else { return base };
    let sens = scheme.sens;
    frame_pad(&mut scheme.motion, base, sens)
}

/// An inactive axis still arms the next key press. Do not take the controller
/// until a keyboard turn starts, and keep it through the final full-lock reading.
fn steering_claim(
    ramp: &rico::settings::SteerRamp,
    seat: Option<crate::player::In>,
    play: bool,
    ready: bool,
    x: f32,
) -> bool {
    let ground = matches!(seat, Some(crate::player::In::Vehicle(class)) if class != 9 && !crate::player::flies(class));
    ramp.set_driving(ground && play && ready) && x != 0.0
}

/// The stand-in pad for this poll. `keys` gets the mouse's buttons and wheel added as RICO's keys.
pub(super) fn pad(keys: &mut Vec<KeyState>, mouse: &Mouse, now: u64) -> PadState {
    let mut lock = SCHEME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let this = lock.get_or_insert_with(Scheme::default);
    // What the player sits in, for the keys that mean one thing on foot and another in a vehicle (in
    // PengVIn its loader's `vehicle_seat` says so; here the layer's own reading of the player).
    let seat = crate::player::now();
    match seat {
        Some(crate::player::In::Vehicle(class)) => keys_of::set_vehicle(true, true, crate::player::flies(class)),
        Some(crate::player::In::OnFoot) => keys_of::set_vehicle(false, false, false),
        None => {}
    }
    // Latched briefly so 20-30 FPS polls never miss notches (0x81/0x82 outside map).
    const WHEEL_HOLD_US: u64 = 55_000;
    let mut nm = this.read_native(mouse);
    let in_menu = keys_of::IN_MENU.load(Relaxed);
    let in_map = keys_of::IN_MAP.load(Relaxed);
    let in_wheel = keys_of::IN_WHEEL.load(Relaxed);
    if !in_menu && !in_wheel && !keys_of::SETTINGS_MENU_OPEN.load(Relaxed) && keys_of::partial_press_scroll(nm.wheel) {
        nm.wheel = 0;
    }

    // geneva (24 Dec 2026): while the cursor points (`menumouse`, adapted from Darner's, GPL-3.0-or-later)
    // the mouse is no stick, the map's left button is a key only for a click, and the wheel is queued there.
    let pointing = menumouse::mode() != Mode::None;
    if pointing {
        this.motion = Motion::default();
        nm.stick = [0.0; 2];
        nm.wheel = 0;
    }
    nm.buttons = menumouse::buttons(nm.buttons, now);
    nm.buttons = this.closed.of(nm.buttons, in_menu, in_wheel);

    for (bit, (vk, scan)) in [(0x7cu8, 0x64u32), (0x7d, 0x65), (0x7e, 0x66), (0x7f, 0x67), (0x80, 0x68)].into_iter().enumerate() {
        if nm.buttons & (1u8 << bit) != 0 && !keys.iter().any(|k| k.virtual_key == vk) {
            keys.push(KeyState { scan_code: scan, virtual_key: vk, ..Default::default() });
        }
    }

    let minigame = keys_of::IN_MINIGAME.load(Relaxed);
    let alt = rico::turn::alt_view_stick(this.flick.get_or_insert_with(Default::default), !in_menu && !in_wheel && !minigame);
    let phone = !in_map
        && !in_menu
        && !in_wheel
        && !minigame
        && alt.is_none()
        && !keys_of::SETTINGS_MENU_OPEN.load(Relaxed)
        && (nm.wheel != 0 || this.phone_wheel.0 != 0 || this.wheel_hold.0 != 0)
        && keys_of::phone_up();
    this.phone_wheel = phone_zoom(this.phone_wheel, phone, nm.wheel, now);
    if !in_map && !phone {
        if nm.wheel > 0 {
            this.wheel_hold = (0x81, now + WHEEL_HOLD_US);
        } else if nm.wheel < 0 {
            this.wheel_hold = (0x82, now + WHEEL_HOLD_US);
        }
        if this.wheel_hold.0 != 0 && now <= this.wheel_hold.1 {
            let vk = this.wheel_hold.0;
            let scan = if vk == 0x81 { 0x69 } else { 0x6a };
            if !keys.iter().any(|k| k.virtual_key == vk) {
                keys.push(KeyState { scan_code: scan, virtual_key: vk, ..Default::default() });
            }
        } else {
            this.wheel_hold = (0, 0);
        }
    } else {
        this.wheel_hold = (0, 0);
    }

    if let Some(up) = menumouse::wheel_key(now) {
        let (vk, scan) = if up { (0x81u8, 0x69u32) } else { (0x82, 0x6a) };
        this.wheel_hold = (0, 0);
        keys.retain(|k| !matches!(k.virtual_key, 0x81 | 0x82));
        keys.push(KeyState { scan_code: scan, virtual_key: vk, ..Default::default() });
    }

    let mut zoom = (0.0f32, 0.0f32);
    if in_menu && in_map {
        if nm.wheel > 0 {
            this.zoom_hold = (1, now + WHEEL_HOLD_US);
        } else if nm.wheel < 0 {
            this.zoom_hold = (2, now + WHEEL_HOLD_US);
        }
        if this.zoom_hold.0 == 1 && now <= this.zoom_hold.1 {
            zoom.1 = 1.0;
        } else if this.zoom_hold.0 == 2 && now <= this.zoom_hold.1 {
            zoom.0 = 1.0;
        } else {
            this.zoom_hold = (0, 0);
        }
    } else {
        this.zoom_hold = (0, 0);
    }

    let mut pad = PadState::default();
    let mut ordinary = false;
    let radio = in_wheel && keys_of::radio_wheel_open();
    // A burst can outlast the wheel. Its remaining steps belong to this opening only.
    if !radio {
        this.radio_tabs = Default::default();
    }
    if in_wheel {
        this.menu_stepper.clear();
        // The radio menu: the mouse moves nothing (as a stick it scrolled the stations and
        // flipped the tabs while off centre); Q / E step the stations (R turns the radio off), the scroll wheel the tabs.
        let (wx, wy) = if radio {
            this.wheel_stick.clear();
            (0.0, 0.0)
        } else {
            let entering = this.wheel_stick.is_clear();
            let w = this.wheel_pointer_stick(entering);
            this.wheel_stick.mark_open();
            w
        };
        pad.right_x = wx;
        pad.right_y = wy;
        if wx != 0.0 || wy != 0.0 {
            keys_of::claim_pad_device();
        }
        if radio && let Some(y) = this.radio_tab_stick(nm.wheel, now) {
            pad.right_x = 0.0;
            pad.right_y = y;
            keys_of::claim_pad_device();
        }
    } else if in_menu {
        this.wheel_stick.clear();
        let step = menu_mouse_step();
        let preview = keys_of::IN_SHOP_PREVIEW.load(Relaxed);
        if let Some(stick) = menu_stick(in_map, preview, step, nm.stick) {
            this.menu_stepper.clear();
            pad = stick;
            if nm.stick[0] != 0.0 || nm.stick[1] != 0.0 {
                keys_of::claim_pad_device();
            }
            pad.left_trigger = zoom.0;
            pad.right_trigger = zoom.1;
        } else if step {
            pad.buttons |= this.menu_stepper.step(now, nm.raw);
        } else {
            this.menu_stepper.clear();
        }
    } else if minigame {
        this.menu_stepper.clear();
        this.wheel_stick.clear();
        let (x, y) = minigame_edge(this.minigame);
        pad.right_x = x;
        pad.right_y = y;
        let (lx, ly) = keys_of::minigame_left();
        if x != 0.0 || y != 0.0 || lx != 0.0 || ly != 0.0 {
            keys_of::claim_pad_device();
        }
    } else if let Some((x, y)) = alt {
        // The Alt view: the mouse's motion also goes on the right stick, which the icon picker reads.
        this.menu_stepper.clear();
        this.wheel_stick.clear();
        pad.right_x = x;
        pad.right_y = y;
        // The pad is taken for the device in use only while the stick is pushed: locked
        // on, the stick at rest comes every poll.
        if x != 0.0 || y != 0.0 {
            keys_of::claim_pad_device();
        }
    } else {
        this.menu_stepper.clear();
        this.wheel_stick.clear();
        ordinary = true;
        pad.right_x = nm.stick[0];
        pad.right_y = nm.stick[1];
        if keys_of::arrows_are_dpad() {
            pad.buttons |= arrows_dpad(keys);
        }
        pad.buttons |= this.phone_wheel.0;
    }
    if keys_of::pair_tap_active() {
        pad.buttons |= RIGHT_STICK;
    }
    // A radio key in a vehicle: tapped, its d-pad button (one also on the HUD view: down; else left, the
    // next station); held, d-pad left (the radio menu).
    let (tap, radio) = keys_of::radio_key_buttons();
    pad.buttons |= match tap {
        Some(0x3000) => UP,
        Some(0x3001) => RIGHT,
        Some(0x3002) => DOWN,
        Some(0x3003) => LEFT,
        _ => 0,
    };
    if radio {
        pad.buttons |= LEFT;
    }
    // The camera key tapped in a vehicle: the camera change's inputs go up when the tap is over.
    keys_of::camera_key_poll();
    let axes = keys_of::held_axes();
    let steering = larp_core::config::active().rico_steer_ms.unwrap_or(0) > 0
        && steering_claim(
            &rico::settings::settings().rico.steer_ramp_ms,
            seat,
            ordinary && !in_map && !keys_of::IN_HOTWIRE.load(Relaxed) && !keys_of::SETTINGS_MENU_OPEN.load(Relaxed),
            !keys_of::pad_first() && keys_of::pad_paired(),
            axes[0],
        );
    if steering {
        keys_of::claim_pad_device();
    } else if ordinary {
        keys_of::give_back_pad_device();
    }
    with_held_axes(pad, axes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_that_closes_a_menu_is_no_shot() {
        let mut c = Closed::default();
        // Held from before: seen all along.
        assert_eq!(c.of(2, false, false), 2);
        assert_eq!(c.of(2, false, true), 2);
        assert_eq!(c.of(2, false, false), 2);
        // Pressed on the menu: seen there, not after it, until pressed again.
        assert_eq!(c.of(0, true, false), 0);
        assert_eq!(c.of(1, true, false), 1);
        assert_eq!(c.of(1, false, false), 0);
        assert_eq!(c.of(3, false, false), 2);
        assert_eq!(c.of(2, false, false), 2);
        assert_eq!(c.of(3, false, false), 3);
        // On a wheel only the left one.
        c.of(0, false, true);
        assert_eq!(c.of(3, false, true), 3);
        assert_eq!(c.of(3, false, false), 2);
    }

    #[test]
    fn keyboard_turns_claim_a_paired_pad_until_release_in_ordinary_driving_only() {
        use crate::player::In::{OnFoot, Vehicle};
        let ramp = rico::settings::SteerRamp::driving(340);
        assert_eq!(ramp.get(), 0.0);
        for x in [-0.28, -1.0, 0.28, 1.0] {
            assert!(steering_claim(&ramp, Some(Vehicle(0)), true, true, x));
            assert_eq!(ramp.get(), 340.0);
        }
        assert!(!steering_claim(&ramp, Some(Vehicle(0)), true, true, 0.0));
        assert_eq!(ramp.get(), 340.0);
        for seat in [None, Some(OnFoot), Some(Vehicle(1)), Some(Vehicle(5)), Some(Vehicle(6)), Some(Vehicle(9))] {
            assert!(!steering_claim(&ramp, seat, true, true, 1.0));
            assert_eq!(ramp.get(), 0.0);
        }
        for (play, ready) in [(false, true), (true, false)] {
            assert!(!steering_claim(&ramp, Some(Vehicle(0)), play, ready, -1.0));
            assert_eq!(ramp.get(), 0.0);
        }
        let off = rico::settings::SteerRamp::driving(0);
        assert!(!steering_claim(&off, Some(Vehicle(0)), true, true, -1.0));
        assert_eq!(off.get(), 0.0);
    }

    #[test]
    fn preview_sweeps_hold_at_rest_and_reverse_through_centre() {
        for sign in [-1, 1] {
            let mut preview = Preview::default();
            preview.move_by(sign * 160, 4, 1.0);
            let side = preview.stick();
            assert!((0.28..0.38).contains(&(side * sign as f32)));
            for _ in 0..20 {
                for dx in [0, -1, 1] {
                    preview.step(sign * dx, 1.0);
                    assert_eq!(preview.stick(), side);
                }
            }
            for _ in 0..12 {
                preview.step(-sign * 2, 1.0);
                preview.step(sign, 1.0);
            }
            assert_eq!(preview.stick(), 0.0);
            preview.step(-sign * 400, 1.0);
            let other = preview.stick();
            assert!(side * other < 0.0 && other.abs() > side.abs());
            preview.step(sign * 400, 1.0);
            assert_eq!(preview.stick(), -other);
            for _ in 0..20 {
                preview.step(-sign * 5, 2.0);
            }
            assert!(preview.stick() * other > 0.0);
            preview.move_by(0, sign * 3, 1.0);
            assert_ne!(preview.stick(), 0.0);
            for _ in 0..4 {
                preview.move_by(1, sign * 16, 1.0);
            }
            assert_eq!(preview.stick(), 0.0);
            preview.step(-sign * 400, 1.0);
            preview.step(sign * 40, 1.0);
            assert_eq!(preview.stick(), 0.0);
        }
    }

    #[test]
    fn shop_preview_rotates_without_panning_or_overwriting_the_pad() {
        let base = PadState { right_x: -0.9, left_y: 0.4, ..Default::default() };
        for x in [-0.7, 0.7] {
            let motion = [x, -0.3];
            let rotate = menu_stick(false, true, false, motion).unwrap();
            assert_eq!([rotate.right_x, rotate.right_y], motion);
            let pad = merged(base, rotate);
            assert_eq!([pad.left_x, pad.left_y, pad.right_x, pad.right_y], [0.0, 0.4, -0.9, -0.3]);
            let pan = menu_stick(true, true, true, motion).unwrap();
            assert_eq!([pan.left_x, pan.left_y, pan.right_x, pan.right_y], [x, -0.3, 0.0, 0.0]);
            assert!(menu_stick(false, true, true, motion).is_none());
            assert!(menu_stick(false, false, false, motion).is_none());
        }
        assert_eq!(merged(base, menu_stick(false, true, false, [0.0; 2]).unwrap()).right_x, -0.9);
    }

    #[test]
    fn the_wheel_pointer_picks_the_slot_it_points_at_in_gaps_and_past_the_wheel() {
        let cases = [
            ("middle", (0.0, 0.0), None),
            ("inside the inner circle", (0.08, -0.05), None),
            ("in slot 0's box", (0.27, 0.01), Some(0)),
            ("in slot 2's box (up)", (0.01, -0.25), Some(2)),
            ("in the gap above slot 0's box, nearer its direction", (0.25, -0.075), Some(0)),
            ("between slot 1's and slot 2's boxes", (0.107, -0.2), Some(1)),
            ("past slot 1, at the window's corner", (0.85, -0.5), Some(1)),
            ("past slot 7 (down right)", (0.6, 0.45), Some(7)),
            ("past slot 3 (up left)", (-0.6, -0.45), Some(3)),
            ("past slot 4 (left)", (-0.8, 0.02), Some(4)),
            ("past slot 6 (down)", (0.03, 0.5), Some(6)),
        ];
        for (name, pointer, want) in cases {
            assert_eq!(slot_at(pointer), want, "{name}");
        }
    }

    #[test]
    fn top_card_hint_stays_centred_in_the_displayed_picture() {
        // Card centre measured at y=217 in the 960x720 picture, y=171 at 1280x720.
        for (w, h, aspect, y) in [
            (2560., 1440., Some(4. / 3.), 434.),
            (960., 720., Some(4. / 3.), 217.),
            (1280., 720., None, 171.),
            (1280., 960., Some(16. / 9.), 291.),
            (1920., 1080., Some(2560. / 1080.), 327.),
        ] {
            let (unit, _, half_h) = wheel_layout(w, h, aspect);
            let hint = (half_h + WHEEL_MIDDLE.1 + WHEEL_SLOTS[2].1) * unit;
            assert!((hint - y).abs() < 5., "{w}x{h} {aspect:?}: {hint}");
        }
    }

    #[test]
    fn the_minigame_point_stays_where_the_mouse_put_it() {
        // The wire of the hotwiring dial: a point the mouse moves and that holds, not a speed.
        let mut point = None;
        for _ in 0..5 {
            let (x, y) = point.unwrap_or_default();
            point = Some(within_circle(x + 100.0 / MINIGAME_COUNTS, y - 0.0 / MINIGAME_COUNTS));
        }
        assert_eq!(minigame_edge(point), (1.0, 0.0), "pushed right to the edge, and it stays there with the mouse at rest");
        assert_eq!(minigame_edge(Some((0.1, 0.1))), (0.0, 0.0), "near the middle: no direction yet");
        assert_eq!(phone_zoom((0, 0), true, 1, 1000), (UP, 1000 + PHONE_WHEEL_NOTCH_US));
        assert_eq!(phone_zoom((UP, 5000), true, 0, 6000), (0, 0));
    }
}
