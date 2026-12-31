//! Host buffers cut from heaps of ours, for the buffers a frame makes and
//! lets go.
//!
//! A committed buffer is an allocation of the graphics kernel's on
//! Microsoft's runtime (`crate::made`): made and freed every frame by the
//! hundred, they keep the card at paging work. A placed buffer is a piece of
//! a heap that stays: making one maps nothing, and letting it go gives its
//! piece back for the next. vkd3d-proton cuts its buffers so by itself.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a
//! buffer on; it is given back when the host destroys the buffer, by a
//! private-data object of the buffer's that the host releases then (as
//! `crate::host`'s `Gone`). The layer lets a buffer go only once the
//! submissions that name it have finished (`crate::host::retire`, a list's
//! reset), so a piece is never taken again while the card may use it.
//!
//! What a piece holds when it is taken again is what the buffer before it
//! held: a committed buffer starts zeroed, a placed one does not. So only
//! buffers whose taker writes every byte it reads later are cut here: upload
//! memory the CPU fills, read-back buffers a copy fills, ray tracing's
//! structures, scratch, decoded inputs, instance arrays and compacted sizes
//! (zeroed by their maker), a list's indirect arguments, and of the host
//! copies of title memory the small ones: those in the PC's memory zeroed by
//! their maker (`Host::shared_zeroed`), those of buffer objects written whole
//! before anything reads them (`Host::uav_small`). The other host copies of
//! title memory, which are read where nothing was written, stay committed
//! (the fed graphics heap's is placed over a heap of its own, new and
//! zeroed: `Host::uav_buffer_in_heap`).
//!
//! A piece may also be taken with no buffer in it ([`Tiles`]): the memory
//! that tiles of a reserved buffer are mapped to, ray tracing's structure
//! memory and positions' pool (`crate::sparse`), whose takers write every
//! byte before it is read too.
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. Heaps
//! with every piece free stay for the next buffers, a few of a kind and for
//! a while ([`SPARE`], [`SPARE_MS`]), the last of its kind for good: made and
//! let go every frame, they would otherwise make and release a heap at the
//! boundary, also while the card's use is past the layer's target, where it
//! stays on a small card. So memory the reserved buffers give back is the
//! card's again, but for one heap. A heap's number stays its own while it lives (pieces name it); a released
//! one's number is taken by the next heap made. Releasing is safe once every
//! piece is free: a buffer's piece is given back when the host destroys the
//! buffer, and a [`Tiles`] only once no tile is mapped to it and no
//! submission may use it.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made with no lock held; the heap is
//! installed under the lock afterwards, its number looked for again there
//! ([`take`]). A heap is released after the lock is let go ([`release`]).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// The size of a kind's heaps ([`Kind`]), and the largest buffer cut from one (larger ones are
/// committed, as before).
///
/// geneva (25 Dec 2026): 32 MiB in the PC's memory, 128 on the card. The title's loading sends its textures through
/// 1.6 GB of upload memory, and a heap goes back only once every piece of it is free: of ten heaps of 128 MiB each held
/// a few pieces for the rest of the run, 889 MB of them empty.
const HEAPS: [u64; KINDS] = [128 << 20, 32 << 20, 32 << 20, 32 << 20, 32 << 20, 8 << 20];
const MOST: u64 = 32 << 20;
/// How many empty heaps of a kind stay for the next pieces, and for how long all but the last of them do.
///
/// geneva (27 Dec 2026): one stayed, whatever came. What streams in is cut from upload buffers as large as a heap, of
/// which a busy second fills up to fifty, each free again a few frames later: the run of 27 December made and gave back
/// 1.5 heaps a second. A new heap waits until Windows' graphics kernel has it mapped, behind everything queued there: in
/// a third of that run's freezes of 100 ms and more the threads that stream stood at it, and the title's sending and
/// recording threads behind them. Seven more heaps than those that stay were ever in use at once outside a load.
const SPARE: [usize; KINDS] = [1, 8, 1, 2, 1, 1];
const SPARE_MS: u64 = 30_000;
/// The same for upload memory while the PC has more than [`AMPLE`] bytes free.
///
/// geneva (27 Dec 2026): what streams in comes in bursts a minute or more apart: of 462 heaps made in 49 minutes of play, 195
/// came more than 30 seconds after the last one.
const SPARE_UPLOAD_MS: u64 = 300_000;
const AMPLE: u64 = 3 << 30;

/// For how long an empty heap of kind number `kind` stays with others beside it.
fn stays(kind: usize) -> u64 {
    let ample = kind == Kind::Upload as usize && crate::host::available_physical_ram().is_some_and(|free| free > AMPLE);
    if ample { SPARE_UPLOAD_MS } else { SPARE_MS }
}

/// How many heaps of upload memory there may be before a thread that reads the title's files waits for a piece to come
/// back rather than have one more made ([`patiently`]), and for how long it does at most.
///
/// geneva (27 Dec 2026): up to 40 more than the 16 of common play were made within two seconds, 1.3 GB, each a call that
/// every other thread's calls into the graphics kernel stood behind, the one that sends the frame's work among them; and
/// while that one stood, nothing sent gave its pieces back. Heaps for 16 more take all the disk can bring in the few frames
/// until pieces come back.
const ENOUGH: usize = 24;
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(60);

thread_local! {
    static PATIENT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Test flag `plain_heaps`: as before (one spare heap, no patience).
static PLAIN: crate::trial::Quick = crate::trial::Quick::new("plain_heaps");
/// Pieces waited for, and for how long, in microseconds.
static WAITED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// `f`, on a thread that no frame waits for, and that holds nothing another one needs: where it takes upload memory and
/// there are [`ENOUGH`] heaps of it, it waits for a piece.
pub(crate) fn patiently<R>(f: impl FnOnce() -> R) -> R {
    let before = PATIENT.replace(true);
    let r = f();
    PATIENT.set(before);
    r
}
/// How often the empty heaps are looked at for it ([`sweep`]).
const SWEEP_MS: u64 = 500;
/// What a buffer is placed on (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;

/// Where a buffer's memory is and how it is reached.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Kind {
    /// The card's memory; shaders may write it.
    Card = 0,
    /// Upload memory, mapped for writing.
    Upload = 1,
    /// Read-back memory.
    ReadBack = 2,
    /// System memory the CPU maps (write-back) and shaders read and write
    /// (`Host::shared_buffer`'s).
    Shared = 3,
    /// The card's memory for the copies of the title's small buffer objects, which come by the dozen a frame and stay for
    /// a second or for hours: apart from [`Kind::Card`]'s, so that a few that stay keep no heap of large pieces.
    Small = 4,
    /// The card's memory that the CPU maps (a GPU upload heap): the lists' small scratch chunks, which are kept for
    /// good, so that their heaps stay.
    Mapped = 5,
}
const KINDS: usize = 6;

impl Kind {
    /// Where its heaps lie, for `crate::hostmem`.
    fn place(self) -> crate::hostmem::Place {
        place_of(self as usize)
    }

    /// The size of its heaps. Test flag `card_heaps_small`: the card's are 32 MiB too. The card's heaps hold the
    /// geometry's chunks and the other placed buffers, and a heap goes back only once every piece of it is free: of
    /// 128 MiB heaps the log of 25 Dec shows 351 MB free on average (12 to 485) beside 700 MB of pieces. In 32 MiB
    /// heaps the free space that stays is the one spare heap and what a heap holds between two pieces. (Asked at a
    /// heap's making only, never in the draw path.)
    fn heap(self) -> u64 {
        if self == Kind::Card && crate::trial::flag("card_heaps_small") {
            return MOST;
        }
        HEAPS[self as usize]
    }
}

struct Heap {
    heap: ID3D12Heap,
    /// Free pieces: offset to length, none touching another.
    free: BTreeMap<u64, u64>,
    /// Their bytes, and the heap's.
    free_bytes: u64,
    bytes: u64,
    /// When its last piece came back ([`crate::host::now_ms`]); says something only while it is empty.
    since: u64,
}

impl Heap {
    fn empty(&self) -> bool {
        self.free_bytes == self.bytes
    }
}

/// Where the heaps of kind number `kind` lie.
fn place_of(kind: usize) -> crate::hostmem::Place {
    let card = kind == Kind::Card as usize || kind == Kind::Small as usize || kind == Kind::Mapped as usize;
    if card { crate::hostmem::Place::Card } else { crate::hostmem::Place::Pc }
}

/// Which of the heaps of a kind that stand empty (their numbers, and since when) goes back to the system: the one empty
/// for longest, where more than `most` are, or it has been so since before `old`; never the last.
fn goes(empty: impl Iterator<Item = (usize, u64)>, most: usize, old: u64) -> Option<usize> {
    let mut n = 0;
    let mut longest: Option<(usize, u64)> = None;
    for (heap, since) in empty {
        n += 1;
        if longest.is_none_or(|(_, s)| since < s) {
            longest = Some((heap, since));
        }
    }
    let (heap, since) = longest?;
    (n > 1 && (n > most || since < old)).then_some(heap)
}

#[derive(Default)]
struct Pool {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap>>,
    /// Said once: no more heaps of this kind can be made.
    refused: bool,
}
// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Pool {}

impl Pool {
    /// The heaps that stand empty, and since when.
    fn empty(&self) -> impl Iterator<Item = (usize, u64)> + '_ {
        self.heaps.iter().enumerate().filter_map(|(i, h)| h.as_ref().filter(|h| h.empty()).map(|h| (i, h.since)))
    }
}

static POOLS: Mutex<[Pool; KINDS]> = Mutex::new([const { Pool { heaps: Vec::new(), refused: false } }; KINDS]);

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), heaps released.
static COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn pools() -> crate::prio::Kept<'static, [Pool; KINDS]> {
    static TURN: crate::prio::Named = crate::prio::Named::new("the placed heaps");
    TURN.lock(&POOLS)
}

/// A piece of `len` bytes of a heap of `kind`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room.
///
/// `POOLS` protects the table only: the heap is made with no lock held, so
/// that a creation (a driver call of up to 128 MiB) never holds up the buffers the
/// host gives back ([`put_back`]) or another take that finds room. The made
/// heap is then installed under the lock, in a free number looked for again
/// (one may have been released meanwhile), with its first piece cut from it.
/// A heap is in `POOLS` only once installed, so nothing cuts from it or
/// releases it before. Two takes short of room at once make a heap each; one
/// that empties goes by the rule for empty heaps, as any other.
#[track_caller]
fn take(device: &ID3D12Device, kind: Kind, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    let begun = std::time::Instant::now();
    let mut waited = false;
    loop {
        let mut pools = pools();
        let pool = &mut pools[kind as usize];
        let fullest = pool
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref()?;
                let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
                Some((h.free_bytes, i, at, n))
            })
            .min_by_key(|&(free, ..)| free);
        if let Some((_, i, at, n)) = fullest
            && let Some(h) = pool.heaps[i].as_mut()
        {
            h.free.remove(&at);
            if n > len {
                h.free.insert(at + len, n - len);
            }
            h.free_bytes -= len;
            if waited {
                WAITED[0].fetch_add(1, Ordering::Relaxed);
                WAITED[1].fetch_add(begun.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            return Some((h.heap.clone(), i, at));
        }
        if pool.refused {
            return None;
        }
        let patient = kind == Kind::Upload
            && PATIENT.get()
            && pool.heaps.iter().flatten().count() >= ENOUGH
            && begun.elapsed() < PATIENCE
            && !PLAIN.on();
        if !patient {
            break;
        }
        drop(pools);
        waited = true;
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let bytes = kind.heap();
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: bytes,
        Properties: match kind {
            Kind::Card | Kind::Small => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Kind::Mapped => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() },
            Kind::Upload => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            Kind::ReadBack => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            Kind::Shared => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
        },
        Alignment: 0,
        // (One Windows need not zero is made 7% sooner, no more: `what_a_new_heap_costs`.)
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let _charge = match kind {
        Kind::Card | Kind::Small | Kind::Mapped => crate::cardmem::shared::reserve_on_card(bytes, "placed buffer heap")?,
        // (Memory of the PC's that programs of the card read all over the place, as they read the card's.)
        Kind::Shared => {
            crate::cushion::give(bytes);
            crate::cardmem::shared::reserve(bytes, "placed buffer heap")?
        }
        _ => crate::cardmem::shared::reserve(bytes, "placed buffer heap")?,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.ok().and(heap) else {
        let mut pools = pools();
        let pool = &mut pools[kind as usize];
        if !pool.refused {
            pool.refused = true;
            tracing::warn!(kind = kind as usize, "no heap for placed buffers: buffers of this kind are committed from now on");
        }
        return None;
    };
    crate::made::at("heap of placed buffers", bytes);
    crate::hostmem::heap_of_pieces(kind.place(), bytes);
    crate::host::name(&heap, || "a heap of placed buffers".into());
    let mut free = BTreeMap::new();
    if bytes > len {
        free.insert(len, bytes - len);
    }
    let made = Heap { heap: heap.clone(), free, free_bytes: bytes - len, bytes, since: 0 };
    let mut pools = pools();
    let pool = &mut pools[kind as usize];
    let number = match pool.heaps.iter().position(Option::is_none) {
        Some(i) => {
            pool.heaps[i] = Some(made);
            i
        }
        None => {
            pool.heaps.push(Some(made));
            pool.heaps.len() - 1
        }
    };
    Some((heap, number, 0))
}

/// geneva (24 Dec 2026): a piece given back that is not free yet ([`crate::host::retire_behind`]).
struct Resting {
    /// The submissions started when it was given back, those it waits for, and when that was.
    at: (u64, u64, u64),
    kind: usize,
    heap: usize,
    offset: u64,
    len: u64,
}

/// The pieces given back that wait before another buffer or tile takes them, oldest first. (Its lock is held by itself
/// alone.)
static RESTING: Mutex<std::collections::VecDeque<Resting>> = Mutex::new(std::collections::VecDeque::new());

/// Gives a placed buffer's piece back ([`rest`]), counted.
fn give(kind: usize, heap: usize, at: u64, len: u64) {
    rest(kind, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

/// A piece given back: free at once, or with `retire_behind` once a quarter of the submissions named there have
/// finished behind those running (about a frame). Whoever gave it back let its buffer go behind the card's work already;
/// this is for whoever did not: a piece taken again under a list that still reads it, or its whole heap released, is
/// the fault `crate::host::retire_behind` tells of.
fn rest(kind: usize, heap: usize, offset: u64, len: u64) {
    let behind = crate::host::retire_behind().div_ceil(4);
    if behind == 0 {
        put_back(kind, heap, offset, len);
        return;
    }
    let started = crate::host::started();
    let at = (started, started + behind, crate::host::now_ms());
    RESTING.lock().unwrap_or_else(|e| e.into_inner()).push_back(Resting { at, kind, heap, offset, len });
}

/// The pieces that waited for submissions up to `finished` are free again.
pub(crate) fn settle(finished: u64, now: u64) {
    let ready: Vec<Resting> = {
        let mut resting = RESTING.lock().unwrap_or_else(|e| e.into_inner());
        let n = resting.iter().take_while(|r| crate::host::may_go(r.at, finished, now)).count();
        resting.drain(..n).collect()
    };
    for r in ready {
        put_back(r.kind, r.heap, r.offset, r.len);
    }
    sweep(now);
}

/// Releases a heap that has stood empty for [`SPARE_MS`] (module comment, "Heaps go back"): one at most each
/// [`SWEEP_MS`], so that the kernel's work for one does not meet the next one's.
fn sweep(now: u64) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let last = LAST.load(Ordering::Relaxed);
    if now.saturating_sub(last) < SWEEP_MS || LAST.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
        return;
    }
    let gone = pools().iter_mut().enumerate().find_map(|(kind, pool)| {
        let heap = goes(pool.empty(), SPARE[kind], now.saturating_sub(stays(kind)))?;
        Some((kind, pool.heaps[heap].take()?))
    });
    if let Some((kind, heap)) = gone {
        release(kind, heap);
    }
}

/// Gives a heap no piece is taken of back to the system: with no lock held, as it is a call into the graphics kernel.
fn release(kind: usize, heap: Heap) {
    crate::hostmem::heap_of_pieces_gone(place_of(kind), heap.bytes);
    COUNT[3].fetch_add(1, Ordering::Relaxed);
    drop(heap);
}

/// A piece free again: joined with the free pieces beside it. A heap it
/// leaves empty stays for the next pieces, and another goes where more than
/// [`SPARE`] stand empty (module comment, "Heaps go back").
fn put_back(kind: usize, heap: usize, mut at: u64, mut len: u64) {
    let released = {
        let mut pools = pools();
        let pool = &mut pools[kind];
        let Some(Some(h)) = pool.heaps.get_mut(heap) else { return };
        h.free_bytes += len;
        if let Some((&before, &n)) = h.free.range(..at).next_back()
            && before + n == at
        {
            h.free.remove(&before);
            at = before;
            len += n;
        }
        if let Some(&n) = h.free.get(&(at + len)) {
            h.free.remove(&(at + len));
            len += n;
        }
        h.free.insert(at, len);
        if h.empty() {
            h.since = crate::host::now_ms();
            let most = if PLAIN.on() { 1 } else { SPARE[kind] };
            goes(pool.empty(), most, 0).and_then(|heap| pool.heaps[heap].take())
        } else {
            None
        }
    };
    if let Some(heap) = released {
        release(kind, heap);
    }
}

/// The piece a placed buffer lies in, given back when the host destroys the
/// buffer: private data of the buffer, a minimal COM object (its first
/// field the table of `IUnknown`'s three methods). Its bytes are counted in
/// `pool` (`crate::hostmem`) while it is taken.
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: crate::hostmem::Pool,
    kind: Kind,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Piece::query, add_ref: Piece::add_ref, release: Piece::release };

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x8f3a_2c51_6d0b_4e7a_9c14_5b2e_71d8_a6f3);

impl Piece {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        let left = unsafe { &*this.cast::<Piece>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `buffer`.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            crate::hostmem::piece_back(piece.pool, piece.kind.place(), piece.len);
            give(piece.kind as usize, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// A buffer of `size` bytes of `kind` for `pool`, placed in a heap of ours,
/// starting in `state` with `flags`; `None` where it is too large for one
/// or no heap can be made (the caller makes a committed one, as before).
/// Its bytes are not zeroed.
#[track_caller]
pub(crate) fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let len = size.max(1).next_multiple_of(STEP);
    if len > MOST {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed = unsafe { device.CreatePlacedResource(&heap, at, &desc, state, None, &mut made) };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(kind as usize, number, at, len);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                kind = kind as usize,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return None;
    };
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        pool,
        kind,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of
    // its own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it
        // out of the heap instead, so that nothing else is placed in it
        // while this buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    // Counted while taken; a lost piece stays counted, as it stays taken.
    crate::hostmem::piece(pool, kind.place(), len);
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    Some(buffer)
}

/// A piece of a heap of ours with no buffer placed in it: memory that tiles of a reserved
/// resource are mapped to (`crate::sparse`). Counted in its pool (`crate::hostmem`) while it is
/// held, and given back when it is dropped: its holder drops it only once no tile is mapped to
/// it and no submission that may use it is running, so a piece is never another buffer's while
/// the card may reach it through a mapping.
/// A piece that was one buffer's is another's only in a later submission: D3D12 needs no
/// aliasing barrier there ("the synchronization definition of ExecuteCommandLists is equivalent
/// to an aliasing barrier", `CreatePlacedResource`), and a buffer needs no initialization.
pub(crate) struct Tiles {
    heap: ID3D12Heap,
    number: usize,
    at: u64,
    len: u64,
    kind: Kind,
    pool: crate::hostmem::Pool,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Tiles {}
// SAFETY: as above.
unsafe impl Sync for Tiles {}

impl Tiles {
    /// The heap it lies in.
    pub(crate) fn heap(&self) -> &ID3D12Heap {
        &self.heap
    }

    /// Its offset in the heap, in bytes (on 64 KiB, a tile's size).
    pub(crate) fn at(&self) -> u64 {
        self.at
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        crate::hostmem::piece_back(self.pool, self.kind.place(), self.len);
        rest(self.kind as usize, self.number, self.at, self.len);
    }
}

/// A piece of `len` bytes (whole 64 KiB tiles, at most the largest piece a buffer is cut from)
/// of a heap of `kind` for `pool`, with no buffer in it; `None` where it is larger or no heap
/// has room and none can be made.
pub(crate) fn tiles(device: &ID3D12Device, kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Option<Tiles> {
    if len == 0 || !len.is_multiple_of(STEP) || len > MOST {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    crate::hostmem::piece(pool, kind.place(), len);
    Some(Tiles { heap, number, at, len, kind, pool })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heap_empty_longest_goes_and_the_last_one_stays() {
        let pick = |empty: &[(usize, u64)], most, old| goes(empty.iter().copied(), most, old);
        assert_eq!(pick(&[], 1, 100), None);
        assert_eq!(pick(&[(3, 5)], 1, 100), None, "the last one, however long it has been empty");
        assert_eq!(pick(&[(3, 50), (1, 20), (7, 90)], 2, 0), Some(1), "more than stay");
        assert_eq!(pick(&[(3, 50), (1, 20)], 2, 0), None, "as many as stay");
        assert_eq!(pick(&[(3, 50), (1, 20)], 2, 20), None, "not yet for long enough");
        assert_eq!(pick(&[(3, 50), (1, 20)], 2, 21), Some(1));
        assert_eq!(pick(&[(3, 50), (1, 20)], 1, 0), Some(1), "one spare, as before");
    }

    /// Upload buffers as large as a heap, seven in use at once: what a busy second of streaming takes.
    #[test]
    #[ignore = "D3D12 device, no game or cached shader input"]
    fn a_busy_stream_makes_its_heaps_once() {
        let host = crate::host::host().expect("graphics device");
        let arena = || {
            let (pool, state) = (crate::hostmem::Pool::Upload, D3D12_RESOURCE_STATE_GENERIC_READ);
            buffer(&host.device, Kind::Upload, pool, MOST, state, D3D12_RESOURCE_FLAG_NONE).expect("an upload buffer")
        };
        let mut in_use = std::collections::VecDeque::new();
        let mut round = |n: usize| {
            let (before, begun) = (counts(), std::time::Instant::now());
            for _ in 0..n {
                in_use.push_back(arena());
                if in_use.len() > 7 {
                    in_use.pop_front();
                }
            }
            (counts()[4] - before[4], begun.elapsed().as_secs_f64() * 1000.0 / n as f64)
        };
        let first = round(8);
        let then = round(300);
        larp_core::outln!("the first 8: {:.3} ms each; 300 more: {:.4} ms each, {} heaps released", first.1, then.1, then.0);
        assert_eq!(then.0, 0, "heaps were made and given back");
        drop(in_use);
        assert!(pools()[Kind::Upload as usize].empty().count() <= SPARE[Kind::Upload as usize]);
        // Some minutes later all but one go, one a look.
        let later = crate::host::now_ms() + 2 * SPARE_UPLOAD_MS;
        for n in 0..40 {
            sweep(later + n * SWEEP_MS);
        }
        assert_eq!(pools()[Kind::Upload as usize].empty().count(), 1);
    }

    /// A thread that may wait takes the piece that comes back, and has a heap made where none does; another never waits.
    #[test]
    #[ignore = "D3D12 device, no game or cached shader input"]
    fn a_reader_waits_for_a_piece_before_it_has_one_more_heap_made() {
        let host = crate::host::host().expect("graphics device");
        let arena = || {
            let (pool, state) = (crate::hostmem::Pool::Upload, D3D12_RESOURCE_STATE_GENERIC_READ);
            buffer(&host.device, Kind::Upload, pool, MOST, state, D3D12_RESOURCE_FLAG_NONE).expect("an upload buffer")
        };
        let heaps = || pools()[Kind::Upload as usize].heaps.iter().flatten().count();
        let mut held: Vec<_> = (0..ENOUGH).map(|_| arena()).collect();
        let (n, begun) = (heaps(), std::time::Instant::now());
        held.push(arena());
        assert!(heaps() == n + 1 && begun.elapsed() < PATIENCE, "it may not wait");
        let begun = std::time::Instant::now();
        let more = patiently(arena);
        assert!(heaps() == n + 2 && begun.elapsed() >= PATIENCE, "none came back");
        drop(more);
        // (Its heap stands empty now: taken at once.)
        held.push(patiently(arena));
        assert_eq!(heaps(), n + 2);
        let one = held.pop();
        let (first, second) = std::thread::scope(|s| {
            let waits = s.spawn(|| {
                let begun = std::time::Instant::now();
                let (a, b) = (patiently(arena), patiently(arena));
                let took = begun.elapsed();
                (took, (a, b))
            });
            std::thread::sleep(std::time::Duration::from_millis(20));
            drop(one);
            drop(held.pop());
            waits.join().unwrap()
        });
        assert!(first < std::time::Duration::from_millis(59) && heaps() == n + 2, "two pieces came back: {first:?}, {} heaps", heaps());
        assert!(WAITED[0].load(Ordering::Relaxed) >= 1);
        drop(second);
    }

    /// What a new heap of 32 MiB costs the thread that has it made, up to the first byte written, zeroed by Windows and not;
    /// and how long the smallest call into the graphics kernel of another thread takes meanwhile.
    #[test]
    #[ignore = "D3D12 device, no game or cached shader input"]
    fn what_a_new_heap_costs() {
        use std::sync::atomic::AtomicBool;
        let host = crate::host::host().expect("graphics device");
        let d = &host.device;
        let small = || {
            let begun = std::time::Instant::now();
            drop(host.uav_buffer(crate::hostmem::Pool::Copies, 64 << 10).expect("a buffer on the card"));
            begun.elapsed().as_secs_f64() * 1e3
        };
        let say = |mut t: Vec<f64>| {
            t.sort_by(f64::total_cmp);
            format!("{:.3} ms in the middle, {:.3} the slowest tenth, {:.3} at most of {}", t[t.len() / 2], t[t.len() * 9 / 10], t[t.len() - 1], t.len())
        };
        larp_core::outln!("a small buffer made and let go, nothing else: {}", say((0..300).map(|_| small()).collect()));
        for (kind, what) in [(D3D12_HEAP_TYPE_UPLOAD, "upload"), (D3D12_HEAP_TYPE_DEFAULT, "card")] {
            for (flags, how) in [(D3D12_HEAP_FLAG_NONE, "zeroed"), (D3D12_HEAP_FLAG_CREATE_NOT_ZEROED, "not zeroed")] {
                for makers in [1, 6] {
                    let done = AtomicBool::new(false);
                    let (times, others) = std::thread::scope(|s| {
                        let beside = s.spawn(|| {
                            let mut t = Vec::new();
                            while !done.load(Ordering::Relaxed) {
                                t.push(small());
                            }
                            t
                        });
                        let all: Vec<_> = (0..makers)
                            .map(|_| {
                                s.spawn(|| {
                                    let (mut held, mut t) = (Vec::new(), Vec::new());
                                    for _ in 0..24 / makers {
                                        let begun = std::time::Instant::now();
                                        let desc = D3D12_HEAP_DESC {
                                            SizeInBytes: MOST,
                                            Properties: D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() },
                                            Alignment: 0,
                                            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | flags,
                                        };
                                        let mut heap: Option<ID3D12Heap> = None;
                                        // SAFETY: plain creation.
                                        unsafe { d.CreateHeap(&desc, &mut heap) }.unwrap();
                                        t.push(begun.elapsed().as_secs_f64() * 1e3);
                                        held.push(heap);
                                    }
                                    (t, held)
                                })
                            })
                            .collect();
                        let all: Vec<_> = all.into_iter().map(|m| m.join().unwrap()).collect();
                        done.store(true, Ordering::Relaxed);
                        (all.iter().flat_map(|a| a.0.clone()).collect::<Vec<f64>>(), beside.join().unwrap())
                    });
                    larp_core::outln!("{what}, {how}, by {makers}: a heap {}; a small buffer beside it {}", say(times), say(others));
                }
            }
        }
    }

    /// A small copy of title memory starts as nought though its place held another's bytes; one on the card is a piece of
    /// a heap too.
    #[test]
    #[ignore = "D3D12 device, no game or cached shader input"]
    fn a_small_shared_buffer_starts_as_nought() {
        const SIZE: usize = 64 << 10;
        let host = crate::host::host().expect("graphics device");
        let (first, data) = host.shared_zeroed(crate::hostmem::Pool::Copies, SIZE as u64).expect("a buffer");
        // SAFETY: a mapped buffer of that size nothing else uses.
        unsafe { std::ptr::write_bytes(data, 0xA5, SIZE) };
        let place = data as usize;
        drop(first);
        let (_second, data) = host.shared_zeroed(crate::hostmem::Pool::Copies, SIZE as u64).expect("a buffer");
        assert_eq!(data as usize, place, "the piece given back is the next one's");
        // SAFETY: as above.
        assert!(unsafe { std::slice::from_raw_parts(data, SIZE) }.iter().all(|&b| b == 0));
        let begun = (counts()[0], std::time::Instant::now());
        for _ in 0..500 {
            drop(host.uav_small(crate::hostmem::Pool::Copies, SIZE as u64).expect("a buffer on the card"));
        }
        let each = begun.1.elapsed().as_secs_f64() * 1e6 / 500.0;
        assert_eq!(counts()[0] - begun.0, 500, "placed, not committed");
        let begun = std::time::Instant::now();
        for _ in 0..500 {
            drop(host.uav_buffer(crate::hostmem::Pool::Copies, SIZE as u64).expect("a buffer on the card"));
        }
        larp_core::outln!("64 KB on the card: placed {each:.1} us, of its own {:.1} us", begun.elapsed().as_secs_f64() * 1e6 / 500.0);
    }
}

/// For the line of `crate::made`: buffers placed and given back since the
/// start, pieces lost, heaps held, heaps released since the start, pieces waited for and the milliseconds of it.
pub(crate) fn counts() -> [u64; 7] {
    let heaps = pools().iter().map(|p| p.heaps.iter().flatten().count() as u64).sum();
    [
        COUNT[0].load(Ordering::Relaxed),
        COUNT[1].load(Ordering::Relaxed),
        COUNT[2].load(Ordering::Relaxed),
        heaps,
        COUNT[3].load(Ordering::Relaxed),
        WAITED[0].load(Ordering::Relaxed),
        WAITED[1].load(Ordering::Relaxed) / 1000,
    ]
}
