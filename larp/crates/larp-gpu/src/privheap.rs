//! Allocations can precede argument parsing. A process keeps one serialized heap
//! for its whole lifetime so every free returns to the original allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicUsize, Ordering::Relaxed};
use windows_sys::Win32::System::Memory::{GetProcessHeap, HEAP_ZERO_MEMORY, HeapAlloc, HeapCreate, HeapFree, HeapReAlloc};

static HEAP: OnceLock<usize> = OnceLock::new();
/// What `HeapAlloc` aligns every block to on x64.
const MIN_ALIGN: usize = 16;

/// Bytes and blocks handed out, by the size asked: up to 64 bytes, then a
/// class per factor of four, the last from 16 MB on. In shards by thread,
/// each on cache lines of its own, so that counting costs an allocation two
/// additions nobody else is making.
pub(crate) const CLASSES: usize = 11;
const SHARDS: usize = 64;
#[repr(align(128))]
struct Shard([[AtomicI64; 2]; CLASSES]);
static HELD: [Shard; SHARDS] = [const { Shard([const { [AtomicI64::new(0), AtomicI64::new(0)] }; CLASSES]) }; SHARDS];

fn class(size: usize) -> usize {
    let bits = usize::BITS - size.saturating_sub(1).leading_zeros();
    (bits.saturating_sub(6).div_ceil(2) as usize).min(CLASSES - 1)
}

/// `blocks` (1, or -1 given back) of `size` bytes.
fn count(size: usize, blocks: i64) {
    // SAFETY: a plain query.
    let thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() } as usize / 4;
    let held = &HELD[thread % SHARDS].0[class(size)];
    held[0].fetch_add(size as i64 * blocks, Relaxed);
    held[1].fetch_add(blocks, Relaxed);
}

/// A block of the largest class that is handed out.
struct Large {
    at: AtomicUsize,
    size: AtomicUsize,
    /// Who asked for it: the places its calls return to, the nearest first, as offsets in this program's image.
    by: [AtomicU32; 12],
}

/// There are a handful of them. One of 252 MB, 150 of it in place, stood in every run and nothing said whose it
/// was (25 Dec 2026).
static LARGE: [Large; 24] = [const {
    Large { at: AtomicUsize::new(0), size: AtomicUsize::new(0), by: [const { AtomicU32::new(0) }; 12] }
}; 24];

/// The block at `at` was handed out: noted if it is of the largest class (and there is room for the note).
fn large(at: *mut u8, size: usize) {
    if at.is_null() || class(size) + 1 != CLASSES {
        return;
    }
    let taken = |l: &&Large| l.at.compare_exchange(0, at as usize, Relaxed, Relaxed).is_ok();
    let Some(note) = LARGE.iter().find(taken) else { return };
    let mut places = [std::ptr::null_mut(); 32];
    // SAFETY: room for as many places as are asked for; no hash is wanted.
    let n = unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace(
            0,
            places.len() as u32,
            places.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: a plain query for this program's own image.
    let image = unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) } as usize;
    let mut own = places[..usize::from(n)].iter().map(|p| (*p as usize).wrapping_sub(image)).filter(|o| *o < 1 << 29);
    for by in &note.by {
        by.store(own.next().unwrap_or(0) as u32, Relaxed);
    }
    note.size.store(size, Relaxed);
}

/// The block at `at` is about to be given back.
fn large_gone(at: *mut u8, size: usize) {
    if class(size) + 1 == CLASSES
        && let Some(note) = LARGE.iter().find(|l| l.at.load(Relaxed) == at as usize)
    {
        note.size.store(0, Relaxed);
        note.at.store(0, Relaxed);
    }
}

/// The blocks of the largest class that are out, the largest first: megabytes and who asked for them.
pub(crate) fn large_ones() -> Vec<(u64, String)> {
    let mut out: Vec<(u64, String)> = LARGE
        .iter()
        .filter(|l| l.size.load(Relaxed) != 0)
        .map(|l| {
            let by: Vec<String> =
                l.by.iter().map(|b| b.load(Relaxed)).filter(|b| *b != 0).map(|b| format!("+{b:#x}")).collect();
            (l.size.load(Relaxed) as u64 >> 20, by.join(" < "))
        })
        .collect();
    out.sort_by_key(|(mb, _)| std::cmp::Reverse(*mb));
    out
}

fn heap() -> usize {
    *HEAP.get_or_init(|| {
        // SAFETY: no caller-owned storage, and no allocation through this allocator.
        let handle = unsafe { HeapCreate(0, 0, 0) } as usize;
        if handle == 0 { 1 } else { handle }
    })
}

/// The address the caller gets and the block `HeapAlloc` gave, for an alignment above
/// [`MIN_ALIGN`]: the block's address is kept in the word below the aligned one.
unsafe fn aligned(block: *mut u8, align: usize) -> *mut u8 {
    if block.is_null() {
        return block;
    }
    let at = (block as usize + align) & !(align - 1);
    // SAFETY: `at` lies at least one word inside the block, which is `align` larger.
    unsafe { *(at as *mut usize).sub(1) = block as usize };
    at as *mut u8
}

pub(crate) unsafe fn alloc(layout: Layout, zeroed: bool) -> *mut u8 {
    let h = heap();
    count(layout.size(), 1);
    if h == 1 {
        // SAFETY: the caller's contract.
        return unsafe { if zeroed { System.alloc_zeroed(layout) } else { System.alloc(layout) } };
    }
    let flags = if zeroed { HEAP_ZERO_MEMORY } else { 0 };
    let at = if layout.align() <= MIN_ALIGN {
        // SAFETY: our heap.
        unsafe { HeapAlloc(h as _, flags, layout.size()) as *mut u8 }
    } else {
        // SAFETY: our heap; the block is `align` larger than asked.
        unsafe { aligned(HeapAlloc(h as _, flags, layout.size() + layout.align()) as *mut u8, layout.align()) }
    };
    large(at, layout.size());
    at
}

pub(crate) unsafe fn dealloc(at: *mut u8, layout: Layout) {
    let h = heap();
    count(layout.size(), -1);
    large_gone(at, layout.size());
    if h == 1 {
        // SAFETY: the caller's contract.
        return unsafe { System.dealloc(at, layout) };
    }
    let block = if layout.align() <= MIN_ALIGN { at } else { unsafe { *(at as *const usize).sub(1) as *mut u8 } };
    // SAFETY: a block of our heap.
    unsafe { HeapFree(h as _, 0, block.cast()) };
}

pub(crate) unsafe fn realloc(at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
    let h = heap();
    if h == 1 || layout.align() <= MIN_ALIGN {
        large_gone(at, layout.size());
        // SAFETY: the caller's contract; a block of our heap.
        let new = unsafe {
            if h == 1 { System.realloc(at, layout, size) } else { HeapReAlloc(h as _, 0, at.cast(), size) as *mut u8 }
        };
        if !new.is_null() {
            count(layout.size(), -1);
            count(size, 1);
            large(new, size);
        } else {
            large(at, layout.size());
        }
        return new;
    }
    // SAFETY: a new block of the same alignment, the old one's bytes, then the old one freed.
    unsafe {
        let new = alloc(Layout::from_size_align_unchecked(size, layout.align()), false);
        if !new.is_null() {
            std::ptr::copy_nonoverlapping(at, new, layout.size().min(size));
            dealloc(at, layout);
        }
        new
    }
}

/// What the layer has allocated and not given back, by size class: bytes and blocks.
///
/// (Asked of the system, `HeapSummary` walks the whole heap with its lock held: 0.34 s for 1.8 GB, in which no thread
/// of the process could allocate: the picture stood still for that long every half minute, 24 Dec 2026.)
pub(crate) fn held() -> [[u64; 2]; CLASSES] {
    std::array::from_fn(|c| [0, 1].map(|i| HELD.iter().map(|s| s.0[c][i].load(Relaxed)).sum::<i64>().max(0) as u64))
}

/// The largest size asked of class `c`, in words.
pub(crate) fn class_name(c: usize) -> String {
    match 64usize << (2 * c) {
        _ if c + 1 == CLASSES => "larger".to_owned(),
        n if n < 1 << 10 => format!("{n} B"),
        n if n < 1 << 20 => format!("{} KB", n >> 10),
        n => format!("{} MB", n >> 20),
    }
}

/// The handles the process has open.
pub(crate) fn handles() -> u32 {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
    let mut n = 0;
    // SAFETY: our own process and one number.
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut n) };
    n
}

#[test]
fn the_heap_says_what_it_holds() {
    // (Other tests take and give back at the same time: no figure stands still.)
    assert_eq!([0, 1, 64, 65, 256, 257, 1 << 20, (1 << 24) + 1, usize::MAX].map(class), [0, 0, 0, 1, 1, 2, 7, 10, 10]);
    assert_eq!([0, 1, 2, 7, 9, 10].map(class_name), ["64 B", "256 B", "1 KB", "1 MB", "16 MB", "larger"]);
    assert!(handles() > 0);
    // (In a build with diagnostics the allocator is another, which counts for itself.)
    #[cfg(not(feature = "diagnostics"))]
    {
        let v = vec![1u8; 100 << 20];
        assert!(held()[CLASSES - 1][0] >= 100 << 20);
        assert!(large_ones().iter().any(|(mb, by)| *mb == 100 && by.starts_with("+0x")));
        assert_eq!(v.len(), 100 << 20);
    }
}

/// Report the allocator actually selected, including heap creation failure.
pub(crate) fn on() -> bool {
    let h = heap();
    h != 1 && h != 0 && h != unsafe { GetProcessHeap() as usize }
}

/// The layer's allocator in a build without diagnostics: [`alloc`] and the rest, nothing counted.
#[cfg(not(feature = "diagnostics"))]
struct Plain;

// SAFETY: every call goes to the functions above unchanged, which keep the allocator's contract.
#[cfg(not(feature = "diagnostics"))]
unsafe impl GlobalAlloc for Plain {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { alloc(layout, false) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { alloc(layout, true) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        unsafe { realloc(at, layout, size) }
    }
}

#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static PLAIN: Plain = Plain;
