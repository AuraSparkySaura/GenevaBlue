//! Host objects made, counted by who asked: one line beside the frame line,
//! in every build.
//!
//! On Microsoft's runtime a committed buffer, a heap, a command allocator
//! or a command list made on its own is an allocation of the graphics
//! kernel's: mapped into the card's address space when made and taken out
//! when freed, each with paging work on the card, and NVIDIA's driver then
//! has every queue of the device wait on one fence at a later submission
//! (kernel traces of two runs: 230 allocations a second, 580
//! paging operations, each queue told to wait eight times a frame). Under
//! vkd3d-proton they are pieces of larger Vulkan allocations and cost
//! nothing there. So what a frame makes is said by its maker, to be kept
//! and used again instead.
//!
//! On the Arc 140T (driver 32.0.101.9261, 24 December 2026) the card forgets every address it has
//! looked up each time one is made, and each time one is freed: work that reads 256 MB in random places loses 105 us
//! for a buffer of 64 KB, 150 for one of 4 MB, 176 for a heap made and let go, 195 for a command allocator with its
//! first list. A piece of a heap that is there costs nothing, nor does a list recorded again on its allocator.

use std::collections::HashMap;
use std::panic::Location;
use std::sync::Mutex;

type Site = (&'static str, &'static Location<'static>);

static MADE: Mutex<Option<HashMap<Site, (u64, u64)>>> = Mutex::new(None);

/// One host object of kind `what`, `bytes` long, was made for the caller of
/// the function this is called in (which is `#[track_caller]`).
#[track_caller]
pub(crate) fn at(what: &'static str, bytes: u64) {
    let site = (what, Location::caller());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    let entry = made.get_or_insert_with(HashMap::new).entry(site).or_default();
    entry.0 += 1;
    entry.1 += bytes;
}

/// The small textures of their own made since the last line ([`at`] counts them with the others), by what they are.
static SHAPES: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
/// The largest that is a small one, and how many kinds of them are told apart between two lines.
const SHAPE_MOST: u64 = 1 << 20;
const SHAPES_MOST: usize = 64;

/// A texture of its own of `bytes` was made that is `shape`: to find who asks for the small ones.
pub(crate) fn shape(bytes: u64, shape: impl FnOnce() -> String) {
    if bytes > SHAPE_MOST {
        return;
    }
    let mut shapes = SHAPES.lock().unwrap_or_else(|e| e.into_inner());
    let shapes = shapes.get_or_insert_with(HashMap::new);
    let shape = shape();
    if shapes.len() < SHAPES_MOST || shapes.contains_key(&shape) {
        *shapes.entry(shape).or_default() += 1;
    }
}

/// Says what was made since the last line, per frame, most made first.
pub(crate) fn log(frames: f64) {
    let mut shapes: Vec<(String, u64)> =
        SHAPES.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default().into_iter().collect();
    shapes.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    if !shapes.is_empty() {
        let said: Vec<String> = shapes.iter().take(8).map(|(s, n)| format!("{s}: {:.2}", *n as f64 / frames)).collect();
        tracing::info!("host objects made a frame: of the small textures of their own: {}", said.join("; "));
    }
    // geneva (27 Dec 2026): how much scratch memory a list uses says how large its first chunk should be.
    let [least, middle, more] = crate::host::scratch_used();
    if least + middle + more > 0 {
        tracing::info!(
            "lists' scratch memory, lists given back a frame by the bytes they used: {:.1} at most 64 KiB, {:.1} at most \
             256 KiB, {:.1} more",
            least as f64 / frames,
            middle as f64 / frames,
            more as f64 / frames
        );
    }
    let made = MADE.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    let mut sites: Vec<(Site, (u64, u64))> = made.into_iter().collect();
    sites.sort_by_key(|&(_, (n, _))| std::cmp::Reverse(n));
    let all: u64 = sites.iter().map(|s| s.1.0).sum();
    let bytes: u64 = sites.iter().map(|s| s.1.1).sum();
    let short = |l: &Location| {
        let file = l.file().rsplit(['/', '\\']).next().unwrap_or("?").to_owned();
        format!("{file}:{}", l.line())
    };
    let said: Vec<String> = sites
        .iter()
        .take(16)
        .map(|((what, at), (n, b))| {
            format!("{what} at {} {:.2} ({:.0} KiB each)", short(at), *n as f64 / frames, *b as f64 / (*n).max(1) as f64 / 1024.0)
        })
        .collect();
    let [placed, given, lost, heaps, released, waited, waited_ms] = crate::heaps::counts();
    let (textures, begun) = (crate::texheap::pools().map_or(0, |p| p.iter().map(|p| p[0]).sum::<u64>()), crate::texheap::begun());
    tracing::info!(
        "host objects made a frame: {:.1} ({:.2} MB) at {} places: {}; buffers placed in heaps of ours since the start: \
         {placed} ({given} given back, {lost} whose piece is lost), in {heaps} heaps ({released} released since the start; {waited} pieces \
         waited for, {waited_ms} ms); heaps of textures: {textures}, taken into use {begun} times; {}",
        all as f64 / frames,
        bytes as f64 / frames / 1e6,
        sites.len(),
        said.join(", "),
        crate::cushion::said()
    );
}
