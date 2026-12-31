/// What Windows did with the presents of the last while: a count of each answer of
/// `DXGI_FRAME_STATISTICS_MEDIA::CompositionMode`.
struct HowShown {
    since: std::time::Instant,
    /// Composed (by the desktop's compositor), overlay (a plane of the display's own), none,
    /// composition failure.
    modes: [u32; 4],
    /// Presents after which the system told nothing, and the last reason.
    untold: u32,
    why: i32,
}

/// Said every [`HOW_SHOWN_EVERY`] of presenting: how the frames were shown, and what of the
/// window bears on it (its client area in the monitor's own pixels, the monitor's size, the DPI
/// the window thinks it has against the monitor's, its style, whether it is in front). Asked right
/// after each Present, on the presenting thread. It only reads and only says: a swap chain without
/// the interface is said once and not asked again, and no answer is an error of the run.
pub(crate) fn how_shown(swap_chain: &IDXGISwapChain3) {
    const HOW_SHOWN_EVERY: std::time::Duration = std::time::Duration::from_secs(10);
    static MISSING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static SEEN: Mutex<Option<HowShown>> = Mutex::new(None);
    if MISSING.load(Ordering::Relaxed) {
        return;
    }
    let media = match swap_chain.cast::<IDXGISwapChainMedia>() {
        Ok(media) => media,
        Err(e) => {
            if !MISSING.swap(true, Ordering::Relaxed) {
                tracing::info!(error = %e, "present: how the frames are shown cannot be asked (no IDXGISwapChainMedia; said once)");
            }
            return;
        }
    };
    let mut told = DXGI_FRAME_STATISTICS_MEDIA::default();
    // SAFETY: room for the statistics.
    let asked = unsafe { media.GetFrameStatisticsMedia(&mut told) };
    let ended = {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = || HowShown { since: std::time::Instant::now(), modes: [0; 4], untold: 0, why: 0 };
        let now = seen.get_or_insert_with(fresh);
        match asked {
            Ok(()) => match now.modes.get_mut(told.CompositionMode.0 as usize) {
                Some(count) => *count += 1,
                None => now.untold += 1,
            },
            Err(e) => {
                now.untold += 1;
                now.why = e.code().0;
            }
        }
        if now.since.elapsed() >= HOW_SHOWN_EVERY { seen.replace(fresh()) } else { None }
    };
    let Some(ended) = ended else { return };
    hardware_composition(swap_chain);
    let window = window_as_shown().unwrap_or_default();
    tracing::info!(
        composed = ended.modes[0],
        overlay = ended.modes[1],
        none = ended.modes[2],
        composition_failure = ended.modes[3],
        untold = ended.untold,
        why_untold = format_args!("{:#010x}", ended.why as u32),
        client = format_args!("{}x{}", window.client.0, window.client.1),
        monitor = format_args!("{}x{}", window.monitor.0, window.monitor.1),
        window_dpi = window.dpi,
        monitor_dpi = window.monitor_dpi,
        style = format_args!("{:#010x}", window.style),
        in_front = window.in_front,
        "present: how Windows showed the frames of the last 10 s"
    );
}

/// Once: what the output the window is on says of its hardware's composition
/// (`DXGI_HARDWARE_COMPOSITION_SUPPORT_FLAGS`: 1 on the whole screen, 2 in a window, 4 the
/// cursor is stretched with it).
fn hardware_composition(swap_chain: &IDXGISwapChain3) {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if SAID.swap(true, Ordering::Relaxed) {
        return;
    }
    // SAFETY: plain queries of our swap chain and its output.
    let flags = unsafe {
        swap_chain
            .GetContainingOutput()
            .and_then(|output| output.cast::<IDXGIOutput6>())
            .and_then(|output| output.CheckHardwareCompositionSupport())
    };
    match flags {
        Ok(flags) => tracing::info!(flags, "present: the output's hardware composition support"),
        Err(e) => tracing::info!(error = %e, "present: the output's hardware composition support is not known"),
    }
}

/// The picture's window, asked by a thread that knows each monitor's DPI.
#[derive(Default)]
struct AsShown {
    client: (i32, i32),
    monitor: (i32, i32),
    /// What the window takes the DPI to be: 96 where Windows stretches what it shows.
    dpi: u32,
    monitor_dpi: u32,
    style: u32,
    in_front: bool,
}

fn window_as_shown() -> Option<AsShown> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
        fn GetDpiForWindow(window: *mut std::ffi::c_void) -> u32;
    }
    #[link(name = "shcore")]
    unsafe extern "system" {
        fn GetDpiForMonitor(monitor: *mut std::ffi::c_void, kind: u32, x: *mut u32, y: *mut u32) -> i32;
    }
    let hwnd = HWND(RUNTIME.shown_in.load(Ordering::Acquire) as *mut _);
    if hwnd.0.is_null() {
        return None;
    }
    // SAFETY: plain queries of a window of this process, none of which sends it a message; the
    // thread's context is put back as it was.
    unsafe {
        // `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
        let was = SetThreadDpiAwarenessContext(-4);
        let mut client = RECT::default();
        let sized = GetClientRect(hwnd, &mut client);
        let near = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let known = GetMonitorInfoW(near, &mut info).as_bool();
        let (mut x, mut y) = (0u32, 0u32);
        // `MDT_EFFECTIVE_DPI`.
        let asked = GetDpiForMonitor(near.0, 0, &mut x, &mut y);
        let shown = AsShown {
            client: (client.right - client.left, client.bottom - client.top),
            monitor: (info.rcMonitor.right - info.rcMonitor.left, info.rcMonitor.bottom - info.rcMonitor.top),
            dpi: GetDpiForWindow(hwnd.0),
            monitor_dpi: if asked >= 0 { y } else { 0 },
            style: GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
            in_front: GetForegroundWindow() == hwnd,
        };
        if was != 0 {
            SetThreadDpiAwarenessContext(was);
        }
        (sized.is_ok() && known).then_some(shown)
    }
}
