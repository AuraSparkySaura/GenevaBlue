//! geneva (31 Dec 2026): Intel's XeSS frame generation (`frame_generator = xess`), to try it: pictures made up between two of
//! the title's from those two, the motion and the depth.
//!
//! Intel's library shows the pictures by itself. The window's swap chain is made by it, once, at the first present ([`chain`]),
//! and the layer presents to that one as it does to any other; a run without the setting has the plain chain as before. At a
//! present of a frame the upscaler worked on, the list that finishes the picture names to the library ([`Split`]):
//!
//! - the frame's depth and motion (the copies made at the upscaler's dispatch, `crate::dlssfg::dispatched`) and its camera;
//! - the picture without the interface: the back buffer as the title's first plane stands in it;
//! - the interface by itself: the later planes and the layer's own panel, drawn into a cleared texture of ours, which is then
//!   laid over the back buffer. So letters and the map stand still in a made-up picture, whatever moves behind them.
//!
//! A present without such a frame (menus, loading) names nothing, and nothing is made up for it.
//!
//! geneva (2 Jan 2027): in a window of another shape the picture has black beside it (`crate::planes::place`). The library is told where
//! in the window's picture the title's stands ("Letterboxing" in its guide): it makes up that part alone and takes the black over as it is.
//!
//! Intel's low latency library has to be there too, or the other one does not start. Its sleep ahead of a game tick is not
//! asked for: the layer holds the ticks by itself (`input_late`, `steady_beat`), and in the lab neither the sleep nor its
//! markers changed the pictures or their number (`fglab`, driver 9261).
//!
//! In the lab on an Arc 140T a made-up picture of 2971x1606 took 9.4 ms of the card, one of 1920x1080 5.7, and all that belongs
//! to it 460 and 220 MB.
//!
//! At its first start on a PC the library makes its own programs, which the driver keeps: 16 to 18 s here, more than 32 on another
//! PC (31 Dec 2026). That was inside the title's first present: the title stood still, its window answered nobody, and its own
//! watchdog ended it before the library was done, at every start. So the library sets itself up on a thread of its own
//! ([`chain`]). The title runs on to its menu, nothing is shown but what the wait is for ([`crate::waitpanel`]), and after
//! [`LONGEST`] it plays without. The library takes the window it is given before it makes its programs, and then no other swap chain
//! can be made for it: so they are made on a window nobody sees, and the title's is taken when they are there.
//!
//! It has a model of its own for each number of pictures and makes the programs of that model when it is told the number. That was at the
//! first picture of the world: 9.5 s here on a PC that had never had them (31 Dec 2026), and another PC stood still for good at that place.
//! So it is told at the end of the set up ([`counted`]), where the title runs on meanwhile and the wait has an end. Where the title still
//! stands at the library's first pictures, the next start asks whether to go without ([`stands`]).
//!
//! `frame_generation` says how many pictures are made up to each at the start; F4 goes on to one more and after three back to
//! none ([`key`]). Test flags: `no_frame_gen`, `frame_gen_3x`, `frame_gen_4x`.

use std::ffi::{CStr, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use crate::host::{Host, HostList, transition};
use crate::trial::Quick;

mod api;

/// What the window says while the library sets itself up.
pub(crate) const SETTING_UP: crate::waitpanel::Words = crate::waitpanel::Words {
    heading: "Setting up Intel's frame generation",
    lines: &[
        "This happens once on a PC, and again after a new graphics driver. The game loads meanwhile.",
        "If it takes longer than 3 minutes, the game starts without it.",
    ],
};
/// How long the title is kept at its menu for that, in ms.
static LONGEST: AtomicU64 = AtomicU64::new(180_000);

/// The most pictures made up to one of the title's (4x).
const MOST: u32 = 3;
/// Presents in a row whose frame was named and that the library made nothing of, before it is left alone for the run.
const TOO_MANY: u32 = 120;

/// The library's two contexts and what it was last told.
struct Made {
    api: api::Api,
    context: api::Handle,
    most: u32,
    /// The number of the last present. The next has one more: a gap costs the pictures made up at that present.
    presented: u32,
    /// Pictures to a frame as last told, and whether it was told to make any.
    count: u32,
    on: bool,
    /// The next frame named is the first of a row.
    first: bool,
    /// The frame of the next present has been named in full.
    named: bool,
    /// It was given to the library, whatever that said of it.
    tried: bool,
    /// A picture of this run had black beside it: where the title's stands is said with each from then on.
    barred: bool,
    /// The interface by itself, its size and format; at rest a pixel shader's.
    interface: Option<(ID3D12Resource, [u32; 2], i32)>,
    failed: u32,
    tally: Tally,
}

// SAFETY: the library's contexts are used under [`MADE`]'s lock alone.
unsafe impl Send for Made {}

/// Since the last line.
struct Tally {
    since: Instant,
    presents: u32,
    named: u32,
    shown: u32,
    /// Of the presents of named frames: what the library said, and how often.
    said: Vec<(i32, u32)>,
    held_us: Vec<u32>,
}

impl Tally {
    fn new() -> Tally {
        Tally { since: Instant::now(), presents: 0, named: 0, shown: 0, said: Vec::new(), held_us: Vec::new() }
    }
}

static MADE: Mutex<Option<Made>> = Mutex::new(None);
/// The window's swap chain is the library's.
static RUNS: AtomicBool = AtomicBool::new(false);
/// Why it is not, or why nothing is made up any more.
static WHY_NOT: OnceLock<String> = OnceLock::new();
/// Pictures made up to each frame at the last present, and all that were shown.
static NOW: AtomicU32 = AtomicU32::new(0);
static SHOWN: AtomicU64 = AtomicU64::new(0);
/// Presents so far, and those a frame was named for.
static PRESENTS: AtomicU32 = AtomicU32::new(0);
static NAMED: AtomicU32 = AtomicU32::new(0);
/// The call into the library under way ([`CALLS`], 0: none), and since when ([`crate::stall::coarse`]).
static INSIDE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
const CALLS: [&str; 4] = ["", "being told the number of pictures", "being switched on or off", "its present"];
/// The window's pixels, for [`cost_us`].
static PIXELS: AtomicU32 = AtomicU32::new(0);

fn held() -> MutexGuard<'static, Option<Made>> {
    MADE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn inside(call: usize) {
    INSIDE[1].store(crate::stall::coarse(), Relaxed);
    INSIDE[0].store(call as u64, Relaxed);
}

/// For the report of a stand (`crate::stall`), without a lock: a call that does not come back may hold [`MADE`].
pub(crate) fn state() -> String {
    if !there() {
        return String::new();
    }
    let [call, since] = INSIDE.each_ref().map(|v| v.load(Relaxed));
    let at = match CALLS.get(call as usize) {
        Some(name) if call != 0 => format!("{name} for {} ms", crate::stall::coarse().saturating_sub(since)),
        _ => "in no call".to_owned(),
    };
    let [presents, named] = [&PRESENTS, &NAMED].map(|n| n.load(Relaxed));
    format!("; Intel's frame generation: {at}; {presents} presents, {named} frames named, {} made up to each", now())
}

/// After so many frames a stand is no longer put down to the library's first pictures: about half a minute of play.
const FIRST_FRAMES: u32 = 600;

/// The title has stood still for long ([`crate::stall`]) while the library made its first pictures. Noted for the next start, which asks
/// whether to go without them (`apps/larp/src/launch.rs`). Whether it is noted.
pub(crate) fn stands() -> bool {
    let (named, open) = (NAMED.load(Relaxed), INSIDE[0].load(Relaxed) != 0);
    if !there() || named > FIRST_FRAMES || (now() == 0 && !(open && named != 0)) {
        return false;
    }
    // (A program that is still being made ends some time, and the title goes on: that is not the library's doing. Asked again meanwhile.)
    if !open && crate::pipeline::waited_for() {
        return false;
    }
    note_for_the_next_start(Some(larp_core::config::STOOD_STILL));
    tracing::warn!("XeSS frame generation: the title stands still at its first pictures; if the run ends here, the next start asks whether to go without it");
    true
}

/// The title stands still because the card ends nothing of what it was given ([`crate::stall`]). Noted for the next start, which
/// then gives it all its work in one row (`safe_mode`, `apps/larp/src/launch.rs`).
pub(crate) fn card_stands() -> bool {
    note_for_the_next_start(Some(larp_core::config::CARD_STOOD));
    tracing::warn!("the graphics card has ended nothing for a while that it was given; if the run ends here, the next start goes into safe mode");
    true
}

/// It goes on after all.
pub(crate) fn moves_again() {
    note_for_the_next_start(None);
}

/// Leaves `text` where the next start looks, or takes away what is there.
fn note_for_the_next_start(text: Option<&str>) {
    let Ok(config) = larp_core::Config::load() else { return };
    let note = larp_core::config::unfinished_setup(&config.cache_dir);
    let _ = match text {
        Some(text) => std::fs::create_dir_all(&config.cache_dir).and_then(|()| std::fs::write(&note, format!("{text}\r\n"))),
        None => std::fs::remove_file(&note),
    };
}

/// How many pictures are to be made up to each of the title's: what is asked for, or a test's number.
fn each() -> u32 {
    static NONE: Quick = Quick::new("no_frame_gen");
    static TWO: Quick = Quick::new("frame_gen_3x");
    static THREE: Quick = Quick::new("frame_gen_4x");
    if !RUNS.load(Relaxed) || WHY_NOT.get().is_some() || NONE.on() {
        return 0;
    }
    match crate::dlssfg::asked() {
        0 => 0,
        _ if THREE.on() => 3,
        _ if TWO.on() => 2,
        asked => asked,
    }
}

/// Whether the inputs of the frames the upscaler works on are wanted.
pub(crate) fn takes() -> bool {
    each() != 0
}

/// Whether the window's swap chain is Intel's: F4 is the layer's then.
pub fn there() -> bool {
    RUNS.load(Relaxed)
}

/// Pictures made up to each of the title's now.
pub(crate) fn now() -> u32 {
    NOW.load(Relaxed)
}

/// What the made-up pictures of a frame take of the card, about, as the lab has it: not the title's doing, so what follows
/// the title's own time (`crate::steady`: how far the far world is drawn) leaves it out.
pub(crate) fn cost_us() -> f32 {
    match now() {
        0 => 0.0,
        n => (2_900.0 + PIXELS.load(Relaxed) as f32 * 0.001_37) * (1.0 + (n - 1) as f32 * 0.5),
    }
}

/// A press of F4: one picture more to each of the title's, after three none.
pub fn key() {
    if let Some(why) = WHY_NOT.get() {
        tracing::info!("XeSS frame generation: F4 changes nothing: {why}");
        return;
    }
    let next = after(crate::dlssfg::asked());
    crate::dlssfg::ask(next);
    tracing::info!("XeSS frame generation: {} from now on (F4)", name(next));
}

fn after(each: u32) -> u32 {
    (each + 1) % (MOST + 1)
}

fn name(each: u32) -> String {
    if each == 0 { "off".to_owned() } else { format!("{}x", each + 1) }
}

/// For the start's lines: whether its files are there. (They are loaded with the swap chain.)
pub(crate) fn expected() -> String {
    let files = ["libxess_fg.dll", "libxell.dll"];
    match larp_core::config::active().xess_path.as_ref() {
        None => "frame generation by XeSS not there: xess_path is not set (the folder of its two libraries)".to_owned(),
        Some(folder) => match files.iter().find(|f| !folder.join(f).is_file()) {
            Some(gone) => format!("frame generation by XeSS not there: no {gone} in {}", folder.display()),
            None => format!(
                "frame generation by XeSS, {} at the start; F4 changes it; its first start on a PC takes 20 s to a few minutes longer",
                name(crate::dlssfg::asked())
            ),
        },
    }
}

/// For the settings' menu.
pub(crate) fn status() -> String {
    match (WHY_NOT.get(), there(), now()) {
        (Some(why), ..) => format!("XeSS: not there: {why}."),
        (None, false, _) => "XeSS: taken when the title starts, not while it runs.".to_owned(),
        (None, true, 0) if crate::dlssfg::asked() == 0 => String::new(),
        (None, true, 0) => "XeSS: waits for a frame the upscaler worked on.".to_owned(),
        (None, true, n) => format!("XeSS makes up {n} to each picture ({}x).", n + 1),
    }
}

/// For the window's title, once a second.
pub(crate) fn note() -> String {
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    if !there() {
        return String::new();
    }
    let (at, shown) = (Instant::now(), SHOWN.load(Relaxed));
    let before = LAST.lock().unwrap_or_else(PoisonError::into_inner).replace((at, shown));
    match (now(), before) {
        (0, _) | (_, None) => match (crate::dlssfg::asked(), WHY_NOT.get()) {
            (0, _) | (_, Some(_)) => " | XeSS frame generation off (F4)".to_owned(),
            // (In menus, and while it loads.)
            (each, None) => format!(" | XeSS frame generation {}: waits for a frame of the world", name(each)),
        },
        (n, Some((then, before))) => {
            let rate = shown.saturating_sub(before) as f64 / at.duration_since(then).as_secs_f64().max(0.001);
            format!(" | XeSS frame generation {}: {rate:.0} shown", name(n))
        }
    }
}

/// What the library says of itself: warnings and errors.
unsafe extern "C" fn said(text: *const c_char, level: u32, _: *mut c_void) {
    static LINES: AtomicU32 = AtomicU32::new(0);
    if !text.is_null() && LINES.fetch_add(1, Relaxed) < 100 {
        // SAFETY: the library's terminated text.
        let text = unsafe { CStr::from_ptr(text) }.to_string_lossy();
        tracing::warn!(level, "XeSS frame generation says: {}", text.trim_end());
    }
}

/// What [`chain`] has for the window.
pub(crate) enum Chain {
    /// Intel's, as it was made: the picture may have another size by now.
    Made(IDXGISwapChain3, DXGI_SWAP_CHAIN_DESC1),
    /// Not yet: there is nothing to show a picture with ([`sets_up`]).
    Later,
    /// XeSS frame generation is not asked for, or does not start: the caller makes its own.
    No,
}

/// What came of the set up.
type Done = Result<(Made, IDXGISwapChain3, api::Properties), String>;

/// Where the set up stands.
enum Setup {
    NotBegun,
    Runs {
        since: Instant,
        /// The title's window is the library's by now: too late to give up.
        taken: bool,
        /// Says so in the window until this is gone.
        _says: crate::waitpanel::Wait,
    },
    /// Not taken by the presenting thread yet.
    Done(Box<Done>, DXGI_SWAP_CHAIN_DESC1),
    /// Taken, or given up.
    Over,
}

// SAFETY: the library's objects are used by one thread at a time: the one that sets them up, then the one that presents.
unsafe impl Send for Setup {}

static SETUP: Mutex<Setup> = Mutex::new(Setup::NotBegun);

fn setup() -> MutexGuard<'static, Setup> {
    SETUP.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the library is setting itself up: there is nothing to show a picture with yet, and the title goes on without.
pub(crate) fn sets_up() -> bool {
    let mut setup = setup();
    let Setup::Runs { since, taken, .. } = &*setup else { return false };
    if *taken || since.elapsed() < Duration::from_millis(LONGEST.load(Relaxed)) {
        return true;
    }
    let why = format!("it was not set up within {} s", since.elapsed().as_secs());
    tracing::warn!("XeSS frame generation does not start, the title's pictures are shown as they are: {why}");
    let _ = WHY_NOT.set(why);
    *setup = Setup::Over;
    false
}

/// Whether the title is to be kept at its menu for the library: until its swap chain is taken, or it was given up.
pub(crate) fn still_to_come() -> bool {
    crate::dlssfg::asks_xess() && !matches!(*setup(), Setup::Over)
}

/// The window's swap chain as Intel's library makes it, on `queue` and as `desc` says. The first call begins the set up.
pub(crate) fn chain(
    host: &Host,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
    queue: &ID3D12CommandQueue,
    factory: &IDXGIFactory2,
) -> Chain {
    if !crate::dlssfg::asks_xess() || there() {
        return Chain::No;
    }
    let mut setup = setup();
    match std::mem::replace(&mut *setup, Setup::Over) {
        Setup::NotBegun => {
            let work = Work { device: host.device.clone(), hwnd, desc: *desc, queue: queue.clone(), factory: factory.clone(), began: Instant::now() };
            let since = work.began;
            match std::thread::Builder::new().name("larp-xefg-setup".into()).stack_size(8 << 20).spawn(move || work.run()) {
                Ok(_) => {
                    *setup = Setup::Runs { since, taken: false, _says: crate::waitpanel::over(hwnd, SETTING_UP) };
                    Chain::Later
                }
                Err(e) => no(format!("no thread to set it up: {e}")),
            }
        }
        runs @ Setup::Runs { .. } => {
            *setup = runs;
            Chain::Later
        }
        Setup::Over => Chain::No,
        Setup::Done(done, desc) => match *done {
            Ok((made, chain, properties)) => {
                tracing::info!(
                    frame_generation = made.api.versions[0],
                    low_latency = made.api.versions[1],
                    most = made.most,
                    ?properties,
                    "XeSS frame generation: the window's swap chain is Intel's; {} at the start",
                    name(crate::dlssfg::asked())
                );
                PIXELS.store(desc.Width * desc.Height, Relaxed);
                *held() = Some(made);
                RUNS.store(true, Relaxed);
                Chain::Made(chain, desc)
            }
            Err(why) => no(why),
        },
    }
}

fn no(why: String) -> Chain {
    tracing::warn!("XeSS frame generation does not start, the title's pictures are shown as they are: {why}");
    let _ = WHY_NOT.set(why);
    Chain::No
}

/// What the set up is made of, for its thread.
struct Work {
    device: ID3D12Device,
    hwnd: HWND,
    desc: DXGI_SWAP_CHAIN_DESC1,
    queue: ID3D12CommandQueue,
    factory: IDXGIFactory2,
    began: Instant,
}

// SAFETY: objects of Direct3D and DXGI, which any thread may use, and a window's handle.
unsafe impl Send for Work {}

impl Work {
    fn run(self) {
        tracing::info!("XeSS frame generation: it sets itself up; the title loads meanwhile, and its pictures are not shown yet");
        // (It stays where the run ends in here, and the next start asks: `apps/larp/src/launch.rs`.)
        note_for_the_next_start(Some("Intel's frame generation is being set up. This file goes away when that is done."));
        // (Of whole pieces of the PC's memory, `crate::cushion`.)
        crate::cushion::give((40 << 20) + u64::from(self.desc.Width) * u64::from(self.desc.Height) * 88);
        // (The upscaler waits with its programs meanwhile: starts ended in the driver where the two met.)
        let turn = crate::taketurns::turn(Duration::from_secs(60));
        let done = make(&self);
        drop(turn);
        note_for_the_next_start(None);
        let ms = self.began.elapsed().as_millis() as u64;
        let mut setup = setup();
        if matches!(*setup, Setup::Runs { .. }) {
            tracing::info!(ms, sound = done.is_ok(), "XeSS frame generation: it has set itself up");
            *setup = Setup::Done(Box::new(done), self.desc);
            return;
        }
        tracing::info!(ms, sound = done.is_ok(), "XeSS frame generation: it has set itself up, too late for this run; the next start has it sooner");
        drop(setup);
        if let Ok((made, chain, _)) = done {
            let _turn = crate::taketurns::turn(Duration::from_secs(60));
            drop(chain);
            // SAFETY: a context of ours that nothing uses any more.
            unsafe { (made.api.destroy)(made.context) };
        }
    }
}

/// Whether the presenting thread still waits for the set up; from here on it does until the end.
fn takes_the_window() -> bool {
    match &mut *setup() {
        Setup::Runs { taken, .. } => {
            *taken = true;
            true
        }
        _ => false,
    }
}

fn make(work: &Work) -> Done {
    let folder = larp_core::config::active().xess_path.as_ref().ok_or("xess_path is not set (the folder of its two libraries)")?;
    let api = api::load(folder)?;
    let hidden = Hidden::new(&work.desc)?;
    #[cfg(test)]
    std::thread::sleep(Duration::from_millis(tests::HELD_UP_MS.load(Relaxed)));
    let ([latency, context], _) = on(&api, work, hidden.hwnd)?;
    // SAFETY: contexts of ours that nothing uses, the one that leans on the other first; the window outlives them.
    unsafe {
        (api.destroy)(context);
        (api.ll_destroy)(latency);
    }
    drop(hidden);
    tracing::info!(ms = work.began.elapsed().as_millis() as u64, "XeSS frame generation: its programs are made");
    if !takes_the_window() {
        return Err("too late".to_owned());
    }
    let ([latency, context], count) = on(&api, work, work.hwnd)?;
    let ok = |what: &str, result: i32| if result < 0 { Err(format!("{what}: {}", api::says(result))) } else { Ok(()) };
    let none: api::Handle = std::ptr::null_mut();
    // SAFETY: calls on a context with its swap chain; the pointer that comes back is a reference of ours.
    let made = unsafe {
        (|| {
            let mut chain = none;
            ok("the swap chain's pointer", (api.swap_chain)(context, &IDXGISwapChain3::IID, &mut chain))?;
            if chain.is_null() {
                return Err("no swap chain came back".to_owned());
            }
            let chain = IDXGISwapChain3::from_raw(chain);
            let mut has = api::Properties::default();
            ok("what it can do", (api.properties)(context, &mut has))?;
            Ok((chain, has))
        })()
    };
    match made {
        Ok((chain, has)) => Ok((
            Made {
                api,
                context,
                most: has.most_generated.clamp(1, MOST),
                presented: 0,
                count,
                on: false,
                first: true,
                named: false,
                tried: false,
                barred: false,
                interface: None,
                failed: 0,
                tally: Tally::new(),
            },
            chain,
            has,
        )),
        Err(why) => {
            // SAFETY: as above.
            unsafe {
                (api.destroy)(context);
                (api.ll_destroy)(latency);
            }
            Err(why)
        }
    }
}

/// A window nobody sees, on a thread that does nothing but answer for it: Windows and the library's own threads may ask it
/// something while the library is at work, and wait for the answer.
struct Hidden {
    hwnd: HWND,
    thread: u32,
    runs: Option<std::thread::JoinHandle<()>>,
}

impl Hidden {
    fn new(desc: &DXGI_SWAP_CHAIN_DESC1) -> Result<Hidden, String> {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let (w, h) = (desc.Width as i32, desc.Height as i32);
        let (tell, told) = std::sync::mpsc::channel();
        let answers = move || {
            let (class, name) = (windows::core::w!("STATIC"), windows::core::w!("geneva: frame generation"));
            // SAFETY: a window of a class of the system's, whose messages this thread takes until it is told to stop.
            unsafe {
                let made = CreateWindowExW(WS_EX_NOACTIVATE, class, name, WS_POPUP, 0, 0, w, h, None, None, None, None);
                let window = made.as_ref().ok().copied();
                let _ = tell.send(made.map(|hwnd| (hwnd.0 as usize, GetCurrentThreadId())).map_err(|e| e.to_string()));
                let Some(window) = window else { return };
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    DispatchMessageW(&message);
                }
                let _ = DestroyWindow(window);
            }
        };
        let runs = std::thread::Builder::new().name("larp-xefg-window".into()).spawn(answers).map_err(|e| e.to_string())?;
        let made = told.recv().map_err(|e| e.to_string()).and_then(|made| made);
        let (hwnd, thread) = made.map_err(|e| format!("no window to make its programs on: {e}"))?;
        Ok(Hidden { hwnd: HWND(hwnd as *mut c_void), thread, runs: Some(runs) })
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        // SAFETY: a message to a thread of ours that takes messages.
        let told = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let (Ok(()), Some(runs)) = (told, self.runs.take()) {
            let _ = runs.join();
        }
    }
}

/// Tells the library, whose swap chain has just been made, how many pictures will be asked for: it makes the programs of the model for that
/// number now. The number; 0: it did not take it, and is told again at the first frame, as before.
fn counted(api: &api::Api, context: api::Handle) -> u32 {
    let (each, began) = (crate::dlssfg::asked().clamp(1, MOST), Instant::now());
    // SAFETY: the library's context, which this thread alone uses yet.
    let result = unsafe { (api.generated)(context, each) };
    let ms = began.elapsed().as_millis() as u64;
    tracing::info!(ms, result = api::says(result), "XeSS frame generation: its model for {} is made", name(each));
    if result < 0 { 0 } else { each }
}

/// The library's two contexts, the low latency one first, with a swap chain for `hwnd`, and the number of pictures it is made for.
fn on(api: &api::Api, work: &Work, hwnd: HWND) -> Result<([api::Handle; 2], u32), String> {
    let ok = |what: &str, result: i32| if result < 0 { Err(format!("{what}: {}", api::says(result))) } else { Ok(()) };
    let none: api::Handle = std::ptr::null_mut();
    let (mut latency, mut context) = (none, none);
    let device = work.device.as_raw();
    // SAFETY: the libraries' calls in the order their guide gives, with live objects and structures of theirs.
    let made = unsafe {
        (|| {
            ok("the low latency context", (api.ll_create)(device, &mut latency))?;
            ok("the low latency mode", (api.ll_mode)(latency, &api::SleepMode { shortest_us: 0, bits: 1 }))?;
            ok("its context", (api.create)(device, &mut context))?;
            ok("its log", (api.logging)(context, 2, said, none))?;
            ok("the two together", (api.latency)(context, latency))?;
            let init = api::Init {
                application_swap_chain: none,
                // (The title's depth is 1 up close; its motion is of the drawn size and without jitter: [`fits`].)
                flags: api::INVERTED_DEPTH,
                most_generated: MOST,
                creation_node_mask: 0,
                visible_node_mask: 0,
                temp_buffer_heap: none,
                buffer_heap_offset: 0,
                temp_texture_heap: none,
                texture_heap_offset: 0,
                pipeline_library: none,
                ui_mode: api::UI_AUTO,
            };
            // (This makes its programs too. `xefgSwapChainD3D12BuildPipelines` before it made them twice: 31 s, not 16.)
            let (queue, factory) = (work.queue.as_raw(), work.factory.as_raw());
            ok("its swap chain", (api.init)(context, hwnd, &work.desc, std::ptr::null(), queue, factory, &init))?;
            ok("the interface apart", (api.ui)(context, 1))
        })()
    };
    match made {
        Ok(()) => Ok(([latency, context], counted(api, context))),
        Err(why) => {
            // SAFETY: contexts of ours that nothing uses, the one that leans on the other first.
            unsafe {
                if !context.is_null() {
                    (api.destroy)(context);
                }
                if !latency.is_null() {
                    (api.ll_destroy)(latency);
                }
            }
            Err(why)
        }
    }
}

/// The frame a present shows, as the library is to be told of it.
pub(crate) struct Split(crate::dlssfg::ForIntel);

/// Whether the frame's inputs are what the library was made for.
fn fits(frame: &crate::dlssfg::ForIntel) -> bool {
    let whole = |s: [u32; 2]| !s.contains(&0);
    let fits = frame.depth_inverted
        && !frame.vectors_jittered
        && !frame.vectors_at_output
        && whole(frame.render)
        && whole(frame.vectors_size)
        && frame.jitter.iter().chain(&frame.vectors_scale).all(|v| v.is_finite());
    if !fits {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                frame.depth_inverted,
                frame.vectors_jittered,
                frame.vectors_at_output,
                render = ?frame.render,
                "XeSS frame generation: a frame's inputs are not of the kind it was made for; nothing is made up for such (said once)"
            );
        });
    }
    fits
}

/// The present of a frame begins: what of it the library is to be told. `None`: nothing is made up for this one.
pub(crate) fn begin() -> Option<Split> {
    let mut held = held();
    let made = held.as_mut()?;
    // (Taken whether it is used or not: none is to be named with a later picture.)
    let frame = crate::dlssfg::for_intel().filter(fits);
    made.tell(if frame.is_some() { each().min(made.most) } else { 0 }, None);
    frame.filter(|_| made.on).map(Split)
}

impl Made {
    /// `each` pictures are made up to every frame from the next present on. `turn`: the caller's. Without one it takes its own, and where
    /// the upscaler is at its programs it stays as it is, and the next present asks again.
    fn tell(&mut self, each: u32, turn: Option<&crate::taketurns::Turn>) {
        let other = (each != 0 && each != self.count) || (each != 0) != self.on;
        let own = if other && turn.is_none() { crate::taketurns::turn(Duration::from_secs(1)) } else { None };
        if other && turn.or(own.as_ref()).is_none() {
            return;
        }
        NOW.store(each, Relaxed);
        // SAFETY: the library's context, on the thread that presents.
        unsafe {
            if each != 0 && each != self.count {
                inside(1);
                let began = Instant::now();
                let result = (self.api.generated)(self.context, each);
                inside(0);
                let ms = began.elapsed().as_millis() as u64;
                tracing::info!(ms, result = api::says(result), "XeSS frame generation: {}", name(each));
                self.count = each;
                self.first = true;
            }
            if (each != 0) != self.on {
                self.on = each != 0;
                self.first = true;
                inside(2);
                let began = Instant::now();
                let result = (self.api.enable)(self.context, u32::from(self.on));
                inside(0);
                let ms = began.elapsed().as_millis() as u64;
                if ms >= 100 {
                    tracing::info!(ms, on = self.on, "XeSS frame generation: turned on or off");
                }
                if result != 0 {
                    tracing::warn!(on = self.on, result = api::says(result), "XeSS frame generation: turned on or off");
                }
            }
        }
    }

    /// Names of `texture` what lies at `[x, y, width, height]`, on `list`, for the next present; it stands ready to be copied.
    fn name(&self, list: &ID3D12GraphicsCommandList, kind: u32, texture: &ID3D12Resource, [x, y, w, h]: [u32; 4]) -> Result<(), i32> {
        let tagged = api::Tagged {
            kind,
            validity: api::ONLY_NOW,
            base: [x, y],
            size: [w, h],
            resource: texture.as_raw(),
            state: D3D12_RESOURCE_STATE_COPY_SOURCE.0,
        };
        // SAFETY: an open list of Direct3D's own, into which the library records a copy of a live texture.
        let result = unsafe { (self.api.tag)(self.context, crate::onelist::real(list), self.presented + 1, &tagged) };
        if result < 0 { Err(result) } else { Ok(()) }
    }

    /// The texture the interface is drawn into by itself.
    fn interface(&mut self, host: &Host, size: [u32; 2], format: DXGI_FORMAT) -> Option<ID3D12Resource> {
        if let Some((texture, ..)) = self.interface.as_ref().filter(|(_, s, f)| (*s, *f) == (size, format.0)) {
            return Some(texture.clone());
        }
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let clear = D3D12_CLEAR_VALUE { Format: format, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        crate::cushion::give(u64::from(size[0]) * u64::from(size[1]) * 4);
        let rest = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
        // SAFETY: a plain creation.
        if let Err(e) = unsafe { host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, rest, Some(&clear), &mut made) } {
            tracing::warn!(error = %e, ?size, "XeSS frame generation: no texture for the interface; nothing is made up");
            return None;
        }
        if let Some((old, ..)) = self.interface.take() {
            // (Lists that read it may still be on their way.)
            crate::host::retire(old);
        }
        self.interface = made.map(|t| (t, size, format.0));
        self.interface.as_ref().map(|i| i.0.clone())
    }
}

impl Split {
    /// Into `copy`'s list, with the title's first plane finished in `back`, a render target of `size`, at `place`, and nothing over it:
    /// names the picture, the frame's inputs and the interface, which `draw` lays over the render target it is given, and
    /// lays the interface over `back`, a render target after as before. The layer's panel is part of the interface: the
    /// buffers it is copied from, for the caller to keep until the list has run.
    pub(crate) fn record(
        self,
        host: &Host,
        copy: &HostList,
        back: &ID3D12Resource,
        size: [u32; 2],
        place: [u32; 4],
        format: DXGI_FORMAT,
        draw: impl Fn(&ID3D12Resource),
    ) -> Option<Vec<ID3D12Resource>> {
        let mut held = held();
        let interface = held.as_mut().and_then(|made| made.interface(host, size, format));
        let (Some(made), Some(interface)) = (held.as_mut(), interface) else {
            draw(back);
            return None;
        };
        let (list, frame) = (copy.list(), self.0);
        made.barred |= [place[2], place[3]] != size;
        PIXELS.store(place[2] * place[3], Relaxed);
        let all = |[w, h]: [u32; 2]| [0, 0, w, h];
        let (source, target) = (D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
        let (given, shaded) = (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        let inputs = crate::dlssfg::FOR_INTEL_REST;
        let (depth, vectors) = (frame.depth(), frame.vectors());
        // SAFETY: an open list, live textures in the states named: the inputs as every list of ours leaves them, `back` as the
        // caller says, the interface at rest between two calls.
        let mut told = unsafe {
            list.ResourceBarrier(&[
                transition(depth, inputs, source),
                transition(vectors, inputs, source),
                transition(back, target, source),
                transition(&interface, shaded, target),
            ]);
            let told = made
                .name(list, api::DEPTH, depth, all(frame.render))
                .and_then(|()| made.name(list, api::MOTION_VECTOR, vectors, all(frame.vectors_size)))
                .and_then(|()| made.name(list, api::HUDLESS_COLOR, back, place))
                // (Of this one it takes the place alone.)
                .and_then(|()| if made.barred { made.name(list, api::BACK_BUFFER, back, place) } else { Ok(()) });
            list.ResourceBarrier(&[
                transition(depth, source, inputs),
                transition(vectors, source, inputs),
                transition(back, source, target),
            ]);
            list.ClearRenderTargetView(host.rtv(0, Some(&interface), None), &[0.0; 4], None);
            told
        };
        draw(&interface);
        // SAFETY: as above.
        let panel = unsafe {
            if crate::overlay::shown() {
                list.ResourceBarrier(&[transition(&interface, target, given)]);
                let panel = crate::overlay::record(host, list, &interface, format, size[0], size[1]);
                list.ResourceBarrier(&[transition(&interface, given, source)]);
                panel
            } else {
                list.ResourceBarrier(&[transition(&interface, target, source)]);
                None
            }
        };
        told = told.and_then(|()| made.name(list, api::UI, &interface, place));
        // SAFETY: as above.
        unsafe { list.ResourceBarrier(&[transition(&interface, source, shaded)]) };
        crate::planes::record(host, list, back, size, format, &interface, format, crate::planes::How::Over);
        let flat = |m: [[f32; 4]; 4]| std::array::from_fn(|i| m[i / 4][i % 4]);
        let still = std::array::from_fn(|i| if i % 5 == 0 { 1.0 } else { 0.0 });
        let (view, projection) = frame.camera.map_or((still, still), |(v, p)| (flat(v), flat(p)));
        let first = std::mem::take(&mut made.first);
        let constants = api::Constants {
            view,
            projection,
            jitter: frame.jitter,
            motion_scale: frame.vectors_scale.map(|v| if v == 0.0 { 1.0 } else { v }),
            reset: u32::from(frame.reset || first),
            frame_ms: 0.0,
        };
        told = told.and_then(|()| {
            // SAFETY: the library's context and a structure of its own.
            match unsafe { (made.api.constants)(made.context, made.presented + 1, &constants) } {
                result if result < 0 => Err(result),
                _ => Ok(()),
            }
        });
        if NAMED.fetch_add(1, Relaxed) < 2 || told.is_err() && made.failed < 3 {
            // SAFETY: plain queries.
            let of = |t: &ID3D12Resource| unsafe { t.GetDesc() };
            let of = |t: &ID3D12Resource| (of(t).Width, of(t).Height, of(t).Format.0);
            tracing::info!(
                ?told,
                depth = ?of(depth),
                motion = ?of(vectors),
                picture = ?of(back),
                ?place,
                render = ?frame.render,
                scale = ?frame.vectors_scale,
                jitter = ?frame.jitter,
                camera = frame.camera.is_some(),
                constants.reset,
                "XeSS frame generation: a frame named"
            );
        }
        (made.named, made.tried) = (told.is_ok(), true);
        // (The list's own copies read them.)
        copy.hold(Box::new(frame));
        panel
    }
}

/// Right before the present: its number.
pub(crate) fn before() {
    if let Some(made) = held().as_mut() {
        made.presented += 1;
        // SAFETY: the library's context.
        unsafe { (made.api.present_id)(made.context, made.presented) };
    }
    PRESENTS.fetch_add(1, Relaxed);
    inside(3);
}

/// Right after the present, which took `took`: what became of it.
pub(crate) fn after_present(took: Duration) {
    inside(0);
    let mut held = held();
    let Some(made) = held.as_mut() else { return };
    let mut status = api::Status::default();
    // SAFETY: the library's context and a structure of its own.
    let known = unsafe { (made.api.status)(made.context, &mut status) } >= 0;
    let shown = if known { status.shown } else { 1 };
    SHOWN.fetch_add(u64::from(shown), Relaxed);
    // (The performance panel counts what the window is given; the present itself is counted by its caller.)
    for _ in 1..shown {
        crate::overlay::perf::presented();
    }
    let (named, tried) = (std::mem::take(&mut made.named), std::mem::take(&mut made.tried));
    let t = &mut made.tally;
    (t.presents, t.named, t.shown) = (t.presents + 1, t.named + u32::from(named), t.shown + shown);
    t.held_us.push(took.as_micros().min(u128::from(u32::MAX)) as u32);
    // (One the library refused counts as one nothing was made up of.)
    if !tried {
        return;
    }
    match t.said.iter_mut().find(|s| s.0 == status.result) {
        Some(s) => s.1 += 1,
        None => t.said.push((status.result, 1)),
    }
    made.failed = if shown > 1 { 0 } else { made.failed + 1 };
    if made.failed == TOO_MANY {
        let why = format!("nothing was made up for {TOO_MANY} frames in a row ({})", api::says(status.result));
        tracing::error!("XeSS frame generation is off for the rest of the run: {why}");
        let _ = WHY_NOT.set(why);
        made.tell(0, None);
    }
}

/// The swap chain's buffers are about to be made again, in `turn`.
pub(crate) fn before_resize(width: u32, height: u32, turn: &crate::taketurns::Turn) {
    PIXELS.store(width * height, Relaxed);
    if let Some(made) = held().as_mut() {
        made.tell(0, Some(turn));
        if let Some((old, ..)) = made.interface.take() {
            crate::host::retire(old);
        }
    }
}

/// The line of every five seconds.
pub(crate) fn report() -> Option<String> {
    let mut held = held();
    let made = held.as_mut()?;
    let seconds = made.tally.since.elapsed().as_secs_f64();
    if seconds < 5.0 {
        return None;
    }
    let mut t = std::mem::replace(&mut made.tally, Tally::new());
    if t.presents == 0 {
        return None;
    }
    t.held_us.sort_unstable();
    let at = |share: usize| f64::from(t.held_us[(t.held_us.len() - 1) * share / 100]) / 1e3;
    let said: Vec<String> = t.said.iter().map(|(result, n)| format!("{n} x {}", api::says(*result))).collect();
    Some(format!(
        "XeSS frame generation {}: {:.1} pictures of the title's a second, {:.1} shown; of {} presents {} named a frame ({}); a \
         present took {:.1} ms at the middle, {:.1} one in ten",
        name(now()),
        f64::from(t.presents) / seconds,
        f64::from(t.shown) / seconds,
        t.presents,
        t.named,
        said.join(", "),
        at(50),
        at(90),
    ))
}

#[cfg(test)]
#[path = "xefg_test.rs"]
pub(crate) mod tests;
