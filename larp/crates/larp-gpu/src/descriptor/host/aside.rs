//! geneva (2026-12-24): a slot of the title's changes in one store.
//!
//! The title's programs pick textures from the heap by an index, and streaming writes a slot
//! again whenever a texture gets other levels, also while the card runs lists that read that
//! slot. On the console such a write is one record in one store: a read gets the old view or
//! the new one, and both are good. Here the driver wrote it, in the slot itself. Intel's
//! (32.0.101.9261) clears a slot's 64 bytes and fills them field by field: from one texture to
//! another the slot stands for part of about 100 ns as a 2D texture at address 0
//! (a small test program: seen in one of six changes by another thread that kept looking). A draw
//! that looks the slot up in that time samples address 0, and the card stops at once, with a
//! page fault at 0x0: how the runs of 22 to 24 December ended.
//!
//! So a title slot's view is made in a slot of this thread's own, which no program sees, and
//! brought over in one store of 64 bytes (MOVDIR64B; no half seen in 1.7 million changes), or
//! by the driver's own copy where that store or that layout is not there.

use super::*;

thread_local! {
    /// This thread's own slots, one for views and one for samplers: their places. The heaps are
    /// never released (a thread may end while the process does, when the host must not be called).
    static OWN: [std::cell::Cell<usize>; 2] = const { [std::cell::Cell::new(0), std::cell::Cell::new(0)] };
}

/// The title's slots changed so far, over all heaps.
static CHANGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn kind(sampler: bool) -> D3D12_DESCRIPTOR_HEAP_TYPE {
    if sampler { D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER } else { D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV }
}

/// This thread's own slot for a view, or for a sampler. `None`: the host made no heap for it.
fn own(sampler: bool) -> Option<D3D12_CPU_DESCRIPTOR_HANDLE> {
    let which = usize::from(sampler);
    let ptr = OWN.with(|own| own[which].get());
    if ptr != 0 {
        return Some(D3D12_CPU_DESCRIPTOR_HANDLE { ptr });
    }
    let desc = D3D12_DESCRIPTOR_HEAP_DESC { Type: kind(sampler), NumDescriptors: 1, ..Default::default() };
    // SAFETY: plain creation of a heap programs do not see.
    let heap: ID3D12DescriptorHeap = unsafe { host()?.device.CreateDescriptorHeap(&desc) }.ok()?;
    // SAFETY: a live heap.
    let at = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
    std::mem::forget(heap);
    OWN.with(|own| own[which].set(at.ptr));
    Some(at)
}

/// Whether slots are brought over by our own store of 64 bytes: an Intel card (whose slots are
/// plain memory of the process), a processor that has the instruction, and no debug layer, which
/// keeps its own account of what each slot holds.
fn in_one_store() -> bool {
    static YES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *YES.get_or_init(|| {
        let Some(host) = host() else { return false };
        // CPUID leaf 7: ECX bit 28 is MOVDIR64B.
        let has = std::arch::x86_64::__cpuid(0).eax >= 7 && std::arch::x86_64::__cpuid_count(7, 0).ecx >> 28 & 1 == 1;
        let yes = has && larp_core::config::active().d3d12_debug != Some(true) && crate::mesh_rest::intel(&host.device);
        tracing::info!(
            "view slots: a slot of the title's changes in one go, by {}",
            if yes { "one store of 64 bytes" } else { "the driver's copy" }
        );
        yes
    })
}

/// One store of the 64 bytes at `from` to `to`, seen whole or not at all.
///
/// # Safety
/// The processor has MOVDIR64B, `from` holds 64 bytes to read, and `to` is 64 bytes to write on
/// a 64-byte line.
unsafe fn store_64(to: usize, from: usize) {
    // SAFETY: the caller's. (The assembler's name for it is not in every toolchain: its bytes,
    // `movdir64b rax, [rdx]`. The fence: a send that follows finds it written.)
    unsafe {
        std::arch::asm!(
            ".byte 0x66, 0x0f, 0x38, 0xf8, 0x02",
            "sfence",
            in("rax") to,
            in("rdx") from,
            options(nostack, preserves_flags)
        )
    };
}

/// Where the new descriptor of a slot is made ([`HostHeap::aside`]).
pub(super) struct Aside<'a> {
    heap: &'a HostHeap,
    index: u32,
    pub(super) at: D3D12_CPU_DESCRIPTOR_HANDLE,
}

impl HostHeap {
    /// Where to make the new descriptor of slot `index`: for one of the title's in this thread's
    /// own slot, which [`Aside::put`] brings over; a list's own slot, which no list that runs
    /// reads, is written itself.
    pub(super) fn aside(&self, index: u32) -> Aside<'_> {
        let own = if index < self.count { own(self.sampler) } else { None };
        Aside { heap: self, index, at: own.unwrap_or_else(|| self.cpu(index)) }
    }
}

impl Aside<'_> {
    /// The slot holds the descriptor made at `at` from here on.
    pub(super) fn put(self) {
        let to = self.heap.cpu(self.index);
        if self.at.ptr == to.ptr {
            return;
        }
        if self.heap.step == 64 && to.ptr % 64 == 0 && in_one_store() {
            // SAFETY: a slot of a live heap of ours, 64 bytes on a 64-byte line, and this
            // thread's own slot of the same size; the instruction is there (`in_one_store`).
            unsafe { store_64(to.ptr, self.at.ptr) };
        } else if let Some(host) = host() {
            // SAFETY: a slot of a live heap of ours and one of a heap of its kind that programs
            // do not see.
            unsafe { host.device.CopyDescriptorsSimple(1, to, self.at, kind(self.heap.sampler)) };
        }
        crate::shows::moved(self.at, to);
        CHANGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The title's slots changed since the start.
pub(crate) fn changed() -> u64 {
    CHANGED.load(std::sync::atomic::Ordering::Relaxed)
}
