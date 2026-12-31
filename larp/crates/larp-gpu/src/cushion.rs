//! Whole pieces of the PC's memory for the card's memory (geneva, 28 Dec 2026; settings `whole_blocks`, `card_cushion_mb`).
//!
//! An integrated card reaches the PC's memory through tables with an entry for every 64 KB where those lie in one piece, and
//! for every 4 KB where they do not. What it keeps of them by itself reaches over more than 1 GB in the first case and over
//! less than 256 MB in the second: a buffer of 1 GB is read at random at 1,440 to 1,500 million places a second, and at 74 to
//! 85 million when it was made while Windows had no whole piece free (an Arc 140T, a small test program).
//!
//! Windows gives whole pieces while its list of free memory has some, and single pages without a word when it has none. In a
//! Windows that was used for a while most of what is "available" is the cache of files, page by page: one run began with 1.4 GB
//! free beside 15 GB of that cache and made 7 GB of the card's memory within the two minutes after. It took 5 to 8 ms a frame
//! longer than one begun right after a restart.
//!
//! So, before the title takes memory, [`gather`] takes nearly all there is and gives it back at once: what comes back is free
//! memory, most of it in whole pieces. Then [`fill`] makes heaps of it that hold nothing: the cushion. Right before the layer
//! makes memory for the card ([`give`], called where that is reserved) as much of the cushion goes back to Windows: its pieces are whole
//! and free at once (0.6 ms for 32 MB), and the graphics kernel takes them for what is made next. So the title's own memory,
//! which grows at the same time, does not get between. The opening screens may stand for minutes before the world is loaded:
//! only when most of it is used and nothing was made for a while, all but a small rest goes back ([`STANDING`]); and at once,
//! piece by piece, while Windows has little memory left ([`SHORT_MB`]). The rest serves what is made in play (a heap of
//! textures, the window's pictures at another size) and is made whole again when Windows has whole pieces free.
//!
//! Nothing of this is done for a card with memory of its own, nor in a program that starts no title: one that only builds
//! pipelines has the same settings.

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;

/// The size of the cushion's heaps.
const HEAP: u64 = 32 << 20;
/// How many of them stay for what is made in play.
const STANDING: usize = 8;
/// All others go back a few at a time once nothing was made for so long: when less than half of them are left (the world is
/// loaded), and when more are (nobody loads one).
const QUIET_MS: u64 = 20_000;
const NEVER_USED_MS: u64 = 600_000;
const AT_A_TIME: usize = 4;
/// They go back faster while Windows has less than so many MB for others, and the rest too while it has less than half of that.
const SHORT_MB: u64 = 4 << 10;
const AT_A_TIME_SHORT: usize = 16;
/// In play, only for memory of this size and more; smaller makings come by the dozen and take little.
const LARGE: u64 = 4 << 20;
/// While the title loads: so much goes back ahead of what is asked for, and a quarter more than is asked for, as others take
/// some of it.
const AHEAD: i64 = 32 << 20;
/// A heap is made for the rest again when so many MB are free in whole pieces, and nothing was made for so long.
const REFILL_MB: u64 = 96;
const REFILL_MS: u64 = 2_000;

/// How many MB in whole pieces are enough for a start: nothing is gathered then, as right after a restart of Windows.
const ENOUGH_MB: u64 = 13 << 10;
/// What [`gather`] takes at a time, and how long at most.
const PIECE: usize = 4 << 20;
const PATIENCE: Duration = Duration::from_secs(8);

/// Windows' free memory in MB: in pages of 4 KB, in whole pieces of 64 KB, in blocks of 2 MB and of 1 GB. The system's own count
/// (`NtManagePartition`, what its graphics memory manager asks before it takes pages); 0.2 us. `None` where this Windows does
/// not answer.
pub fn free_memory() -> Option<[u64; 4]> {
    type Manage = unsafe extern "system" fn(isize, isize, u32, *mut c_void, u32) -> i32;
    /// The question for the pages of the partition's nodes, and the partition this process is in.
    const NODES: u32 = 7;
    const MINE: isize = -1;
    static FOUND: AtomicUsize = AtomicUsize::new(0);
    let mut found = FOUND.load(Relaxed);
    if found == 0 {
        found = function(c"ntdll.dll", c"NtManagePartition")?;
        FOUND.store(found, Relaxed);
    }
    // Nine counts for the one node asked for; room for more, should a later Windows count more.
    let mut counts = [0u64; 64];
    // How many nodes (32 bits, and 32 bits of zero), and where their counts go.
    let mut asked = [1usize, counts.as_mut_ptr() as usize];
    // SAFETY: a function of a module that is always loaded, whose type is the system's; it writes the counts of the one node
    // asked for, and reads the question.
    let status = unsafe {
        let manage = std::mem::transmute::<usize, Manage>(found);
        manage(MINE, 0, NODES, asked.as_mut_ptr().cast(), std::mem::size_of_val(&asked) as u32)
    };
    (status == 0).then(|| megabytes(&counts))
}

/// The system's counts (all pages; then free and zeroed ones, for pages of 4 KB, 64 KB, 2 MB and 1 GB in turn) as MB.
fn megabytes(counts: &[u64; 64]) -> [u64; 4] {
    const KB: [u64; 4] = [4, 64, 2048, 1 << 20];
    std::array::from_fn(|kind| counts[1 + 2 * kind].saturating_add(counts[2 + 2 * kind]).saturating_mul(KB[kind]) >> 10)
}

/// Of that, what lies in pieces of 64 KB and more.
fn whole(free: [u64; 4]) -> u64 {
    free[1] + free[2] + free[3]
}

/// The address of a function of a module of the system's that is loaded.
fn function(module: &std::ffi::CStr, name: &std::ffi::CStr) -> Option<usize> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    // SAFETY: names that end in nought; the module stays loaded.
    unsafe { GetProcAddress(GetModuleHandleA(module.as_ptr().cast()), name.as_ptr().cast()) }.map(|f| f as usize)
}

/// How many MB [`gather`] takes: of `available` MB, of which Windows may still promise `room`, all but `leave`; none where
/// `whole` MB lie in whole pieces already.
fn share(available: u64, room: u64, leave: u64, whole: u64) -> u64 {
    if whole >= ENOUGH_MB { 0 } else { available.min(room).saturating_sub(leave) }
}

/// Whether this process is about to start a title ([`gather`] was called).
static A_START: AtomicBool = AtomicBool::new(false);

/// Before the title and the layer take memory: Windows' free memory put together in whole pieces (module comment). The setting
/// `whole_blocks` says how many MB are left alone.
pub fn gather() {
    A_START.store(true, Relaxed);
    let Some(leave) = larp_core::config::active().whole_blocks.filter(|&mb| mb > 0) else { return };
    let (Some(before), Ok(m)) = (free_memory(), crate::cardmem::shared::status()) else { return };
    let mb = share(m.ullAvailPhys >> 20, m.ullAvailPageFile >> 20, leave, whole(before));
    if mb == 0 {
        tracing::info!("whole pieces: {} MB are free in pieces of 64 KB and more: nothing to put together", whole(before));
        return;
    }
    let begun = Instant::now();
    let took = take(mb, begun);
    let after = free_memory().unwrap_or_default();
    tracing::info!(
        "whole pieces: {took} MB of memory taken and given back in {} ms ({mb} wanted, {leave} left alone); free in pieces of 64 KB \
         and more: {} MB before, {} MB after; in single pages {} and {}",
        begun.elapsed().as_millis(),
        whole(before),
        whole(after),
        before[0],
        after[0]
    );
}

/// Takes `mb` MB of memory, writes to every page and gives all of it back; the MB it got.
fn take(mb: u64, begun: Instant) -> u64 {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
    type Alloc = unsafe extern "system" fn(*mut c_void, *const c_void, usize, u32, u32, *mut c_void, u32) -> *mut c_void;
    /// "A hint to the operating system to map the memory using 64K pages, if possible": no right is needed for it.
    const MEM_64K_PAGES: u32 = 0x2040_0000;
    let hinted = function(c"kernelbase.dll", c"VirtualAlloc2");
    let piece = || {
        // SAFETY: asks for new memory of this process's own, which nothing else reads or writes; the function's type is the system's.
        unsafe {
            if let Some(f) = hinted {
                let f = std::mem::transmute::<usize, Alloc>(f);
                let at = f(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    PIECE,
                    MEM_RESERVE | MEM_COMMIT | MEM_64K_PAGES,
                    PAGE_READWRITE,
                    std::ptr::null_mut(),
                    0,
                );
                if !at.is_null() {
                    return at;
                }
            }
            VirtualAlloc(std::ptr::null(), PIECE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
        }
    };
    let left = AtomicU64::new((mb << 20) / PIECE as u64);
    let hand = || {
        let mut mine: Vec<usize> = Vec::new();
        while begun.elapsed() < PATIENCE && left.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1)).is_ok() {
            let at = piece();
            if at.is_null() {
                break;
            }
            for page in (0..PIECE).step_by(4096) {
                // SAFETY: inside the piece just taken.
                unsafe { at.cast::<u8>().add(page).write_volatile(1) };
            }
            mine.push(at as usize);
        }
        mine
    };
    let hands = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 14);
    // (Given back when all is taken: what one hand gave back early another would only take again.)
    let pieces: Vec<usize> = std::thread::scope(|scope| {
        let hands: Vec<_> = (0..hands).map(|_| scope.spawn(&hand)).collect();
        hands.into_iter().flat_map(|hand| hand.join().unwrap_or_default()).collect()
    });
    for &at in &pieces {
        // SAFETY: a piece taken above, given back whole and once.
        unsafe { VirtualFree(at as *mut c_void, 0, MEM_RELEASE) };
    }
    (pieces.len() * PIECE) as u64 >> 20
}

/// The cushion's heaps, and how many there were at first; how many bytes went back beyond what was made since (what was made
/// beyond what went back, negative); and when something was made last ([`crate::host::now_ms`]).
struct Cushion {
    heaps: Vec<ID3D12Heap>,
    full: usize,
    beyond: i64,
    last: u64,
}

static CUSHION: Mutex<Cushion> = Mutex::new(Cushion { heaps: Vec::new(), full: 0, beyond: 0, last: 0 });
/// Bytes in its heaps.
static HELD: AtomicU64 = AtomicU64::new(0);
/// Bytes made for the card while as much was free in whole pieces, and while it was not; MB given back.
static MADE: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// What the cushion holds of the card's memory: nobody's, and free for whatever is made next.
pub(crate) fn held() -> u64 {
    HELD.load(Relaxed)
}

/// How many heaps go back before `bytes` are made: `held` of them are there, and `beyond` bytes went back beyond what was made
/// before. And what `beyond` is then.
fn goes(held: usize, beyond: i64, bytes: u64) -> (usize, i64) {
    let loading = held > STANDING;
    let (wanted, ahead) = if loading { (bytes + bytes / 4, AHEAD) } else { (bytes, 0) };
    let wanted = i64::try_from(wanted).unwrap_or(i64::MAX / 2);
    // (In play what went back earlier is long taken by others.)
    let beyond = if loading { beyond } else { beyond.min(0) };
    let short = wanted.saturating_add(ahead).saturating_sub(beyond).max(0) as u64;
    let n = usize::try_from(short.div_ceil(HEAP)).unwrap_or(usize::MAX).min(held);
    let left = beyond.saturating_add((n as u64 * HEAP) as i64).saturating_sub(wanted);
    // (An empty cushion owes nothing.)
    (n, if n == held { 0 } else { left })
}

/// Right before `bytes` of memory are made that the card reads: as much of the cushion goes back.
pub(crate) fn give(bytes: u64) {
    if held() > 0 {
        let mut back: Vec<ID3D12Heap> = Vec::new();
        {
            let mut c = CUSHION.lock().unwrap_or_else(|e| e.into_inner());
            if c.heaps.len() > STANDING || bytes >= LARGE {
                let (n, beyond) = goes(c.heaps.len(), c.beyond, bytes);
                let from = c.heaps.len() - n;
                back.extend(c.heaps.drain(from..));
                (c.beyond, c.last) = (beyond, crate::host::now_ms());
                HELD.store(c.heaps.len() as u64 * HEAP, Relaxed);
            }
        }
        MADE[2].fetch_add(back.len() as u64 * HEAP, Relaxed);
        // (Freed here, with no lock of ours held: 0.6 ms each.)
        drop(back);
    }
    if let Some(free) = free_memory() {
        MADE[usize::from((whole(free) << 20) < bytes)].fetch_add(bytes, Relaxed);
    }
}

/// For the line of `crate::made`.
pub(crate) fn said() -> String {
    let [whole_, single, back] = [0, 1, 2].map(|i| MADE[i].load(Relaxed) >> 20);
    let free = free_memory().unwrap_or_default();
    format!(
        "the card's memory made since the start: {whole_} MB while whole pieces were free for it, {single} MB while they were not; \
         the cushion holds {} MB, {back} given back; free now {} MB in whole pieces, {} in single pages",
        held() >> 20,
        whole(free),
        free[0]
    )
}

fn heap(device: &ID3D12Device) -> Option<ID3D12Heap> {
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: HEAP,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
    };
    let mut made: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    unsafe { device.CreateHeap(&desc, &mut made) }.ok()?;
    made
}

/// Right after the device was made, before the title takes memory: the cushion (the setting `card_cushion_mb`), of at most half
/// of what is available. `apart`: the card has memory of its own.
pub(crate) fn fill(device: &ID3D12Device, apart: bool) {
    if !A_START.load(Relaxed) {
        return;
    }
    let mb = larp_core::config::active().card_cushion_mb.unwrap_or(0);
    let Ok(m) = crate::cardmem::shared::status() else { return };
    let n = (mb << 20).min(m.ullAvailPhys / 2) / HEAP;
    if apart || n == 0 {
        return;
    }
    let begun = Instant::now();
    let before = free_memory().unwrap_or_default();
    let heaps: Vec<ID3D12Heap> = (0..n).map_while(|_| heap(device)).collect();
    let made = heaps.len();
    HELD.store(made as u64 * HEAP, Relaxed);
    {
        let mut c = CUSHION.lock().unwrap_or_else(|e| e.into_inner());
        (c.heaps, c.full, c.beyond, c.last) = (heaps, made, 0, crate::host::now_ms());
    }
    tracing::info!(
        "cushion: {made} heaps of 32 MB made for the card's memory to come, in {} ms; free in whole pieces: {} MB before, {} MB after",
        begun.elapsed().as_millis(),
        whole(before),
        free_memory().map_or(0, whole)
    );
    let device = device.clone();
    if let Err(e) = std::thread::Builder::new().name("larp-cushion".into()).spawn(move || tend(&device)) {
        tracing::warn!(error = %e, "cushion: nobody gives back what is not needed");
    }
}

/// What the thread does next.
#[derive(Debug, PartialEq)]
enum Next {
    Nothing,
    /// So many heaps go back.
    Back(usize),
    /// One is made.
    Make,
}

/// With `held` heaps of the `full` ones at first, `quiet` ms after something was made last, `whole` MB free in whole pieces and
/// `available` MB for others at all.
fn next(held: usize, full: usize, quiet: u64, whole: u64, available: u64) -> Next {
    let more = held.saturating_sub(STANDING);
    if available < SHORT_MB {
        return match (more, held) {
            (1.., _) => Next::Back(more.min(AT_A_TIME_SHORT)),
            (0, 1..) if available < SHORT_MB / 2 => Next::Back(held),
            _ => Next::Nothing,
        };
    }
    if more > 0 && quiet >= if held * 2 < full { QUIET_MS } else { NEVER_USED_MS } {
        Next::Back(more.min(AT_A_TIME))
    } else if held < STANDING && quiet >= REFILL_MS && whole >= REFILL_MB {
        Next::Make
    } else {
        Next::Nothing
    }
}

fn tend(device: &ID3D12Device) {
    crate::helper_low();
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let free = free_memory().map_or(0, whole);
        let available = crate::cardmem::shared::status().map_or(SHORT_MB, |m| m.ullAvailPhys >> 20);
        let mut back: Vec<ID3D12Heap> = Vec::new();
        let make = {
            let mut c = CUSHION.lock().unwrap_or_else(|e| e.into_inner());
            match next(c.heaps.len(), c.full, crate::host::now_ms().saturating_sub(c.last), free, available) {
                Next::Nothing => false,
                Next::Back(n) => {
                    let from = c.heaps.len() - n;
                    back.extend(c.heaps.drain(from..));
                    HELD.store(c.heaps.len() as u64 * HEAP, Relaxed);
                    false
                }
                Next::Make => true,
            }
        };
        MADE[2].fetch_add(back.len() as u64 * HEAP, Relaxed);
        drop(back);
        if make && let Some(heap) = heap(device) {
            let mut c = CUSHION.lock().unwrap_or_else(|e| e.into_inner());
            c.heaps.push(heap);
            HELD.store(c.heaps.len() as u64 * HEAP, Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_and_zeroed_pages_of_a_size_are_one_count() {
        let mut counts = [0; 64];
        counts[..9].copy_from_slice(&[8_257_536, 177_000, 152, 70_256, 0, 300, 7, 0, 1]);
        assert_eq!(megabytes(&counts), [692, 4_391, 614, 1_024]);
        assert_eq!(whole(megabytes(&counts)), 6_029);
    }

    #[test]
    fn gathered_is_what_is_there_but_the_rest_and_nothing_after_a_restart() {
        assert_eq!(share(18_000, 40_000, 2_560, 900), 15_440);
        assert_eq!(share(18_000, 9_000, 2_560, 900), 6_440);
        assert_eq!(share(2_000, 40_000, 2_560, 0), 0);
        assert_eq!(share(24_000, 40_000, 2_560, 20_000), 0);
    }

    #[test]
    fn the_cushion_goes_ahead_of_what_is_made() {
        const MB: u64 = 1 << 20;
        // While the title loads: a heap ahead of the first small buffer, and no more until that is used up.
        let (n, beyond) = goes(200, 0, 64 << 10);
        assert_eq!(n, 2);
        let (mut held, mut beyond, mut all) = (200 - n, beyond, n);
        for _ in 0..1000 {
            let (n, b) = goes(held, beyond, 256 << 10);
            (held, beyond, all) = (held - n, b, all + n);
            // Always at least what was asked for and a heap more.
            assert!(beyond >= AHEAD, "{beyond}");
        }
        // 250 MB made: 312 MB went back, and what is kept ahead.
        assert!((11..=12).contains(&all), "{all}");
        // A heap of 32 MB is preceded by at least one, one of 128 MB by five.
        assert_eq!(goes(200, AHEAD, 32 * MB).0, 2);
        assert_eq!(goes(200, AHEAD, 128 * MB).0, 5);
        // In play as much as is asked for, whatever went back before; and never more than there is.
        assert_eq!(goes(STANDING, 500 << 20, 32 * MB), (1, 0));
        assert_eq!(goes(STANDING, 0, 76 * MB).0, 3);
        assert_eq!(goes(3, 0, 4_000 * MB), (3, 0));
        assert_eq!(goes(0, 0, 4_000 * MB), (0, 0));
    }

    #[test]
    fn what_is_not_needed_goes_back_and_the_rest_is_filled_again() {
        const MUCH: u64 = 9_000;
        assert_eq!(next(100, 224, QUIET_MS - 1, 9_000, MUCH), Next::Nothing);
        assert_eq!(next(100, 224, QUIET_MS, 0, MUCH), Next::Back(AT_A_TIME));
        assert_eq!(next(STANDING + 1, 224, QUIET_MS, 0, MUCH), Next::Back(1));
        assert_eq!(next(STANDING, 224, 900_000, 9_000, MUCH), Next::Nothing);
        assert_eq!(next(2, 224, REFILL_MS, REFILL_MB - 1, MUCH), Next::Nothing);
        assert_eq!(next(2, 224, REFILL_MS - 1, 9_000, MUCH), Next::Nothing);
        assert_eq!(next(2, 224, REFILL_MS, REFILL_MB, MUCH), Next::Make);
        // The opening screens stand for minutes before the world is loaded.
        assert_eq!(next(210, 224, NEVER_USED_MS - 1, 9_000, MUCH), Next::Nothing);
        assert_eq!(next(210, 224, NEVER_USED_MS, 9_000, MUCH), Next::Back(AT_A_TIME));
    }

    #[test]
    fn others_come_first_while_memory_is_short() {
        assert_eq!(next(224, 224, 0, 9_000, SHORT_MB), Next::Nothing);
        assert_eq!(next(224, 224, 0, 9_000, SHORT_MB - 1), Next::Back(AT_A_TIME_SHORT));
        assert_eq!(next(STANDING + 3, 224, 0, 0, 100), Next::Back(3));
        assert_eq!(next(STANDING, 224, 0, 0, SHORT_MB - 1), Next::Nothing);
        assert_eq!(next(STANDING, 224, 0, 0, SHORT_MB / 2 - 1), Next::Back(STANDING));
        assert_eq!(next(0, 224, 900_000, 9_000, 100), Next::Nothing);
        // And none is made then.
        assert_eq!(next(2, 224, 900_000, 9_000, SHORT_MB - 1), Next::Nothing);
    }

    /// geneva (28 Dec 2026): on this PC, as a start goes.
    #[test]
    #[ignore = "needs a card, 6 GB of free memory and a process of its own"]
    fn the_cushion_through_a_start() {
        const MB: u64 = 1 << 20;
        // (All but 4 GB of what is there is left alone.)
        let there = crate::cardmem::shared::status().expect("the system's count").ullAvailPhys / MB;
        let profile = larp_core::config::Profile {
            whole_blocks: Some(there.saturating_sub(4_096).max(1)),
            card_cushion_mb: Some(2_048),
            ..Default::default()
        };
        larp_core::config::install(profile).expect("a process of its own");
        // A program that starts no title makes the same device, and fills nothing.
        let host = crate::host::host().expect("graphics device");
        assert_eq!(held(), 0);
        let begun = Instant::now();
        gather();
        let gathered = begun.elapsed();
        fill(&host.device, false);
        assert_eq!(held(), 2_048 * MB);
        larp_core::outln!("gathered in {} ms, filled in {} ms", gathered.as_millis(), (begun.elapsed() - gathered).as_millis());
        // The opening screens: longer than it takes to go back once it is used.
        std::thread::sleep(Duration::from_millis(QUIET_MS + 1_500));
        assert_eq!(held(), 2_048 * MB);
        // The world: 40 heaps, a quarter more goes back and one ahead.
        let mut world: Vec<ID3D12Heap> = Vec::new();
        for _ in 0..40 {
            give(HEAP);
            world.push(heap(&host.device).expect("a heap"));
        }
        let left = held();
        larp_core::outln!("40 heaps made: {} MB held; {}", left / MB, said());
        assert!(left <= (64 - 40) * HEAP && left > STANDING as u64 * HEAP);
        // In play: the rest of it goes back, and `STANDING` stay.
        std::thread::sleep(Duration::from_millis(QUIET_MS + 3_000));
        larp_core::outln!("then: {} MB held; {}", held() / MB, said());
        assert_eq!(held(), STANDING as u64 * HEAP);
        // A large thing in play takes from those, and they are made again.
        give(3 * HEAP);
        assert_eq!(held(), (STANDING as u64 - 3) * HEAP);
        std::thread::sleep(Duration::from_millis(REFILL_MS + 3_000));
        larp_core::outln!("and again: {} MB held", held() / MB);
    }

    /// geneva (28 Dec 2026): on this PC: what is given back is whole and free at once.
    #[test]
    #[ignore = "needs a card and 3 GB of free memory"]
    fn the_cushion_s_pieces_are_free_at_once() {
        let host = crate::host::host().expect("graphics device");
        let begun = Instant::now();
        larp_core::outln!("taken and given back: {} MB in {} ms", take(2048, begun), begun.elapsed().as_millis());
        let mut heaps: Vec<ID3D12Heap> = (0..32).map_while(|_| heap(&host.device)).collect();
        assert_eq!(heaps.len(), 32);
        let before = free_memory().unwrap();
        let t = Instant::now();
        heaps.clear();
        let took = t.elapsed();
        let after = free_memory().unwrap();
        larp_core::outln!("32 heaps given back in {:.1} ms: whole pieces {} MB, then {} MB", took.as_secs_f64() * 1e3, whole(before), whole(after));
        // (775 to 1,033 of the 1,024 MB in five tries.)
        assert!(whole(after) >= whole(before) + 600);
    }
}
