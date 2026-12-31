//! geneva (1 Jan 2027): a panel in the middle of the title's window that says what a long wait is for, while there is no swap
//! chain to show a picture with.
//!
//! It is drawn into the window itself. A window of our own would be taken for the title's by whatever looks for that one,
//! and would have to be kept above it and out of the keyboard's way. What the panel drew is gone with the first picture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::w;

/// A wait that ends sooner is not worth a panel.
const QUICK: Duration = Duration::from_millis(1500);
const EVERY: Duration = Duration::from_millis(50);

/// What it says. The lines are wrapped to its width.
#[derive(Clone, Copy)]
pub(crate) struct Words {
    pub heading: &'static str,
    pub lines: &'static [&'static str],
}

/// The wait: it ends when this is dropped, and with it all drawing into the window.
pub(crate) struct Wait {
    over: Arc<AtomicBool>,
    drawing: Option<JoinHandle<()>>,
}

impl Drop for Wait {
    fn drop(&mut self) {
        self.over.store(true, Relaxed);
        if let Some(drawing) = self.drawing.take() {
            drawing.thread().unpark();
            let _ = drawing.join();
        }
    }
}

/// Says `words` in `window` if the wait lasts.
pub(crate) fn over(window: HWND, words: Words) -> Wait {
    let over = Arc::new(AtomicBool::new(false));
    let (ends, mut panel) = (over.clone(), Panel { window: window.0 as usize, words, began: Instant::now(), client: [0; 2] });
    let drawing = std::thread::Builder::new().name("larp-wait-panel".into()).spawn(move || {
        in_the_screen_s_pixels();
        while !ends.load(Relaxed) {
            if panel.began.elapsed() >= QUICK {
                panel.show();
            }
            std::thread::park_timeout(EVERY);
        }
    });
    let drawing = drawing.map_err(|e| tracing::warn!(error = %e, "no thread to say in the window what the wait is for")).ok();
    Wait { over, drawing }
}

/// This thread's sizes and places from here on, whatever the process said of itself.
fn in_the_screen_s_pixels() {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetThreadDpiAwarenessContext(context: isize) -> isize;
    }
    // SAFETY: a plain call. (-4: `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.)
    unsafe { SetThreadDpiAwarenessContext(-4) };
}

struct Panel {
    window: usize,
    words: Words,
    began: Instant,
    /// The window's size when it was last drawn.
    client: [i32; 2],
}

/// Its size at a scale of 1, and the margin inside and around it.
const SIZE: [f32; 2] = [600.0, 214.0];
const EDGE: f32 = 26.0;

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}
const BLACK: COLORREF = rgb(0, 0, 0);
// (Those of `crate::overlay`.)
const BACK: COLORREF = rgb(16, 18, 24);
const FRAME: COLORREF = rgb(52, 58, 70);
const HEADING: COLORREF = rgb(238, 241, 246);
const TEXT: COLORREF = rgb(196, 203, 214);
const DIM: COLORREF = rgb(128, 138, 152);
const TRACK: COLORREF = rgb(38, 43, 54);
const LIGHT: COLORREF = rgb(146, 210, 255);

/// "0:07", "12:30".
fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Where the bar's light part is after `at`, as parts of the bar: it runs through it once in 1.8 s.
fn light(at: Duration) -> [f32; 2] {
    const LONG: f32 = 0.28;
    let from = (at.as_secs_f32() % 1.8) / 1.8 * (1.0 + LONG) - LONG;
    [from.max(0.0), (from + LONG).min(1.0)]
}

/// The scale at which the panel and its margin fit a window of `client` on a screen of `dpi`; `None` where it could not be read.
fn scale(client: [i32; 2], dpi: u32) -> Option<f32> {
    let fits = client[0] as f32 / (SIZE[0] + 2.0 * EDGE);
    let fits = fits.min(client[1] as f32 / (SIZE[1] + 2.0 * EDGE));
    let scale = (dpi.max(96) as f32 / 96.0).min(fits);
    (scale >= 0.6).then_some(scale)
}

impl Panel {
    fn show(&mut self) {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetDpiForWindow(hwnd: HWND) -> u32;
        }
        let window = HWND(self.window as *mut _);
        let mut all = RECT::default();
        // SAFETY: a window of this process, or none any more, which these calls say; every object made here is let go here.
        unsafe {
            let _ = GetClientRect(window, &mut all);
            let client = [all.right, all.bottom];
            let Some(scale) = scale(client, GetDpiForWindow(window)) else { return };
            let [wide, high] = SIZE.map(|n| (n * scale).round() as i32);
            let screen = GetDC(Some(window));
            if screen.is_invalid() {
                return;
            }
            // (At another size the panel stands elsewhere.)
            if client != self.client {
                self.client = client;
                fill(screen, &all, BLACK);
            }
            let dc = CreateCompatibleDC(Some(screen));
            let picture = CreateCompatibleBitmap(screen, wide, high);
            let was = SelectObject(dc, picture.into());
            self.draw(dc, [wide, high], scale);
            let _ = BitBlt(screen, (client[0] - wide) / 2, (client[1] - high) / 2, wide, high, Some(dc), 0, 0, SRCCOPY);
            SelectObject(dc, was);
            let _ = DeleteObject(picture.into());
            let _ = DeleteDC(dc);
            ReleaseDC(Some(window), screen);
        }
    }

    /// # Safety
    /// `dc` is a live context of this thread's with a picture of `size` in it.
    unsafe fn draw(&self, dc: HDC, [wide, high]: [i32; 2], scale: f32) {
        let px = |n: f32| (n * scale).round() as i32;
        let waited = self.began.elapsed();
        // SAFETY: plain drawing into the given context; the fonts are let go after they were taken out of it.
        unsafe {
            let thin = px(1.0).max(1);
            fill(dc, &RECT { left: 0, top: 0, right: wide, bottom: high }, FRAME);
            fill(dc, &RECT { left: thin, top: thin, right: wide - thin, bottom: high - thin }, BACK);
            SetBkMode(dc, TRANSPARENT);
            let mut at = RECT { left: px(EDGE), top: px(20.0), right: wide - px(EDGE), bottom: high };
            let (large, plain) = (font(px(22.0), 600), font(px(15.5), 400));
            let was = SelectObject(dc, large.into());
            SetTextColor(dc, DIM);
            write(dc, &clock(waited.as_secs()), at, DT_RIGHT | DT_SINGLELINE);
            SetTextColor(dc, HEADING);
            let heading = RECT { right: at.right - px(80.0), ..at };
            at.top += write(dc, self.words.heading, heading, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS) + px(8.0);
            SelectObject(dc, plain.into());
            SetTextColor(dc, TEXT);
            for line in self.words.lines {
                at.top += write(dc, line, at, DT_LEFT | DT_WORDBREAK) + px(3.0);
            }
            let bar = RECT { left: at.left, top: high - px(EDGE + 4.0), right: at.right, bottom: high - px(EDGE) };
            if let Some(status) = crate::host::caption_status_now() {
                SetTextColor(dc, DIM);
                let above = RECT { top: bar.top - px(28.0), ..at };
                write(dc, &status, above, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);
            }
            SelectObject(dc, was);
            let _ = DeleteObject(large.into());
            let _ = DeleteObject(plain.into());
            fill(dc, &bar, TRACK);
            let [from, to] = light(waited).map(|n| bar.left + (n * (bar.right - bar.left) as f32).round() as i32);
            fill(dc, &RECT { left: from, right: to, ..bar }, LIGHT);
        }
    }
}

/// # Safety
/// `dc` is a live context of this thread's.
unsafe fn fill(dc: HDC, area: &RECT, colour: COLORREF) {
    // SAFETY: a brush of ours, let go after its one use.
    unsafe {
        let brush = CreateSolidBrush(colour);
        FillRect(dc, area, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// Writes `text` into `area` and returns its height.
///
/// # Safety
/// `dc` is a live context of this thread's.
unsafe fn write(dc: HDC, text: &str, mut area: RECT, how: DRAW_TEXT_FORMAT) -> i32 {
    let mut text: Vec<u16> = text.encode_utf16().collect();
    // SAFETY: the text and the place outlive the call.
    unsafe { DrawTextW(dc, &mut text, &mut area, how | DT_NOPREFIX) }
}

fn font(high: i32, weight: i32) -> HFONT {
    let (set, how) = (DEFAULT_CHARSET, CLEARTYPE_QUALITY);
    // SAFETY: plain values and a name that ends in 0.
    unsafe {
        CreateFontW(-high, 0, 0, 0, weight, 0, 0, 0, set, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, how, u32::from(DEFAULT_PITCH.0), w!("Segoe UI"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_the_bar_and_the_scale() {
        assert_eq!([0, 7, 61, 750].map(clock), ["0:00", "0:07", "1:01", "12:30"]);
        for ms in (0..4000).step_by(37) {
            let [from, to] = light(Duration::from_millis(ms));
            assert!((0.0..=1.0).contains(&from) && from <= to && to <= 1.0, "{ms}: {from} {to}");
        }
        assert_eq!(scale([2999, 1685], 216), Some(2.25));
        assert_eq!(scale([1280, 720], 0), Some(1.0));
        assert!(scale([500, 300], 96).is_some_and(|s| s < 0.8));
        assert_eq!(scale([0, 0], 96), None);
    }

    #[test]
    fn a_wait_ends_with_its_thread() {
        let began = Instant::now();
        let wait = over(HWND::default(), Words { heading: "", lines: &[] });
        let seen = wait.over.clone();
        drop(wait);
        assert_eq!(Arc::strong_count(&seen), 1, "the thread is still there");
        assert!(began.elapsed() < QUICK);
    }

    /// Opens a window for some seconds and saves what stands in it: `LARP_PANEL_SHOT=<file.bmp> .. waitpanel --include-ignored`.
    #[test]
    #[ignore = "opens a window"]
    fn the_panel_is_seen() {
        use windows::Win32::UI::WindowsAndMessaging::*;
        let path = std::env::var("LARP_PANEL_SHOT").expect("LARP_PANEL_SHOT");
        let (w, h) = (1600, 900);
        in_the_screen_s_pixels();
        // SAFETY: a window of this thread's, and drawing calls with objects made and let go here.
        unsafe {
            let style = WS_POPUP | WS_VISIBLE;
            let hwnd = CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("geneva"), style, 200, 200, w, h, None, None, None, None).unwrap();
            crate::host::caption_status(Some("Loading, not stuck: 2518 of 13819 shaders ready".into()));
            let wait = over(hwnd, crate::xefg::SETTING_UP);
            let until = Instant::now() + Duration::from_secs(4);
            while Instant::now() < until {
                let mut message = MSG::default();
                while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&message);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(wait);
            crate::xefg::tests::save_picture(hwnd, &path);
            let _ = DestroyWindow(hwnd);
        }
    }
}
