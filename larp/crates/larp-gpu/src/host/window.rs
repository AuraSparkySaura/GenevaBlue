/// A window of the given client size, owned by its own message thread.
fn window(width: u32, height: u32) -> windows::core::Result<HWND> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("larp-window".into())
        .spawn(move || {
            let made = make_window(width, height);
            let ok = made.is_ok();
            let _ = sender.send(made.map(|h| h.0 as usize));
            if ok {
                pump();
            }
        })
        .map_err(|_| windows::core::Error::empty())?;
    let hwnd = receiver
        .recv()
        .map_err(|_| windows::core::Error::empty())??;
    Ok(HWND(hwnd as *mut _))
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if alt_enter(hwnd.0, message, wparam.0, lparam.0) {
        return LRESULT(0);
    }
    // SAFETY: the default handling for our window.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// For the procedure of a window (the title's, through `larp-hle`, or
/// ours), before anything else sees `message`: true if it is Alt+Enter in
/// the window the picture is shown in, which then goes no further. The key
/// switches that window between how it was and one without a frame over all
/// of its monitor ([`switch_borderless`]). The swap chain is not touched
/// here: its buffers follow the window's size a few pictures later
/// (`present_size = window`), or keep the title's and stretch to the window.
pub fn alt_enter(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> bool {
    // Alt held: bit 29 of the key's flags.
    const ALT: isize = 1 << 29;
    // The key was already down: a repeat.
    const REPEAT: isize = 1 << 30;
    const VK_RETURN: usize = 0x0D;
    if message != 0 && message == cover_message() {
        cover(HWND(hwnd));
        return true;
    }
    // (Another size of the screen: it is covered anew.)
    if message == WM_DISPLAYCHANGE && is_covering(HWND(hwnd)) {
        cover(HWND(hwnd));
    }
    let enter = match message {
        WM_SYSKEYDOWN => wparam == VK_RETURN,
        // The character the key makes, which the default procedure would
        // turn into the window menu's key.
        WM_SYSCHAR => wparam == usize::from(b'\r'),
        _ => false,
    };
    if !enter || lparam & ALT == 0 || hwnd as usize != RUNTIME.shown_in.load(Ordering::Acquire) {
        return false;
    }
    if message == WM_SYSKEYDOWN && lparam & REPEAT == 0 {
        switch_borderless(HWND(hwnd));
    }
    true
}

/// The message that has a window cover its screen: the system's number for a name, so that none of the title's own is taken.
fn cover_message() -> u32 {
    static NUMBER: std::sync::LazyLock<u32> = std::sync::LazyLock::new(|| {
        // SAFETY: a terminated name.
        unsafe { RegisterWindowMessageW(w!("geneva: cover the screen")) }
    });
    *NUMBER
}

/// geneva (1 Jan 2027): `borderless = 1`: the window covers its screen from the start. The title's is made so ([`made_to_cover`]); this
/// is for one of the layer's own, and for one the title has given another size since. Sent to the window's own thread, once: a swap
/// chain made again finds the window as the player left it.
fn covers_from_the_start(hwnd: HWND) {
    static DONE: std::sync::Once = std::sync::Once::new();
    if larp_core::config::active().borderless == Some(true) {
        // SAFETY: a message with plain values to a window of this process.
        DONE.call_once(|| unsafe {
            let sent = PostMessageW(Some(hwnd), cover_message(), WPARAM(0), LPARAM(0));
            tracing::info!(sent = sent.is_ok(), "window: over the whole screen from the start (borderless)");
        });
    }
}

/// geneva (2 Jan 2027): for `larp-hle`, which makes the title's windows: the style, the extended style and the place (left, top, width,
/// height) of one that covers the screen from the start (`borderless = 1`), in place of those asked for; `None`: as asked. The first
/// window large enough to play in is made so, and not moved afterwards: nothing is shown before, and the title is sent no size that it
/// does not expect while it still waits for its window.
pub fn made_to_cover(style: u32, ex_style: u32, [_, _, width, height]: [i32; 4]) -> Option<(u32, u32, [i32; 4])> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    static ONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let plays = style & WS_CHILD.0 == 0 && width >= 640 && height >= 360;
    if !plays || larp_core::config::active().borderless != Some(true) || ONE.load(Ordering::Relaxed) {
        return None;
    }
    // SAFETY: a plain question.
    let screen = screen_of(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })?.rcMonitor;
    ONE.store(true, Ordering::Relaxed);
    // (Without `WS_POPUP` the system gives a new window a title bar.)
    let style = style & !(WINDOW_S_FRAME as u32) | WS_POPUP.0;
    let at = [screen.left, screen.top, screen.right - screen.left, screen.bottom - screen.top];
    tracing::info!(width = at[2], height = at[3], "title window: made over the whole screen, without a frame (borderless); Alt+Enter gives it one");
    Some((style, ex_style & !(WINDOW_S_EDGES as u32), at))
}

/// ... and `hwnd`, which was made so: what it was asked for is kept for Alt+Enter.
pub fn was_made_to_cover(hwnd: *mut std::ffi::c_void, style: u32, ex_style: u32, [x, y, width, height]: [i32; 4]) {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    let hwnd = HWND(hwnd);
    // SAFETY: a plain question about a window of this process.
    let Some(screen) = screen_of(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }) else { return };
    let (free, whole) = (screen.rcWork, screen.rcMonitor);
    let middle = |from: i32, to: i32, long: i32| from + ((to - from - long) / 2).max(0);
    let (x, y) = if x == CW_USEDEFAULT || y == CW_USEDEFAULT {
        (middle(free.left, free.right, width), middle(free.top, free.bottom, height))
    } else {
        (x, y)
    };
    // (A placement counts from the corner of what the task bar leaves of the screen.)
    let (left, top) = (x - (free.left - whole.left), y - (free.top - whole.top));
    let placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        showCmd: SW_SHOWNORMAL.0 as u32,
        rcNormalPosition: RECT { left, top, right: left + width, bottom: top + height },
        ..Default::default()
    };
    let was = Windowed { hwnd: hwnd.0 as usize, style: style as isize, ex_style: ex_style as isize, placement };
    *RUNTIME.windowed.lock().unwrap_or_else(|e| e.into_inner()) = Some(was);
}

/// geneva (1 Jan 2027): a window that has shown no picture yet is black and not the white of its class; whether that was the message.
pub fn black_until_shown(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize) -> bool {
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, FillRect, GetStockObject, HBRUSH, HDC};
    if message != WM_ERASEBKGND || RUNTIME.shown_in.load(Ordering::Acquire) != 0 {
        return false;
    }
    let mut client = windows::Win32::Foundation::RECT::default();
    // SAFETY: the window's own thread, with the context the message brings; the brush is the system's.
    unsafe {
        let _ = GetClientRect(HWND(hwnd), &mut client);
        FillRect(HDC(wparam as *mut _), &client, HBRUSH(GetStockObject(BLACK_BRUSH).0));
    }
    true
}

/// How a window was, or was asked for, before it covered its monitor ([`cover`]).
struct Windowed {
    hwnd: usize,
    style: isize,
    ex_style: isize,
    placement: WINDOWPLACEMENT,
}

// SAFETY: a window's handle as a number and plain values.
unsafe impl Send for Windowed {}

/// What of a window's two styles makes its frame.
const WINDOW_S_FRAME: isize = WS_OVERLAPPEDWINDOW.0 as isize;
const WINDOW_S_EDGES: isize = (WS_EX_DLGMODALFRAME.0 | WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0) as isize;

/// Whether `hwnd` is the window that covers its monitor.
fn is_covering(hwnd: HWND) -> bool {
    RUNTIME.windowed.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|was| was.hwnd == hwnd.0 as usize)
}

fn screen_of(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<windows::Win32::Graphics::Gdi::MONITORINFO> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut told = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: room for the answer, whose size is said.
    unsafe { GetMonitorInfoW(monitor, &mut told) }.as_bool().then_some(told)
}

/// Makes `hwnd` a window without a frame over all of its monitor, or, if it
/// is one, puts back its frame, place and size. On the window's thread.
fn switch_borderless(hwnd: HWND) {
    // Not held while the window is moved: that sends it messages.
    let was = RUNTIME.windowed.lock().unwrap_or_else(|e| e.into_inner()).take_if(|was| was.hwnd == hwnd.0 as usize);
    match was {
        Some(was) => uncover(hwnd, &was),
        None => cover(hwnd),
    }
}

/// `hwnd` covers the monitor it is on, without a frame: Windows then hands its pictures to the screen as they are, past its own
/// mixing of the desktop, and draws nothing that lies behind. (True exclusive full screen is not for it: there Intel's library makes up
/// no pictures.) How the window was is kept for [`uncover`]; one that covers its monitor already is left alone. On its thread.
fn cover(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
    // SAFETY: our caller's window, on its own thread; plain calls on it.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return;
        }
        let Some(screen) = screen_of(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) else {
            tracing::warn!("window: its monitor is not known; it stays as it is");
            return;
        };
        let framed = !is_covering(hwnd);
        if framed {
            let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(hwnd, &mut placement).is_err() {
                tracing::warn!("window: its place is not known; it stays as it is");
                return;
            }
            let (style, ex_style) = (GetWindowLongPtrW(hwnd, GWL_STYLE), GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
            // (Before the calls below, which send the window messages.)
            let was = Windowed { hwnd: hwnd.0 as usize, style, ex_style, placement };
            *RUNTIME.windowed.lock().unwrap_or_else(|e| e.into_inner()) = Some(was);
            // (One that was drawn as large as it goes is not that any more: the task bar would stay over it.)
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WINDOW_S_FRAME | WS_MAXIMIZE.0 as isize));
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !WINDOW_S_EDGES);
        }
        let (m, mut now) = (screen.rcMonitor, RECT::default());
        if !framed && GetWindowRect(hwnd, &mut now).is_ok() && now == m {
            return;
        }
        let (width, height) = (m.right - m.left, m.bottom - m.top);
        let moved = SetWindowPos(hwnd, Some(HWND_TOP), m.left, m.top, width, height, SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
        tracing::info!(left = m.left, top = m.top, width, height, moved = moved.is_ok(), "window: over the whole screen, without a frame");
    }
}

/// Gives `hwnd` the frame, place and size it had, or was asked for with. On the window's thread.
fn uncover(hwnd: HWND, was: &Windowed) {
    // (What else has changed of its styles since, as that it is shown, stays.)
    let back = |now: isize, was: isize, bits: isize| now & !bits | was & bits;
    // SAFETY: our caller's window, on its own thread; plain calls on it.
    unsafe {
        let (style, ex_style) = (GetWindowLongPtrW(hwnd, GWL_STYLE), GetWindowLongPtrW(hwnd, GWL_EXSTYLE));
        SetWindowLongPtrW(hwnd, GWL_STYLE, back(style, was.style, WINDOW_S_FRAME | WS_POPUP.0 as isize));
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, back(ex_style, was.ex_style, WINDOW_S_EDGES));
        let _ = SetWindowPlacement(hwnd, &was.placement);
        // The frame put back is drawn.
        let as_it_is = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED;
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, as_it_is);
    }
    tracing::info!("window: with its frame again");
}

fn make_window(width: u32, height: u32) -> windows::core::Result<HWND> {
    const CLASS: PCWSTR = w!("geneva");
    // SAFETY: registers our class once and creates a window of it.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false)?;
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("geneva"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: the standard message loop of this thread's window.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
