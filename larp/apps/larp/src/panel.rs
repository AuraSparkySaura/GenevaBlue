//! The window with the settings a player may change (`larp_core::config::player`): before a start by a launcher or a double
//! click, and by itself with `geneva settings`.
//!
//! It is drawn with the system's plain drawing calls on a thread of its own, and gone before the title is loaded: whatever looks
//! for the title's window takes the first one this process shows.

use anyhow::{Context, Result};
use larp_core::config::player::{self, Choices, GROUPS};
use std::cell::RefCell;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::w;

/// What stands on the button that ends it.
#[derive(Clone, Copy, PartialEq)]
pub enum For {
    AStart,
    Itself,
}

/// Shows the window until it is left; `true`: by its button. What was changed is in `choices` either way. `trouble`: what
/// the last start had with Intel's frame generation, for its row.
pub fn show(choices: &mut Choices, what_for: For, trouble: Option<&'static str>) -> Result<bool> {
    let panel = Panel::new(choices.clone(), what_for, trouble);
    let window = std::thread::Builder::new().name("geneva-settings".into()).spawn(move || run(panel))?;
    let (chosen, by_the_button) = window.join().map_err(|_| anyhow::anyhow!("the settings window stopped"))??;
    *choices = chosen;
    Ok(by_the_button)
}

/// Whether a key that asks for the window is held: it can be switched off, and a launcher has no place to switch it on again.
pub fn asked_for() -> bool {
    // SAFETY: a plain query.
    unsafe { GetAsyncKeyState(i32::from(VK_SHIFT)) < 0 }
}

// Sizes and places at a scale of 1.
const WIDE: f32 = 980.0;
const EDGE: f32 = 28.0;
/// Where the right part begins, which says what the row is about.
const SIDE: f32 = 612.0;
const TOP: f32 = 6.0;
const HEAD: f32 = 36.0;
const ROW: f32 = 32.0;
const FOOT: f32 = 68.0;
/// The box of a row's value, from its left to its right arrow.
const VALUE: [f32; 2] = [330.0, SIDE - 24.0];

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}
// (Those of the menu in play.)
const BACK: u32 = rgb(16, 18, 24);
const FRAME: u32 = rgb(52, 58, 70);
const HEADING: u32 = rgb(238, 241, 246);
const TEXT: u32 = rgb(196, 203, 214);
const DIM: u32 = rgb(136, 146, 160);
const FAINT: u32 = rgb(74, 82, 97);
const UNDER: u32 = rgb(32, 37, 47);
const LIGHT: u32 = rgb(146, 210, 255);

/// A place of the window something can be done at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    Row(usize),
    Less(usize),
    More(usize),
    Ask,
    Back,
    Go,
}

impl Spot {
    /// What the keys stand on when the mouse is here.
    fn whole(self) -> Spot {
        match self {
            Spot::Less(row) | Spot::More(row) => Spot::Row(row),
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Area {
    const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Area {
        Area { left, top, right, bottom }
    }

    fn has(&self, [x, y]: [f32; 2]) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

/// Where the groups' names and the rows begin, from the top.
fn places() -> (Vec<f32>, Vec<f32>) {
    let (mut heads, mut rows, mut y) = (Vec::new(), Vec::new(), TOP);
    for group in &GROUPS {
        heads.push(y);
        y += HEAD;
        for _ in group.rows {
            rows.push(y);
            y += ROW;
        }
    }
    (heads, rows)
}

/// Where the lowest part begins.
fn foot() -> f32 {
    places().1.last().expect("rows") + ROW + 14.0
}

fn size() -> [f32; 2] {
    [WIDE, foot() + FOOT]
}

fn ask_area() -> Area {
    Area::new(EDGE - 8.0, foot() + 16.0, 340.0, foot() + 52.0)
}

fn back_area() -> Area {
    Area::new(WIDE - EDGE - 292.0, foot() + 16.0, WIDE - EDGE - 152.0, foot() + 52.0)
}

fn go_area() -> Area {
    Area::new(WIDE - EDGE - 140.0, foot() + 16.0, WIDE - EDGE, foot() + 52.0)
}

fn spot(at: [f32; 2]) -> Option<Spot> {
    for (n, &top) in places().1.iter().enumerate() {
        if Area::new(EDGE - 8.0, top, VALUE[1] + 8.0, top + ROW).has(at) {
            return Some(match at[0] {
                x if x < VALUE[0] => Spot::Row(n),
                x if x < (VALUE[0] + VALUE[1]) / 2.0 => Spot::Less(n),
                _ => Spot::More(n),
            });
        }
    }
    [(ask_area(), Spot::Ask), (back_area(), Spot::Back), (go_area(), Spot::Go)].into_iter().find(|(area, _)| area.has(at)).map(|(_, s)| s)
}

/// The row of the pictures between the drawn ones.
const BETWEEN: &str = "frame_generation";

struct Panel {
    choices: Choices,
    what_for: For,
    trouble: Option<&'static str>,
    /// What the keys stand on, and what the right part tells of.
    at: Spot,
    /// Where the mouse button went down.
    held: Option<Spot>,
    mouse: Option<[i32; 2]>,
    /// It is left: by its button or not.
    left: Option<bool>,
}

impl Panel {
    fn new(choices: Choices, what_for: For, trouble: Option<&'static str>) -> Panel {
        let at = Spot::Row(if trouble.is_some() { player::number(BETWEEN).unwrap_or(0) } else { 0 });
        Panel { choices, what_for, trouble, at, held: None, mouse: None, left: None }
    }

    fn act(&mut self, spot: Spot) {
        self.at = spot.whole();
        match spot {
            Spot::Row(_) => {}
            Spot::Less(row) => self.choices.step(row, false),
            Spot::More(row) => self.choices.step(row, true),
            Spot::Ask => self.choices.ask = !self.choices.ask,
            Spot::Back => self.choices.set_back(),
            Spot::Go => self.left = Some(true),
        }
    }

    /// What the keys go through, in order.
    fn stops(&self) -> Vec<Spot> {
        let ask = (self.what_for == For::AStart || !self.choices.ask).then_some(Spot::Ask);
        (0..player::rows().count()).map(Spot::Row).chain(ask).chain([Spot::Back, Spot::Go]).collect()
    }

    fn key(&mut self, key: u16) {
        let go_by = |on: bool| {
            let stops = self.stops();
            let now = stops.iter().position(|&s| s == self.at).unwrap_or(0);
            stops[(now + if on { 1 } else { stops.len() - 1 }) % stops.len()]
        };
        match (key, self.at) {
            (VK_DOWN | VK_TAB, _) => self.at = go_by(true),
            (VK_UP, _) => self.at = go_by(false),
            (VK_LEFT, Spot::Row(row)) => self.act(Spot::Less(row)),
            (VK_RIGHT, Spot::Row(row)) => self.act(Spot::More(row)),
            (VK_LEFT, Spot::Go) => self.at = Spot::Back,
            (VK_RIGHT, Spot::Back) => self.at = Spot::Go,
            (VK_SPACE | VK_RETURN, at @ (Spot::Ask | Spot::Back | Spot::Go)) => self.act(at),
            (VK_RETURN, _) => self.act(Spot::Go),
            (VK_ESCAPE, _) => self.left = Some(false),
            _ => {}
        }
    }

    /// Heading and lines of the right part. A line and whether it is a name.
    fn says(&self) -> (&'static str, Vec<(String, Ink)>) {
        match self.at.whole() {
            Spot::Ask => (
                "Show this before every start",
                vec![("Without it the game starts at once. Hold Shift while it starts to see this window again.".into(), Ink::Plain)],
            ),
            Spot::Back => ("Set all back", vec![("Every row as geneva came. Your saves are not touched.".into(), Ink::Plain)]),
            Spot::Go if self.what_for == For::Itself => ("Done", vec![("What you changed counts from the next start.".into(), Ink::Plain)]),
            Spot::Go => (
                "Play",
                vec![("What you changed is kept for the next starts too, also when geneva is updated.".into(), Ink::Plain)],
            ),
            Spot::Row(n) | Spot::Less(n) | Spot::More(n) => {
                let row = player::row(n);
                let mut lines = vec![(row.about.to_owned(), Ink::Plain)];
                if let Some(said) = self.trouble.filter(|_| row.key == BETWEEN && self.choices.name(n) != "Off") {
                    lines.push((said.to_owned(), Ink::Note));
                }
                if let Some(choice) = self.choices.now(n).map(|c| &row.choices[c]).filter(|c| !c.note.is_empty()) {
                    lines.push((choice.name.to_owned(), Ink::Name));
                    lines.push((choice.note.to_owned(), Ink::Plain));
                }
                if self.choices.is_changed(n) {
                    let mut own = self.choices.clone();
                    own.set_back();
                    lines.push((format!("Changed by you. geneva came with: {}.", own.name(n)), Ink::Note));
                }
                (row.label, lines)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Ink {
    Plain,
    Name,
    Note,
}

/// The fonts, and the scale everything is drawn at.
struct Canvas {
    dc: HDC,
    scale: f32,
    fonts: [HFONT; 5],
}

#[derive(Clone, Copy)]
enum Font {
    Group,
    Row,
    Strong,
    Title,
    Arrow,
}

impl Canvas {
    /// # Safety
    /// `dc` lives as long as this does.
    unsafe fn new(dc: HDC, scale: f32) -> Canvas {
        let font = |high: f32, weight: i32| {
            // SAFETY: plain values and a name that ends in 0.
            unsafe {
                CreateFontW(
                    -(high * scale).round() as i32, 0, 0, 0, weight, 0, 0, 0, u32::from(DEFAULT_CHARSET), u32::from(OUT_DEFAULT_PRECIS),
                    u32::from(CLIP_DEFAULT_PRECIS), u32::from(CLEARTYPE_QUALITY), u32::from(DEFAULT_PITCH), w!("Segoe UI"),
                )
            }
        };
        // SAFETY: a live context, as promised.
        unsafe { SetBkMode(dc, TRANSPARENT as i32) };
        Canvas { dc, scale, fonts: [font(13.5, 600), font(15.0, 400), font(15.0, 600), font(20.0, 600), font(21.0, 400)] }
    }

    fn rect(&self, a: Area) -> RECT {
        let px = |n: f32| (n * self.scale).round() as i32;
        RECT { left: px(a.left), top: px(a.top), right: px(a.right), bottom: px(a.bottom) }
    }

    fn fill(&self, area: Area, colour: u32) {
        let area = self.rect(area);
        // SAFETY: a brush of ours, let go after its one use.
        unsafe {
            let brush = CreateSolidBrush(colour);
            FillRect(self.dc, &area, brush);
            DeleteObject(brush);
        }
    }

    /// A thin line of the screen's own pixels inside `area`.
    fn frame(&self, area: Area, colour: u32, thick: f32) {
        let t = (thick * self.scale).round().max(1.0) / self.scale;
        self.fill(Area { bottom: area.top + t, ..area }, colour);
        self.fill(Area { top: area.bottom - t, ..area }, colour);
        self.fill(Area { right: area.left + t, ..area }, colour);
        self.fill(Area { left: area.right - t, ..area }, colour);
    }

    /// Writes `text` and returns how high it stands.
    fn write(&self, text: &str, area: Area, font: Font, colour: u32, how: u32) -> f32 {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut area = self.rect(area);
        // SAFETY: the text and the place outlive the calls, and the font is taken out again before it is let go.
        let high = unsafe {
            let was = SelectObject(self.dc, self.fonts[font as usize]);
            SetTextColor(self.dc, colour);
            let high = DrawTextW(self.dc, text.as_ptr(), text.len() as i32, &mut area, how | DT_NOPREFIX);
            SelectObject(self.dc, was);
            high
        };
        high as f32 / self.scale
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: fonts of ours, in no context any more.
        self.fonts.iter().for_each(|&font| unsafe {
            DeleteObject(font);
        });
    }
}

const ONE_LINE: u32 = DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;

impl Panel {
    /// Draws all of it.
    fn draw(&self, on: &Canvas) {
        let [wide, high] = size();
        on.fill(Area::new(0.0, 0.0, wide, high), BACK);
        let (heads, rows) = places();
        for (group, &top) in GROUPS.iter().zip(&heads) {
            on.write(group.name, Area::new(EDGE, top, VALUE[0], top + HEAD - 5.0), Font::Group, DIM, DT_SINGLELINE | DT_BOTTOM);
        }
        for (n, &top) in rows.iter().enumerate() {
            self.draw_row(on, n, top);
        }
        let thin = 1.0 / on.scale;
        on.fill(Area::new(SIDE, 0.0, SIDE + thin, foot()), FRAME);
        on.fill(Area::new(0.0, foot(), wide, foot() + thin), FRAME);
        self.draw_side(on);
        self.draw_foot(on);
    }

    fn draw_row(&self, on: &Canvas, n: usize, top: f32) {
        let row = player::row(n);
        let here = self.at == Spot::Row(n);
        if here {
            on.fill(Area::new(EDGE - 8.0, top, VALUE[1] + 8.0, top + ROW), UNDER);
        }
        on.write(row.label, Area::new(EDGE, top, VALUE[0], top + ROW), Font::Row, if here { HEADING } else { TEXT }, DT_LEFT | ONE_LINE);
        let (now, last) = (self.choices.now(n), row.choices.len() - 1);
        let ends = |end: usize| last > 1 && now == Some(end);
        let arrow = |ends: bool| if ends { FAINT } else if here { HEADING } else { DIM };
        // (The arrow signs stand low in their line.)
        let line = Area::new(VALUE[0], top - 4.0, VALUE[1], top + ROW - 6.0);
        on.write("\u{2039}", line, Font::Arrow, arrow(ends(0)), DT_LEFT | ONE_LINE);
        on.write("\u{203A}", line, Font::Arrow, arrow(ends(last)), DT_RIGHT | ONE_LINE);
        let colour = if self.choices.is_changed(n) { LIGHT } else if here { HEADING } else { TEXT };
        on.write(self.choices.name(n), Area::new(VALUE[0] + 20.0, top, VALUE[1] - 20.0, top + ROW - 5.0), Font::Row, colour, DT_CENTER | ONE_LINE);
        // Which one of how many it is.
        let (many, between) = (row.choices.len() as f32, 3.0);
        let one = (110.0 - between * (many - 1.0)) / many;
        let from = (VALUE[0] + VALUE[1]) / 2.0 - 55.0;
        for i in 0..row.choices.len() {
            let left = from + i as f32 * (one + between);
            on.fill(Area::new(left, top + ROW - 7.0, left + one, top + ROW - 5.0), if now == Some(i) { colour } else { FRAME });
        }
    }

    fn draw_side(&self, on: &Canvas) {
        let (heading, lines) = self.says();
        let mut at = Area::new(SIDE + 26.0, 22.0, WIDE - EDGE, foot());
        at.top += on.write(heading, at, Font::Title, HEADING, DT_LEFT | DT_WORDBREAK) + 10.0;
        for (line, ink) in lines {
            let (font, colour, after) = match ink {
                Ink::Plain => (Font::Row, TEXT, 14.0),
                Ink::Name => (Font::Strong, HEADING, 3.0),
                Ink::Note => (Font::Row, LIGHT, 14.0),
            };
            at.top += on.write(&line, at, font, colour, DT_LEFT | DT_WORDBREAK) + after;
        }
    }

    fn draw_foot(&self, on: &Canvas) {
        let here = |spot: Spot| self.at == spot;
        if self.what_for == For::AStart || !self.choices.ask {
            let area = ask_area();
            if here(Spot::Ask) {
                on.fill(area, UNDER);
            }
            let middle = (area.top + area.bottom) / 2.0;
            let tick = Area::new(EDGE, middle - 8.0, EDGE + 16.0, middle + 8.0);
            on.frame(tick, if here(Spot::Ask) { HEADING } else { DIM }, 1.0);
            if self.choices.ask {
                on.fill(Area::new(tick.left + 4.0, tick.top + 4.0, tick.right - 4.0, tick.bottom - 4.0), LIGHT);
            }
            on.write("Show this before every start", Area { left: EDGE + 28.0, ..area }, Font::Row, TEXT, DT_LEFT | ONE_LINE);
        }
        let back = back_area();
        on.frame(back, if here(Spot::Back) { LIGHT } else { FRAME }, 1.0);
        on.write("Set all back", back, Font::Row, if self.choices.changed() { TEXT } else { DIM }, DT_CENTER | ONE_LINE);
        let go = go_area();
        on.fill(go, LIGHT);
        if here(Spot::Go) {
            on.frame(Area::new(go.left - 4.0, go.top - 4.0, go.right + 4.0, go.bottom + 4.0), LIGHT, 1.0);
        }
        let word = if self.what_for == For::AStart { "Play" } else { "Done" };
        on.write(word, go, Font::Strong, BACK, DT_CENTER | ONE_LINE);
    }
}

/// The scale at which the window fits a screen's free part of `work` with a title bar of `bar`, on a screen of `dpi`.
fn scale(work: [i32; 2], bar: i32, dpi: u32) -> f32 {
    let [wide, high] = size();
    let fits = (work[0] as f32 / wide).min((work[1] - bar) as f32 / high) * 0.98;
    (dpi.max(96) as f32 / 96.0).min(fits).max(0.5)
}

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;

/// The window's size on the screen it stands on, and there in the middle.
///
/// # Safety
/// `hwnd` is a window of this thread's.
unsafe fn place(hwnd: HWND) {
    // SAFETY: plain queries into places of ours, about a live window.
    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut screen = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
        GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut screen);
        let work = screen.rcWork;
        let around = |client: [i32; 2]| {
            let mut r = RECT { left: 0, top: 0, right: client[0], bottom: client[1] };
            AdjustWindowRectExForDpi(&mut r, STYLE, 0, 0, dpi);
            [r.right - r.left, r.bottom - r.top]
        };
        let scale = scale([work.right - work.left, work.bottom - work.top], around([0, 0])[1], dpi);
        let [w, h] = around(size().map(|n| (n * scale).round() as i32));
        let (x, y) = ((work.left + work.right - w) / 2, (work.top + work.bottom - h) / 2);
        SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// The scale the window is drawn at now.
///
/// # Safety
/// A plain query: any handle will do.
unsafe fn scale_of(hwnd: HWND) -> f32 {
    let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: `client` receives the size.
    unsafe { GetClientRect(hwnd, &mut client) };
    (client.right as f32 / WIDE).max(0.1)
}

/// # Safety
/// `hwnd` is a window of this thread's that asked to be painted.
unsafe fn paint(hwnd: HWND, panel: &Panel) {
    // SAFETY: every object made here is let go here, after it was taken out of its context.
    unsafe {
        let mut what = std::mem::zeroed::<PAINTSTRUCT>();
        let screen = BeginPaint(hwnd, &mut what);
        let scale = scale_of(hwnd);
        let [wide, high] = size().map(|n| (n * scale).ceil() as i32 + 1);
        let dc = CreateCompatibleDC(screen);
        let picture = CreateCompatibleBitmap(screen, wide, high);
        let was = SelectObject(dc, picture);
        panel.draw(&Canvas::new(dc, scale));
        BitBlt(screen, 0, 0, wide, high, dc, 0, 0, SRCCOPY);
        SelectObject(dc, was);
        DeleteObject(picture);
        DeleteDC(dc);
        EndPaint(hwnd, &what);
    }
}

unsafe extern "system" fn messages(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: what is kept with the window is the cell `run` holds until its window is gone; what the system hands over is as
    // it documents it. (A message sent while another is worked on finds the cell taken and goes the usual way.)
    unsafe {
        if message == WM_NCCREATE {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*(lparam as *const CREATESTRUCTW)).lpCreateParams as isize);
        }
        let cell = (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<Panel>).as_ref();
        let usual = || DefWindowProcW(hwnd, message, wparam, lparam);
        let Some(mut panel) = cell.and_then(|c| c.try_borrow_mut().ok()) else { return usual() };
        let at = || [lparam as i16 as i32, (lparam >> 16) as i16 as i32];
        let under = |at: [i32; 2]| spot(at.map(|n| n as f32 / scale_of(hwnd)));
        let before = (panel.choices.clone(), panel.at);
        match message {
            WM_PAINT => paint(hwnd, &panel),
            WM_ERASEBKGND => return 1,
            WM_MOUSEMOVE => {
                // (It also comes when a window opens under a mouse that lies still.)
                let moved = panel.mouse.replace(at()).is_some_and(|was| was != at());
                if let (true, Some(spot)) = (moved, under(at())) {
                    panel.at = spot.whole();
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                panel.held = under(at());
                SetCapture(hwnd);
            }
            WM_LBUTTONUP => {
                let held = panel.held.take();
                if let Some(spot) = under(at()).filter(|&s| held == Some(s)) {
                    panel.act(spot);
                }
                drop(panel);
                // (It sends a message of its own.)
                ReleaseCapture();
                return after(hwnd, cell, before);
            }
            WM_KEYDOWN if wparam as u16 == VK_TAB && GetKeyState(i32::from(VK_SHIFT)) < 0 => panel.key(VK_UP),
            WM_KEYDOWN => panel.key(wparam as u16),
            WM_CLOSE => panel.left = Some(false),
            WM_DPICHANGED => {
                drop(panel);
                place(hwnd);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                return 0;
            }
            WM_DESTROY => PostQuitMessage(0),
            _ => {
                drop(panel);
                return usual();
            }
        }
        drop(panel);
        after(hwnd, cell, before)
    }
}

/// Paints anew what a message changed, and closes the window once it is left.
///
/// # Safety
/// `hwnd` is a window of this thread's.
unsafe fn after(hwnd: HWND, cell: Option<&RefCell<Panel>>, before: (Choices, Spot)) -> LRESULT {
    let Some((left, now)) = cell.and_then(|c| c.try_borrow().ok().map(|p| (p.left, (p.choices.clone(), p.at)))) else { return 0 };
    // SAFETY: a window of this thread's, as promised.
    unsafe {
        if left.is_some() {
            DestroyWindow(hwnd);
        } else if now != before {
            InvalidateRect(hwnd, std::ptr::null(), 0);
        }
    }
    0
}

fn run(panel: Panel) -> Result<(Choices, bool)> {
    let panel = RefCell::new(panel);
    // SAFETY: the class and the window are this thread's; what the window keeps of `panel` is not looked at any more once the
    // loop is over, which is after the window is gone.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let module = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(messages),
            hInstance: module,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hIcon: LoadIconW(null_mut(), IDI_APPLICATION),
            lpszClassName: w!("geneva.settings"),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class);
        let default = CW_USEDEFAULT;
        let keeps = (&raw const panel).cast();
        let hwnd = CreateWindowExW(0, class.lpszClassName, w!("geneva settings"), STYLE, default, default, 800, 600, null_mut(), null_mut(), module, keeps);
        if hwnd.is_null() {
            return Err(std::io::Error::last_os_error()).context("the settings window could not be opened");
        }
        // The title bar in the window's colours, where the system knows how (20: dark, 35: its own colour).
        for (what, value) in [(20, 1u32), (35, BACK)] {
            DwmSetWindowAttribute(hwnd, what, (&raw const value).cast(), 4);
        }
        place(hwnd);
        // (Twice: a launcher may start this program hidden, for its console, and the first call goes by that whatever it is given.)
        ShowWindow(hwnd, SW_SHOWNORMAL);
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
        let mut message = std::mem::zeroed::<MSG>();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
    let panel = panel.into_inner();
    Ok((panel.choices, panel.left == Some(true)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_core::config::Profile;
    use std::path::Path;

    fn panel(what_for: For) -> Panel {
        let file = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../config/arc-140t.ini"));
        let (profile, unknown) = Profile::read_kept(file, None, larp_hle::settings::picture_choice).unwrap();
        assert!(unknown.is_empty());
        Panel::new(Choices::of(&profile), what_for, None)
    }

    #[test]
    fn everything_has_a_place_of_its_own_inside_the_window() {
        let [wide, high] = size();
        let mut seen = Vec::new();
        for y in 0..high as i32 {
            for x in (0..wide as i32).step_by(4) {
                seen.extend(spot([x as f32, y as f32]).filter(|s| !seen.contains(s)));
            }
        }
        let rows = player::rows().count();
        assert_eq!(seen.len(), rows * 3 + 3);
        for area in [ask_area(), back_area(), go_area()] {
            assert!(area.left >= 0.0 && area.right <= wide && area.top > foot() && area.bottom < high);
        }
        assert!(ask_area().right < back_area().left && back_area().right < go_area().left);
        // A small screen at a scale of 1, a laptop at 2.25, and one that is too low for its scale.
        assert_eq!(scale([1366, 728], 31, 96), 1.0);
        assert_eq!(scale([2880, 1692], 70, 216), 2.25);
        assert!(scale([1920, 1032], 60, 192) < 1.6);
    }

    #[test]
    fn keys_and_clicks_change_what_they_stand_on() {
        let mut p = panel(For::AStart);
        let of = |key: &str| player::number(key).unwrap();
        // Down to the resolution, one smaller, and back.
        p.key(VK_DOWN);
        assert_eq!(p.at, Spot::Row(of("resolution")));
        p.key(VK_LEFT);
        assert_eq!(p.choices.says(), ["resolution = 832 x 464"]);
        p.key(VK_RIGHT);
        assert!(!p.choices.changed());
        p.act(Spot::Less(of("frame_generation")));
        assert_eq!((p.at, p.choices.name(of("frame_generation"))), (Spot::Row(of("frame_generation")), "Off"));
        assert!(p.says().1.iter().any(|(line, _)| line.contains("geneva came with: 2x")));
        p.act(Spot::Back);
        assert!(!p.choices.changed());
        // Around: from the button back to the first row.
        p.at = Spot::Go;
        p.key(VK_TAB);
        assert_eq!(p.at, Spot::Row(0));
        p.key(VK_UP);
        assert_eq!((p.at, p.left), (Spot::Go, None));
        p.key(VK_UP);
        p.key(VK_UP);
        p.key(VK_SPACE);
        assert_eq!((p.at, p.choices.ask), (Spot::Ask, false));
        p.key(VK_ESCAPE);
        assert_eq!(p.left, Some(false));
        p.at = Spot::Row(3);
        p.key(VK_RETURN);
        assert_eq!(p.left, Some(true));
        // Opened by itself it does not speak of starts, unless the window was switched off.
        let mut p = panel(For::Itself);
        assert!(!p.stops().contains(&Spot::Ask));
        p.choices.ask = false;
        assert!(p.stops().contains(&Spot::Ask));
    }

    /// Every row's words stand above the lowest part, whatever is chosen, at the scales of usual screens.
    #[test]
    fn what_the_right_part_says_has_room() {
        let mut p = panel(For::AStart);
        // (As long as the longer of the two that `crate::launch` has.)
        p.trouble = Some("The last start stood still when this made its first pictures. Choose Off to go without it, or leave it on to try again.");
        // SAFETY: a context of this thread's, let go after the canvas.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            for scale in [0.8, 1.0, 1.25, 1.5, 2.25] {
                let on = Canvas::new(dc, scale);
                for (n, row) in player::rows().enumerate() {
                    let label = [Font::Row, Font::Row].map(|f| on.width(row.label, f))[0];
                    assert!(label < VALUE[0] - EDGE - 6.0, "{}: {label}", row.label);
                    for (i, choice) in row.choices.iter().enumerate() {
                        assert!(on.width(choice.name, Font::Row) < VALUE[1] - VALUE[0] - 44.0, "{}", choice.name);
                        p.at = Spot::Row(n);
                        p.choices.pick(n, i);
                        let end = p.side_ends(&on);
                        assert!(end < foot() - 6.0, "{} = {} at {scale}: {end} of {}", row.key, choice.name, foot());
                        p.choices.set_back();
                    }
                }
            }
            DeleteDC(dc);
        }
    }

    impl Canvas {
        fn width(&self, text: &str, font: Font) -> f32 {
            let text: Vec<u16> = text.encode_utf16().collect();
            let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            // SAFETY: as in `write`.
            unsafe {
                let was = SelectObject(self.dc, self.fonts[font as usize]);
                DrawTextW(self.dc, text.as_ptr(), text.len() as i32, &mut area, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
                SelectObject(self.dc, was);
            }
            area.right as f32 / self.scale
        }
    }

    impl Panel {
        /// Where the right part's last line ends.
        fn side_ends(&self, on: &Canvas) -> f32 {
            let (heading, lines) = self.says();
            let mut at = Area::new(SIDE + 26.0, 22.0, WIDE - EDGE, foot());
            at.top += on.write(heading, at, Font::Title, HEADING, DT_LEFT | DT_WORDBREAK | DT_CALCRECT) + 10.0;
            for (line, ink) in lines {
                let (font, after) = [(Font::Row, 14.0), (Font::Strong, 3.0), (Font::Row, 14.0)][ink as usize];
                at.top += on.write(&line, at, font, TEXT, DT_LEFT | DT_WORDBREAK | DT_CALCRECT) + after;
            }
            at.top
        }
    }

    /// Draws the window into files, without opening it: `GENEVA_SHOTS=<folder> .. panel --include-ignored`.
    #[test]
    #[ignore = "writes pictures"]
    fn pictures_of_the_window() {
        let folder = std::path::PathBuf::from(std::env::var_os("GENEVA_SHOTS").expect("GENEVA_SHOTS"));
        let of = |key: &str| Spot::Row(player::number(key).unwrap());
        let mut own = panel(For::AStart);
        own.at = of("resolution");
        shot(&own, 1.0, &folder.join("own.bmp"));
        shot(&own, 2.25, &folder.join("own-large.bmp"));
        let mut changed = panel(For::AStart);
        changed.act(Spot::More(player::number("resolution").unwrap()));
        changed.act(Spot::More(player::number("window").unwrap()));
        changed.act(Spot::Less(player::number("frame_generation").unwrap()));
        shot(&changed, 1.5, &folder.join("changed.bmp"));
        changed.at = Spot::Go;
        shot(&changed, 1.5, &folder.join("play.bmp"));
        let mut itself = panel(For::Itself);
        itself.at = Spot::Back;
        shot(&itself, 1.0, &folder.join("itself.bmp"));
    }

    fn shot(panel: &Panel, scale: f32, file: &Path) {
        let [wide, high] = size().map(|n| (n * scale).round() as i32);
        // SAFETY: a picture of ours of `wide` x `high` pixels of four bytes, read while it lives.
        let pixels = unsafe {
            let mut info = std::mem::zeroed::<BITMAPINFO>();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: wide,
                biHeight: high,
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            };
            let mut bits = null_mut();
            let dc = CreateCompatibleDC(null_mut());
            let picture = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            let was = SelectObject(dc, picture);
            panel.draw(&Canvas::new(dc, scale));
            GdiFlush();
            let pixels = std::slice::from_raw_parts(bits.cast::<u8>(), (wide * high * 4) as usize).to_vec();
            SelectObject(dc, was);
            DeleteObject(picture);
            DeleteDC(dc);
            pixels
        };
        let mut out = Vec::from(*b"BM");
        let number = |out: &mut Vec<u8>, n: u32| out.extend(n.to_le_bytes());
        for n in [54 + pixels.len() as u32, 0, 54, 40, wide as u32, high as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            number(&mut out, n);
        }
        out.extend(pixels);
        std::fs::write(file, out).unwrap();
    }
}
