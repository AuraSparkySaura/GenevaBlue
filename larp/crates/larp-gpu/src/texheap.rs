//! Host textures for the textures the title places, cut from heaps that
//! stay.
//!
//! A committed texture is an allocation of the graphics kernel's on
//! Microsoft's runtime, and the title places textures by the thousand a
//! second while it streams: a capture of a drive had 171,774 of them in
//! 150 s at 0.31 ms each on the title's render thread, 72% of the time of
//! its long frames. A texture placed in a heap that
//! is there already asks the kernel for nothing.
//!
//! The heaps and their pieces are D3D12 Memory Allocator's (`d3d12ma/`,
//! built by `build.rs`), behind the functions here: heaps of [`block`]
//! bytes in three pools of the layer's, by what they may hold
//! (`d3d12ma/shim.cpp` has why the pools are the layer's and their heaps of
//! one size), and a piece taken back when the host destroys the texture
//! placed in it (the piece is the texture's private data).
//!
//! Whether a heap may be made for a texture is the budget's word
//! (`crate::cardmem::may_grow`): while the card's use with one more heap is
//! at or under the target, it may; from there a texture takes free space of
//! the heaps there are, which `crate::mips` holds free by dropping kept
//! textures. A texture that finds no room there has a heap made all the
//! same, counted: it is one the title shows. A texture larger than a heap
//! has a heap of its own, counted.
//!
//! A texture that takes 128 KiB or less at the default 64 KiB is placed
//! on 4 KiB instead where the host allows it and it then takes less
//! (`d3d12ma/shim.cpp` `on_4k`): the title streams tens of thousands of
//! textures smaller than 64 KiB, and at the default each takes that. They
//! have heaps of their own, so that their coming and going leaves the
//! larger textures' heaps whole spaces.
//! Counted with the budget's line (`crate::cardmem`).
//!
//! The layer lets a texture go only once the submissions that name
//! it have finished, so a piece is not taken again while the card may use
//! it. A piece holds what the texture before it held: the levels a
//! placement shows are uploaded before they are read
//! (`crate::texevents`).

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DESC, D3D12_RESOURCE_STATES, ID3D12Heap, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter, IDXGIFactory4};
use windows::core::{HRESULT, Interface};

unsafe extern "C" {
    fn larp_d3d12ma_create(
        device: *mut c_void,
        adapter: *mut c_void,
        block: u64,
        small_block: u64,
        heaps: *mut *mut c_void,
    ) -> HRESULT;
    fn larp_d3d12ma_texture(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        state: i32,
        grow: i32,
        texture: *mut *mut c_void,
        bytes: *mut u64,
        how: *mut u32,
        saved: *mut u64,
        heap: *mut u64,
    ) -> HRESULT;
    fn larp_d3d12ma_piece(
        heaps: *mut c_void,
        device: *mut c_void,
        desc: *const D3D12_RESOURCE_DESC,
        most: u64,
        piece: *mut *mut c_void,
        heap: *mut *mut c_void,
        at: *mut u64,
    ) -> HRESULT;
    fn larp_d3d12ma_hold(texture: *mut c_void, piece: *mut c_void) -> HRESULT;
    fn larp_d3d12ma_drop(piece: *mut c_void);
    fn larp_d3d12ma_bytes(heaps: *mut c_void, all: *mut u64, taken: *mut u64);
    fn larp_d3d12ma_blocks(heaps: *mut c_void, count: *mut u64, bytes: *mut u64);
    fn larp_d3d12ma_pool(heaps: *mut c_void, pool: u32, count: *mut u64, bytes: *mut u64, taken: *mut u64);
}

/// The size of a heap of the pools of textures at the default alignment (setting `texture_heap_mb`): textures of up to
/// this are cut from such heaps; a larger one has a heap of its own, counted. geneva (26 Dec 2026): 32 MB, not the
/// allocator's own default of 64: with 64 MB heaps the free space inside them was 622 MB on average and 1,559 MB at
/// most over a run (the heaps hold a few textures that stay, so they are never empty; `crate::heapfree`).
pub(crate) fn block() -> u64 {
    larp_core::config::active().texture_heap_mb.unwrap_or(crate::heapfree::BLOCK_MB) << 20
}

/// The size of a heap of the pool of textures placed on 4 KiB (setting `texture_heap_small_mb`): every texture in it
/// takes 128 KiB or less, so a heap of 16 MB holds at least 128 of them.
pub(crate) fn block_small() -> u64 {
    larp_core::config::active().texture_heap_small_mb.unwrap_or(crate::heapfree::BLOCK_SMALL_MB) << 20
}

thread_local! {
    /// The heap the last texture made on this thread was placed in (0: none, or a heap of its own): read by
    /// [`take_heap`] right after the call, on the same thread, by whoever counts the texture into its heap.
    static LAST_HEAP: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The heap (an address, as a number: never dereferenced) the texture [`texture`] returned last on this thread lies
/// in, or the one placed in a [`Piece`]; 0 for none. Taken: a second call says 0.
pub(crate) fn take_heap() -> u64 {
    LAST_HEAP.replace(0)
}

/// The bytes of the host textures alive in each heap ([`crate::heapfree::Tally`]).
static TALLY: std::sync::Mutex<Option<crate::heapfree::Tally>> = std::sync::Mutex::new(None);

/// A texture of `bytes` was made in `heap` (from [`take_heap`]); 0: not in a heap of the pools.
pub(crate) fn taken_in(heap: u64, bytes: u64) {
    let first = TALLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(Default::default).add(heap, bytes);
    if first {
        BEGUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// How often a heap got its first texture, or its first one again after it stood empty: as many heaps were made at most.
static BEGUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn begun() -> u64 {
    BEGUN.load(std::sync::atomic::Ordering::Relaxed)
}

/// Its owner let go of it (`crate::texevents::Hosted`'s drop); the card may use it a few frames still.
pub(crate) fn given_from(heap: u64, bytes: u64) {
    if let Some(t) = TALLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
        t.sub(heap, bytes);
    }
}

/// The bytes of textures alive in each heap, a copy: for a look once a second (`crate::mips`), not for a frame.
pub(crate) fn held() -> std::collections::HashMap<u64, u64> {
    TALLY.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|t| t.snapshot()).unwrap_or_default()
}

/// The three pools' heaps: [heaps, bytes, bytes in pieces taken] for textures not targets, targets, and textures placed
/// on 4 KiB; `None` before the first texture. The allocator's own counts: no pass over the heaps.
pub(crate) fn pools() -> Option<[[u64; 3]; 3]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let mut all = [[0u64; 3]; 3];
    for (i, p) in all.iter_mut().enumerate() {
        let [mut count, mut bytes, mut taken] = [0u64; 3];
        // SAFETY: the allocator is live for the run; the out pointers are ours.
        unsafe { larp_d3d12ma_pool(allocator.0, i as u32, &mut count, &mut bytes, &mut taken) };
        *p = [count, bytes, taken];
    }
    Some(all)
}

/// The allocator and its pools (the shim's `Heaps`), kept for the run.
struct Allocator(*mut c_void);
// SAFETY: D3D12 Memory Allocator's allocator is made for use from any
// thread (its own locks).
unsafe impl Send for Allocator {}
// SAFETY: as above.
unsafe impl Sync for Allocator {}

static ALLOCATOR: OnceLock<Option<Allocator>> = OnceLock::new();

fn allocator(host: &crate::host::Host) -> Option<&'static Allocator> {
    ALLOCATOR
        .get_or_init(|| {
            // SAFETY: plain queries and object creation; the allocator
            // holds the device and the adapter it is given.
            let made = unsafe {
                (|| -> windows::core::Result<Allocator> {
                    let adapter: IDXGIAdapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?
                        .EnumAdapterByLuid(host.device.GetAdapterLuid())?;
                    let mut allocator = std::ptr::null_mut();
                    larp_d3d12ma_create(host.device.as_raw(), adapter.as_raw(), block(), block_small(), &mut allocator).ok()?;
                    Ok(Allocator(allocator))
                })()
            };
            match made {
                Ok(allocator) => {
                    tracing::info!(
                        "placed textures: host textures cut from D3D12 Memory Allocator's heaps of {} MB ({} MB for \
                         the textures placed on 4 KiB) in the layer's pools, a heap made while the card's budget allows",
                        block() >> 20,
                        block_small() >> 20
                    );
                    Some(allocator)
                }
                Err(e) => {
                    tracing::error!(error = %e, "placed textures: no allocator for their host textures: none is made");
                    None
                }
            }
        })
        .as_ref()
}

/// A host texture of `desc` (the host's layout) in `state`, placed in a
/// piece of a heap of the allocator's (module comment: whether one may be
/// made for it). `None`, said once, if the allocator or the host refuses
/// it.
#[track_caller]
pub(crate) fn texture(
    host: &crate::host::Host,
    desc: *const D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
) -> Option<ID3D12Resource> {
    let allocator = allocator(host)?;
    // A number an earlier texture left and nobody took is not this one's.
    LAST_HEAP.set(0);
    // Existing pieces have already been charged to their backing heap.
    let place = |grow: bool| {
        let mut texture = std::ptr::null_mut();
        let (mut bytes, mut how, mut saved, mut heap) = (0u64, 0u32, 0u64, 0u64);
        // SAFETY: the allocator and the borrowed description outlive this
        // call. On failure the shim releases the piece and clears texture.
        let made = unsafe {
            larp_d3d12ma_texture(allocator.0, host.device.as_raw(), desc, state.0,
                                grow.into(), &mut texture, &mut bytes, &mut how, &mut saved, &mut heap)
        };
        (made, texture, bytes, how, saved, heap)
    };
    let first = place(false);
    let (made, texture, bytes, how, saved, heap) = if first.0.is_err() && first.3 == 1 {
        let need = crate::heapfree::need(first.2, block(), block_small());
        // geneva (28 Dec 2026): of whole pieces of the PC's memory, as far as there are any.
        crate::cushion::give(need);
        let _charge = crate::cardmem::shared::reserve(need, "stream texture heap")?;
        let past = !crate::cardmem::may_grow(need);
        let mut retry = place(true);
        if past && retry.3 & 3 == 0 { retry.3 |= 1; }
        retry
    } else {
        first
    };
    if made.is_err() || texture.is_null() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                error = %windows::core::Error::from(made),
                bytes,
                "placed textures: a host texture could not be placed in a heap: none is made (said once)"
            );
        });
        return None;
    }
    match how & 3 {
        1 => crate::cardmem::add(crate::cardmem::PAST_TARGET, 1),
        2 => crate::cardmem::add(crate::cardmem::OWN_HEAP, 1),
        _ => {}
    }
    crate::cardmem::add(crate::cardmem::PLACED, 1);
    if how & 4 != 0 {
        crate::cardmem::add(crate::cardmem::PLACED_SMALL, 1);
        crate::cardmem::add(crate::cardmem::PLACED_SMALL_SAVED, saved);
    }
    crate::made::at(if how & 3 == 2 { "texture in a heap of its own" } else { "texture placed in a heap" }, bytes);
    LAST_HEAP.set(heap);
    // SAFETY: a reference the call gave us.
    Some(unsafe { ID3D12Resource::from_raw(texture) })
}

/// The largest texture [`small`] gives a piece for.
const SMALL: u64 = 256 << 10;

/// A piece of a heap of the textures that are no targets, for a texture its taker places there itself ([`small`]).
pub(crate) struct Piece {
    piece: *mut c_void,
    heap: std::mem::ManuallyDrop<ID3D12Heap>,
    at: u64,
}

impl Piece {
    /// The heap (it lives as long as the piece is held) and the offset in it.
    pub(crate) fn place(&self) -> (&ID3D12Heap, u64) {
        (&self.heap, self.at)
    }

    /// `texture`, placed in it, holds it from here on until the host destroys the texture. False: the host refused, and
    /// the texture must go before the piece does.
    pub(crate) fn hold(&self, texture: &ID3D12Resource) -> bool {
        // SAFETY: a live texture and a live piece; the host takes a reference of its own.
        let held = unsafe { larp_d3d12ma_hold(texture.as_raw(), self.piece) }.is_ok();
        if held {
            LAST_HEAP.set(self.heap.as_raw() as u64);
        }
        held
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        // SAFETY: the reference the call that made it gave us (the heap was lent: never released here).
        unsafe { larp_d3d12ma_drop(self.piece) }
    }
}

/// A piece for a small texture of `desc` that no draw and no program writes, where a heap that is there has room for it.
///
/// geneva (27 Dec 2026): for the title's own texture objects, of which some places make and let go up to 22 a frame of
/// 64 KiB each. Committed, each is an allocation of the graphics kernel's (`crate::made`). What the texture before it
/// held stays in the piece until the title's copies fill it, as on the console, where the title places it in its own
/// memory; one that is drawn into or written by programs stays committed, as D3D12 wants those begun by a clear.
pub(crate) fn small(host: &crate::host::Host, desc: &D3D12_RESOURCE_DESC) -> Option<Piece> {
    if desc.Flags.0 != 0 || desc.SampleDesc.Count != 1 || crate::trial::flag("plain_heaps") {
        return None;
    }
    let allocator = allocator(host)?;
    let (mut piece, mut heap, mut at) = (std::ptr::null_mut(), std::ptr::null_mut(), 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    let found = unsafe { larp_d3d12ma_piece(allocator.0, host.device.as_raw(), desc, SMALL, &mut piece, &mut heap, &mut at) };
    if found.is_err() || piece.is_null() || heap.is_null() {
        return None;
    }
    // SAFETY: a live heap, lent while the piece is held: not released by us.
    let heap = std::mem::ManuallyDrop::new(unsafe { ID3D12Heap::from_raw(heap) });
    Some(Piece { piece, heap, at })
}

/// The bytes of the heaps on the card and, of them, those in pieces taken
/// (the allocator's own counts); `None` before the first texture. A piece
/// given back is free space of its heap, for the next texture: the heap
/// itself goes back to the system only when it is empty, so letting
/// textures go lowers the second figure and, as a rule, not the card's
/// memory in use.
pub(crate) fn bytes() -> Option<[u64; 2]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut heaps, mut taken) = (0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe { larp_d3d12ma_bytes(allocator.0, &mut heaps, &mut taken) };
    Some([heaps, taken])
}

/// The pools' heaps, their count and bytes, and the bytes of all the
/// allocator's heaps (the rest are heaps of one texture); `None` before
/// the first texture. A pass over the heaps: for a line, not a frame.
pub(crate) fn blocks() -> Option<[u64; 3]> {
    let allocator = ALLOCATOR.get()?.as_ref()?;
    let (mut count, mut pooled, mut all, mut taken) = (0u64, 0u64, 0u64, 0u64);
    // SAFETY: the allocator is live for the run; the out pointers are ours.
    unsafe {
        larp_d3d12ma_blocks(allocator.0, &mut count, &mut pooled);
        larp_d3d12ma_bytes(allocator.0, &mut all, &mut taken);
    }
    Some([count, pooled, all])
}

#[cfg(test)]
#[path = "texheap_cost.rs"]
mod cost;

/// A device-only check with two newly created textures and no asset input.
#[cfg(test)]
#[test]
#[ignore = "requires a local graphics device"]
fn shared_heap_roundtrip() {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    let host = crate::host::host().expect("graphics device");
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 256, Height: 256, DepthOrArraySize: 1, MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        ..Default::default()
    };
    let make = || texture(host, &desc, D3D12_RESOURCE_STATE_COMMON).expect("synthetic texture");
    let one = make();
    let [heap, first] = bytes().unwrap();
    assert!(first >= 256 * 256 * 4 && heap >= first);
    let two = make();
    assert_eq!(bytes(), Some([heap, first * 2]));
    drop(one);
    assert_eq!(bytes(), Some([heap, first]));
    // A small one of the title's own ([`small`]) takes a piece of that heap, holds it, and gives it back; a target none.
    let little = D3D12_RESOURCE_DESC { Width: 64, Height: 64, ..desc };
    assert!(small(host, &D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ..little }).is_none());
    assert!(small(host, &D3D12_RESOURCE_DESC { Width: 1024, Height: 1024, ..desc }).is_none());
    let piece = small(host, &little).expect("a piece");
    let mut placed: Option<ID3D12Resource> = None;
    let (in_heap, at) = piece.place();
    // SAFETY: a live heap at the offset of a piece nothing else lies in.
    unsafe { host.device.CreatePlacedResource(in_heap, at, &little, D3D12_RESOURCE_STATE_COMMON, None, &mut placed) }.unwrap();
    let placed = placed.unwrap();
    assert!(piece.hold(&placed));
    drop(piece);
    assert_eq!(bytes(), Some([heap, first + (64 << 10)]));
    drop(placed);
    assert_eq!(bytes(), Some([heap, first]));
    drop(two);
    assert_eq!(bytes().unwrap()[1], 0);
}
