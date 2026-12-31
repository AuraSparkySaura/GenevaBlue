//! geneva (25 Dec 2026): pictures shown at an even distance (`show_even = 1`).
//!
//! `Present` on the drawing queue shows a picture the moment the card is done with it. One that took the card 8 ms
//! longer comes 8 ms later and the one after it 8 ms sooner: over 7,400 pictures played at 18 a second the time between
//! two of them changed by 6.5 ms from one to the next, by 39 ms once in a hundred. The title moves its world by even steps
//! (`crate::beat`), so a turning camera shows that as a shake.
//!
//! Here a thread of its own shows them ([`run`]). The swap chain belongs to a queue with nothing else on it: on the
//! drawing queue a present would stand behind the work of the next picture. The buffers of a swap chain may be written on
//! its own queue alone (the device is lost otherwise), so the drawing queue finishes each picture in a texture of ours
//! ([`room`]); the thread hears that it has landed ([`landed`]), holds it until its time has come ([`Clock`]), copies it into
//! the window's buffer on the swap chain's queue and calls `Present`. On the same recording the change from one distance to
//! the next comes to 2.7 ms and 12 ms, for 9 ms of holding in the middle and never more than [`HELD`].
//!
//! There are [`PICTURES`] of those textures: one being drawn, one held, one that may still be copied from. Menus and
//! loading pictures are not held. Frame generation has a swap chain thread of its own and is not used beside this.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISwapChain3;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::core::Interface;

/// The textures pictures are finished in.
const PICTURES: usize = 3;
/// Pictures given and not shown yet that leave one of them to draw to: with one that may still be copied from.
const AHEAD: usize = PICTURES - 2;
/// The most a picture is held back, milliseconds.
const HELD: f64 = 25.0;

/// Whether pictures are shown by the thread here.
pub(crate) fn on() -> bool {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        let on = larp_core::config::active().show_even.unwrap_or(false);
        if on {
            tracing::info!("pictures are shown at an even distance, by a thread and a queue of their own (show_even)");
        }
        on
    });
    *ON
}

/// When each picture is shown, in milliseconds from any start: at the pace the pictures come at, a little behind them.
#[derive(Default)]
struct Clock {
    /// Where the last picture would have been done, had they come evenly.
    at: f64,
    /// The time between two pictures, by the last sixteen or so; 0 before the second.
    step: f64,
    /// How far behind [`Clock::at`] pictures are shown: as much as the late ones need.
    lead: f64,
    done: f64,
    shown: f64,
    runs: bool,
}

impl Clock {
    /// How far the mean of the distances, and the clock itself, follow each picture.
    const SLOW: f64 = 16.0;
    const PULL: f64 = 0.2;
    /// The lead grows by this share of what a picture came too late by, and shrinks by this much a picture.
    const GROWS: f64 = 0.3;
    const SHRINKS: f64 = 0.15;
    const LEAD: [f64; 2] = [2.0, 25.0];
    /// A distance longer than this counts as this long, and a picture this far off its place begins the clock anew.
    const LONGEST: f64 = 110.0;
    const JUMP: f64 = 60.0;
    /// Pictures that come quicker than they did leave the clock no further behind than this.
    const BEHIND: f64 = 8.0;

    /// When the picture the card was done with at `done` is shown; a refresh of the screen takes `refresh`.
    fn due(&mut self, done: f64, refresh: f64) -> f64 {
        if !self.runs {
            *self = Clock { at: done, step: 0.0, lead: Self::LEAD[0], done, shown: done, runs: true };
            return done;
        }
        let gap = (done - self.done).clamp(0.0, Self::LONGEST);
        self.step = if self.step == 0.0 { gap } else { self.step + (gap - self.step) / Self::SLOW };
        self.done = done;
        self.at += self.step;
        if (done - self.at).abs() > Self::JUMP {
            self.at = done;
        }
        let off = done - self.at;
        let late = off - self.lead;
        let grown = if late > 0.0 { late.min(20.0) * Self::GROWS } else { -Self::SHRINKS };
        self.lead = (self.lead + grown).clamp(Self::LEAD[0], Self::LEAD[1]);
        self.at = (self.at + off * Self::PULL).min(done + Self::BEHIND);
        self.shown = done.max((self.at + self.lead).min(done + HELD)).max(self.shown + refresh);
        self.shown
    }
}

/// A picture finished in texture `index` by submission `flown` (0: done already).
struct Picture {
    flown: u64,
    index: usize,
    done: Option<Instant>,
}

/// A texture a picture is finished in, and the list that copies it into the window's buffer.
#[derive(Clone)]
struct Place {
    texture: ID3D12Resource,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    /// The value of [`Own::fence`] behind the last copy from it.
    copied: u64,
}
// SAFETY: D3D12 objects are free-threaded; the list is recorded by the thread that shows alone.
unsafe impl Send for Place {}

/// The swap chain, for the thread that shows. (DXGI and D3D12 objects are free-threaded; nothing else calls the swap
/// chain while pictures are on their way.)
#[derive(Clone)]
struct Chain(IDXGISwapChain3);
// SAFETY: as above.
unsafe impl Send for Chain {}

#[derive(Default)]
struct Line {
    waiting: VecDeque<Picture>,
    /// One was taken from the line and is not shown yet.
    showing: bool,
    chain: Option<Chain>,
    places: Vec<Place>,
    /// Their size and format, and the one the next picture goes to.
    shape: (u32, u32, i32),
    next: usize,
    /// For the 5 s line: pictures held, their milliseconds, the longest, and those that came after their time.
    held: (u32, f64, f64, u32),
}

static LINE: Mutex<Line> = Mutex::new(Line {
    waiting: VecDeque::new(),
    showing: false,
    chain: None,
    places: Vec::new(),
    shape: (0, 0, 0),
    next: 0,
    held: (0, 0.0, 0.0, 0),
});
static MOVED: Condvar = Condvar::new();

fn line() -> MutexGuard<'static, Line> {
    LINE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The queue the swap chain belongs to, with a fence that tells when it has shown everything.
struct Own {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: AtomicU64,
}
// SAFETY: D3D12 queues and fences are free-threaded.
unsafe impl Send for Own {}
// SAFETY: as above.
unsafe impl Sync for Own {}

static OWN: OnceLock<Option<Own>> = OnceLock::new();

impl Own {
    /// Waits here until the queue has come to `value`.
    fn reached(&self, value: u64) {
        // SAFETY: our fence; a null event waits here until the value is reached.
        unsafe {
            if self.fence.GetCompletedValue() < value {
                let _ = self.fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default());
            }
        }
    }

    /// The next value, signalled behind all the queue was given.
    fn mark(&self) -> windows::core::Result<u64> {
        let value = self.value.fetch_add(1, Ordering::Relaxed) + 1;
        // SAFETY: our queue and fence.
        unsafe { self.queue.Signal(&self.fence, value) }?;
        Ok(value)
    }

    /// Copies the picture in `place` into the window's next buffer; the value behind the copy.
    fn copy(&self, chain: &IDXGISwapChain3, place: &Place) -> windows::core::Result<u64> {
        let Place { texture, allocator, list, .. } = place;
        let (read, written) = (D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
        // SAFETY: the picture's submission has landed and nothing draws to its texture before this copy has run
        // ([`room`]), nor was the list's last copy still running then; the buffer is the one `Present` shows next.
        unsafe {
            let back = chain.GetBuffer::<ID3D12Resource>(chain.GetCurrentBackBufferIndex())?;
            allocator.Reset()?;
            list.Reset(allocator, None)?;
            list.ResourceBarrier(&[
                crate::host::transition(texture, D3D12_RESOURCE_STATE_COMMON, read),
                crate::host::transition(&back, D3D12_RESOURCE_STATE_PRESENT, written),
            ]);
            list.CopyResource(&back, texture);
            list.ResourceBarrier(&[
                crate::host::transition(texture, read, D3D12_RESOURCE_STATE_COMMON),
                crate::host::transition(&back, written, D3D12_RESOURCE_STATE_PRESENT),
            ]);
            list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>()?)]);
        }
        self.mark()
    }
}

/// The textures pictures of this size and format are finished in.
fn places(device: &ID3D12Device, width: u32, height: u32, format: DXGI_FORMAT) -> windows::core::Result<Vec<Place>> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(width),
        Height: height,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    (0..PICTURES)
        .map(|_| {
            // SAFETY: plain creations.
            unsafe {
                let mut texture = None;
                device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut texture,
                )?;
                let texture = texture.ok_or_else(windows::core::Error::empty)?;
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                list.Close()?;
                Ok(Place { texture, allocator, list, copied: 0 })
            }
        })
        .collect()
}

/// The queue the swap chain is made on; none where pictures are shown the usual way.
pub(crate) fn queue(device: &ID3D12Device) -> Option<ID3D12CommandQueue> {
    if !on() {
        return None;
    }
    let own = OWN.get_or_init(|| {
        let desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            // (Ahead of the drawing queue's work: a present is nothing to run, and its time has come.)
            Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0,
            ..Default::default()
        };
        // SAFETY: plain creations.
        let made = unsafe {
            device
                .CreateCommandQueue::<ID3D12CommandQueue>(&desc)
                .and_then(|queue| Ok(Own { queue, fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?, value: AtomicU64::new(0) }))
        };
        made.inspect_err(|e| tracing::warn!(error = %e, "show_even: no queue of its own; pictures are shown as they are done")).ok()
    });
    own.as_ref().map(|own| own.queue.clone())
}

/// The swap chain was made on [`queue`]: its pictures are shown from now on.
pub(crate) fn shows(chain: &IDXGISwapChain3) {
    line().chain = Some(Chain(chain.clone()));
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        if let Err(e) = std::thread::Builder::new().name("larp-show".into()).spawn(run) {
            tracing::warn!(error = %e, "show_even: no thread to show the pictures");
        }
    });
}

/// The texture the next picture is finished in (left in the common state), and its number for [`given`]; waits until one is
/// free. None if they cannot be made.
pub(crate) fn room(device: &ID3D12Device, width: u32, height: u32, format: DXGI_FORMAT) -> Option<(usize, ID3D12Resource)> {
    let own = OWN.get()?.as_ref()?;
    wait(AHEAD, Duration::from_secs(1), "a texture to finish a picture in");
    let shape = (width, height, format.0);
    if line().shape != shape {
        drain();
        let made = places(device, width, height, format)
            .inspect_err(|e| tracing::warn!(error = %e, width, height, "show_even: no textures to finish pictures in"))
            .ok()?;
        let mut line = line();
        (line.places, line.shape, line.next) = (made, shape, 0);
    }
    let (index, texture, copied) = {
        let mut line = line();
        let index = line.next;
        line.next = (index + 1) % PICTURES;
        let place = line.places.get(index)?;
        (index, place.texture.clone(), place.copied)
    };
    own.reached(copied);
    Some((index, texture))
}

/// Waits until every picture given is shown and the queue has nothing left: the buffers are about to change.
pub(crate) fn drain() {
    wait(0, Duration::from_secs(2), "the last pictures");
    let Some(Some(own)) = OWN.get() else { return };
    if let Ok(value) = own.mark() {
        own.reached(value);
    }
}

/// Waits until no more than `most` pictures are on their way.
fn wait(most: usize, longest: Duration, what: &str) {
    let until = Instant::now() + longest;
    let mut line = line();
    while line.waiting.len() + usize::from(line.showing) > most {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::warn!(on_their_way = line.waiting.len(), "show_even: waited too long for {what} (said once)");
            }
            return;
        }
        line = MOVED.wait_timeout(line, left).unwrap_or_else(PoisonError::into_inner).0;
    }
}

/// The picture in texture `index` ([`room`]) was sent to the card as submission `flown`; `finished`: the last one landed.
pub(crate) fn given(flown: u64, index: usize, finished: &AtomicU64) {
    let mut line = line();
    // (Looked at under the lock: the landing cannot slip in between.)
    let done = (flown <= finished.load(Ordering::Acquire)).then(Instant::now);
    line.waiting.push_back(Picture { flown, index, done });
    MOVED.notify_all();
}

/// Submissions up to `last` have landed.
pub(crate) fn landed(last: u64) {
    if !on() {
        return;
    }
    let now = Instant::now();
    let mut any = false;
    for picture in line().waiting.iter_mut().filter(|p| p.done.is_none() && p.flown <= last) {
        picture.done = Some(now);
        any = true;
    }
    if any {
        MOVED.notify_all();
    }
}

/// The thread that shows.
fn run() {
    // SAFETY: this thread's own priority. It sleeps nearly all the time and is late if it does not run at once.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
    static AT_ONCE: crate::trial::Quick = crate::trial::Quick::new("no_even");
    let began = Instant::now();
    let ms = |t: Instant| t.saturating_duration_since(began).as_secs_f64() * 1e3;
    let mut clock = Clock::default();
    let Some(Some(own)) = OWN.get() else { return };
    loop {
        let (index, done, chain, place) = {
            let mut line = line();
            loop {
                if let (Some(Picture { index, done: Some(done), .. }), Some(chain)) = (line.waiting.front(), &line.chain)
                    && let Some(place) = line.places.get(*index)
                {
                    let next = (*index, *done, chain.clone(), place.clone());
                    line.waiting.pop_front();
                    line.showing = true;
                    break next;
                }
                line = MOVED.wait(line).unwrap_or_else(PoisonError::into_inner);
            }
        };
        if AT_ONCE.on() || crate::frame::flat() {
            clock = Clock::default();
        } else {
            let refresh = 1e3 / f64::from(crate::refresh::now().unwrap_or(60).max(30));
            let due = began + Duration::from_secs_f64(clock.due(ms(done), refresh).max(0.0) / 1e3);
            let left = due.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                std::thread::sleep(left);
            }
        }
        let copied = own.copy(&chain.0, &place);
        if let Err(e) = &copied {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Ordering::Relaxed) {
                tracing::warn!(error = %e, "show_even: a picture could not be copied to the window (said once)");
            }
        }
        // SAFETY: our swap chain; its buffers change only once every picture given is shown ([`drain`]).
        let shown = unsafe { chain.0.Present(0, crate::host::present_flags()) };
        let held = done.elapsed();
        crate::host::presented(shown);
        crate::host::how_shown(&chain.0);
        crate::cardmarks::shown(held);
        let held = held.as_secs_f64() * 1e3;
        let mut line = line();
        line.showing = false;
        if let (Ok(value), Some(place)) = (copied, line.places.get_mut(index)) {
            place.copied = value;
        }
        line.held = (line.held.0 + 1, line.held.1 + held, line.held.2.max(held), line.held.3 + u32::from(held > HELD + 5.0));
        drop(line);
        MOVED.notify_all();
    }
}

/// For the report: how long pictures were held since the last one.
pub(crate) fn report() -> Option<String> {
    if !on() {
        return None;
    }
    let (n, sum, most, late) = std::mem::take(&mut line().held);
    (n != 0).then(|| {
        format!(
            "even showing: {n} pictures, from the card done to the screen {:.1} ms in the mean, {most:.1} at most; {late} shown over 5 ms \
             past the longest hold",
            sum / f64::from(n)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(gaps: impl Iterator<Item = f64>) -> (Vec<f64>, Vec<f64>) {
        let (mut clock, mut done) = (Clock::default(), 1000.0);
        let (mut shown, mut held) = (vec![clock.due(done, 1e3 / 120.0)], Vec::new());
        for gap in gaps {
            done += gap;
            let at = clock.due(done, 1e3 / 120.0);
            assert!(at >= done && at <= done + HELD + 1e3 / 120.0 + 1e-6, "held {}", at - done);
            held.push(at - done);
            shown.push(at);
        }
        (shown.windows(2).map(|w| w[1] - w[0]).collect(), held)
    }

    /// The change from one distance to the next, in the mean over the later half.
    fn shake(gaps: &[f64]) -> f64 {
        let half = &gaps[gaps.len() / 2..];
        half.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (half.len() - 1) as f64
    }

    #[test]
    fn even_pictures_are_hardly_held() {
        let (gaps, held) = run((0..400).map(|_| 50.0));
        // (The second picture alone comes 2 ms later: the least it is held.)
        assert!(gaps[1..].iter().all(|g| (g - 50.0).abs() < 0.3), "{:?}", &gaps[..8]);
        assert!(held[300..].iter().all(|h| *h < 2.1), "{:?}", &held[390..]);
    }

    #[test]
    fn pictures_that_come_to_and_fro_are_shown_evenly() {
        // 8 ms late, then 8 ms early, as a heavier and a lighter picture in turn.
        let came: Vec<f64> = (0..600).map(|i| if i % 2 == 0 { 63.0 } else { 47.0 }).collect();
        let (gaps, _) = run(came.iter().copied());
        assert!(shake(&came) > 15.9 && shake(&gaps) < 4.0, "{}", shake(&gaps));
    }

    #[test]
    fn a_freeze_begins_the_clock_anew_and_quicker_pictures_are_not_held_long() {
        let (gaps, held) = run((0..100).map(|_| 60.0).chain([900.0]).chain((0..100).map(|_| 60.0)).chain((0..200).map(|_| 50.0)));
        assert!((gaps[100] - 900.0).abs() < 26.0);
        // (Ten milliseconds quicker at a stroke: the clock follows within a second.)
        assert!(held[230..].iter().all(|h| *h < 12.0), "{:?}", &held[200..240]);
    }

    #[test]
    fn no_two_pictures_fall_into_one_refresh() {
        let (gaps, _) = run((0..300).map(|i| if i % 7 == 0 { 2.0 } else { 40.0 }));
        assert!(gaps.iter().all(|g| *g >= 1e3 / 120.0 - 1e-6));
    }
}
