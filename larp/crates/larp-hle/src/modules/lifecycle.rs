//! The title's life cycle. A console title is never told it is closing:
//! quitting it or launching a new game first suspends it (its suspend
//! routines run, and it has a second to save) and then ends the process.
//! Closing the title's window does the same here; a new launch then starts
//! `larp` again, which waits for this process to be gone.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]
#![allow(clippy::too_many_arguments)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::WindowsAndMessaging::{self as wm, HMENU};
use windows_sys::core::{PCSTR, PCWSTR, w};

use crate::{HleModule, hle_export};

type Routine = extern "system" fn(quiesced: u8, context: *mut c_void);

/// Registration id, routine and context of each suspend routine.
static ROUTINES: Mutex<Vec<(usize, Routine, usize)>> = Mutex::new(Vec::new());

fn routines() -> MutexGuard<'static, Vec<(usize, Routine, usize)>> {
    ROUTINES.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long the console lets suspend routines run before it ends the title.
const SUSPEND_DEADLINE: Duration = Duration::from_secs(1);

const ERROR_INVALID_PARAMETER: u32 = 87;

pub extern "system" fn RegisterAppStateChangeNotification(
    routine: Option<Routine>,
    context: *mut c_void,
    registration: *mut usize,
) -> u32 {
    let Some(routine) = routine else {
        return ERROR_INVALID_PARAMETER;
    };
    if registration.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    routines().push((id, routine, context as usize));
    // SAFETY: checked non-null; the title passes room for its registration.
    unsafe { registration.write(id) };
    0
}

pub extern "system" fn UnregisterAppStateChangeNotification(registration: usize) {
    routines().retain(|&(id, ..)| id != registration);
}

/// The window procedure a title window had before ours.
const TITLE_PROC: PCWSTR = w!("larp.wndproc");

pub extern "system" fn CreateWindowExW(
    ex_style: u32,
    class: PCWSTR,
    name: PCWSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExW(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    hwnd
}

/// See [`CreateWindowExW`].
pub extern "system" fn CreateWindowExA(
    ex_style: u32,
    class: PCSTR,
    name: PCSTR,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: HWND,
    menu: HMENU,
    instance: HINSTANCE,
    param: *const c_void,
) -> HWND {
    let (x, y, width, height) = fit(parent, x, y, width, height);
    // SAFETY: the title's own arguments, forwarded (the size fitted).
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style, class, name, style, x, y, width, height, parent, menu, instance, param,
        )
    };
    hook(hwnd);
    hwnd
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(context: isize) -> i32;
    fn GetDpiForSystem() -> u32;
}

/// geneva (24 Dec 2026): says to the system that this program knows the screen's scale, before a window is made. Unsaid, the
/// system has the title's window drawn small and stretches it. To the eye it is the same, but a recorder takes the
/// window as it is drawn: Windows' own (Win+Alt+R) made a video with the picture in its corner, or of the window behind
/// (test windows at 225%). [`fit`] keeps the window as large on the screen as it was.
pub fn know_the_screen_s_scale() {
    /// `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
    const PER_MONITOR: isize = -4;
    // SAFETY: a plain call. It fails where it was said already, and on a system that does not know it: all stays as it was.
    if unsafe { SetProcessDpiAwarenessContext(PER_MONITOR) } == 0 {
        tracing::info!("title window: the system draws it small and stretches it to the screen's scale; a recorder may take it small");
    }
}

/// A console title sizes its window to its render target (
/// the title: 3840x2160 on a Series X), which can exceed the host's screen.
/// A top-level window larger than the work area is shrunk to fit, keeping
/// its proportions, and centred; what it shows is scaled to it (the swap
/// chain stretches).
fn fit(parent: HWND, x: i32, y: i32, width: i32, height: i32) -> (i32, i32, i32, i32) {
    let mut area = RECT::default();
    // SAFETY: `area` receives the primary monitor's work area.
    let known =
        unsafe { wm::SystemParametersInfoW(wm::SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    if !parent.is_null() || known == 0 {
        return (x, y, width, height);
    }
    // SAFETY: a plain query (96: no scale, or a program that did not say it knows one).
    let placed = place(&area, unsafe { GetDpiForSystem() }, (x, y, width, height));
    if placed != (x, y, width, height) {
        tracing::info!(width, height, screen = ?(area.right - area.left, area.bottom - area.top), to = ?placed, "title window: fitted to the screen");
    }
    placed
}

/// Where the window the title asks for goes in the work area `area` of a screen of `dpi`. The title's sizes are those of
/// a screen of 96, as the system took them while this program had not said that it knows the scale.
fn place(area: &RECT, dpi: u32, (x, y, width, height): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let scale = f64::from(dpi.max(96)) / 96.0;
    if width <= 0 || height <= 0 {
        return (x, y, width, height);
    }
    let small = |n: i32| (f64::from(n) / scale) as i32;
    let large = |n: i32| (f64::from(n) * scale).round() as i32;
    let own = RECT { left: small(area.left), top: small(area.top), right: small(area.right), bottom: small(area.bottom) };
    let fitted = fit_into(&own, width, height);
    let (w, h) = (large(fitted.0), large(fitted.1));
    if fitted == (width, height) {
        let at = |n: i32| if n == wm::CW_USEDEFAULT { n } else { large(n) };
        return (at(x), at(y), w, h);
    }
    let left = area.left + (area.right - area.left - w) / 2;
    let top = area.top + (area.bottom - area.top - h) / 2;
    (left, top, w, h)
}

/// `width` x `height` scaled down to fit `area`, or unchanged if it fits
/// (or is `CW_USEDEFAULT`).
fn fit_into(area: &RECT, width: i32, height: i32) -> (i32, i32) {
    let (aw, ah) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 || aw <= 0 || ah <= 0 || (width <= aw && height <= ah) {
        return (width, height);
    }
    let scale = f64::min(
        f64::from(aw) / f64::from(width),
        f64::from(ah) / f64::from(height),
    );
    (
        (f64::from(width) * scale) as i32,
        (f64::from(height) * scale) as i32,
    )
}

/// Puts our procedure in front of the title's.
fn hook(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    // SAFETY: a window this thread just created. The title's procedure is
    // stored before ours can run.
    unsafe {
        let title = wm::GetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC);
        wm::SetPropW(hwnd, TITLE_PROC, title as *mut c_void);
        wm::SetWindowLongPtrW(hwnd, wm::GWLP_WNDPROC, window_proc as *const () as isize);
    }
    // The mouse's own counts come to the window the player sees (`gameinput::mouse`).
    if top_level(hwnd) && super::gameinput::mouse::on() {
        super::gameinput::mouse::counts_to(hwnd);
    }
}

/// Whether a message to a title window asks to close it: the system command
/// of the close button, Alt+F4 and the window menus, or a close message sent
/// by another program.
fn asks_to_close(message: u32, wparam: WPARAM) -> bool {
    message == wm::WM_CLOSE || (message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_CLOSE as usize)
}

/// Whether `hwnd` is a window of its own, not a child inside another.
fn top_level(hwnd: HWND) -> bool {
    // SAFETY: a plain query of a window handle the system gave us.
    let style = unsafe { wm::GetWindowLongPtrW(hwnd, wm::GWL_STYLE) } as u32;
    style & wm::WS_CHILD == 0
}

/// Whether the window is shown.
fn shown(hwnd: HWND) -> bool {
    // SAFETY: a plain query of a window handle the system gave us.
    unsafe { wm::IsWindowVisible(hwnd) != 0 }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // A close: the user's (close button, Alt+F4, window or taskbar menu) or
    // another program's (a close message, as a script or the task manager's
    // "end task" sends first). A console title never sees either, so the
    // title's procedure does not get it: given a close message it had the
    // window destroyed and ran on without one, until it was killed.
    // Only a window the player can see: a close message to a hidden helper
    // window of the title's goes to the title as before.
    if asks_to_close(message, wparam) && top_level(hwnd) && shown(hwnd) {
        // Which of the two it was is said: a run that ends with no one at
        // the close button was closed by a program.
        let why = if message == wm::WM_CLOSE { "window closed by a close message from a program" } else { "window closed" };
        end_title(why, Box::new(|| {}));
        return 0;
    }
    if message == wm::WM_NCDESTROY && top_level(hwnd) && !ending() {
        tracing::warn!("title: a window of its own was destroyed while it runs, and not by a close the layer saw; it goes on without that window");
    }
    // What the polls of the stand-in pad would miss (`gameinput::taps`): a press that begins and
    // ends between two of them, and the wheel, which is never "down". The title's procedure gets
    // the messages as before.
    // geneva (24 Dec 2026): the cursor's place, clicks and wheel on the title's menus and map
    // (`menumouse`, adapted from Darner's, GPL-3.0-or-later).
    super::gameinput::menumouse::window_message(hwnd, message, wparam, lparam);
    match message {
        wm::WM_KEYDOWN | wm::WM_SYSKEYDOWN if super::gameinput::taps::new_press(lparam) => {
            if let Some(vk) = super::gameinput::taps::key_of(wparam, lparam) {
                super::gameinput::taps::pressed(vk);
            }
        }
        wm::WM_LBUTTONDOWN => super::gameinput::taps::pressed(0x01),
        wm::WM_RBUTTONDOWN => super::gameinput::taps::pressed(0x02),
        wm::WM_MBUTTONDOWN => super::gameinput::taps::pressed(0x04),
        wm::WM_XBUTTONDOWN => super::gameinput::taps::pressed(if (wparam >> 16) & 1 != 0 { 0x05 } else { 0x06 }),
        wm::WM_MOUSEWHEEL => super::gameinput::mouse::wheel((wparam >> 16) as u16 as i16),
        wm::WM_INPUT => super::gameinput::mouse::counts_in(lparam),
        _ => {}
    }
    // Alt or F10 puts a window into menu mode: the system runs a modal menu
    // loop on the thread that owns the window, which is the title's. The
    // title then stops (no frames, no input) until a key ends the loop, and
    // nothing shows it, since the window has no menu bar;
    // the title aborts itself about half a minute later. A console has no window
    // menu. The mouse still opens it from the title bar.
    if message == wm::WM_SYSCOMMAND && wparam & 0xFFF0 == wm::SC_KEYMENU as usize {
        return 0;
    }
    // The first picture can be a minute away at a first start.
    if top_level(hwnd) && larp_gpu::black_until_shown(hwnd, message, wparam) {
        return 1;
    }
    // Alt+Enter is the layer's (a console title has no such key): the
    // window the picture is shown in becomes a borderless one over its
    // monitor, or goes back.
    if larp_gpu::alt_enter(hwnd, message, wparam, lparam) {
        return 0;
    }
    // geneva (10 Dec 2026): no cursor over the picture while keyboard and mouse play has the
    // mouse (`gameinput::mouse`).
    // When it lets the mouse go the arrow comes back: the window's class has no cursor of its own,
    // so the hidden one would stay.
    if message == wm::WM_SETCURSOR && (lparam & 0xFFFF) as u32 == wm::HTCLIENT && super::gameinput::mouse::on() {
        // SAFETY: a null cursor hides it; the arrow is a system cursor.
        unsafe {
            if super::gameinput::mouse::captured() {
                wm::SetCursor(std::ptr::null_mut());
            } else {
                wm::SetCursor(wm::LoadCursorW(std::ptr::null_mut(), wm::IDC_ARROW));
            }
        }
        return 1;
    }
    // SAFETY: the procedure `hook` stored, called the way the system would.
    unsafe {
        let title = wm::GetPropW(hwnd, TITLE_PROC);
        if message == wm::WM_NCDESTROY {
            wm::RemovePropW(hwnd, TITLE_PROC);
        }
        let title = std::mem::transmute::<*mut c_void, wm::WNDPROC>(title);
        wm::CallWindowProcW(title, hwnd, message, wparam, lparam)
    }
}

/// Set once the title is being ended.
static ENDING: AtomicBool = AtomicBool::new(false);

/// Whether the title is being ended ([`end_title`] was called).
fn ending() -> bool {
    ENDING.load(Ordering::SeqCst)
}

/// Suspends the title as the console does when it ends it, runs `then`
/// (once), then ends the process. Returns at once; later calls do nothing.
pub(crate) fn end_title(why: &'static str, then: Box<dyn FnOnce() + Send>) {
    if ENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    // geneva: the cursor free and Sticky Keys' shortcut back before anything else.
    super::gameinput::mouse::let_go();
    let suspend = routines().clone();
    tracing::info!(routines = suspend.len(), "title: suspending ({why})");
    // Whoever comes first (the routines or the deadline) runs `then`; the
    // other waits for it, so the process never ends halfway through.
    let then = std::sync::Arc::new(Mutex::new(Some(then)));
    let finish = move |how: &str| {
        let mut then = then.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!("title: ending ({how})");
        if let Some(then) = then.take() {
            then();
        }
        end();
    };
    let late = finish.clone();
    // Not on the calling thread: titles hand the suspend to their window
    // thread and wait for it inside the routine.
    std::thread::spawn(move || {
        larp_tracy::thread_name("larp: title suspend routines");
        super::placement::title_thread();
        for (_, routine, context) in suspend {
            routine(1, context as *mut c_void);
        }
        finish("suspended");
    });
    std::thread::spawn(move || {
        std::thread::sleep(SUSPEND_DEADLINE);
        late("did not finish suspending in time");
    });
}

/// Starts `larp` again with `args` (after the title has suspended); the
/// new process waits until this one has ended.
pub(crate) fn relaunch(args: Vec<std::ffi::OsString>) {
    use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
    let mut me: HANDLE = std::ptr::null_mut();
    // SAFETY: an inheritable duplicate of our own process handle.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &mut me,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0;
    let spawned = std::env::current_exe().and_then(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(&args);
        if duplicated {
            larp_core::config::inherit(&mut command, me as usize);
        }
        command.spawn()
    });
    match spawned {
        Ok(child) => tracing::info!(pid = child.id(), ?args, "relaunch: started"),
        Err(e) => tracing::warn!(%e, "relaunch: failed, the title just ends"),
    }
}

/// In a relaunched `larp`: waits (30 s at most) for the process it
/// replaces to be gone, so the two never share the title's files.
pub fn wait_for_previous() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let Some(handle) = larp_core::config::previous() else { return };
    let handle = handle as HANDLE;
    // SAFETY: the inherited process handle the previous process gave us.
    unsafe {
        WaitForSingleObject(handle, 30_000);
        CloseHandle(handle);
    }
}

/// geneva (28 Dec 2026): for the log, once at a start: for how long Windows has run and how its free memory lies. Only looks.
///
/// The same build with the same settings took 5.2 ms (a tenth) longer for a frame of as many draws in a run begun 19 hours after
/// a start of Windows than in one begun 6 minutes after one (27 Dec 2026), and it stays so for hours: what counts is
/// how things stood when the run began. The card's units then wait 2.0 ms for each ms of their work and not 1.6 (seven
/// runs), and in the lab its far reads take 1,200 ns and not 700. That the reason is free memory without whole blocks of
/// 2 MB is likely, not proven. No two runs compare without this line.
pub fn say_free_memory() {
    // SAFETY: only reads a clock.
    let minutes = unsafe { windows_sys::Win32::Media::timeGetTime() } / 60_000;
    match larp_gpu::cushion::free_memory() {
        Some([small, medium, whole, huge]) => tracing::info!(
            "Windows has run for {minutes} min; free memory: {small} MB in pages of 4 KB, {medium} MB of 64 KB, {whole} MB in whole \
             blocks of 2 MB, {huge} MB of 1 GB"
        ),
        None => tracing::info!("Windows has run for {minutes} min; it does not say how its free memory lies"),
    }
}

/// With the setting `whole_blocks`: Windows' free memory put together in whole pieces, before the title and the layer take
/// theirs (`larp_gpu::cushion`).
pub fn gather_free_memory() {
    larp_gpu::cushion::gather();
}

fn end() {
    // Compiled host pipelines kept for the next run.
    larp_gpu::pipeline::save_pipeline_cache();
    // SAFETY: ends this process, as the console ends a suspended title.
    unsafe { TerminateProcess(GetCurrentProcess(), 0) };
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "lifecycle",
        dlls: &[
            "api-ms-win-core-psm-appnotify-*",
            "ext-ms-win-rtcore-ntuser-window-*",
        ],
        exports: vec![
            hle_export!(RegisterAppStateChangeNotification),
            hle_export!(UnregisterAppStateChangeNotification),
            hle_export!(CreateWindowExW),
            hle_export!(CreateWindowExA),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::{RECT, asks_to_close, place, wm};

    #[test]
    fn the_window_is_as_large_on_the_screen_with_the_scale_as_without() {
        let screen = |right, bottom| RECT { left: 0, top: 0, right, bottom };
        // No scale: shrunk to the screen and centred, or as asked.
        assert_eq!(place(&screen(1920, 1040), 96, (0, 0, 3840, 2160)), (36, 0, 1848, 1040));
        assert_eq!(place(&screen(1920, 1040), 96, (40, 30, 1280, 720)), (40, 30, 1280, 720));
        // 3000x1876 at 225%, which the system said was 1333x785 above the task bar: 1333x749 there, 3000x1685 here.
        assert_eq!(place(&screen(3000, 1768), 216, (0, 0, 3840, 2160)), (0, 41, 2999, 1685));
        // One that fits is stretched as the system stretched it, and stays where it was asked for.
        assert_eq!(place(&screen(3840, 2080), 144, (100, 50, 1280, 720)), (150, 75, 1920, 1080));
        let anywhere = place(&screen(3840, 2080), 144, (wm::CW_USEDEFAULT, wm::CW_USEDEFAULT, 1280, 720));
        assert_eq!(anywhere, (wm::CW_USEDEFAULT, wm::CW_USEDEFAULT, 1920, 1080));
        assert_eq!(place(&screen(3000, 1768), 216, (0, 0, wm::CW_USEDEFAULT, 0)), (0, 0, wm::CW_USEDEFAULT, 0));
    }

    /// By hand (it opens a window for a moment): the size on the screen of the title's window, in the screen's own pixels, by a
    /// program that said it knows the scale and by one that did not (`LARP_TEST_UNSAID=1`).
    #[test]
    #[ignore = "opens a window"]
    fn the_size_on_the_screen() {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SetThreadDpiAwarenessContext(context: isize) -> isize;
        }
        if std::env::var_os("LARP_TEST_UNSAID").is_none() {
            super::know_the_screen_s_scale();
        }
        for (w, h) in [(3840, 2160), (1920, 1080), (1280, 720)] {
            let (x, y, w, h) = super::fit(std::ptr::null_mut(), 0, 0, w, h);
            // SAFETY: a plain window of a class of the system's, asked for its place and closed.
            unsafe {
                let name = super::w!("larp window test");
                let class = super::w!("STATIC");
                let style = wm::WS_OVERLAPPEDWINDOW | wm::WS_VISIBLE;
                let null = std::ptr::null_mut();
                let hwnd = wm::CreateWindowExW(0, class, name, style, x, y, w, h, null, null, null, std::ptr::null());
                assert!(!hwnd.is_null());
                let was = SetThreadDpiAwarenessContext(-4);
                let (mut all, mut inside) = (RECT::default(), RECT::default());
                wm::GetWindowRect(hwnd, &mut all);
                wm::GetClientRect(hwnd, &mut inside);
                SetThreadDpiAwarenessContext(was);
                println!("{:?} inside {}x{}", (all.left, all.top, all.right - all.left, all.bottom - all.top), inside.right, inside.bottom);
                wm::DestroyWindow(hwnd);
            }
        }
    }

    #[test]
    fn a_close_message_from_another_program_ends_the_title_like_the_close_button() {
        // The close button, Alt+F4 and the menus: the low four bits of the command are the system's.
        assert!(asks_to_close(wm::WM_SYSCOMMAND, wm::SC_CLOSE as usize));
        assert!(asks_to_close(wm::WM_SYSCOMMAND, wm::SC_CLOSE as usize | 0x2));
        // A script's or the task manager's request.
        assert!(asks_to_close(wm::WM_CLOSE, 0));
    }

    #[test]
    fn other_messages_and_commands_do_not_end_the_title() {
        assert!(!asks_to_close(wm::WM_SYSCOMMAND, wm::SC_KEYMENU as usize));
        assert!(!asks_to_close(wm::WM_SYSCOMMAND, wm::SC_MINIMIZE as usize));
        assert!(!asks_to_close(wm::WM_DESTROY, 0));
        assert!(!asks_to_close(wm::WM_KEYDOWN, wm::SC_CLOSE as usize), "the command's number in another message");
    }
}
