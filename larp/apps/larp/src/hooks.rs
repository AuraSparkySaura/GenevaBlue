//! Hooks in the title's own code, placed before it runs: the table for
//! the build is `larp_game::hooks`, the detours are the loader's, and
//! what a hook learns goes to the graphics side.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Patches the title's constant buffer uploads in the image at `base` to
/// allocate on 256 bytes of the transient pool, if it is a build we have
/// them for (`larp_game::hooks::Hooks::constant_alignments`): a table's
/// constant view in the fed graphics heap is then on 256 bytes of its card
/// buffer, and bound where it is with no copy where no heap view reads it
/// (`larp_gpu`'s `draw::table_constants`). Without them such a view is
/// copied into the list's scratch memory there, as any view off 256 bytes
/// is. Call before the title runs.
pub fn constant_uploads(blake3_hex: &str, base: usize) {
    let Some(hooks) = larp_game::hooks::hooks(blake3_hex).filter(|h| !h.constant_alignments.is_empty()) else {
        tracing::warn!("hook: none for this build (constant buffer uploads): tables' constant views are copied");
        return;
    };
    let placed = hooks
        .constant_alignments
        .iter()
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet; `mov r8d, 10h` becomes
        // `mov r8d, 100h`.
        .filter(|&&rva| match unsafe {
            larp_loader::patch(base + rva, &[0x41, 0xB8, 0x10, 0, 0, 0], &[0x41, 0xB8, 0, 1, 0, 0])
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("hook: constant alignment at title+{rva:#x} not patched: {e}");
                false
            }
        })
        .count();
    tracing::debug!(
        "hook: {placed} of {} constant buffer uploads allocate on 256 bytes of the transient pool (bound in place)",
        hooks.constant_alignments.len()
    );
}

/// The write-combined heap's size given to the title in place of the
/// console's: the most its allocator's u32 offsets hold, on the heap's
/// 2 MiB pages.
const WC_HEAP: u64 = 0xF000_0000;
/// The alias pool's pages given to the title in place of the console's
/// (2 GiB): the title turns the count into bytes in 32 bits.
const ALIAS_PAGES: u32 = 0x8000;

/// `xmem_extheap_alloc_vfn` and `xmem_extheap_free_vfn` as they were.
static WC_HEAP_ALLOC: AtomicUsize = AtomicUsize::new(0);
static WC_HEAP_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `xmem_extheap_alloc_vfn(allocator, size, align)`: the
/// function as it was, then the pages of what it handed out are committed
/// if the allocator is the write-combined heap's (`larp_gpu::wcdemand`).
extern "system" fn wc_heap_alloc(allocator: u64, size: u64, align: u64) -> u64 {
    // SAFETY: the function as it was, with its arguments.
    let original: extern "system" fn(u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(WC_HEAP_ALLOC.load(Ordering::Acquire)) };
    let at = original(allocator, size, align);
    larp_hle::wcdemand::allocated(allocator as usize, at as usize, size as usize);
    at
}

/// In place of `xmem_extheap_free_vfn(allocator, address)`: the pages only
/// this allocation holds are given back, then the function as it was.
extern "system" fn wc_heap_free(allocator: u64, at: u64) -> u64 {
    larp_hle::wcdemand::freeing(allocator as usize, at as usize);
    // SAFETY: the function as it was, with its arguments; its `rax` is passed back.
    let original: extern "system" fn(u64, u64) -> u64 =
        unsafe { std::mem::transmute(WC_HEAP_FREE.load(Ordering::Acquire)) };
    original(allocator, at)
}

/// Gives the title's write-combined heap and its alias pool room past the
/// console's (`larp_game::hooks::Capacities`), in the image at `base`,
/// if it is a build we have them for. Both are sized for the console's
/// memory, by the model the title sees, and the title stops at a break
/// when its render targets do not fit: at the render sizes and quality
/// options this host is given they do not (the pool's placer wanted 811
/// and 1293 MiB of its 710; the heap had no range for a target of the
/// output's size). Here neither size is memory: the heap is a reservation
/// committed as the title allocates from it (`larp_gpu::wcdemand`), and
/// the pool's pages are a section never committed, its targets and buffers
/// on the card only (`larp_gpu::regions`).
///
/// The pool's page numbers lie in a table in the image with room for 1 GiB
/// of pages, so the table moves to memory of ours near the image and the
/// four instructions that address it are aimed there; without that the
/// pool keeps the console's size. Call before the title runs.
pub fn capacities(blake3_hex: &str, base: usize) {
    let Some(c) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.capacities.as_ref()) else {
        tracing::warn!("hook: none for this build (capacities): the write-combined heap and the alias pool are the console's");
        return;
    };
    larp_hle::title_wc_heap(base + c.wc_heap_allocator);
    // The heap committed as it is used: both entries hooked, or the heap
    // stays the title's own commit (at the size patched below).
    let entries = [
        ("xmem_extheap_alloc_vfn", c.wc_heap_alloc, wc_heap_alloc as *const () as usize, &WC_HEAP_ALLOC),
        ("xmem_extheap_free_vfn", c.wc_heap_free, wc_heap_free as *const () as usize, &WC_HEAP_FREE),
    ];
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = entries
        .iter()
        .find(|(_, f, ..)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry);
    match differs {
        Some((name, f, ..)) => tracing::warn!("hook: {name} at title+{:#x} is not the code the table names", f.rva),
        None => {
            // SAFETY: the table is for this exact image (its hash), mapped at `base`, its
            // entries compared above, and no title code runs yet. The alloc's detour goes
            // first: alone it commits pages that are committed already.
            let placed = entries.iter().all(|&(name, f, hook, original)| {
                match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
                    Ok(()) => true,
                    Err(e) => {
                        tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
                        false
                    }
                }
            });
            if placed {
                larp_hle::wcdemand::arm(base + c.wc_heap_allocator);
                tracing::debug!("hook: write-combined heap reserved, committed as the title allocates from it");
            }
        }
    }
    // SAFETY (every patch below): the table is for this exact image (its
    // hash), mapped at `base`; each patch replaces bytes it compares
    // first with as many, and no title code runs yet.
    let heap = c
        .wc_heap
        .iter()
        .filter(|&&(rva, size)| match unsafe {
            larp_loader::patch(base + rva, &size.to_le_bytes(), &WC_HEAP.to_le_bytes())
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("hook: write-combined heap size at title+{rva:#x} not patched: {e}");
                false
            }
        })
        .count();
    tracing::debug!(
        "hook: write-combined heap of {WC_HEAP:#x} bytes in {heap} of {} rows of the title's sizes",
        c.wc_heap.len()
    );

    let table = match larp_loader::near_data(base + c.alias_page_table, ALIAS_PAGES as usize * 8) {
        Ok(table) => table,
        Err(e) => {
            tracing::warn!("hook: alias pool not enlarged: {e}");
            return;
        }
    };
    // An instruction that addresses the table, aimed at `to`.
    let lea = |rva: usize, head: [u8; 3], to: usize| -> Option<[u8; 7]> {
        let disp = i32::try_from(to as i64 - (base + rva + 7) as i64).ok()?;
        let mut code = [0u8; 7];
        code[..3].copy_from_slice(&head);
        code[3..].copy_from_slice(&disp.to_le_bytes());
        Some(code)
    };
    let image = base + c.alias_page_table;
    let mut moved = 0;
    for &(rva, head) in &c.alias_page_table_uses {
        let done = match (lea(rva, head, image), lea(rva, head, table)) {
            (Some(old), Some(new)) => unsafe { larp_loader::patch(base + rva, &old, &new) }.map_err(|e| e.to_string()),
            _ => Err("the table of ours is out of reach".to_owned()),
        };
        if let Err(e) = done {
            tracing::warn!("hook: alias pool not enlarged: its page table's use at title+{rva:#x}: {e}");
            break;
        }
        moved += 1;
    }
    if moved < c.alias_page_table_uses.len() {
        // All four or none: the page allocation fills the table the placer reads.
        for &(rva, head) in &c.alias_page_table_uses[..moved] {
            if let (Some(old), Some(new)) = (lea(rva, head, image), lea(rva, head, table)) {
                // SAFETY: as above; the bytes written a moment ago.
                let _ = unsafe { larp_loader::patch(base + rva, &new, &old) };
            }
        }
        return;
    }
    let pages = c
        .alias_pages
        .iter()
        .filter(|&&(rva, opcode, count)| {
            let code = |n: u32| {
                let mut code = [opcode; 5];
                code[1..].copy_from_slice(&n.to_le_bytes());
                code
            };
            match unsafe { larp_loader::patch(base + rva, &code(count), &code(ALIAS_PAGES)) } {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!("hook: alias pool page count at title+{rva:#x} not patched: {e}");
                    false
                }
            }
        })
        .count();
    if pages > 0 {
        larp_hle::alias_pool_pages(ALIAS_PAGES as usize);
    }
    tracing::debug!(
        "hook: alias pool of {ALIAS_PAGES:#x} pages ({} MiB) in {pages} of {} console models' counts, its page table moved to {table:#x}",
        ALIAS_PAGES as usize >> 4,
        c.alias_pages.len()
    );
}

/// The title's functions as they were, for the detours below, and where
/// its globals for the pager's windows are.
static RELEASE: AtomicUsize = AtomicUsize::new(0);
static RELEASE_MAP: AtomicUsize = AtomicUsize::new(0);
static VERTEX_FILLS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];
static WINDOW_GLOBALS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// The pager's windows as the title's globals hold them now.
fn pager_windows() -> larp_hle::streamed::Windows {
    // SAFETY: the title's globals, eight bytes each, in its mapped image
    // (their addresses were stored before any detour could run).
    let read = |i: usize| unsafe { (WINDOW_GLOBALS[i].load(Ordering::Relaxed) as *const usize).read_volatile() };
    larp_hle::streamed::Windows { cpu: read(0), size: read(1), gpu: read(2) }
}

/// The physical chunks of a resource map as the title lays it out: counts
/// of virtual and physical chunks at +0 and +1, chunks of 24 bytes
/// `{source, destination, size}` from +16, the physical ones after the
/// virtual ones; (destination, size) of each.
///
/// # Safety
/// `map` is a resource map the title passed to one of its functions, alive
/// for the call.
unsafe fn physical_chunks(map: *const u8) -> Vec<(usize, usize)> {
    // SAFETY: by the contract, the header and the chunks it counts.
    unsafe {
        let (virtuals, physicals) = (usize::from(map.read()), usize::from(map.add(1).read()));
        (virtuals..virtuals + physicals)
            .map(|i| {
                let chunk = map.add(16 + 24 * i).cast::<u64>();
                (chunk.add(1).read_unaligned() as usize, chunk.add(2).read_unaligned() as usize)
            })
            .collect()
    }
}

/// In place of `xmem_pager_writeback_ranges_if_unaliased_q(map)`, with the
/// layer's allocator in the pager's place (`larp_gpu::pager`): the map's
/// physical chunks are final. The title's function does nothing else on a
/// console with a GPU, and with the pager's windows one it writes the
/// chunks' cache lines back, which is the console's concern and not the
/// host's. It has no result (what it leaves in the register is the window's
/// address or its loop's counter).
extern "system" fn chunks_placed(map: *const u8) {
    // SAFETY: the map the title passed, alive for this call.
    let chunks = unsafe { physical_chunks(map) };
    larp_hle::streamed::placed(pager_windows(), &chunks);
}

/// In place of `xmem_stream_free_single_chunk_q(address, size,
/// is_physical)`: a physical chunk stops being final, then the function
/// gives it back (from then on it can be handed out again).
extern "system" fn chunk_released(address: u64, size: u64, is_physical: u64) -> u64 {
    // SAFETY: as above, three arguments.
    let original: extern "system" fn(u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(RELEASE.load(Ordering::Acquire)) };
    // A byte, in the low byte of its register.
    if is_physical & 0xff != 0 {
        larp_hle::streamed::released(
            pager_windows(),
            address as usize,
            size as usize,
            larp_hle::streamed::Release::Chunk,
        );
    }
    original(address, size, is_physical)
}

/// In place of `xmem_resource_map_release_q(manager, map)`: the map's
/// physical chunks that go back other than through
/// `xmem_stream_free_single_chunk_q` (under 0x801 bytes, to the tiny slab;
/// all of a map with a page count at +2) stop being final, then the
/// function releases the map.
extern "system" fn map_released(manager: usize, map: *const u8) -> u64 {
    // SAFETY: as above, two arguments.
    let original: extern "system" fn(usize, *const u8) -> u64 =
        unsafe { std::mem::transmute(RELEASE_MAP.load(Ordering::Acquire)) };
    // SAFETY: the map the title passed, alive for this call.
    let (whole, chunks) = unsafe { (map.add(2).cast::<u16>().read_unaligned() != 0, physical_chunks(map)) };
    let windows = pager_windows();
    for (address, size) in chunks {
        if address != 0 && (whole || size < 0x801) {
            larp_hle::streamed::released(windows, address, size, larp_hle::streamed::Release::InMap);
        }
    }
    original(manager, map)
}

/// In place of one of the three functions that write the vertices of a
/// vertex-buffer editor copy (`fn(owner, ...)`): the function itself, then
/// the bytes of the vertex buffer of the copy the owner now shows are final
/// (`larp_gpu::streamed::filled`). The buffer has no resource of the API
/// (bind 9: `gbuf_wants_d3d_resource` is false), so its range is read from
/// the title's buffer object.
fn vertex_copy_filled<const N: usize>(owner: u64, b: u64, c: u64, d: u64) -> u64 {
    // SAFETY: the function as it was; it takes at most four integer
    // arguments and its `rax` is passed back as it comes.
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(VERTEX_FILLS[N].load(Ordering::Acquire)) };
    let result = original(owner, b, c, d);
    // SAFETY: the owner the title passed, alive for this call: its current
    // copy at +32 (null if none was made), the copy's vertex buffer object
    // at +32 (null if its creation failed), which the copy keeps alive.
    let (memory, len) = unsafe {
        let copy = (owner as *const u8).add(32).cast::<usize>().read_unaligned();
        let buffer = if copy == 0 { 0 } else { (copy as *const u8).add(32).cast::<usize>().read_unaligned() };
        if buffer == 0 {
            (0, 0)
        } else {
            let buffer = resource_at(buffer as *const u8);
            (buffer.memory, buffer.len)
        }
    };
    larp_hle::streamed::filled(pager_windows(), memory, len);
    result
}

extern "system" fn vertex_copy_filled_0(owner: u64, b: u64, c: u64, d: u64) -> u64 {
    vertex_copy_filled::<0>(owner, b, c, d)
}

extern "system" fn vertex_copy_filled_1(owner: u64, b: u64, c: u64, d: u64) -> u64 {
    vertex_copy_filled::<1>(owner, b, c, d)
}

extern "system" fn vertex_copy_filled_2(owner: u64, b: u64, c: u64, d: u64) -> u64 {
    vertex_copy_filled::<2>(owner, b, c, d)
}

/// Detours the streaming pager's placement and releases of chunks in the
/// image at `base`, if it is a build we have them for: what they say makes
/// physical chunks final for the host copies (`larp_gpu::streamed`).
/// Call before the title runs.
pub fn streamed_final(blake3_hex: &str, base: usize) {
    let Some(chunks) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.streamed) else {
        tracing::warn!("hook: none for this build (streamed chunks): no streamed chunk is final");
        return;
    };
    for (slot, rva) in WINDOW_GLOBALS.iter().zip([chunks.window_a, chunks.window_size, chunks.window_b]) {
        slot.store(base + rva, Ordering::Relaxed);
    }
    // The vertex copies' fills: without them a vertex copy's piece keeps
    // the bytes it had when it was made (`larp_gpu::pieces::filled`).
    let fills = [
        ("gbuf_vertex_copy_fill_q", vertex_copy_filled_0 as *const () as usize),
        ("gbuf_vertex_copy_fill_from_editor_q", vertex_copy_filled_1 as *const () as usize),
        ("gbuf_vertex_copy_fill_b_q", vertex_copy_filled_2 as *const () as usize),
    ];
    for (((name, hook), f), original) in fills.into_iter().zip(&chunks.vertex_copy_fills).zip(&VERTEX_FILLS) {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (streamed chunks)", f.rva),
            Err(e) => tracing::warn!(
                "hook: {name} at title+{:#x} not placed: {e}; vertex copies it fills keep the bytes \
                 they were made with (streamed chunks)",
                f.rva
            ),
        }
    }
    // The releases first: a placement detoured without them would leave
    // ranges final after their release.
    let detours = [
        ("xmem_stream_free_single_chunk_q", &chunks.release, chunk_released as *const () as usize, &RELEASE),
        ("xmem_resource_map_release_q", &chunks.release_map, map_released as *const () as usize, &RELEASE_MAP),
    ];
    for (name, f, hook, original) in detours {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (streamed chunks)", f.rva),
            Err(e) => {
                tracing::warn!(
                    "hook: {name} at title+{:#x} not placed: {e}; no streamed chunk is final \
                     (streamed chunks)",
                    f.rva
                );
                return;
            }
        }
    }
    let f = &chunks.place;
    // SAFETY: as above; the function is replaced for good (its entry is
    // compared first).
    match unsafe { larp_loader::replace(base + f.rva, f.entry, chunks_placed as *const () as usize) } {
        Ok(()) => tracing::debug!(
            "hook: xmem_pager_writeback_ranges_if_unaliased_q at title+{:#x} replaced (streamed chunks)",
            f.rva
        ),
        Err(e) => {
            tracing::warn!(
                "hook: xmem_pager_writeback_ranges_if_unaliased_q at title+{:#x} not replaced: {e}; no \
                 streamed chunk is final (streamed chunks)",
                f.rva
            );
            return;
        }
    }
}

/// Where the title keeps what the replacements of its pager read: the
/// windows' bases and size, the prereserved window and its size (offsets
/// resolved to addresses), and the functions the readback's destination
/// calls.
static PAGER_GLOBALS: std::sync::OnceLock<PagerGlobals> = std::sync::OnceLock::new();

struct PagerGlobals {
    window_a: usize,
    window_size: usize,
    window_b: usize,
    prereserved: usize,
    prereserved_size: usize,
    readback: larp_game::hooks::ReadbackCalls,
    base: usize,
}

fn pager_globals() -> &'static PagerGlobals {
    PAGER_GLOBALS.get().expect("set before the replacements are placed")
}

/// In place of `xmem_pager_init(window_size, pool_size)`: the arena of the
/// layer's allocator, of the window's size (the prereserved window's, which
/// overrides the argument as in the title's code), in the title's window's
/// address range (XMem flags 0x21: from 4 GiB to 2^40), published as both
/// windows; no pool, no pool view, no queue. Beside it, by the same call,
/// the range of the pieces' addresses (`larp_gpu::pieces`), of the
/// same size: reserved, never backed. 0 if the windows are set already, or
/// the arena cannot be reserved (said).
extern "system" fn pager_init(window_size: u64, _pool_size: u64) -> u64 {
    let g = pager_globals();
    // SAFETY: the title's globals, eight bytes each, in its mapped image.
    let read = |at: usize| unsafe { (at as *const u64).read_volatile() };
    if read(g.window_a) != 0 {
        return 0;
    }
    let (pre, pre_size) = (read(g.prereserved), read(g.prereserved_size));
    let size = if pre != 0 && pre_size != 0 { pre_size } else { window_size } as usize;
    const MEM_RESERVE: u32 = 0x2000;
    const PAGE_READWRITE: u32 = 4;
    let arena =
        larp_hle::modules::xmem::XMemVirtualAlloc(std::ptr::null_mut(), size, MEM_RESERVE, 0x21, PAGE_READWRITE);
    if arena.is_null() {
        larp_hle::pager::not_reserved(size);
        return 0;
    }
    larp_hle::pager::open(arena as usize, size);
    let pieces =
        larp_hle::modules::xmem::XMemVirtualAlloc(std::ptr::null_mut(), size, MEM_RESERVE, 0x21, PAGE_READWRITE);
    if pieces.is_null() {
        larp_hle::pieces::not_reserved(size);
    } else {
        larp_hle::pieces::open(pieces as usize, size);
    }
    // SAFETY: the title's globals, as above; no title thread reads them
    // before the init returns.
    unsafe {
        (g.window_size as *mut u64).write_volatile(size as u64);
        (g.window_b as *mut u64).write_volatile(arena as u64);
        (g.window_a as *mut u64).write_volatile(arena as u64);
    }
    1
}

/// In place of `xmem_pager_alloc_resource_map(cmds, map)`.
extern "system" fn pager_alloc_map(_cmds: usize, map: *mut u8) -> u64 {
    // SAFETY: the title's resource map, alive for the call.
    u64::from(unsafe { larp_hle::pager::alloc_map(map) })
}

/// In place of `xmem_pager_free_resource_map(cmds, map)`.
extern "system" fn pager_free_map(_cmds: usize, map: *mut u8) {
    // SAFETY: as above.
    unsafe { larp_hle::pager::free_map(map) }
}

/// In place of `xmem_pager_span_encode(address, size)`: no span of pool
/// pages, so every read names its destination by address.
extern "system" fn pager_span_encode(_address: u64, _size: u64) -> u64 {
    0
}

/// In place of `xmem_readback_item_alloc_dest_q(item)` (0x1409799E0, read
/// in its disassembly): it sizes the item and says where the CPU reads the
/// texture, as the title's does with three differences. The copy into a
/// block of the general heap is made whenever `tex_readback_copy_wanted_q`
/// says so (the title's test that window A is not window B is gone: the
/// card's memory is apart from the processor's here, always); the
/// texture's address is taken as it is (the title moves one in window B
/// into window A; the allocator's arena is both windows); and an item over
/// a texture the card writes reads a block of the layer's (below).
///
/// The item (`title_tex_readback_item`): +8 its descriptor (width +8, height
/// +0xA, depth +0xC, dimension +0xE, format +0xF), +0x18 the CPU's source,
/// +0x24 the size, +0x30 the texture, +0x38 the getter, +0x40 the mip
/// (eight bytes copied), +0x48 the kind, +0x50 the copy's destination,
/// +0x58 the row pitch. The texture (`title_gpu_resource`): +8 the count,
/// +0xC the stride (low 12 bits), +0xE the bind flags, +0x10 the memory
/// flags, +0x18 the memory, +0x20 the resource, +0x30 the attribute list,
/// +0x38 its descriptor, whose byte +0xC (+0x44) holds the flags.
extern "system" fn readback_dest(item: *mut u8) -> u64 {
    let g = pager_globals();
    let calls = &g.readback;
    let at = |rva: usize| g.base + rva;
    // SAFETY: the title's functions at their offsets in this build, with
    // the signatures read in their disassembly.
    let (substitute, blocks, bits, getter, set_getter, copy_wanted, new16, plain_size) = unsafe {
        (
            std::mem::transmute::<usize, extern "system" fn(u32) -> u32>(at(calls.substitute)),
            std::mem::transmute::<usize, extern "system" fn(u32, u32, u32) -> u32>(at(calls.blocks)),
            std::mem::transmute::<usize, extern "system" fn(u32) -> u32>(at(calls.bits)),
            std::mem::transmute::<usize, extern "system" fn(*mut u8) -> usize>(at(calls.getter)),
            std::mem::transmute::<usize, extern "system" fn(*mut u8, usize)>(at(calls.set_getter)),
            std::mem::transmute::<usize, extern "system" fn(usize, u8) -> u64>(at(calls.copy_wanted)),
            std::mem::transmute::<usize, extern "system" fn(u64) -> u64>(at(calls.new16)),
            std::mem::transmute::<usize, extern "system" fn(*mut u8) -> u32>(at(calls.plain_size)),
        )
    };
    // SAFETY: the item the title passed and its texture, alive for the call,
    // at the offsets above.
    unsafe {
        let mut format = u32::from(item.add(0xF).read());
        if (format <= 0x37 && (0x0080_0100_0010_0000u64 >> format) & 1 != 0) || format == 0x76 {
            format = substitute(format);
            item.add(0xF).write(format as u8);
        }
        let texture = item.add(0x30).cast::<*mut u8>().read_unaligned();
        // Block-compressed formats (BC1 to BC5, BC6H and BC7, and 121 to 124):
        // a row of blocks is four rows of pixels.
        let bc = (format.wrapping_sub(0x46) as u8) < 0xF
            || (format.wrapping_sub(0x5E) as u8) < 6
            || (format.wrapping_sub(0x79) as u8) < 4;
        let shift = u32::from(bc) * 2;
        let width = blocks(u32::from(item.add(8).cast::<u16>().read_unaligned()), format, 0);
        let height = blocks(u32::from(item.add(0xA).cast::<u16>().read_unaligned()), format, 0);
        // Bits times width, in bytes (per row of blocks for a compressed
        // format), on 256 bytes, at least 256.
        let row = (bits(format).wrapping_mul(width) >> ((shift ^ 3) & 31)).wrapping_add(0xFF) & 0xFFFF_FF00;
        let pitch = if row >= 0x101 { row } else { 0x100 };
        item.add(0x58).cast::<u32>().write_unaligned(pitch);
        let depth =
            if item.add(0xE).read() == 3 { u32::from(item.add(0xC).cast::<u16>().read_unaligned()) } else { 1 };
        item.add(0x24).cast::<u32>().write_unaligned(depth.wrapping_mul(height).wrapping_mul(pitch >> shift));
        item.add(0x50).cast::<u64>().write_unaligned(0);
        // A texture the card writes: the console's reader read its memory
        // in place, through a layout of the texture's. Here the item reads
        // a block of the layer's holding the item's level, rows in order at
        // the item's pitch (`crate::copyback::item_block`), through the
        // layout of the item's description (its level the first) in the
        // plain layout: swizzle mode (byte 8) 0 and flags byte 0xC without
        // 0x10, which would force a tiled mode (`tex_desc_to_d3d_desc`).
        let resource = texture.add(0x20).cast::<usize>().read_unaligned();
        if crate::copyback::card_written(resource) {
            let mut block = [0u64; 4];
            let b = block.as_mut_ptr().cast::<u8>();
            std::ptr::copy_nonoverlapping(item.add(8).cast_const(), b, 14);
            b.add(8).write(0);
            b.add(0xC).write(b.add(0xC).read() & !0x10);
            b.add(0xE).write(texture.add(0x10).read() & 3);
            b.add(0x18).cast::<u32>().write_unaligned(u32::from(texture.add(0xE).cast::<u16>().read_unaligned()));
            b.add(0x1C).write(item.add(0x48).read());
            let layout = getter(b);
            set_getter(item, layout);
            return crate::copyback::item_block(item as usize, resource, layout);
        }
        // The getter's block: the texture's descriptor (its first 14
        // bytes), the memory flags' low two bits, the item's mip (eight
        // bytes), the bind flags, the kind. The title leaves byte 15 and
        // the last three as its stack held them; here they are 0.
        let mut block = [0u64; 4];
        let b = block.as_mut_ptr().cast::<u8>();
        b.cast::<u64>().write_unaligned(texture.add(0x38).cast::<u64>().read_unaligned());
        b.add(6).cast::<u64>().write_unaligned(texture.add(0x3E).cast::<u64>().read_unaligned());
        b.add(0xE).write(texture.add(0x10).read() & 3);
        b.add(0x10).cast::<u64>().write_unaligned(item.add(0x40).cast::<u64>().read_unaligned());
        b.add(0x18).cast::<u32>().write_unaligned(u32::from(texture.add(0xE).cast::<u16>().read_unaligned()));
        b.add(0x1C).write(item.add(0x48).read());
        set_getter(item, getter(b));
        let mut memory = texture.add(0x18).cast::<u64>().read_unaligned();
        if memory == 0 {
            // The resource's GPU address (its vtable's +88).
            let resource = texture.add(0x20).cast::<*mut usize>().read_unaligned();
            let vtable = resource.read() as *const usize;
            let gpu_address: extern "system" fn(*mut usize) -> u64 = std::mem::transmute(vtable.add(11).read());
            memory = gpu_address(resource);
        }
        let bytes = u32::from(texture.add(0xC).cast::<u16>().read_unaligned() & 0xFFF)
            .wrapping_mul(texture.add(8).cast::<u32>().read_unaligned());
        if copy_wanted(texture.add(0x30).cast::<usize>().read_unaligned(), texture.add(0x44).read()) != 0 {
            memory = new16(u64::from(bytes));
            item.add(0x50).cast::<u64>().write_unaligned(memory);
        }
        item.add(0x18).cast::<u64>().write_unaligned(memory);
        let size = if bytes != 0 { bytes } else { plain_size(item.add(8)) };
        item.add(0x24).cast::<u32>().write_unaligned(size);
        u64::from(size)
    }
}

/// Replaces the streaming pager's entry points in the image at `base` with
/// the layer's allocator (`larp_gpu::pager`). All or none: every entry
/// is compared before the first is written. The layer serves streamed
/// memory only through the allocator, so a build with no table, or an
/// image whose entries are not the code the table names, is an error that
/// stops the run. Call before the title runs, and before
/// [`streamed_final`], which follows it.
/// `budget`: the pool budget the launch asked for in the title's place, in
/// bytes (`larp_gpu::pager`, `lower_budget`).
pub fn stream_pager(blake3_hex: &str, base: usize, budget: Option<u64>) -> Result<(), String> {
    let Some(p) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.stream_pager) else {
        return Err("no table of the streaming pager's entry points for this build (stream pager): the layer serves \
                    streamed memory only through its allocator in the pager's place"
            .into());
    };
    let replacements = [
        ("xmem_pager_init", p.init, pager_init as *const () as usize),
        ("xmem_pager_alloc_resource_map", p.alloc_map, pager_alloc_map as *const () as usize),
        ("xmem_pager_free_resource_map", p.free_map, pager_free_map as *const () as usize),
        ("xmem_pager_span_encode", p.span_encode, pager_span_encode as *const () as usize),
        ("xmem_readback_item_alloc_dest_q", p.readback_dest, readback_dest as *const () as usize),
    ];
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = replacements
        .iter()
        .find(|(_, f, _)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry);
    if let Some((name, f, _)) = differs {
        return Err(format!(
            "{name} at title+{:#x} is not the code the table names (stream pager): the layer serves streamed memory \
             only through its allocator in the pager's place",
            f.rva
        ));
    }
    let _ = PAGER_GLOBALS.set(PagerGlobals {
        window_a: base + p.window_a,
        window_size: base + p.window_size,
        window_b: base + p.window_b,
        prereserved: base + p.prereserved,
        prereserved_size: base + p.prereserved_size,
        readback: p.readback_calls,
        base,
    });
    larp_hle::pager::install(
        larp_hle::pager::Title {
            lock: base + p.lock,
            lock_fn: base + p.lock_fn,
            unlock_fn: base + p.unlock_fn,
            used: base + p.used,
            budget: base + p.budget,
            starved: base + p.starved,
            peak: base + p.peak,
            categories: base + p.categories,
        },
        larp_hle::modules::dstorage::destination_in_flight,
        budget,
    );
    for (name, f, hook) in replacements {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, its entries compared above, and no title code runs yet.
        match unsafe { larp_loader::replace(base + f.rva, f.entry, hook) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} replaced (stream pager)", f.rva),
            // With some replaced and not all, hand-outs and releases would
            // go to two allocators.
            Err(e) => panic!("{name} at title+{:#x} not replaced after its entry was compared: {e}; the pager would be \
                              half replaced", f.rva),
        }
    }
    Ok(())
}

/// The title's function that calls a render phase, as it was; the offset
/// of the phase's number in its record; and for each number the names of
/// its zone on the card's rows and of its zone on the recording thread.
static PHASE_INVOKE: AtomicUsize = AtomicUsize::new(0);
static PHASE_ID: AtomicUsize = AtomicUsize::new(0);
static PHASE_NAMES: std::sync::OnceLock<Vec<(&'static str, &'static str)>> = std::sync::OnceLock::new();

/// geneva: the render phases whose function is not called, by number
/// (`skip_phases`: numbers 0 to 255 and ranges such as `23-26`,
/// separated by commas or spaces; the names are in `larp_game::hooks`,
/// `render_phases`). Read once. Off unless set.
fn phases_skipped() -> &'static [bool; 256] {
    static SKIP: std::sync::OnceLock<[bool; 256]> = std::sync::OnceLock::new();
    SKIP.get_or_init(|| skip_list(&larp_core::config::active().skip_phases.as_deref().unwrap_or_default()))
}

/// The phases a `skip_phases` value names; what is not a number from
/// 0 to 255 or a range of them is said in the log and left out.
fn skip_list(text: &str) -> [bool; 256] {
    let mut skip = [false; 256];
    for word in text.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty()) {
        let (first, last) = word.split_once('-').unwrap_or((word, word));
        match (first.trim().parse::<u8>(), last.trim().parse::<u8>()) {
            (Ok(first), Ok(last)) if first <= last => (first..=last).for_each(|id| skip[usize::from(id)] = true),
            _ => tracing::warn!(word, "skip_phases: not a phase number from 0 to 255 or a range of them, left out"),
        }
    }
    skip
}

/// geneva: calls not made, per phase number (`skip_phases`).
static PHASES_NOT_CALLED: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];

/// In place of the title's call of a render phase: the same call, with the
/// phase named to the layer for as long as it records
/// (`larp_hle::cardzones::title_records`), and a zone on this thread.
///
/// geneva: a phase `skip_phases` lists is not called: none of its
/// work is recorded, and 0 goes back to the title's caller. The title's
/// function only loads the phase's function, its context and one 32-bit
/// argument from the record and jumps to it (`mov edx, [rcx+18h]`, `mov
/// rax, [rcx+8]`, `mov rcx, [rcx+10h]`, `jmp rax`, read in the image), so
/// a skip returns to the same caller the phase would have returned to.
/// What the title does with that return value, and whether later phases
/// read what a skipped one would have written, is not known (needs a run).
extern "system" fn phase_invoke(phase: usize) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(PHASE_INVOKE.load(Ordering::Acquire)) };
    // SAFETY: the title's record of the phase, which it is about to read.
    let id = unsafe { ((phase + PHASE_ID.load(Ordering::Relaxed)) as *const u32).read_unaligned() };
    let names = PHASE_NAMES.get().and_then(|names| names.get(id as usize)).copied();
    if larp_hle::trial::phase(id, phase) {
        return 0;
    }
    if phases_skipped().get(id as usize) == Some(&true) && !larp_hle::trial::restores(id) {
        if PHASES_NOT_CALLED[id as usize].fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::info!(
                phase = names.map_or("phase", |n| n.0),
                "render phases: a phase's first call not made (skip_phases); its work is not recorded"
            );
        }
        return 0;
    }
    if (23..=26).contains(&id) && sun_audit() {
        SUN_CALLS[(id - 23) as usize].fetch_add(1, Ordering::Relaxed);
    }
    let _zone = larp_tracy::Zone::named(names.map_or("title records a phase", |n| n.1));
    let before = larp_hle::cardzones::title_records(names.map(|n| n.0));
    let result = original(phase);
    larp_hle::cardzones::title_records(before);
    result
}

/// In a build that is a profiler's client: detours the title's call of a
/// render phase in the image at `base`, if it is a build we have it for,
/// so the zones of the card's time are grouped by the phase whose work
/// they are. Call before the title runs.
///
/// geneva: in any build too, when `render_phases=1` or
/// `skip_phases` lists a phase. Both are off by default, so another
/// build places no detour, as before. Outside a profiler build the phase
/// names reach no output yet: `cardzones` takes a new mark where the phase
/// changes, but its `card_times` sums are by mark name alone, so
/// `render_phases=1` there only places the detour (the step before
/// sums by phase, MERGE-PLAN.md section 5.1).
pub fn render_phases(blake3_hex: &str, base: usize) {
    let grouping = larp_core::config::active().render_phases.unwrap_or(false);
    let skipping: Vec<usize> = (0..256).filter(|&id| phases_skipped()[id]).collect();
    if !larp_tracy::ON && !grouping && skipping.is_empty() {
        return;
    }
    const WITHOUT: &str = "the zones of the card's time are not grouped by the title's phases";
    let Some(phases) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.render_phases) else {
        tracing::warn!("hook: none for this build (render phases): {WITHOUT}, and no phase is skipped");
        return;
    };
    PHASE_ID.store(phases.id, Ordering::Relaxed);
    let _ = PHASE_NAMES.set(
        (0..256u32)
            .map(|id| -> (&'static str, &'static str) {
                let text = match phases.names.iter().find(|(n, _)| *n == id) {
                    Some((_, name)) => format!("phase {id}: {name}"),
                    None => format!("phase {id}"),
                };
                let recorded = format!("title records {text}");
                (Box::leak(text.into_boxed_str()), Box::leak(recorded.into_boxed_str()))
            })
            .collect(),
    );
    let f = phases.invoke;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, phase_invoke as *const () as usize, &PHASE_INVOKE) } {
        Ok(()) => {
            tracing::debug!("hook: frame_render_phase_invoke at title+{:#x} (render phases)", f.rva);
            if !skipping.is_empty() {
                let named: Vec<&str> = skipping.iter().filter_map(|&id| PHASE_NAMES.get()?.get(id).map(|n| n.0)).collect();
                tracing::warn!(phases = ?named, "render phases: these are not called (skip_phases)");
            }
        }
        Err(e) => tracing::warn!(
            "hook: frame_render_phase_invoke at title+{:#x} not placed: {e}; {WITHOUT}, and no phase is skipped (render phases)",
            f.rva
        ),
    }
}

/// `frame_render_phases_create` as it was.
static PHASES_CREATE: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_render_phases_create()`: the function, which ends
/// with the title's own wait for all its pipeline jobs, then the layer's
/// wait for the host pipelines of what it created
/// (`larp_gpu::pipeline`, `make::wait_until_all_made`).
extern "system" fn phases_created() -> u64 {
    // SAFETY: the function as it was; it takes no argument.
    let original: extern "system" fn() -> u64 = unsafe { std::mem::transmute(PHASES_CREATE.load(Ordering::Acquire)) };
    let result = original();
    larp_hle::modules::d3d12x::wait_until_all_made();
    result
}

/// Detours the routine that builds the title's render phases in the image
/// at `base`, if it is a build we have it for: the title then waits there
/// for the host pipelines too, and its world does not start before they
/// are made. Call before the title runs.
pub fn render_phases_create(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "a first run's world starts while its pipelines are still being made";
    let Some(f) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.render_phases_create) else {
        tracing::warn!("hook: none for this build (frame_render_phases_create): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, phases_created as *const () as usize, &PHASES_CREATE) } {
        Ok(()) => tracing::debug!("hook: frame_render_phases_create at title+{:#x} (held until every pipeline is made)", f.rva),
        Err(e) => tracing::warn!("hook: frame_render_phases_create at title+{:#x} not placed: {e}; {WITHOUT}", f.rva),
    }
}

/// `frame_game_state_ingame_tick_q` as it was.
static INGAME_TICK: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_game_state_ingame_tick_q(state)`: the function,
/// between the driver's sleep with the start of a frame's simulation and
/// that simulation's end (`larp_gpu::reflex`).
extern "system" fn ingame_ticking(state: usize) -> usize {
    // SAFETY: the function as it was; its caller passes the state alone.
    let original: extern "system" fn(usize) -> usize = unsafe { std::mem::transmute(INGAME_TICK.load(Ordering::Acquire)) };
    larp_hle::reflex::tick_begin();
    let result = original(state);
    larp_hle::reflex::tick_end();
    result
}

/// `frame_post_frame_token` as it was.
static POST_FRAME_TOKEN: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_post_frame_token(token)`, which the render thread
/// calls as it begins a frame: the frame takes its number
/// (`larp_gpu::reflex`), a change of upscaler not yet taken asks for the
/// title's frame reset (`larp_gpu::dlss` `render_frame_begins`), then
/// the function, which posts the item the submit thread runs.
extern "system" fn frame_token_posting(token: u64) -> u64 {
    // SAFETY: the function as it was.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(POST_FRAME_TOKEN.load(Ordering::Acquire)) };
    larp_hle::reflex::frame_posted(token);
    larp_hle::dlss::render_frame_begins();
    original(token)
}

/// Detours the title's in-game tick and its render thread's posting of a
/// frame's token item in the image at `base`, if it is a build we have them
/// for: the driver's low latency mode then decides when a frame's
/// simulation starts, the frame's number goes with it to its present, and
/// the render thread's frame begin is where the upscaler asks for a frame reset
/// (the third place, the frame heaps' flip, is a heap event's hook). Call
/// before the title runs.
pub fn reflex(blake3_hex: &str, base: usize) {
    let hooks = larp_game::hooks::hooks(blake3_hex);
    const NO_TICK: &str = "Reflex's markers have no simulation and its sleep is not called";
    const NO_POST: &str = "no present carries its tick's frame number, and a change of upscaler waits for the next start";
    let places = [
        ("frame_game_state_ingame_tick_q", hooks.and_then(|h| h.ingame_tick), ingame_ticking as *const () as usize, &INGAME_TICK, NO_TICK),
        ("frame_post_frame_token", hooks.and_then(|h| h.post_frame_token), frame_token_posting as *const () as usize, &POST_FRAME_TOKEN, NO_POST),
    ];
    for (name, function, replacement, original, without) in places {
        let Some(f) = function else {
            tracing::warn!("hook: none for this build ({name}): {without}");
            continue;
        };
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, replacement, original) } {
            Ok(()) => {
                tracing::debug!("hook: {name} at title+{:#x} (Reflex)", f.rva);
                if std::ptr::eq(original, &POST_FRAME_TOKEN) {
                    larp_hle::dlss::render_thread_hooked();
                }
            }
            Err(e) => tracing::warn!("hook: {name} at title+{:#x} not placed: {e}; {without}", f.rva),
        }
    }
}

/// The two functions that bind a global block's shared table, as they
/// were; where the title's byte per block is and how many blocks there are;
/// the lock one thread holds while a block's table is rewritten; first
/// binds that took the lock, and those of them that found another thread
/// holding it.
static GLOBAL_TABLE_BINDS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static GLOBAL_TABLE_WRITTEN: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static GLOBAL_TABLE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static GLOBAL_TABLE_COUNTS: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];
thread_local! {
    /// This thread is inside a bind that holds the lock (a block's setter
    /// may bind another block).
    static GLOBAL_TABLE_INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// In place of `desc_global_table_bind_gfx_q(context, block)` and
/// `desc_global_table_bind_compute_q(context, block)`: the function, with
/// one thread at a time in it while the block's byte says its table is not
/// written this frame. The first thread rewrites the table and sets the
/// byte; the others wait, find the byte set and bind the address alone, so
/// no thread rewrites a table that another already records draws from
/// (`larp_game::hooks::GlobalTables`). A bind that finds the byte set
/// takes no lock: the byte is set after the last entry is written.
///
/// The title takes no lock here: two threads that find the byte clear both
/// rewrite the table, and a rewrite first writes the entry of the render
/// slot's state as the null view and then puts a view of a fresh copy
/// there. The console's card reads the entries when the lists run, after
/// every rewrite; the layer reads them as each draw is recorded
/// (`larp_gpu` `table_lists`), where a draw on one thread met another
/// thread's rewrite and read that entry as null for one frame.
fn global_table_bound<const N: usize>(context: u64, block: u64) -> u64 {
    // SAFETY: the function as it was, two integer arguments.
    let original: extern "system" fn(u64, u64) -> u64 =
        unsafe { std::mem::transmute(GLOBAL_TABLE_BINDS[N].load(Ordering::Acquire)) };
    let index = block as u32 as usize;
    let written = index < GLOBAL_TABLE_WRITTEN[1].load(Ordering::Relaxed)
        // SAFETY: the title's array of a byte per block, in its image.
        && unsafe { ((GLOBAL_TABLE_WRITTEN[0].load(Ordering::Relaxed) + index) as *const u8).read_volatile() } & 1 != 0;
    if written || GLOBAL_TABLE_INSIDE.get() {
        return original(context, block);
    }
    let held = match GLOBAL_TABLE_LOCK.try_lock() {
        Ok(held) => held,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            let waited = GLOBAL_TABLE_COUNTS[1].fetch_add(1, Ordering::Relaxed) + 1;
            if waited.is_power_of_two() {
                tracing::debug!(
                    "global tables: a frame's first bind found another thread in one {waited} times so far, of {} \
                     first binds",
                    GLOBAL_TABLE_COUNTS[0].load(Ordering::Relaxed) + 1
                );
            }
            GLOBAL_TABLE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
        }
    };
    GLOBAL_TABLE_COUNTS[0].fetch_add(1, Ordering::Relaxed);
    GLOBAL_TABLE_INSIDE.set(true);
    let result = original(context, block);
    GLOBAL_TABLE_INSIDE.set(false);
    drop(held);
    result
}

extern "system" fn global_table_bound_gfx(context: u64, block: u64) -> u64 {
    global_table_bound::<0>(context, block)
}

extern "system" fn global_table_bound_compute(context: u64, block: u64) -> u64 {
    global_table_bound::<1>(context, block)
}

/// Detours the two functions that bind a global block's shared table in
/// the image at `base`, if it is a build we have them for, so that one
/// thread rewrites a block's table in a frame and no other thread records
/// from it meanwhile. Call before the title runs.
pub fn global_tables(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "threads that record may rewrite a shared table of views while another reads it";
    let Some(tables) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.global_tables) else {
        tracing::warn!("hook: none for this build (global tables): {WITHOUT}");
        return;
    };
    GLOBAL_TABLE_WRITTEN[0].store(base + tables.written, Ordering::Relaxed);
    GLOBAL_TABLE_WRITTEN[1].store(tables.blocks, Ordering::Relaxed);
    let binds = [
        ("desc_global_table_bind_gfx_q", global_table_bound_gfx as *const () as usize),
        ("desc_global_table_bind_compute_q", global_table_bound_compute as *const () as usize),
    ];
    for (((name, hook), f), original) in binds.into_iter().zip(&tables.binds).zip(&GLOBAL_TABLE_BINDS) {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (global tables)", f.rva),
            Err(e) => tracing::warn!("hook: {name} at title+{:#x} not placed: {e}; {WITHOUT} (global tables)", f.rva),
        }
    }
}

/// The two fill functions as they were (graphics, async compute).
static TABLE_FILLS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

/// In place of a descriptor table fill `fn(binding block, layout, table)`:
/// the function fills the table, then the layer is told the table and its
/// layout, for the bind that follows on this thread
/// (`larp_gpu::tablefill`).
fn table_filled<const N: usize>(block: u64, layout: u64, table: u64) -> u64 {
    // SAFETY: the function as it was, three integer arguments; it returns
    // nothing, and `rax` is passed back as it comes.
    let original: extern "system" fn(u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(TABLE_FILLS[N].load(Ordering::Acquire)) };
    let result = original(block, layout, table);
    larp_hle::tablefill::filled(table, layout);
    result
}

extern "system" fn table_filled_gfx(block: u64, layout: u64, table: u64) -> u64 {
    table_filled::<0>(block, layout, table)
}

extern "system" fn table_filled_compute(block: u64, layout: u64, table: u64) -> u64 {
    table_filled::<1>(block, layout, table)
}

/// Detours the two functions that fill a transient descriptor table in the
/// image at `base`, and places the title's array of persistent tables, so
/// that the layer is told what each table a draw binds holds. Without them
/// (another build, or a detour not placed) no transient table is described
/// and every draw or dispatch that reads one is dropped: the layer has no
/// other way to a table's contents. Call before the title runs.
pub fn descriptor_tables(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "every draw or dispatch that reads a transient descriptor table is dropped";
    let Some(tables) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.descriptor_tables) else {
        tracing::error!("hook: none for this build (descriptor table fills): {WITHOUT}");
        return;
    };
    larp_hle::tablefill::persistent_tables(
        base + tables.objects,
        tables.count,
        base + tables.made,
        tables.layout_at,
        tables.table_at,
    );
    let fills = [
        ("descriptor_table_fill", table_filled_gfx as *const () as usize),
        ("cctx_descriptor_table_fill_impl", table_filled_compute as *const () as usize),
    ];
    for (((name, hook), f), original) in fills.into_iter().zip(&tables.fills).zip(&TABLE_FILLS) {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (descriptor tables)", f.rva),
            Err(e) => tracing::error!("hook: {name} at title+{:#x} not placed: {e}; {WITHOUT}", f.rva),
        }
    }
}

/// The title's functions as they were, for the write-combined heap's
/// detours below.
#[cfg(feature = "diagnostics")]
static RING_LOCK: AtomicUsize = AtomicUsize::new(0);
static TEX_UNLOCK: AtomicUsize = AtomicUsize::new(0);
static RELEASE_PARTS: AtomicUsize = AtomicUsize::new(0);
static RING_FILL: AtomicUsize = AtomicUsize::new(0);
static BUFFER_RELEASE: AtomicUsize = AtomicUsize::new(0);
/// The functions that make rings whose members are taken, as they were.
static TAKEN_RINGS: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
/// The functions that make rings whose members are buffer objects, as they
/// were.
static OBJECT_RINGS: [AtomicUsize; 1] = [const { AtomicUsize::new(0) }; 1];
/// The open-lock diagnostic's rings: where their globals are, and their
/// offsets in the image (their names).
#[cfg(feature = "diagnostics")]
static WATCHED_RINGS: [(AtomicUsize, AtomicUsize); 2] = [const { (AtomicUsize::new(0), AtomicUsize::new(0)) }; 2];

/// A title buffer's fields the write-combined heap's events need, as
/// `larp_game::hooks::WcHeapWrites` lays them out, and its bind flags
/// (+0xE, two bytes) for the diagnostics.
///
/// # Safety
/// `resource` is a resource object the title passed to one of its
/// functions, alive for the call.
pub(crate) unsafe fn resource_at(resource: *const u8) -> larp_hle::wcheap::Resource {
    // SAFETY: by the contract, the object's header.
    unsafe {
        let count = resource.add(8).cast::<u32>().read_unaligned() as usize;
        let stride = (resource.add(0xC).cast::<u16>().read_unaligned() & 0xFFF) as usize;
        larp_hle::wcheap::Resource {
            mem_flags: resource.add(0x10).cast::<u16>().read_unaligned(),
            bind: resource.add(0xE).cast::<u16>().read_unaligned(),
            memory: resource.add(0x18).cast::<u64>().read_unaligned() as usize,
            len: count * stride,
        }
    }
}

/// A title lock as it is now (`title_tex_lock`).
///
/// # Safety
/// `lock` is a lock the title passed to one of its functions, alive for
/// the call; its resource, if not null, is alive too.
pub(crate) unsafe fn lock_at(lock: *const u8) -> larp_hle::wcheap::Lock {
    // SAFETY: by the contract, the lock's 64 bytes and its resource.
    unsafe {
        let resource = lock.add(0x30).cast::<u64>().read_unaligned() as *const u8;
        larp_hle::wcheap::Lock {
            ptr: lock.cast::<u64>().read_unaligned() as usize,
            size: lock.add(0x18).cast::<u32>().read_unaligned() as usize,
            mode: lock.add(0x3C).read(),
            resource: (!resource.is_null()).then(|| resource_at(resource)),
        }
    }
}

/// In place of `gbuf_ring_lock_write(ring, lock) -> bool` (diagnostics
/// builds): the function (which ends in `tex_lock`, told above), then a
/// lock of a watched ring is told to the open-lock diagnostic.
#[cfg(feature = "diagnostics")]
extern "system" fn ring_locked(ring: usize, lock: *mut u8) -> u64 {
    // SAFETY: as above, two arguments.
    let original: extern "system" fn(usize, *mut u8) -> u64 =
        unsafe { std::mem::transmute(RING_LOCK.load(Ordering::Acquire)) };
    let result = original(ring, lock);
    if result & 0xff != 0 {
        watched_ring_locked(ring, lock);
    }
    result
}

/// A ring lock that succeeded, if the ring is one the open-lock
/// diagnostic watches: its member locked, its members and its counter.
#[cfg(feature = "diagnostics")]
fn watched_ring_locked(ring: usize, lock: *const u8) {
    for (global, name) in &WATCHED_RINGS {
        let global = global.load(Ordering::Relaxed);
        // SAFETY: the title's global, eight bytes in its mapped image.
        if global == 0 || unsafe { (global as *const usize).read_volatile() } != ring {
            continue;
        }
        // SAFETY: the ring the title locked and the lock it passed, alive
        // for this call (`title_gpu_buffer_ring`: members +0, flags +0x18,
        // counter +0x20; the lock's resource +0x30; a member's memory
        // +0x18).
        unsafe {
            let ring_at = ring as *const u8;
            let count: u8 = if ring_at.add(0x18).cast::<u32>().read_unaligned() & 2 != 0 { 3 } else { 2 };
            let resource = lock.add(0x30).cast::<usize>().read_unaligned();
            let mut members = [0usize; 3];
            let mut member = None;
            for i in 0..count as usize {
                let buffer = ring_at.add(8 * i).cast::<usize>().read_unaligned();
                if buffer != 0 {
                    members[i] = (buffer as *const u8).add(0x18).cast::<usize>().read_unaligned();
                }
                if buffer == resource {
                    member = Some(i as u8);
                }
            }
            let counter = ring_at.add(0x20).cast::<u64>().read_unaligned();
            larp_hle::wcheap::watched_ring_locked(name.load(Ordering::Relaxed), ring, member, members, count, counter);
        }
        return;
    }
}

/// In place of `tex_unlock(lock)`: the end of the write window is told,
/// then the function runs with the lock's mode left for the Unmap it makes
/// (the texture events take it there: `tex_lock` never passes the mode to
/// the API), and the mode is taken back after it.
extern "system" fn tex_unlocking(lock: *mut u8) -> u64 {
    // SAFETY: as above, one argument; `rax` is passed back as it comes.
    let original: extern "system" fn(*mut u8) -> u64 =
        unsafe { std::mem::transmute(TEX_UNLOCK.load(Ordering::Acquire)) };
    // SAFETY: the lock the title passed, alive for this call.
    let l = unsafe { lock_at(lock) };
    larp_hle::wcheap::unlocking(l);
    larp_hle::texevents::unlocking(Some(l.mode));
    let result = original(lock);
    larp_hle::texevents::unlocking(None);
    result
}

/// In place of `gbuf_release(buffer)`: a buffer on borrowed memory is told
/// released (one that owns its memory is told by `gbuf_release_parts`,
/// which this calls) and a buffer over streamed memory ended, its piece
/// with it (`larp_gpu::pieces`: this is where the title ends a buffer
/// object's resource, from every class's destructor and for an object it
/// makes again); then the function runs.
extern "system" fn buffer_released(buffer: *const u8) -> u64 {
    // SAFETY: as above, one argument; `rax` passed back.
    let original: extern "system" fn(*const u8) -> u64 =
        unsafe { std::mem::transmute(BUFFER_RELEASE.load(Ordering::Acquire)) };
    // SAFETY: the buffer the title passed, alive for this call.
    let resource = unsafe { resource_at(buffer) };
    larp_hle::pieces::ended(buffer as usize, resource.memory);
    larp_hle::wcheap::buffer_releasing(resource);
    original(buffer)
}

/// In place of `gbuf_ring_fill(ring, flags, factory) -> bool`: the buffers
/// created while it runs on this thread are ring members.
extern "system" fn ring_filled(ring: *mut u8, flags: u32, factory: *const u8) -> u64 {
    // SAFETY: as above, three arguments; `rax` passed back.
    let original: extern "system" fn(*mut u8, u32, *const u8) -> u64 =
        unsafe { std::mem::transmute(RING_FILL.load(Ordering::Acquire)) };
    larp_hle::wcheap::ring_filling(true);
    let result = original(ring, flags, factory);
    larp_hle::wcheap::ring_filling(false);
    result
}

/// In place of function `N` of those that make rings whose members are
/// taken (at most three arguments; the four argument registers are passed
/// as found): the ring members made while it runs on this thread are the
/// GPU's.
extern "system" fn taken_rings_made<const N: usize>(a: u64, b: u64, c: u64, d: u64) -> u64 {
    // SAFETY: the function as it was; `rax` passed back.
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(TAKEN_RINGS[N].load(Ordering::Acquire)) };
    larp_hle::wcheap::taken_rings_making(true);
    let result = original(a, b, c, d);
    larp_hle::wcheap::taken_rings_making(false);
    result
}

/// In place of function `N` of those that make rings whose members are
/// buffer objects despite their bind (at most three arguments; the four
/// argument registers are passed as found): the ring members made while it
/// runs on this thread are in the CPU-written class.
extern "system" fn object_rings_made<const N: usize>(a: u64, b: u64, c: u64, d: u64) -> u64 {
    // SAFETY: the function as it was; `rax` passed back.
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(OBJECT_RINGS[N].load(Ordering::Acquire)) };
    larp_hle::wcheap::object_rings_making(true);
    let result = original(a, b, c, d);
    larp_hle::wcheap::object_rings_making(false);
    result
}

/// In place of `gbuf_release_parts(parts)`: the buffer's memory is told
/// released, then the function gives it back.
extern "system" fn buffer_parts_released(parts: *const u8) -> u64 {
    // SAFETY: as above, one argument; `rax` passed back.
    let original: extern "system" fn(*const u8) -> u64 =
        unsafe { std::mem::transmute(RELEASE_PARTS.load(Ordering::Acquire)) };
    // SAFETY: the parts record the title passed, alive for this call.
    let (memory, cpu_kind) =
        unsafe { (parts.add(0x18).cast::<u64>().read_unaligned() as usize, parts.add(0x10).read()) };
    larp_hle::wcheap::released(memory, cpu_kind);
    original(parts)
}

/// Detours the write-combined heap's write windows (`gbuf_ring_lock_write`,
/// `tex_unlock`) and its buffers' release in the image at `base`, if it is
/// a build we have them for, and has the replacements of `tex_lock` and
/// `gbuf_create_resource` tell their events (`crate::pieces`): what they
/// say makes buffers there final for the host copies
/// (`larp_gpu::wcheap`). Call before the title runs.
pub fn wcheap_final(blake3_hex: &str, base: usize) {
    let Some(writes) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.wcheap) else {
        tracing::warn!("hook: none for this build (write-combined heap): nothing in the write-combined heap is final");
        return;
    };
    // The ends first: the release (without it a range would stay final
    // over memory handed to another owner), the unlock, then the lock's
    // event and the ring fill, then the creation's event. A failure leaves
    // the rest unplaced, and what is placed makes nothing final without
    // what follows it. The ring fill goes before the creation's event:
    // without it a ring member could not be told apart from a buffer the GPU
    // is given, and no creation is seen.
    let detours = [
        ("gbuf_release_parts", &writes.release, buffer_parts_released as *const () as usize, &RELEASE_PARTS),
        ("tex_unlock", &writes.unlock, tex_unlocking as *const () as usize, &TEX_UNLOCK),
        ("gbuf_ring_fill", &writes.ring_fill, ring_filled as *const () as usize, &RING_FILL),
    ];
    for (i, (name, f, hook, original)) in detours.into_iter().enumerate() {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (write-combined heap)", f.rva),
            Err(e) => {
                tracing::warn!(
                    "hook: {name} at title+{:#x} not placed: {e}; the hooks after it are not placed \
                     (write-combined heap)",
                    f.rva
                );
                if i == 2 {
                    crate::pieces::wcheap_hooked(false);
                }
                return;
            }
        }
    }
    crate::pieces::wcheap_hooked(true);
    // The rings whose members are taken: without a hook its rings'
    // members are mirrored ring members, as every other ring's.
    let hooks = [
        taken_rings_made::<0> as *const () as usize,
        taken_rings_made::<1> as *const () as usize,
        taken_rings_made::<2> as *const () as usize,
        taken_rings_made::<3> as *const () as usize,
    ];
    for ((f, hook), original) in writes.taken_rings.iter().zip(hooks).zip(&TAKEN_RINGS) {
        // SAFETY: as above.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: a creation of taken rings at title+{:#x} (write-combined heap)", f.rva),
            Err(e) => tracing::warn!(
                "hook: a creation of taken rings at title+{:#x} not placed: {e}; its rings' members are \
                 mirrored (write-combined heap)",
                f.rva
            ),
        }
    }
    // The rings whose members are buffer objects: without a hook its rings'
    // members are mirrored ring members, as every other ring's with a
    // copy-destination bind.
    let hooks = [object_rings_made::<0> as *const () as usize];
    for ((f, hook), original) in writes.object_rings.iter().zip(hooks).zip(&OBJECT_RINGS) {
        // SAFETY: as above.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: a creation of object rings at title+{:#x} (write-combined heap)", f.rva),
            Err(e) => tracing::warn!(
                "hook: a creation of object rings at title+{:#x} not placed: {e}; its rings' members are \
                 mirrored (write-combined heap)",
                f.rva
            ),
        }
    }
    // The open-lock diagnostic's rings and its detour of the ring lock.
    #[cfg(feature = "diagnostics")]
    {
        let watched = &writes.watched_rings;
        for ((global, name), &rva) in WATCHED_RINGS.iter().zip(watched.rings) {
            global.store(base + rva, Ordering::Relaxed);
            name.store(rva, Ordering::Relaxed);
        }
        larp_hle::wcheap::watch_rings(larp_hle::wcheap::RingWatch {
            tls_index: larp_loader::title_tls_index(),
            flags_at: watched.thread_flags,
            flags_mask: watched.thread_mask,
            live_counter: base + watched.live_counter,
            snapshot_counter: base + watched.snapshot_counter,
        });
        let f = &writes.ring_lock;
        let hook = ring_locked as *const () as usize;
        // SAFETY: as above.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, &RING_LOCK) } {
            Ok(()) => tracing::debug!("hook: gbuf_ring_lock_write at title+{:#x} (write-combined heap, diagnostics)", f.rva),
            Err(e) => tracing::debug!(
                "hook: gbuf_ring_lock_write at title+{:#x} not placed: {e}; the watched rings' line is empty \
                 (write-combined heap, diagnostics)",
                f.rva
            ),
        }
    }
    // The release of a buffer on borrowed memory: without it no such
    // buffer is registered (`larp_gpu::wcheap::created_borrowed`), and
    // a piece ends only when its object is made again or the allocator
    // takes its memory back (so too where a failure above left this
    // unplaced).
    let f = &writes.buffer_release;
    let hook = buffer_released as *const () as usize;
    // SAFETY: as above.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, &BUFFER_RELEASE) } {
        Ok(()) => {
            larp_hle::wcheap::borrowed_releases_seen();
            tracing::debug!("hook: gbuf_release at title+{:#x} (write-combined heap; a piece's end)", f.rva);
        }
        Err(e) => tracing::warn!(
            "hook: gbuf_release at title+{:#x} not placed: {e}; no buffer on borrowed memory is registered \
             (write-combined heap), and no piece ends with its buffer object",
            f.rva
        ),
    }
}

/// The title's upscaler pick as it was, and where its caps are.
static PICK_MODE: AtomicUsize = AtomicUsize::new(0);
static UPSCALER_CAPS: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_upscaler_pick_mode() -> u32`: the function itself,
/// then where it picked the title's own upscaler (6) on a device that is
/// not a Series S, FidelityFX (7) under the same condition on the caps as
/// its Series S branch (0x40), read after the call (it fills them on first
/// use), while the settings have DLSS or FSR as the title last took them
/// (`larp_gpu::dlss` `answers`). FidelityFX is then answered by that.
extern "system" fn upscaler_mode_picked() -> u32 {
    // SAFETY: what the detour stored before this could be reached: the
    // function as it was, which takes nothing and returns the mode in eax.
    let original: extern "system" fn() -> u32 = unsafe { std::mem::transmute(PICK_MODE.load(Ordering::Acquire)) };
    let picked = original();
    // SAFETY: the title's global, a byte in its mapped image.
    let caps = unsafe { (UPSCALER_CAPS.load(Ordering::Relaxed) as *const u8).read_volatile() };
    let answered = if picked == 6 && caps & 0x40 != 0 && larp_hle::dlss::answers() { 7 } else { picked };
    larp_hle::dlss::mode_picked(picked, answered);
    answered
}

/// The title's viewport records, as addresses ([`camera_source`]).
static VIEWPORTS: std::sync::OnceLock<(larp_game::hooks::Viewports, usize, u32)> = std::sync::OnceLock::new();

/// The calling thread's block of the title's static thread-local data.
/// The title's code reads it as slot 0 of the thread's TLS array (it was
/// built as the process's executable); the loader maps the title as a
/// library with a TLS index of its own and redirects those loads
/// (`larp_loader::title_tls_index`), so code of ours that does what a
/// title function does takes the block from that index. Slot 0 is another
/// module's block: a write at a title offset there lands past its end, in
/// whatever the heap put behind it.
pub(crate) fn title_tls_block() -> usize {
    let array: usize;
    // SAFETY: reads the TEB's pointer to the calling thread's TLS array.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    let index = larp_loader::title_tls_index().unwrap_or(0) as usize;
    // SAFETY: the array has a slot for every TLS index of the process.
    unsafe { ((array + index * 8) as *const usize).read() }
}

/// The camera of the frame the calling thread draws, from the title's
/// viewport record: the one `pass_postfx_chain_q` takes its upscaler's
/// planes and field of view from, picked as it picks it (by the thread's
/// flags). For frame generation (`larp_gpu::dlssfg`), which checks it
/// against the dispatch.
fn camera() -> Option<larp_hle::dlssfg::Camera> {
    let (v, base, tls_index) = VIEWPORTS.get()?;
    let array: usize;
    // SAFETY: reads the TEB's pointer to the calling thread's TLS array.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    if array == 0 {
        return None;
    }
    // SAFETY: the thread's TLS array and, if the thread has one, the
    // title's static block in it (the dispatch is recorded by a thread of
    // the title's); the title's globals in its mapped image, the index
    // bounded so that the record read is inside it.
    unsafe {
        let block = ((array + 8 * *tls_index as usize) as *const usize).read();
        if block == 0 {
            return None;
        }
        let flags = ((block + v.thread_flags) as *const u32).read_unaligned();
        let index = ((base + v.index[usize::from(flags & v.thread_mask != 0)]) as *const i32).read_volatile();
        if !(0..16).contains(&index) {
            return None;
        }
        let record = base + v.table + index as usize * v.record;
        let matrix = ((record + v.camera) as *const [[f32; 4]; 4]).read_volatile();
        let [near, far, fov_degrees, aspect] = ((record + v.perspective) as *const [f32; 4]).read_volatile();
        Some(larp_hle::dlssfg::Camera { matrix, near, far, fov_degrees, aspect })
    }
}

/// Gives frame generation the title's camera, if this build's viewport
/// records are known; false if not. Call before the title runs.
pub fn camera_source(blake3_hex: &str, base: usize) -> bool {
    let Some(viewports) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.viewports) else {
        return false;
    };
    let Some(tls_index) = larp_loader::title_tls_index() else {
        return false;
    };
    let _ = VIEWPORTS.set((viewports, base, tls_index));
    larp_hle::dlssfg::set_camera_source(camera);
    true
}

/// The FidelityFX object's render size as it was.
static FSR_RENDER_SIZE: AtomicUsize = AtomicUsize::new(0);

/// The frame reset's callback that sets the sizes, as it was.
static RESET_SIZES: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_reset_cb_output_render_size()`: what the settings ask
/// of the upscaler is taken (`larp_gpu::dlss` `resetting`), then the function
/// itself, which asks the upscaler's pick and render size, as does every
/// callback of the reset after it.
extern "system" fn reset_sizes() {
    larp_hle::dlss::resetting();
    // SAFETY: what the detour stored before this could be reached: the
    // function as it was, which takes nothing and returns nothing.
    let original: extern "system" fn() = unsafe { std::mem::transmute(RESET_SIZES.load(Ordering::Acquire)) };
    original()
}

/// In place of `frame_upscaler_fsr_render_size`: the function itself, then
/// a render size of ours over its results. On a device that is not a
/// Series S the function gives the output size, which no state of the
/// title renders at (its own upscaler renders at 0.6667 of the output on
/// both consoles, its Series S branch here too) and whose render targets
/// the title's write-combined heap has no room for.
/// The render size on the path DLSS or FSR answers is the part of the output size
/// the settings ask for, on the title's grid (`larp_gpu::dlss`
/// `render_size`); the title's own on its consoles is 0.6667, DLSS Quality.
extern "system" fn fsr_render_size(fsr: usize, width: *mut i32, height: *mut i32, out_width: i32, out_height: i32) -> i32 {
    type Original = extern "system" fn(usize, *mut i32, *mut i32, i32, i32) -> i32;
    // SAFETY: what the detour stored before this could be reached: the
    // function as it was.
    let original: Original = unsafe { std::mem::transmute(FSR_RENDER_SIZE.load(Ordering::Acquire)) };
    original(fsr, width, height, out_width, out_height);
    let (w, h) = larp_hle::dlss::render_size(out_width, out_height);
    // SAFETY: the two results the title's function has just written.
    unsafe {
        width.write(w);
        height.write(h);
    }
    h
}

/// Detours the title's upscaler pick in the image at `base` so that the
/// FidelityFX path is taken (`upscaler`), and that path's render size;
/// false if not placed, which leaves the pick as it was. Call before the
/// title runs.
pub fn upscaler_mode(base: usize, mode: &larp_game::hooks::UpscalerMode) -> bool {
    UPSCALER_CAPS.store(base + mode.caps, Ordering::Relaxed);
    // The render size first: the path is not taken without it.
    let f = &mode.render_size;
    let entry = fsr_render_size as *const () as usize;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, entry, &FSR_RENDER_SIZE) } {
        Ok(()) => tracing::debug!(
            "hook: frame_upscaler_fsr_render_size at title+{:#x} (upscaler): the settings' part of the output size",
            f.rva
        ),
        Err(e) => {
            larp_core::outln!("dlss           not used: frame_upscaler_fsr_render_size at title+{:#x} not placed: {e}", f.rva);
            larp_hle::dlss::not_used("a hook of the title's upscaler was not placed");
            return false;
        }
    }
    let f = &mode.pick;
    let entry = upscaler_mode_picked as *const () as usize;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, entry, &PICK_MODE) } {
        Ok(()) => {
            tracing::debug!(
                "hook: frame_upscaler_pick_mode at title+{:#x} (upscaler): the FidelityFX path, answered by DLSS or FSR",
                f.rva
            );
            // The frame reset last: a change of the settings while the
            // title runs needs it, the start does not.
            let f = &mode.reset_sizes;
            let entry = reset_sizes as *const () as usize;
            // SAFETY: as above.
            match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, entry, &RESET_SIZES) } {
                Ok(()) => {
                    larp_hle::dlss::reset_hooked(base + mode.reset_request);
                    tracing::debug!(
                        "hook: frame_reset_cb_output_render_size at title+{:#x} (upscaler): the settings' \
                         upscaler and render size taken at the title's frame reset",
                        f.rva
                    );
                }
                Err(e) => tracing::warn!(
                    "upscaler: frame_reset_cb_output_render_size at title+{:#x} not placed: {e}; a change of upscaler \
                     or its render size waits for the next start",
                    f.rva
                ),
            }
            true
        }
        Err(e) => {
            larp_core::outln!("dlss           not used: frame_upscaler_pick_mode at title+{:#x} not placed: {e}", f.rva);
            larp_hle::dlss::not_used("a hook of the title's upscaler was not placed");
            false
        }
    }
}

/// `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` as they were.
static BVH_ALLOC: AtomicUsize = AtomicUsize::new(0);
static BVH_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer's card address
/// (`larp_gpu::bvh::structure_block`), or what the function as it was makes, a block of the
/// write-combined heap.
extern "system" fn bvh_alloc(size: u64) -> u64 {
    larp_hle::bvh::structure_block(size, |size| {
        // SAFETY: the function as it was, which takes the size and returns the address.
        let original: extern "system" fn(u64) -> u64 =
            unsafe { std::mem::transmute(BVH_ALLOC.load(Ordering::Acquire)) };
        original(size)
    })
}

/// In place of `xmem_free_bvh(memory)`: the layer ends what it holds at the address
/// (`larp_gpu::bvh::structure_freed`), then the function as it was gives the memory back
/// unless it was a buffer of the layer's. The function returns nothing (it ends in jumps to
/// the two frees, or returns what a test left in `rax`; the callers read in the database call
/// it for nothing back), so 0 stands for it when it does not run.
extern "system" fn bvh_freed(memory: u64) -> u64 {
    if !larp_hle::bvh::structure_freed(memory) {
        return 0;
    }
    // SAFETY: the function as it was, which takes the address; its `rax` is passed back.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(BVH_FREE.load(Ordering::Acquire)) };
    original(memory)
}

/// Detours `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` in the image at `base`, both or
/// neither (both entries compared first), and gives `larp_gpu::bvh` the structure arena's
/// global and the allocation-failure counts. True when both are in place: only then may the
/// builder's imports be hooked (`run.rs` `bvh_builder`), so that the title's structure memory
/// is the layer's buffers exactly when the layer builds the title's structures. Until the
/// imports are hooked the detours run the functions as they were. Call before the title runs.
pub fn bvh_memory(blake3_hex: &str, base: usize) -> bool {
    let hooks = larp_game::hooks::hooks(blake3_hex);
    let (Some(alloc), Some(free), Some(arena)) =
        (hooks.and_then(|h| h.bvh_alloc), hooks.and_then(|h| h.bvh_free), hooks.and_then(|h| h.bvh_arena))
    else {
        tracing::warn!("hook: none for this build (xmem_alloc_wc_256_or_break, xmem_free_bvh, g_mem_bvh_arena_q)");
        return false;
    };
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = [("xmem_alloc_wc_256_or_break", alloc), ("xmem_free_bvh", free)]
        .into_iter()
        .find(|(_, f)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry);
    if let Some((name, f)) = differs {
        tracing::warn!("hook: {name} at title+{:#x} is not the code the table names", f.rva);
        return false;
    }
    larp_hle::bvh::arena_at(base + arena, hooks.and_then(|h| h.bvh_alloc_fail).map(|rva| base + rva));
    let placed = [
        ("xmem_alloc_wc_256_or_break", alloc, bvh_alloc as *const () as usize, &BVH_ALLOC),
        ("xmem_free_bvh", free, bvh_freed as *const () as usize, &BVH_FREE),
    ];
    for (name, f, hook, original) in placed {
        // SAFETY: the table is for this exact image (its hash), mapped at `base`, its entry
        // compared above, and no title code runs yet. A detour placed before the other fails
        // runs the function as it was until the imports are hooked, which they then are not.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (host ray tracing)", f.rva),
            Err(e) => {
                tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
                return false;
            }
        }
    }
    true
}

/// `desc_view_pool_free` as it was.
static VIEW_POOL_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `desc_view_pool_free(slot)`: the layer is told that the
/// slot is no texture's any more; the slot's record is made to read as no
/// view and the slot is held back from the title's pool until no list in
/// flight can name it, when the function as it was pushes it
/// (`larp_gpu::slotfree`); then the layer is told that the slot holds no
/// view (`larp_gpu::descriptor`). The function's `rax` was its
/// compare-and-exchange's leftover, which no caller reads:
/// `desc_view_free_slot` and `gbuf_release_parts` return nothing, and
/// `desc_view_free_slot_nocheck` leaves `rax` as it came when the view has
/// no slot.
extern "system" fn view_pool_freed(slot: u64) -> u64 {
    larp_hle::view_slot_freeing(slot);
    larp_hle::slotfree::defer(slot);
    larp_hle::view_slot_freed(slot);
    0
}

/// Detours `desc_view_pool_free` in the image at `base`, if it is a build
/// we have it for: a view slot the title frees is told to the layer, which
/// no device call does. Call before the title runs.
pub fn view_pool_free(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "a freed view slot is found by the sweep of the buffer views picked by index";
    let Some(f) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.view_pool_free) else {
        tracing::warn!("hook: none for this build (desc_view_pool_free): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, view_pool_freed as *const () as usize, &VIEW_POOL_FREE) } {
        Ok(()) => {
            larp_hle::slotfree::placed(VIEW_POOL_FREE.load(Ordering::Acquire));
            tracing::debug!("hook: desc_view_pool_free at title+{:#x} (freed view slots, held back from the pool)", f.rva);
        }
        Err(e) => tracing::warn!("hook: desc_view_pool_free at title+{:#x} not placed: {e}; {WITHOUT}", f.rva),
    }
}

/// In place of `tex_stream_band_from_thresholds(d2, thresholds, n, scale)`:
/// the title's band (`larp_game::hooks` `Hooks::stream_band` has its
/// rule), less the levels the texture detail asks for
/// (`larp_hle::cardmem::texture_drop`), at least 0.
///
/// The title asks for a texture's levels by band, one mip level a band, 3
/// the finest, from its distance against thresholds four times apart (two
/// times in distance). So every band less k is every streamed texture asked
/// for k levels coarser at every distance: the finest k levels of those
/// near the camera, and as far out as their bands reach. Scaling the
/// thresholds instead (the title's free-memory scale, the view's scale
/// terms) moves the bands outward but leaves the nearest textures whole, and
/// misses paths that build thresholds without that term or shrinks the
/// range of entities streamed at all. The title drops the
/// levels through its own jobs and sets its own views; a texture whose
/// class has fewer levels is capped by the title after this, as before.
///
/// geneva (1 Jan 2027): and nearer by `larp_hle::cardmem::texture_reach` (`stream_finer`).
extern "system" fn stream_band(d2: f32, thresholds: *const f32, n: u32, scale: f32) -> u32 {
    let x = d2 * scale * larp_hle::cardmem::texture_reach();
    // With none the title reads nothing (the pointer need not be one).
    let i = if n == 0 {
        0
    } else {
        // SAFETY: the title's `n` thresholds, as the function it replaces
        // reads them.
        let thresholds = unsafe { std::slice::from_raw_parts(thresholds, n as usize) };
        thresholds.iter().position(|&t| t > x).unwrap_or(n as usize)
    };
    let band = 3u32.saturating_sub(i as u32);
    band.saturating_sub(larp_hle::cardmem::texture_drop())
}

/// geneva (10 Dec 2026): the visible set's batch function as it was, the entry layout
/// (`larp_game::hooks::VisibleSet`), the types to drop (bit per type, `drop_entity_types`),
/// whether to count (`entity_census=1`), and the counts per type since the last line:
/// entries seen valid, dropped by us, and still valid after the title's own function.
static VIS_BATCH: AtomicUsize = AtomicUsize::new(0);
static VIS_LAYOUT: std::sync::OnceLock<larp_game::hooks::VisibleSet> = std::sync::OnceLock::new();
static VIS_DROP: AtomicU64 = AtomicU64::new(0);
static VIS_CENSUS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static VIS_SEEN: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static VIS_DROPPED: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static VIS_KEPT: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static VIS_CALLS: AtomicU64 = AtomicU64::new(0);
/// Seconds since [`vis_clock`]'s start at the last counts line.
static VIS_LOGGED: AtomicU64 = AtomicU64::new(0);
/// geneva (11 Dec 2026): `far_drop=<type>:<distance>[,...]` for types 3 (characters) and 4
/// (objects), since 12 Dec also 1 (buildings), 2 (vehicles), 12 (trees and scattered props) and 13
/// (grass), the render distance of the potato mode: per type the f32 bits of the distance past which a valid entry is dropped (0: none).
static VIS_FAR: [std::sync::atomic::AtomicU32; 16] = [const { std::sync::atomic::AtomicU32::new(0) }; 16];
/// Some type has a far distance.
static VIS_FAR_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Entries dropped by the far drop since the last line, per type.
static VIS_FAR_DROPPED: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
/// Counted entries' distance values (`+dist_at`) since the last line, characters then objects, in
/// buckets of powers of two: bucket 0 holds under 1, bucket i from 2^(i-1) up to 2^i, the last
/// everything from 2^(VIS_BUCKETS-2) up. The unit (metres or metres squared) is not known.
const VIS_BUCKETS: usize = 22;
static VIS_DIST: [[AtomicU64; VIS_BUCKETS]; 16] = [const { [const { AtomicU64::new(0) }; VIS_BUCKETS] }; 16];
/// The types [`far_distances`] takes.
const FAR_TYPES: [usize; 6] = [1, 2, 3, 4, 12, 13];

fn vis_bucket(d: f32) -> usize {
    if d.is_nan() || d < 1.0 {
        return 0;
    }
    ((d.log2().floor() as usize) + 1).min(VIS_BUCKETS - 1)
}

/// The per-type distances a `far_drop` value names (`3:40,4:120`): types 3 and 4 only, a
/// distance of 1 or more (in the unit of the entries' `+dist_at`); what is not one is said in the
/// log and left out.
fn far_distances(text: &str) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    for word in text.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty()) {
        let parsed = word.split_once(':').and_then(|(t, d)| Some((t.trim().parse::<usize>().ok()?, d.trim().parse::<f32>().ok()?)));
        match parsed {
            Some((t, d)) if FAR_TYPES.contains(&t) && d.is_finite() && d >= 1.0 => out.push((t, d)),
            _ => tracing::warn!(word, "far_drop: not <1, 2, 3, 4, 12 or 13>:<distance of 1 or more>, left out"),
        }
    }
    out
}

/// geneva (13 Dec 2026): a vehicle's class (`larp_hle::player::In`) in its object: aircraft have no range, a
/// mission has the player follow one far off.
const CLASS_AT: usize = 0xFA;
/// Aircraft past the vehicles' range and kept, since the last line.
static VIS_AIRCRAFT: AtomicU64 = AtomicU64::new(0);

/// geneva (24 Dec 2026): entries shown near the far edge of their type, by their object's address. One
/// of these stays until [`FAR_MARGIN`] times the distance: a thing at the edge went and came with every
/// small move of the camera. The address is only compared, never read; two sharing a slot, or an object
/// given the address of one gone, cost or gain the margin and nothing else.
static VIS_NEAR: [AtomicUsize; 1 << 14] = [const { AtomicUsize::new(0) }; 1 << 14];
const FAR_MARGIN: f32 = 1.1;

/// geneva (26 Dec 2026; since 28 Dec always, off with the test flag far_hard): a thing our far range dropped and lets in
/// again comes in over RISE_FRAMES frames, and one it drops goes over as many, by the entry's fade (the low byte beside the phase mask, which the title already turns into a
/// pattern of dots for its own fades and level-of-detail cross-fades), not whole in one frame. One word a slot, by the
/// hash of the object's address: the high half a check of it, bit 31 once it has begun to come in, the low 31 bits the
/// frame it began; bit 30 (and no bit 31): it goes, since that frame. Noted gone: only the check. Two objects in one slot
/// cost one of them its fade (it comes or goes whole, as before) and nothing else: each is begun from what is noted, and
/// ends by itself.
const RISE_FRAMES: u64 = 14;
const RISING: u64 = 1 << 31;
const GOING: u64 = 1 << 30;
static VIS_RISE: [AtomicU64; 1 << 14] = [const { AtomicU64::new(0) }; 1 << 14];

/// The fade byte (1 to 255) of a thing that began to come in `age` frames ago; none once it is whole.
fn rise_alpha(age: u64) -> Option<u8> {
    (age < RISE_FRAMES).then(|| ((age + 1) * 255 / (RISE_FRAMES + 1)) as u8)
}

/// What the entry of `object`, `by` away where its range is `range`, is held to in frame `now` (none: whole, or gone).
/// `gone`: our range drops it this frame; that is noted when it is near enough to be back soon (by 1.5 times the range),
/// and one that was `shown` until now (dropped just now, [`Past::Now`]) goes over a few frames: it has a fade then as well.
/// A kept one that was noted gone begins to rise.
fn rise(object: usize, by: f32, range: f32, gone: Past, now: u64) -> Option<u8> {
    let h = (object as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let (slot, check) = (&VIS_RISE[(h >> 50) as usize], (h >> 18 & 0xFFFF_FFFF) | 1);
    let frame = now & 0x3FFF_FFFF;
    let seen = slot.load(Ordering::Relaxed);
    let age = |since: u64| frame.wrapping_sub(since & 0x3FFF_FFFF) & 0x3FFF_FFFF;
    if gone != Past::No {
        let going = seen >> 32 == check && seen & (RISING | GOING) == GOING;
        // (One that had not come in wholly goes from where it was.)
        if gone == Past::Now && !going {
            let done = if seen >> 32 == check && seen & RISING != 0 { RISE_FRAMES.saturating_sub(age(seen).saturating_sub(1)) } else { 0 };
            slot.store(check << 32 | GOING | frame.wrapping_sub(done) & 0x3FFF_FFFF, Ordering::Relaxed);
            return RISE_FRAMES.checked_sub(done + 1).and_then(rise_alpha);
        }
        if going && let Some(left) = RISE_FRAMES.checked_sub(age(seen) + 1) {
            return rise_alpha(left);
        }
        // (Written only when it changes: every dropped thing near its range comes here every frame, from every scan worker.)
        if by <= range * 1.5 && seen != check << 32 {
            slot.store(check << 32, Ordering::Relaxed);
        }
        return None;
    }
    if seen >> 32 != check {
        return None;
    }
    if seen & RISING == 0 {
        // (Back before it was gone: it rises from where it is.)
        let left = if seen & GOING != 0 { (RISE_FRAMES + 1).saturating_sub(age(seen)).min(RISE_FRAMES - 1) } else { 0 };
        slot.store(check << 32 | RISING | frame.wrapping_sub(left) & 0x3FFF_FFFF, Ordering::Relaxed);
        return rise_alpha(left);
    }
    let alpha = rise_alpha(age(seen));
    if alpha.is_none() {
        let _ = slot.compare_exchange(seen, 0, Ordering::Relaxed, Ordering::Relaxed);
    }
    alpha
}

#[cfg(test)]
#[test]
fn a_thing_dropped_and_let_in_again_rises_over_fourteen_frames() {
    use Past::{Long, No, Now};
    let a = 0x7100_0000_0040usize;
    let whole_in = |steps: std::ops::RangeInclusive<u8>| steps.map(|n| Some(n * 17)).collect::<Vec<_>>();
    assert_eq!((0..14).map(rise_alpha).collect::<Vec<_>>(), whole_in(1..=14));
    assert_eq!((14..17).map(rise_alpha).collect::<Vec<_>>(), [None; 3]);
    assert_eq!(rise(a, 90.0, 100.0, No, 10), None, "never dropped: whole");
    assert_eq!(rise(a, 400.0, 100.0, Long, 11), None);
    assert_eq!(rise(a, 90.0, 100.0, No, 12), None, "dropped far off: not noted, whole");
    assert_eq!(rise(a, 120.0, 100.0, Long, 20), None, "dropped near: noted");
    assert_eq!(rise(a, 95.0, 100.0, No, 21), Some(17), "back: begins to rise");
    assert_eq!(rise(a, 95.0, 100.0, No, 21), Some(17), "the same frame again: the same");
    assert_eq!(rise(a, 95.0, 100.0, No, 23), Some(51));
    assert_eq!(rise(a, 95.0, 100.0, No, 34), Some(238));
    assert_eq!(rise(a, 95.0, 100.0, No, 35), None, "whole");
    assert_eq!(rise(a, 95.0, 100.0, No, 36), None, "and stays so");
    // It goes as it came, and is gone.
    let at = |by: f32, gone: Past, now: std::ops::RangeInclusive<u64>| now.map(|n| rise(a, by, 100.0, if gone == Now && n > 40 { Long } else { gone }, n)).collect::<Vec<_>>();
    assert_eq!(at(115.0, Now, 40..=53), whole_in(1..=14).into_iter().rev().collect::<Vec<_>>());
    assert_eq!(at(115.0, Long, 54..=55), [None; 2]);
    assert_eq!(rise(a, 99.0, 100.0, No, 60), Some(17), "dropped and let in again: it rises again");
    // Turned back half way, it goes on from where it is, both ways.
    assert_eq!(rise(a, 99.0, 100.0, No, 62), Some(51));
    assert_eq!(rise(a, 115.0, 100.0, Now, 63), Some(34));
    assert_eq!(rise(a, 115.0, 100.0, Long, 64), Some(17));
    assert_eq!(rise(a, 99.0, 100.0, No, 65), Some(34));
    assert_eq!(rise(a, 99.0, 100.0, No, 67), Some(68));
    // The counter's wrap does not hold a thing at its first step.
    let b = 0x7100_0000_0080usize;
    let top = 0x7FFF_FFFF_u64;
    rise(b, 120.0, 100.0, Long, top - 1);
    assert_eq!(rise(b, 95.0, 100.0, No, top), Some(17));
    assert_eq!(rise(b, 95.0, 100.0, No, top + 3), Some(68));
}

/// What [`past_far`] says of a thing: within its range; past it since just now, and shown until then; past it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Past {
    No,
    Now,
    Long,
}

/// Whether the entry of `object` at `d` is past what is shown of a type whose far distance is `edge`
/// (under 1: none). Without `margin`, at the distance itself.
fn past_far(object: usize, d: f32, edge: f32, margin: bool) -> Past {
    if !(edge >= 1.0 && d >= 1.0) {
        return Past::No;
    }
    if !margin || object == 0 {
        return if d > edge { Past::Long } else { Past::No };
    }
    let slot = &VIS_NEAR[((object as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 50) as usize];
    let shown = slot.load(Ordering::Relaxed) == object;
    if d <= edge {
        // (Only those near the edge are noted; written when it changes, as every scan worker reads the table.)
        if !shown && d > edge * 0.8 {
            slot.store(object, Ordering::Relaxed);
        }
        Past::No
    } else if shown && d <= edge * FAR_MARGIN {
        Past::No
    } else if shown {
        slot.store(0, Ordering::Relaxed);
        Past::Now
    } else {
        Past::Long
    }
}

#[cfg(test)]
#[test]
fn a_thing_shown_stays_a_margin_past_its_distance() {
    let a = 0x7000_0000_1230usize;
    assert_eq!(past_far(a, 75.0, 70.0, true), Past::Long, "coming: not before its distance");
    assert_eq!(past_far(a, 69.0, 70.0, true), Past::No);
    assert_eq!(past_far(a, 75.0, 70.0, true), Past::No, "going: it stays");
    assert_eq!(past_far(a, 75.0, 70.0, false), Past::Long);
    assert_eq!(past_far(a, 78.0, 70.0, true), Past::Now);
    assert_eq!(past_far(a, 75.0, 70.0, true), Past::Long, "gone, it comes back at the distance only");
    assert_eq!(past_far(a, 900.0, 0.0, true), Past::No, "no distance for the type");
}

/// geneva (25 Dec 2026): `far_plants = <near>,<tall>,<far>`. A group of plants (type 12: trees, bushes, small things
/// set about) or of grass (13) is one entry, and its distance (`+dist_at`) is that of its middle. A group of trees
/// is a hundred metres wide and more: with a range by that distance the trees beside the road were gone until a
/// car hit one, which makes it an object of its own. So a group past its range is measured by its box: it stays
/// while its nearest edge is within `near`, and one that stands `tall` or higher, trees, while that is within
/// `far` (0: as far as the title shows it).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Plants {
    near: f32,
    tall: f32,
    far: f32,
}

impl Plants {
    fn asked(text: &str) -> Option<Plants> {
        let n: Vec<f32> = text.split(',').filter_map(|n| n.trim().parse().ok()).collect();
        let &[near, tall, far] = n.as_slice() else { return None };
        Some(Plants { near, tall, far })
    }

    /// The distance to go by and its range, for a group whose middle is at `d` where the range of its kind is
    /// `edge`, whose box begins `away` from the camera and is `height` high.
    fn measure(&self, d: f32, edge: f32, away: f32, height: f32) -> (f32, f32) {
        if height >= self.tall {
            return if self.far == 0.0 { (0.0, edge) } else { (away, self.far) };
        }
        // (In the measure of the range by the middle, for the margin of what is shown already.)
        (if self.near >= 1.0 { d.min(away * edge / self.near) } else { d }, edge)
    }
}

/// Groups measured since the last line: low ones that stay for their edge, tall ones that stay, tall ones and low
/// ones dropped, and those without a box.
static VIS_PLANTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Where the image is mapped, once the hook is placed.
static VIS_BASE: AtomicUsize = AtomicUsize::new(0);

/// geneva (26 Dec 2026): `far_view = <built>,<trees>,<low>[,<grass>[,<forests>]]`, each `<least>:<most>`: what lies past its range stays all the
/// same while its box covers that many square pixels of the picture that is drawn: `least` where the card has time to
/// spare, `most` where it has none (`larp_hle::far_room`). `built`: buildings and all that stands for whole blocks, towns
/// and pieces of land far off (type 1); `trees` and `low`: groups of plants, by [`Plants::tall`]. A range alone drops a
/// town a mile off as it drops a crate: from a high place there was nothing below. Objects (type 4), of which the title
/// has only large ones so far off, go by the size of buildings.
///
/// (28 Dec 2026) `grass` and `forests` are the two things the title has in lists of grass (type 13): grass, a few hundred
/// metres out, and past [`FarView::FORESTS`] its far woods, a thousand lists a frame out to 8 km, which the range of grass
/// dropped to the last one: the land was bare from a high place. Left out they are as `low` and as `trees`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FarView([(f32, f32); 5]);

/// What a thing past its range is measured as: its place in [`FarView`].
const BUILT: usize = 0;
const TREES: usize = 1;
const LOW: usize = 2;
const GRASS: usize = 3;
const FORESTS: usize = 4;

impl FarView {
    /// A list of grass whose middle is further off is one of the title's far woods.
    const FORESTS: f32 = 600.0;
    /// Something of type 1 without a box stays up to so many times its range.
    const NO_BOX: f32 = 4.0;

    fn asked(text: &str) -> Option<FarView> {
        let pair = |s: &str| s.split_once(':').and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)));
        let all: Vec<(f32, f32)> = text.split(',').filter_map(pair).collect();
        let &[built, trees, low, ref more @ ..] = all.as_slice() else { return None };
        (more.len() <= 2).then(|| FarView([built, trees, low, more.first().copied().unwrap_or(low), more.get(1).copied().unwrap_or(trees)]))
    }

    /// The least size of each that stays, with `room` (0 to 1) for more.
    fn least(&self, room: f32) -> [f32; 5] {
        self.0.map(|(least, most)| most * (least / most).powf(room))
    }
}

/// The square pixels (of a picture 544 high) a square metre covers a metre off, at the title's usual angle of view.
const PIXELS: f32 = 340_000.0;

/// What was past its range since the last line, by size (under 1, 4, 16, 64, 256, 1024, 4096 square pixels, and more):
/// what [`FarView`] tells apart; and what stayed of each, buildings by their level of detail, and without a box.
static VIS_SIZES: [[AtomicU64; 8]; 5] = [const { [const { AtomicU64::new(0) }; 8] }; 5];
static VIS_VIEW: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static VIS_LEVELS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
/// Groups of plants left out for the haze alone, since the last line.
static VIS_HAZED: AtomicU64 = AtomicU64::new(0);

fn size_class(size: f32) -> usize {
    if size.is_nan() || size < 1.0 { 0 } else { (size.log2() as usize / 2 + 1).min(7) }
}

/// What an entity's box says: how far from the camera it begins, how high it is, and how many square pixels it covers;
/// how far off its middle is, and how high above the camera.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Seen {
    away: f32,
    height: f32,
    size: f32,
    middle: f32,
    above: f32,
}

impl Seen {
    /// geneva (28 Dec 2026): that size, by what the title's haze lets through of the thing (`larp_hle::haze`): one at half
    /// its contrast is as hard to make out as one a quarter as large. No more than fifteen sixteenths of it: what is four
    /// times as wide as it must be stays in any haze.
    fn through(&self, haze: Option<larp_hle::haze::Haze>, camera: f32) -> f32 {
        self.size * haze.map_or(1.0, |h| h.through(camera, camera + self.above, self.middle).powi(2).max(1.0 / 16.0))
    }
}

/// The box of the entity at `object` in the world, by the title's own function for it: its least and its greatest corner;
/// `None`: one with one of `marks`, which the title does not ask, or an answer that is no box.
///
/// # Safety
/// `object` is an entity of an entry the title's batch function is about to look at or has just looked at, on the thread
/// that does.
unsafe fn world_box(l: &larp_game::hooks::VisibleSet, object: usize, marks: &[(usize, u8)]) -> Option<[[f32; 3]; 2]> {
    #[repr(align(16))]
    struct Corners([[f32; 4]; 2]);
    let mut corners = Corners([[0.0; 4]; 2]);
    // SAFETY: the entity's own marks and table, read as the title's function reads them, and the function it
    // calls on the same thread with the same arguments.
    unsafe {
        if marks.iter().any(|&(at, bit)| ((object + at) as *const u8).read() & bit != 0)
            || ((object + l.model_at) as *const usize).read() == 0
        {
            return None;
        }
        let table = (object as *const usize).read();
        let ask = ((table + l.box_at) as *const usize).read();
        let ask: extern "system" fn(usize, *mut Corners) -> usize = std::mem::transmute(ask);
        ask(object, &mut corners);
    }
    let corners = corners.0.map(|c| [c[0], c[1], c[2]]);
    (0..3).all(|i| corners[0][i] <= corners[1][i] && (corners[1][i] - corners[0][i]).is_finite()).then_some(corners)
}

/// geneva (27 Dec 2026): what the title makes the box of the entity at `object` in the world of ([`world_box`]): its box in
/// its own measure, by the title's function for that, and the rows of its matrix. `None`: its table has no such function.
///
/// # Safety
/// As [`world_box`], which has just answered for this entity.
unsafe fn own_box(l: &larp_game::hooks::VisibleSet, object: usize) -> Option<([[f32; 3]; 2], [[f32; 3]; 3])> {
    #[repr(align(16))]
    struct Corners([[f32; 4]; 2]);
    let mut corners = Corners([[0.0; 4]; 2]);
    // SAFETY: the entity's own table and matrix, read as the title's box function reads them, and the function it calls
    // first, on the same thread with the same arguments.
    let rows = unsafe {
        let table = (object as *const usize).read();
        let ask = ((table + l.own_box_at) as *const usize).read();
        if ask == 0 {
            return None;
        }
        let ask: extern "system" fn(usize, *mut Corners) -> usize = std::mem::transmute(ask);
        ask(object, &mut corners);
        ((object + l.matrix_at) as *const [[f32; 4]; 3]).read_unaligned()
    };
    let three = |v: [f32; 4]| [v[0], v[1], v[2]];
    Some((corners.0.map(three), rows.map(three)))
}

#[cfg(test)]
#[test]
fn a_sign_askew_over_the_road_is_told_as_it_stands() {
    #[repr(C)]
    struct Thing {
        table: *const usize,
        rest: [u8; 0x38],
        matrix: [[f32; 4]; 4],
        own: [[f32; 4]; 2],
    }
    extern "system" fn own(thing: *const Thing, out: *mut [[f32; 4]; 2]) -> usize {
        // SAFETY: the test's own.
        unsafe { *out = (*thing).own };
        out as usize
    }
    let l = larp_game::hooks::VISIBLE_SET;
    let bare = [0usize; 72];
    let mut table = [0usize; 72];
    table[l.own_box_at / 8] = own as *const () as usize;
    let (s, c) = 0.8f32.sin_cos();
    let sign = |table: &[usize; 72]| Thing {
        table: table.as_ptr(),
        rest: [0; 0x38],
        matrix: [[c, s, 0.0, 9.0], [-s, c, 0.0, 9.0], [0.0, 0.0, 1.0, 9.0], [90.0, 80.0, 7.0, 9.0]],
        own: [[-12.0, -0.6, 0.0, 9.0], [12.0, 0.6, 5.0, 9.0]],
    };
    // SAFETY: a made-up thing with its table, its matrix and its box where the layout has them.
    let ask = |t: &Thing| unsafe { own_box(&l, std::ptr::from_ref(t) as usize) };
    let told = ([[-12.0, -0.6, 0.0], [12.0, 0.6, 5.0]], [[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]]);
    assert_eq!(ask(&sign(&table)), Some(told));
    assert_eq!(ask(&sign(&bare)), None, "its table has no such function");
}

/// [`Seen`] of the entity at `object`, whose entry has it `d` off, from `camera` ([`world_box`]).
///
/// # Safety
/// As [`world_box`].
unsafe fn plants_box(l: &larp_game::hooks::VisibleSet, object: usize, d: f32, camera: [f32; 3], marks: &[(usize, u8)]) -> Option<Seen> {
    // SAFETY: as the caller has it.
    let [least, most] = unsafe { world_box(l, object, marks) }?;
    let (mut away, mut middle) = (0.0, 0.0);
    let above = (least[2] + most[2]) * 0.5 - camera[2];
    let (mut side, mut toward) = ([0.0f32; 3], [0.0f32; 3]);
    for i in 0..3 {
        let gap = (least[i] - camera[i]).max(camera[i] - most[i]).max(0.0);
        away += gap * gap;
        side[i] = most[i] - least[i];
        toward[i] = ((least[i] + most[i]) * 0.5 - camera[i]).abs();
        middle += toward[i] * toward[i];
    }
    // (Each pair of its faces by how much it looks to the camera: from above a wide flat piece of land is large, from
    // the ground it is a line.)
    let middle = middle.sqrt().max(1.0);
    let faces = (toward[0] * side[1] * side[2] + toward[1] * side[0] * side[2] + toward[2] * side[0] * side[1]) / middle;
    // (The entry's distance is the shorter one where the title has it so, looking through a lens.)
    let by = if d >= 1.0 { middle.min(d) } else { middle };
    Some(Seen { away: away.sqrt(), height: side[2], size: faces / (by * by) * PIXELS, middle, above })
}

#[cfg(test)]
#[test]
fn trees_beside_the_road_stay_and_far_bushes_go() {
    #[repr(C)]
    struct Thing {
        table: *const usize,
        rest: [u8; 0xC0],
        corners: [[f32; 4]; 2],
    }
    extern "system" fn corners(thing: *const Thing, out: *mut [[f32; 4]; 2]) -> usize {
        // SAFETY: the test's own.
        unsafe { *out = (*thing).corners };
        out as usize
    }
    let l = larp_game::hooks::VISIBLE_SET;
    let mut table = [0usize; 72];
    table[l.box_at / 8] = corners as *const () as usize;
    let mut rest = [0; 0xC0];
    rest[l.model_at - 8] = 1;
    let thing = |least: [f32; 3], most: [f32; 3]| Thing {
        table: table.as_ptr(),
        rest,
        corners: [[least[0], least[1], least[2], 0.0], [most[0], most[1], most[2], 0.0]],
    };
    let see = |t: &Thing| unsafe { plants_box(&l, std::ptr::from_ref(t) as usize, 1e6, [10.0, 0.0, 1.0], &l.no_box) };
    let ask = |t: &Thing| see(t).map(|s| (s.away, s.height));
    // A group of trees 200 m wide that begins 5 m from the camera; one of bushes 40 m off.
    let trees = thing([15.0, -100.0, 0.0], [215.0, 100.0, 12.0]);
    let bushes = thing([50.0, 0.0, 0.0], [90.0, 40.0, 1.5]);
    assert_eq!(ask(&trees), Some((5.0, 12.0)));
    assert_eq!(ask(&bushes), Some((40.0, 1.5)));
    let mut marked = thing([15.0, -100.0, 0.0], [215.0, 100.0, 12.0]);
    marked.rest[l.no_box[0].0 - 8] = l.no_box[0].1;
    assert_eq!(ask(&marked), None);
    assert_eq!(ask(&thing([5.0; 3], [1.0; 3])), None, "no box");
    let mut bare = thing([15.0, -100.0, 0.0], [215.0, 100.0, 12.0]);
    bare.rest[l.model_at - 8] = 0;
    assert_eq!(ask(&bare), None, "no model");
    // A house 10 m wide and 6 high, 1 km off, seen from the front: 60 square metres.
    let house = see(&thing([1010.0, -5.0, -2.0], [1010.0, 5.0, 4.0])).unwrap();
    assert!((house.size - 60.0 * PIXELS / 1e6).abs() < 0.1, "{house:?}");
    // A piece of land 200 m wide and flat: a line from the ground, large from 1 km above.
    let land = thing([1010.0, -100.0, 0.0], [1210.0, 100.0, 2.0]);
    assert!(see(&land).unwrap().size < 130.0);
    let above = unsafe { plants_box(&l, std::ptr::from_ref(&land) as usize, 1e6, [10.0, 0.0, 1000.0], &[]) }.unwrap();
    assert!(above.size > 4_000.0, "{above:?}");
    // Through a lens the entry's distance is the shorter one.
    let near = unsafe { plants_box(&l, std::ptr::from_ref(&land) as usize, 110.0, [10.0, 0.0, 1.0], &[]) }.unwrap();
    assert!((near.size / see(&land).unwrap().size - 100.0).abs() < 1.0);
    // The haze goes by where its middle is, through a lens as well.
    assert_eq!([near.middle, near.above], [1100.0, 0.0]);
    assert_eq!([(above.middle - 1485.93).abs() < 0.1, above.above == -999.0], [true; 2], "{above:?}");
    assert_eq!(near.through(None, 1.0), near.size);
    let v = FarView::asked("4:64, 300:8000,1500:6000").unwrap();
    assert_eq!(v.least(1.0), [4.0, 300.0, 1500.0, 1500.0, 300.0]);
    assert_eq!(v.least(0.0), [64.0, 8000.0, 6000.0, 6000.0, 8000.0]);
    assert!((v.least(0.5)[0] - 16.0).abs() < 1e-3);
    assert_eq!(FarView::asked("4:64,300:8000"), None);
    assert_eq!(FarView::asked("4:64,300:8000,1:2,1:2,1:2,1:2"), None);
    assert_eq!(FarView::asked("4:64,300:8000,1:2,5:6,7:8").unwrap().least(0.0), [64.0, 8000.0, 2.0, 6.0, 8.0]);
    assert_eq!([0.5, 1.0, 3.9, 4.0, 1023.0, 1024.0, 4096.0, 1e9, f32::NAN].map(size_class), [0, 1, 1, 2, 5, 6, 7, 7, 0]);
    let p = Plants::asked("30, 3,200").unwrap();
    let gone = |(d, edge): (f32, f32)| past_far(0, d, edge, false) != Past::No;
    assert!(!gone(p.measure(105.0, 70.0, 5.0, 12.0)), "the trees beside the road");
    assert!(!gone(p.measure(290.0, 70.0, 190.0, 12.0)));
    assert!(gone(p.measure(310.0, 70.0, 210.0, 12.0)));
    assert!(!gone(Plants { far: 0.0, ..p }.measure(900.0, 70.0, 800.0, 12.0)));
    assert!(gone(p.measure(75.0, 70.0, 40.0, 1.5)), "the bushes");
    assert!(!gone(p.measure(75.0, 70.0, 29.0, 1.5)), "their edge is near");
    assert!(!gone(p.measure(69.0, 70.0, 45.0, 1.5)), "as before within the range");
    assert_eq!(Plants::asked("1,2"), None);
}

/// What [`leave_hidden`] did since the last line: things asked for and left out, by type; the answers
/// (`larp_hle::cover::Answer`); and things that came back into view.
static HIDDEN_ASKED: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static HIDDEN_OUT: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static HIDDEN_ANSWERS: [AtomicU64; larp_hle::cover::ANSWERS] = [const { AtomicU64::new(0) }; larp_hle::cover::ANSWERS];
static HIDDEN_BACK: AtomicU64 = AtomicU64::new(0);

/// The bit, in the mask of an entry, of the view that draws what the camera sees, and the camera's record, in the frame
/// whose things are looked through now; `None`: there is no such view.
///
/// # Safety
/// `base` is where an image of the layout `l` is mapped, once the title's phases are made; on a thread of its scan.
unsafe fn scene_view(l: &larp_game::hooks::VisibleSet, base: usize) -> Option<(u64, larp_hle::cover::Camera)> {
    use larp_hle::cover::Camera;
    let v = &l.views;
    // SAFETY: globals of the mapped image and the phases they name, read as the title's own list maker reads them.
    unsafe {
        let number = |at: usize| (at as *const i32).read_volatile();
        let turn = usize::try_from(number(base + l.camera_turn)).ok().filter(|&t| t < 2)?;
        for i in 0..number(base + v.table + v.count_at).clamp(0, 56) as usize {
            let Some(place) = usize::try_from(number(base + v.table + v.places_at + i * 4)).ok().filter(|&p| p < 56) else { continue };
            let phase = ((base + v.places + turn * v.turn_size + place * v.place_size + v.phase_at) as *const usize).read_volatile();
            if phase == 0 || phase % 8 != 0 || number(phase + v.number_at) != v.scene {
                continue;
            }
            let bit = ((base + v.table + v.bits_at + i * 8) as *const u64).read_volatile();
            let camera = Camera::of(&((base + l.cameras + turn * l.camera_size) as *const [u8; Camera::RECORD]).read_volatile())?;
            return (bit != 0 && bit >> 56 == 0).then_some((bit << 8, camera));
        }
    }
    None
}

/// geneva (28 Dec 2026): the bits, in the mask of an entry, of those of the frame's views whose number is one of `numbers`, and
/// the numbers of all of them by their bit (0: no such view).
///
/// # Safety
/// As [`scene_view`].
unsafe fn view_bits(l: &larp_game::hooks::VisibleSet, base: usize, numbers: &[i32]) -> (u64, [i32; 56]) {
    let v = &l.views;
    let (mut bits, mut names) = (0, [0; 56]);
    // SAFETY: as in `scene_view`.
    unsafe {
        let number = |at: usize| (at as *const i32).read_volatile();
        let Some(turn) = usize::try_from(number(base + l.camera_turn)).ok().filter(|&t| t < 2) else { return (0, names) };
        for i in 0..number(base + v.table + v.count_at).clamp(0, 56) as usize {
            let Some(place) = usize::try_from(number(base + v.table + v.places_at + i * 4)).ok().filter(|&p| p < 56) else { continue };
            let phase = ((base + v.places + turn * v.turn_size + place * v.place_size + v.phase_at) as *const usize).read_volatile();
            let bit = ((base + v.table + v.bits_at + i * 8) as *const u64).read_volatile();
            if phase == 0 || phase % 8 != 0 || bit == 0 || bit >> 56 != 0 {
                continue;
            }
            let n = number(phase + v.number_at);
            names[bit.trailing_zeros() as usize] = n;
            if numbers.contains(&n) {
                bits |= bit << 8;
            }
        }
    }
    (bits, names)
}

/// `far_whole`: things of a batch that stay past their range for their size and are too small to be worth a shadow, a place
/// in the reflection map and in the light's own view.
struct Alone {
    /// Each one's place in the batch, and its object.
    all: [(u32, usize); 256],
    some: usize,
}

impl Alone {
    fn note(&mut self, i: usize, object: usize) {
        // (A batch with more of them than that keeps the rest whole.)
        if let Some(one) = self.all.get_mut(self.some) {
            *one = (i as u32, object);
            self.some += 1;
        }
    }

    /// Takes the views `bits` from them, behind the title's own look at the batch, as [`leave_hidden`] does with the scene's.
    /// How many lost one, and how many stand in each view after it, by its bit.
    ///
    /// # Safety
    /// `entries` is the batch they were noted from, still this thread's.
    unsafe fn leave(&self, l: &larp_game::hooks::VisibleSet, entries: usize, bits: u64, views: &mut [u32; 56]) -> u32 {
        let mut lost = 0;
        for &(i, object) in &self.all[..self.some] {
            let e = entries + i as usize * l.entry_size;
            // SAFETY: an entry of the batch.
            unsafe {
                // (The title looks at a batch in place; an entry that is another's now is let be.)
                if (e as *const usize).read_unaligned() != object || ((e + l.valid_at) as *const u8).read() & 1 == 0 {
                    continue;
                }
                let mask = (e + l.mask_at) as *mut u64;
                let was = mask.read_unaligned();
                if was & bits != 0 {
                    mask.write_unaligned(was & !bits);
                    lost += 1;
                }
                let mut left = (was & !bits) >> 8;
                while left != 0 {
                    views[left.trailing_zeros() as usize] += 1;
                    left &= left - 1;
                }
            }
        }
        lost
    }
}

/// What [`Alone`] did since the last line: things that lost a view, and those in each view after it, by its bit.
static ALONE_LOST: AtomicU64 = AtomicU64::new(0);
static ALONE_VIEWS: [AtomicU64; 56] = [const { AtomicU64::new(0) }; 56];

/// Takes what stands hidden behind other things (`larp_hle::cover`) out of the view of the scene, and out of that alone:
/// shadows, reflections and light keep it. Behind the title's own look at the batch, so its marks of what is in view,
/// which the rest of the title goes by, are made as before; a thing with fewer views is what it makes itself of one its
/// own hiding shapes cover. `scan`: what hides things from a camera (`larp_hle::cover::scan`).
fn leave_hidden(
    l: &larp_game::hooks::VisibleSet,
    base: usize,
    entries: usize,
    count: u32,
    scan: impl Fn(&larp_hle::cover::Camera) -> Option<std::sync::Arc<larp_hle::cover::Map>>,
) {
    use larp_hle::cover::{Answer, Mover, Verdict, moving, verdict};
    // SAFETY: the image is mapped at `base` and the title's phases are made (its session has started).
    let Some((bit, camera)) = (base != 0).then(|| unsafe { scene_view(l, base) }).flatten() else { return };
    // (Asked for with the first thing: what moves is noted with the scan that is under way.)
    let mut map = None;
    let mut movers = [Mover::default(); 32];
    let mut some = 0;
    let (mut asked, mut out, mut back) = ([0u32; 16], [0u32; 16], 0u64);
    let mut answers = [0u32; larp_hle::cover::ANSWERS];
    for i in 0..count as usize {
        let e = entries + i * l.entry_size;
        // SAFETY: the batch's entries, which are this thread's until the hook returns.
        unsafe {
            let mask = (e + l.mask_at) as *mut u64;
            let was = mask.read_unaligned();
            if ((e + l.valid_at) as *const u8).read() & 1 == 0 || was & bit == 0 {
                continue;
            }
            let k = (((e + l.kind_at) as *const u64).read_unaligned() >> l.kind_shift) as usize & 0xF;
            // (What moves has doors and limbs that reach out of its box.)
            let margin = match k {
                1 | 12 | 13 => 0.0,
                4 => 0.1,
                2 | 3 => 0.5,
                _ => continue,
            };
            let object = (e as *const usize).read_unaligned();
            if object == 0 {
                continue;
            }
            let Some(around) = world_box(l, object, if k >= 12 { &l.no_box } else { &l.no_box[1..] }) else { continue };
            let b = [around[0].map(|v| v - margin), around[1].map(|v| v + margin)];
            let map = map.get_or_insert_with(|| scan(&camera));
            if margin > 0.0 {
                movers[some] = Mover::new(&around, margin, own_box(l, object));
                some += 1;
                if some == movers.len() {
                    moving(&camera, &movers);
                    some = 0;
                }
            }
            let d = ((e + l.dist_at) as *const f32).read_unaligned();
            // (Under 1: what the title forces in, the player among it. And nothing at arm's length.)
            let Some(map) = map.as_ref().filter(|_| d >= 3.0) else { continue };
            asked[k] += 1;
            let answer = map.hides(&b);
            answers[answer as usize] += 1;
            match verdict(object, answer == Answer::Hidden, map.scan) {
                Verdict::LeftOut => {
                    mask.write_unaligned(was & !bit);
                    out[k] += 1;
                }
                Verdict::Back => back += 1,
                Verdict::Shown => {}
            }
        }
    }
    moving(&camera, &movers[..some]);
    let add = |all: &[AtomicU64], some: &[u32]| {
        for (all, &n) in all.iter().zip(some).filter(|(_, n)| **n != 0) {
            all.fetch_add(u64::from(n), Ordering::Relaxed);
        }
    };
    add(&HIDDEN_ASKED, &asked);
    add(&HIDDEN_OUT, &out);
    add(&HIDDEN_ANSWERS, &answers);
    if back != 0 {
        HIDDEN_BACK.fetch_add(back, Ordering::Relaxed);
    }
}

/// A made-up image with its table of views and a camera, a wall before it, and a batch: the house behind the wall loses the
/// scene's bit with the fifth scan and nothing else; all else stays as it is.
#[cfg(test)]
#[test]
fn a_house_behind_a_wall_leaves_the_scene_s_view_alone() {
    use larp_hle::cover::{Camera, Map};
    #[repr(C)]
    struct Thing {
        table: *const usize,
        rest: [u8; 0xC0],
        corners: [[f32; 4]; 2],
    }
    extern "system" fn corners(thing: *const Thing, out: *mut [[f32; 4]; 2]) -> usize {
        // SAFETY: the test's own.
        unsafe { *out = (*thing).corners };
        out as usize
    }
    let views = larp_game::hooks::Views { table: 0x100, places: 0x800, ..larp_game::hooks::VISIBLE_SET.views };
    let l = larp_game::hooks::VisibleSet { camera_turn: 0, cameras: 0x2000, views, ..larp_game::hooks::VISIBLE_SET };
    // Three views: shadows at place 16, the scene at place 29, reflections at place 19.
    let phases: Vec<[i32; 4]> = [22, 35, 18].iter().map(|&n| [0, 0, n, 0]).collect();
    let mut image = vec![0u64; 0x3000 / 8];
    let base = image.as_mut_ptr() as usize;
    let camera = Camera {
        right: [1.0, 0.0, 0.0],
        up: [0.0, 0.0, 1.0],
        back: [0.0, -1.0, 0.0],
        place: [0.0, 0.0, 2.0],
        scale: [1.3, 2.3],
        shift: [0.0; 2],
        planes: [0.05, 10_000.0],
        size: [960.0, 544.0],
    };
    // SAFETY: inside the made-up image.
    unsafe {
        let put = |at: usize, v: u64, bytes: usize| std::ptr::copy_nonoverlapping((&raw const v).cast::<u8>(), (base + at) as *mut u8, bytes);
        put(0, 1, 4);
        put(0x104, 3, 4);
        for (i, place) in [16u64, 29, 19].into_iter().enumerate() {
            put(0x108 + i * 8, 1 << place, 8);
            put(0x100 + 0x1D0 + i * 4, place, 4);
            put(0x800 + 0x548 + place as usize * 24 + 0x10, phases[i].as_ptr() as u64, 8);
        }
        let floats = |at: usize, v: &[f32]| v.iter().enumerate().for_each(|(i, v)| put(0x2000 + 0x730 + at + i * 4, u64::from(v.to_bits()), 4));
        floats(0x80, &[camera.scale[0]]);
        floats(0x94, &[camera.scale[1]]);
        floats(0xC0, &camera.right);
        floats(0xD0, &camera.up);
        floats(0xE0, &camera.back);
        floats(0xF0, &camera.place);
        floats(0x6D0, &camera.planes);
        floats(0x720, &camera.size);
        assert_eq!(scene_view(&l, base), Some((1 << 37, camera)));
        let (bits, names) = view_bits(&l, base, &l.views.aside);
        assert_eq!(bits, 1 << 24 | 1 << 27);
        assert_eq!([names[16], names[29], names[19], names[0]], [22, 35, 18, 0]);
        assert_eq!(view_bits(&l, base, &[]).0, 0);
    }
    let mut table = [0usize; 72];
    table[l.box_at / 8] = corners as *const () as usize;
    let mut rest = [0; 0xC0];
    rest[l.model_at - 8] = 1;
    let thing = |least: [f32; 3], most: [f32; 3]| Thing {
        table: table.as_ptr(),
        rest,
        corners: [[least[0], least[1], least[2], 0.0], [most[0], most[1], most[2], 0.0]],
    };
    let (house, car, near) = (thing([-5.0, 60.0, 0.0], [5.0, 70.0, 6.0]), thing([10.0, 80.0, 0.0], [12.0, 84.0, 1.5]), thing([-1.0, 10.0, 0.0], [1.0, 12.0, 2.0]));
    let all = 1u64 << 37 | 1 << 24 | 1 << 27 | 200;
    // (type, distance, thing, mask): the house, a car and a light behind the wall, a house before it, the same car forced in,
    // the house seen by the shadows alone.
    let things = [(1u64, 60.0f32, &house, all), (2, 80.0, &car, all), (9, 80.0, &car, all), (1, 10.0, &near, all), (2, 0.1, &car, all), (1, 60.0, &house, 1 << 24 | 255)];
    // The wall: twenty metres off, over the whole picture. The depth there: 1 over the distance, less what the farthest has.
    let depth = (1.0 / 20.0 - 1.0 / 10_000.0) / ((10_000.0 - 0.05) / (0.05 * 10_000.0));
    let run = |scan: u64| {
        let mut batch: Vec<[u64; 4]> =
            things.iter().map(|t| [std::ptr::from_ref(t.2) as u64, u64::from(t.1.to_bits()) | 1 << 32, t.3, t.0 << 33]).collect();
        let map = std::sync::Arc::new(Map::made(camera, camera, vec![depth; 120 * 68], scan));
        leave_hidden(&l, base, batch.as_mut_ptr() as usize, 6, |c| (*c == camera).then(|| map.clone()));
        assert!(batch.iter().all(|e| e[1] >> 32 & 1 == 1), "none of them is taken out whole");
        batch.iter().map(|e| e[2]).collect::<Vec<_>>()
    };
    let before: Vec<u64> = things.iter().map(|t| t.3).collect();
    for scan in 1..5 {
        assert_eq!(run(scan), before, "scan {scan}");
    }
    let without = all & !(1 << 37);
    assert_eq!(run(5), [without, without, all, all, all, 1 << 24 | 255]);
    // Three small things far off keep the scene alone; one that is another's now, and one the title took out, are let be.
    let entry = |object: u64, valid: u64, mask: u64| [object, valid << 32, mask, 0u64];
    let mut batch = [entry(1000, 1, all), entry(2000, 1, all), entry(3000, 0, 200), entry(4000, 1, all), entry(5000, 1, 1 << 24 | 255)];
    let mut alone = Alone { all: [(0, 0); 256], some: 0 };
    for (i, object) in [(0, 1000), (1, 2001), (2, 3000), (4, 5000)] {
        alone.note(i, object);
    }
    let mut views = [0; 56];
    // SAFETY: the test's own batch.
    let lost = unsafe { alone.leave(&l, batch.as_mut_ptr() as usize, 1 << 24 | 1 << 27, &mut views) };
    assert_eq!(batch.map(|e| e[2]), [1 << 37 | 200, all, 200, all, 255]);
    assert_eq!((lost, views.iter().sum::<u32>(), views[29]), (2, 1, 1));
    (0..300).for_each(|i| alone.note(i, 1));
    assert_eq!(alone.some, 256, "no more than it has places for");
}

static SUN_CALLS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn sun_audit() -> bool {
    larp_core::config::active().sun_audit.unwrap_or(false)
}

fn vis_edge(k: usize, edge: f32, clutter: bool, vehicles: bool) -> f32 {
    if vehicles && k == 2 { return 0.0; }
    if !clutter || edge < 1.0 { return edge; }
    match k { 4 => edge.min(48.0), 12 => edge.min(32.0), 13 => edge.min(16.0), _ => edge }
}

#[test]
fn visibility_caps_keep_forced_and_unlisted_ranges() {
    assert_eq!(vis_edge(2, 400., true, true), 0.);
    assert_eq!(vis_edge(2, 400., true, false), 400.);
    for (k, cap) in [(4,48.), (12,32.), (13,16.)] {
        assert_eq!(vis_edge(k, 300., true, false), cap);
        assert_eq!(vis_edge(k, 0., true, false), 0.);
        assert_eq!(vis_edge(k, 5., true, false), 5.);
        assert_eq!(vis_edge(k, 300., false, false), 300.);
    }
    assert_eq!(vis_edge(3, 300., true, true), 300.);
}

fn vis_clock() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_secs()
}

/// The entity types a `drop_entity_types` value names (numbers 0 to 15 and ranges such as
/// `12-13`, separated by commas or spaces), as bits; what is not one is said in the log and left
/// out. Type 3 (characters) is never dropped.
fn entity_types(text: &str) -> u64 {
    let mut bits = 0u64;
    for word in text.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty()) {
        let (first, last) = word.split_once('-').unwrap_or((word, word));
        match (first.trim().parse::<u8>(), last.trim().parse::<u8>()) {
            (Ok(first), Ok(last)) if first <= last && last < 16 => (first..=last).for_each(|t| bits |= 1 << t),
            _ => tracing::warn!(word, "drop_entity_types: not a type from 0 to 15 or a range of them, left out"),
        }
    }
    bits & !(1 << 3)
}

/// In place of the visible set's batch function `vis_batch(entries, count)`: each valid entry of
/// a type `drop_entity_types` names is dropped the way the title drops one (the valid bit
/// and the phase mask cleared together; the fade alpha kept), once the title's session has
/// started (`larp_hle::modules::d3d12x::phases_built`: never in its menus or loading), then the
/// function runs on the batch. With `entity_census=1` the entries are only counted, by
/// type, before and after it. Runs on the title's scan workers, each with its own batch: it
/// touches only the batch's entries and atomics, and logs at most once in 5 s.
extern "system" fn visible_batch(entries: usize, count: u32, r8: usize, r9: usize) -> u64 {
    visible_batch_in(entries, count, r8, r9, larp_hle::modules::d3d12x::phases_built())
}

fn visible_batch_in(entries: usize, count: u32, r8: usize, r9: usize, started: bool) -> u64 {
    // SAFETY: the address the detour stored, of the function's moved start; the title passes
    // rcx and edx (r8 and r9 passed on as they came).
    let original: extern "system" fn(usize, u32, usize, usize) -> u64 =
        unsafe { std::mem::transmute(VIS_BATCH.load(Ordering::Acquire)) };
    let Some(l) = VIS_LAYOUT.get() else { return original(entries, count, r8, r9) };
    let drop = if started { VIS_DROP.load(Ordering::Relaxed) } else { 0 };
    // geneva (11 Dec 2026): the far drop, once the session has started (as the type drop).
    // `far_drop_when = trial`: only while the trial flag `far_drop` is on, to time the title's own distances.
    static FAR_TRIAL: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| larp_core::config::active().far_drop_when.as_deref() == Some("trial"));
    let far = started && VIS_FAR_ON.load(Ordering::Relaxed) && (!*FAR_TRIAL || larp_hle::trial::flag("far_drop"));
    let census = VIS_CENSUS.load(Ordering::Relaxed);
    // geneva (27 Dec 2026): what stands hidden leaves the view of the scene ([`leave_hidden`]).
    let cover = started && larp_hle::cover::on();
    if drop == 0 && !census && !far && !cover {
        return original(entries, count, r8, r9);
    }
    let mut seen = [0u32; 16];
    let mut dropped = [0u32; 16];
    let mut far_dropped = [0u32; 16];
    let mut dist = [[0u32; VIS_BUCKETS]; 16];
    let world = larp_hle::world_ranges();
    let far_at = |k: usize| f32::from_bits(VIS_FAR[k].load(Ordering::Relaxed)) * world;
    static MODES: std::sync::OnceLock<(bool, bool)> = std::sync::OnceLock::new();
    let (clutter, vehicles) = *MODES.get_or_init(|| {
        let options = larp_core::config::active();
        let modes = (options.clutter_range.unwrap_or(false), options.keep_far_vehicles.unwrap_or(false));
        if modes != (false, false) { tracing::info!(?modes, "visibility overrides: clutter, keep vehicles"); }
        modes
    });
    let clutter_trial = larp_hle::trial::flag("clutter");
    // The test flag `far_tight`: all of it as before 28 Dec (grass and the far woods by their range alone, large least
    // sizes, whole things that come and go at once).
    let tight = larp_hle::trial::flag("far_tight");
    // The test flag `far_sharp` drops at the distance itself, as before.
    let margin = !larp_hle::trial::flag("far_sharp");
    // (What our range lets in again after dropping it comes in over a few frames, and goes as it came.)
    let rise_on = far && margin && !tight && !larp_hle::trial::flag("far_hard");
    let now = if rise_on { larp_hle::frame::current() } else { 0 };
    static PLANTS: std::sync::LazyLock<Option<Plants>> =
        std::sync::LazyLock::new(|| larp_core::config::active().far_plants.as_deref().and_then(Plants::asked));
    // The test flags: `plants_old` by the middle alone, as before; `plants_all` trees as far as the title shows
    // them; `grass_near` groups of grass that begin at the camera's feet stay as well.
    let base = VIS_BASE.load(Ordering::Relaxed);
    // The test flag `far_old`: the ranges alone, as before.
    static VIEW: std::sync::LazyLock<Option<FarView>> =
        std::sync::LazyLock::new(|| larp_core::config::active().far_view.as_deref().and_then(FarView::asked));
    let view = VIEW.filter(|_| far && base != 0 && !larp_hle::trial::flag("far_old"));
    let view = if tight { view.map(|_| FarView([(4.0, 48.0), (300.0, 8000.0), (1500.0, 6000.0), (1e9, 1e9), (1e9, 1e9)])) } else { view };
    let room = larp_hle::far_room();
    let mut least = view.map(|v| v.least(room));
    // The test flags: `far_short_grass` grass by its range alone; `far_no_forests` without the far woods.
    if let Some(least) = &mut least {
        if larp_hle::trial::flag("far_short_grass") {
            least[GRASS] = 1e9;
        }
        if larp_hle::trial::flag("far_no_forests") {
            least[FORESTS] = 1e9;
        }
    }
    // geneva (28 Dec 2026): from what size on one of them has its shadow and its place in the other views as well.
    static WHOLE: std::sync::LazyLock<Option<FarView>> =
        std::sync::LazyLock::new(|| larp_core::config::active().far_whole.as_deref().and_then(FarView::asked));
    let whole = WHOLE.filter(|_| least.is_some() && !tight && !larp_hle::trial::flag("far_everywhere")).map(|v| v.least(room));
    let mut alone = Alone { all: [(0, 0); 256], some: 0 };
    let mut sizes = [[0u32; 8]; 5];
    let mut levels = [0u32; 8];
    let mut stayed = [0u32; 6];
    let trees = PLANTS.filter(|_| far && base != 0 && !larp_hle::trial::flag("plants_old"));
    let trees = trees.map(|p| if larp_hle::trial::flag("plants_all") { Plants { far: 0.0, ..p } } else { p });
    let grass = trees.filter(|_| larp_hle::trial::flag("grass_near")).map(|_| Plants { near: 8.0, tall: f32::MAX, far: 0.0 });
    let camera = if trees.is_some() || least.is_some() {
        // SAFETY: globals of the mapped image, read as the function itself reads them first of all.
        unsafe {
            let turn = ((base + l.camera_turn) as *const i32).read_volatile() as isize;
            let place = (base + l.cameras + l.camera_at) as isize + turn * l.camera_size as isize;
            (place as *const [f32; 3]).read_volatile()
        }
    } else {
        [0.0; 3]
    };
    // geneva (28 Dec 2026): plants past their range count by what the haze lets through of them. (Not what is built: its lights
    // come through at night.)
    let haze = if least.is_some() && !tight { larp_hle::haze::now() } else { None };
    let mut hazed = 0u64;
    let mut measured = [0u32; 5];
    let mut aircraft = 0u64;
    let kind = |e: usize| -> usize {
        // SAFETY: an entry of the title's batch, `entry_size` bytes.
        (unsafe { ((e + l.kind_at) as *const u64).read_unaligned() } >> l.kind_shift) as usize & 0xF
    };
    for i in 0..count as usize {
        let e = entries + i * l.entry_size;
        // SAFETY: the batch's entries, which the title is about to read and write itself.
        unsafe {
            let valid = (e + l.valid_at) as *mut u8;
            if valid.read() & 1 == 0 {
                continue;
            }
            let k = kind(e);
            seen[k] += 1;
            let d = ((e + l.dist_at) as *const f32).read_unaligned();
            if census {
                dist[k][vis_bucket(d)] += 1;
            }
            // Never an entry under 1: the title forces entries in with 0.1 (the player is likely one).
            let requested = if far { far_at(k) } else { 0.0 };
            let edge = vis_edge(k, requested, clutter || clutter_trial, vehicles);
            let object = (e as *const usize).read_unaligned();
            let plants = if k == 12 { trees } else if k == 13 { grass } else { None };
            let (mut by, mut range, mut group) = (d, edge, None);
            // (Judged by its size, as this; and the size.)
            let mut sized: Option<usize> = None;
            let mut covers = f32::MAX;
            if let Some(p) = plants
                && edge >= 1.0
                && d > edge * 0.8
                && object != 0
            {
                // (The title's two marks only spare it the question: a thing with one has its box all the same.)
                match plants_box(l, object, d, camera, if tight { &l.no_box } else { &[] }) {
                    Some(seen) => {
                        (by, range) = p.measure(d, edge, seen.away, seen.height);
                        let tall = seen.height >= p.tall;
                        group = Some(tall);
                        if let Some(least) = least
                            && by > range
                        {
                            let which = if tall { TREES } else { LOW };
                            sizes[which][size_class(seen.size)] += 1;
                            sized = Some(which);
                            covers = seen.through(haze, camera[2]);
                            hazed += u64::from(seen.size >= least[which] && covers < least[which]);
                            by = by.min(range * (least[which] / covers.max(1e-3)).sqrt());
                        }
                    }
                    None => measured[4] += 1,
                }
            }
            if let Some(least) = least
                && (k == 1 || !tight && (k == 4 || k == 13 && grass.is_none()))
                && edge >= 1.0
                && d > edge
                && object != 0
            {
                let which = if k != 13 { BUILT } else if d > FarView::FORESTS { FORESTS } else { GRASS };
                sized = Some(which);
                match plants_box(l, object, d, camera, if tight { &l.no_box[1..] } else { &[] }) {
                    Some(seen) => {
                        sizes[which][size_class(seen.size)] += 1;
                        covers = if which == BUILT { seen.size } else { seen.through(haze, camera[2]) };
                        hazed += u64::from(seen.size >= least[which] && covers < least[which]);
                        by = range * (least[which] / covers.max(1e-3)).sqrt();
                    }
                    None => {
                        stayed[5] += 1;
                        by = d / FarView::NO_BOX;
                    }
                }
            }
            let past = past_far(object, by, range, margin);
            let mut too_far = past != Past::No;
            if let Some(which) = sized.filter(|_| !too_far) {
                stayed[which] += 1;
                if whole.is_some_and(|whole| covers < whole[which]) {
                    alone.note(i, object);
                }
                if which == BUILT {
                    levels[(((e + l.kind_at) as *const u64).read_unaligned() >> l.level_shift) as usize & 7] += 1;
                }
            }
            match group {
                Some(tall) if too_far => measured[if tall { 2 } else { 3 }] += 1,
                Some(tall) if d > edge => measured[usize::from(tall)] += 1,
                _ => {}
            }
            // (A vehicle's object is larger than that by far.)
            let aloft = k == 2 && edge >= 1.0 && d > edge * 0.8 && object != 0 && larp_hle::player::flies(((object + CLASS_AT) as *const u8).read());
            if aloft && too_far {
                aircraft += 1;
                too_far = false;
            }
            // (Not nearer than half the range: what shows up beside the camera is not ours.)
            let rising = if rise_on && edge >= 1.0 && object != 0 && drop & (1 << k) == 0 && (too_far || by > range * 0.5) {
                rise(object, by, range, if too_far { past } else { Past::No }, now)
            } else {
                None
            };
            // (One that goes is still there, fainter each frame.)
            too_far &= rising.is_none();
            if drop & (1 << k) != 0 || too_far {
                valid.write(valid.read() & !1);
                let mask = (e + l.mask_at) as *mut u64;
                mask.write_unaligned(mask.read_unaligned() & 0xFF);
                dropped[k] += 1;
                if too_far {
                    far_dropped[k] += 1;
                }
            } else if let Some(alpha) = rising {
                // Only lower than what the title set: its own fades stay.
                let mask = (e + l.mask_at) as *mut u64;
                let was = mask.read_unaligned();
                if u64::from(alpha) < was & 0xFF {
                    mask.write_unaligned(was & !0xFF | u64::from(alpha));
                }
            }
            // (No fade of ours towards the edge: the title turns an entry's fade byte into a pattern of dots,
            // which at this picture size shows as holes: three times as many dotted draws in a town. Only what comes in
            // again or goes fades, for a few frames.)
        }
    }
    if aircraft != 0 {
        VIS_AIRCRAFT.fetch_add(aircraft, Ordering::Relaxed);
    }
    let add = |all: &[AtomicU64], some: &[u32]| {
        for (all, &n) in all.iter().zip(some) {
            if n != 0 {
                all.fetch_add(u64::from(n), Ordering::Relaxed);
            }
        }
    };
    add(&VIS_PLANTS, &measured);
    if least.is_some() {
        for (all, some) in VIS_SIZES.iter().zip(&sizes) {
            add(all, some);
        }
        add(&VIS_VIEW, &stayed);
        add(&VIS_LEVELS, &levels);
        if hazed != 0 {
            VIS_HAZED.fetch_add(hazed, Ordering::Relaxed);
        }
    }
    for (k, row) in dist.iter().enumerate() {
        for (b, &n) in row.iter().enumerate() {
            if n != 0 {
                VIS_DIST[k][b].fetch_add(u64::from(n), Ordering::Relaxed);
            }
        }
    }
    for k in FAR_TYPES {
        if far_dropped[k] != 0 {
            VIS_FAR_DROPPED[k].fetch_add(u64::from(far_dropped[k]), Ordering::Relaxed);
        }
    }
    let result = original(entries, count, r8, r9);
    if alone.some != 0 {
        let mut views = [0; 56];
        // SAFETY: the image is mapped at `base` (there is no size to go by otherwise) and the title's phases are made; the batch
        // is this thread's until the hook returns.
        let lost = unsafe { alone.leave(l, entries, view_bits(l, base, &l.views.aside).0, &mut views) };
        ALONE_LOST.fetch_add(u64::from(lost), Ordering::Relaxed);
        add(&ALONE_VIEWS, &views);
    }
    if cover {
        leave_hidden(l, VIS_BASE.load(Ordering::Relaxed), entries, count, larp_hle::cover::scan);
    }
    let mut kept = [0u32; 16];
    if census {
        for i in 0..count as usize {
            let e = entries + i * l.entry_size;
            // SAFETY: as above, after the title's function.
            if unsafe { ((e + l.valid_at) as *const u8).read() } & 1 != 0 {
                kept[kind(e)] += 1;
            }
        }
    }
    for k in 0..16 {
        if seen[k] != 0 {
            VIS_SEEN[k].fetch_add(u64::from(seen[k]), Ordering::Relaxed);
        }
        if dropped[k] != 0 {
            VIS_DROPPED[k].fetch_add(u64::from(dropped[k]), Ordering::Relaxed);
        }
        if kept[k] != 0 {
            VIS_KEPT[k].fetch_add(u64::from(kept[k]), Ordering::Relaxed);
        }
    }
    VIS_CALLS.fetch_add(1, Ordering::Relaxed);
    let now = vis_clock();
    let last = VIS_LOGGED.load(Ordering::Relaxed);
    if now >= last + 5 && VIS_LOGGED.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        let calls = VIS_CALLS.swap(0, Ordering::Relaxed);
        let mut parts = Vec::new();
        for k in 0..16 {
            let (s, d, kp) = (VIS_SEEN[k].swap(0, Ordering::Relaxed), VIS_DROPPED[k].swap(0, Ordering::Relaxed), VIS_KEPT[k].swap(0, Ordering::Relaxed));
            if s != 0 || d != 0 || kp != 0 {
                parts.push(format!("type {k}: {s} seen, {d} dropped, {kp} kept"));
            }
        }
        tracing::info!(
            calls,
            armed = drop != 0,
            "visible set since the last line (entity_census / drop_entity_types): {}",
            if parts.is_empty() { "nothing".to_owned() } else { parts.join("; ") }
        );
        if sun_audit() {
            let calls = SUN_CALLS.each_ref().map(|v| v.swap(0, Ordering::Relaxed));
            tracing::info!(?calls, "sun phase calls 23..26 after skips");
        }
        let aircraft = VIS_AIRCRAFT.swap(0, Ordering::Relaxed);
        if aircraft != 0 {
            tracing::info!("visible set: {aircraft} aircraft past the vehicles' range kept; the world's ranges at {world:.2}");
        }
        let [low, tall, tall_gone, low_gone, none] = VIS_PLANTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
        if low + tall + tall_gone + low_gone + none != 0 {
            tracing::info!(
                "visible set: groups of plants past their range since the last line: {low} low ones stay for their nearest edge, {tall} tall ones stay, {tall_gone} tall and {low_gone} low ones dropped, {none} without a box"
            );
        }
        if let Some(least) = least {
            let take = |all: &[AtomicU64]| all.iter().map(|n| n.swap(0, Ordering::Relaxed).to_string()).collect::<Vec<_>>().join(" ");
            let [built, trees, low, grass, forests, none] = VIS_VIEW.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
            tracing::info!(
                "far view: room {room:.2}, least sizes {:.0} {:.0} {:.0}; past their range since the last line, by size under 1 4 16 64 256 1024 4096 \
                 and more: buildings {}; trees {}; low plants {}; stayed: {built} buildings (by level of detail 0 to 7: {}; {none} asked without a box), \
                 {trees} groups of trees, {low} low ones; grass and far woods, least sizes {:.0} {:.0}: grass {}, {grass} stayed; woods {}, {forests} stayed",
                least[BUILT],
                least[TREES],
                least[LOW],
                take(&VIS_SIZES[BUILT]),
                take(&VIS_SIZES[TREES]),
                take(&VIS_SIZES[LOW]),
                take(&VIS_LEVELS),
                least[GRASS],
                least[FORESTS],
                take(&VIS_SIZES[GRASS]),
                take(&VIS_SIZES[FORESTS]),
            );
        }
        if let Some(haze) = haze {
            // (From the camera to things at the height of the ground under it is what a street and a view from a tower have in common.)
            let part = |km: f32, there: f32| 100.0 * haze.through(camera[2], there, km * 1000.0);
            let row = |there: f32| [0.5, 1.0, 2.0, 4.0, 8.0].map(|km| format!("{:.0}", part(km, there))).join(" ");
            tracing::info!(
                "far view: the haze lets through {} of 100 at half a km, 1, 2, 4 and 8 km as high as the camera ({:.0} m), {} at the sea's height \
                 (reckoned out to {:.0} m); {} groups of plants left out for it since the last line",
                row(camera[2]),
                camera[2],
                row(0.0),
                haze.reach(),
                VIS_HAZED.swap(0, Ordering::Relaxed)
            );
        }
        let lost = ALONE_LOST.swap(0, Ordering::Relaxed);
        if lost != 0 {
            // SAFETY: as where they are left out above.
            let (_, names) = unsafe { view_bits(l, base, &[]) };
            let views = ALONE_VIEWS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
            let views: Vec<String> = names.iter().zip(views).filter(|(_, n)| *n != 0).map(|(name, n)| format!("{n} in view {name}")).collect();
            tracing::info!("far view: {lost} small things without a shadow of their own since the last line; what is left of them: {}", views.join(", "));
        }
        if cover {
            let take = |all: &[AtomicU64]| all.iter().map(|n| n.swap(0, Ordering::Relaxed)).collect::<Vec<_>>();
            let (asked, out, answers) = (take(&HIDDEN_ASKED), take(&HIDDEN_OUT), take(&HIDDEN_ANSWERS));
            let part = |name: &str, k: usize| format!("{name} {} of {}", out[k], asked[k]);
            tracing::info!(
                "hidden things: left out of the scene's view since the last line, of those asked for: {}, {}, {}, {}, {}, {}; {} came back into view; \
                 asked, hidden {}, around the camera or out of the older picture {}, open {}, moved too far {}, a gap {}, over a border {}; {}",
                part("buildings", 1),
                part("vehicles", 2),
                part("people", 3),
                part("objects", 4),
                part("plants", 12),
                part("grass", 13),
                HIDDEN_BACK.swap(0, Ordering::Relaxed),
                answers[0],
                answers[1],
                answers[2],
                answers[3],
                answers[4],
                answers[5],
                larp_hle::cover::report(),
            );
        }
        // geneva (11 Dec 2026): the far drop's counts and the distance census.
        let far_parts: Vec<String> = FAR_TYPES
            .iter()
            .map(|&k| (k, VIS_FAR_DROPPED[k].swap(0, Ordering::Relaxed)))
            .filter(|&(k, n)| n != 0 || f32::from_bits(VIS_FAR[k].load(Ordering::Relaxed)) >= 1.0)
            .map(|(k, n)| format!("type {k} past {}: {n} dropped", vis_edge(k, far_at(k), clutter, vehicles)))
            .collect();
        let mut dist_parts = Vec::new();
        for (row, k) in (0..16).enumerate() {
            let buckets: Vec<String> = (0..VIS_BUCKETS)
                .filter_map(|b| {
                    let n = VIS_DIST[row][b].swap(0, Ordering::Relaxed);
                    let (lo, hi) = if b == 0 { (0.0, 1.0) } else { ((1u64 << (b - 1)) as f64, (1u64 << b) as f64) };
                    (n != 0).then(|| if b == VIS_BUCKETS - 1 { format!("{lo}+: {n}") } else { format!("{lo}-{hi}: {n}") })
                })
                .collect();
            if !buckets.is_empty() {
                dist_parts.push(format!("type {k} [{}]", buckets.join(", ")));
            }
        }
        if !far_parts.is_empty() || !dist_parts.is_empty() {
            tracing::info!(
                "visible set distances since the last line (+0x08, unit unknown; far_drop / entity_census): far drop {}; census {}",
                if far_parts.is_empty() { "off".to_owned() } else { far_parts.join(", ") },
                if dist_parts.is_empty() { "off".to_owned() } else { dist_parts.join("; ") }
            );
        }
    }
    result
}

/// The detail scale `lod_hold` asks for: 0.1 to 1.
#[cfg(test)]
use larp_core::config::detail_asked;

/// What a kind's own scale was set to, and how often.
#[derive(Default, Clone, Copy)]
struct Opposite {
    set: Option<f32>,
    times: u32,
}

impl Opposite {
    /// What to write over `found` so that it makes up for `scale`; `None`: it stands, is no scale,
    /// or was written over too often to be ours to keep.
    fn next(&mut self, found: f32, scale: f32) -> Option<f32> {
        if self.set == Some(found) || !(found.is_finite() && (0.05..=10.0).contains(&found)) || self.times >= 4 {
            return None;
        }
        let set = found / scale;
        (self.set, self.times) = (Some(set), self.times + 1);
        Some(set)
    }
}

/// geneva (12 Dec 2026): `lod_hold=<0.1 to 1>` (off when not set) keeps the title's detail
/// scale at that value once its session has started: the ranges of its detailed models are
/// multiplied by it, so its own simpler ones start nearer, and small things end sooner. The title's
/// option for it (`lod_scale`) did nothing in any run: the title sets it from its settings once, and
/// a start-up function of its own puts 1 back after that. A thread of ours writes it again when it
/// is found changed, ten times a second; the title reads it once a frame and, zoomed in, takes 1 at
/// the least by itself.
///
/// Characters and vehicles keep their ranges: each kind has a scale of its own that multiplies this
/// one, and is given the opposite factor. (A mission has the player follow a plane far off.)
pub fn hold_detail(blake3_hex: &str, base: usize) {
    let Some(scale) = larp_core::config::active().lod_hold else { return };
    let Some(v) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.visible_set) else {
        tracing::warn!("detail scale: its place is not known for this build, the title's own is left");
        return;
    };
    let at = base + v.detail_scale;
    let kinds = v.detail_kinds.map(|k| base + k);
    let spawned = std::thread::Builder::new().name("larp-detail-scale".into()).spawn(move || {
        // SAFETY: an aligned f32 of the mapped image's data, there as long as the process; the title
        // reads and writes it whole, as this does.
        let place = unsafe { &*(at as *const std::sync::atomic::AtomicU32) };
        // SAFETY: as above.
        let kinds = kinds.map(|k| unsafe { &*(k as *const std::sync::atomic::AtomicU32) });
        let mut kept = [Opposite::default(); 2];
        let mut written = 0u32;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if !larp_hle::modules::d3d12x::phases_built() {
                continue;
            }
            for (i, (place, kept)) in kinds.iter().zip(&mut kept).enumerate() {
                let found = f32::from_bits(place.load(Ordering::Relaxed));
                if let Some(set) = kept.next(found, scale) {
                    place.store(set.to_bits(), Ordering::Relaxed);
                    tracing::info!(found, set, kind = ["characters", "vehicles"][i], "detail scale: the kind's own, for the range it had");
                }
            }
            let found = f32::from_bits(place.load(Ordering::Relaxed));
            if found == scale {
                continue;
            }
            if !(found.is_finite() && (0.01..=20.0).contains(&found)) {
                tracing::warn!(found, "detail scale: what lies in its place is no scale, left alone from here on");
                return;
            }
            place.store(scale.to_bits(), Ordering::Relaxed);
            written += 1;
            if written <= 8 || written.is_power_of_two() {
                tracing::info!(found, scale, written, "detail scale: set (lod_hold)");
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("detail scale: no thread to keep it ({e}), the title's own is left");
    }
}

#[cfg(test)]
#[test]
fn detail_scales_are_fractions() {
    assert_eq!(detail_asked(" 0.5 "), Some(0.5));
    for bad in ["0", "2", "x", "nan", "-1"] {
        assert_eq!(detail_asked(bad), None, "{bad}");
    }
    assert_eq!(far_distances("1:600,12:80,5:9,3:0"), vec![(1, 600.0), (12, 80.0)]);
    let mut kept = Opposite::default();
    assert_eq!((kept.next(0.0, 0.5), kept.next(1.5, 0.5), kept.next(3.0, 0.5), kept.next(1.5, 0.5)), (None, Some(3.0), None, Some(3.0)));
}

#[cfg(test)]
#[test]
fn far_cars_go_and_the_plane_stays() {
    extern "system" fn as_it_was(_: usize, count: u32, _: usize, _: usize) -> u64 {
        u64::from(count)
    }
    VIS_BATCH.store(as_it_was as *const () as usize, Ordering::Release);
    let _ = VIS_LAYOUT.set(larp_game::hooks::VisibleSet {
        batch: larp_game::hooks::Function { rva: 0, entry: &[], rip_relative: &[] },
        entry_size: 0x20,
        valid_at: 0xC,
        mask_at: 0x10,
        kind_at: 0x18,
        kind_shift: 33,
        dist_at: 8,
        detail_scale: 0,
        detail_kinds: [0, 0],
        ..larp_game::hooks::VISIBLE_SET
    });
    VIS_FAR[2].store(400f32.to_bits(), Ordering::Relaxed);
    VIS_FAR_ON.store(true, Ordering::Relaxed);
    // (type, distance, class): the player; a car near, one at the edge, one past it; a boat far off; a
    // plane far off; a tree, which has no range here; a forced entry.
    let things: [(u64, f32, u8); 8] =
        [(3, 4.0, 0), (2, 100.0, 0), (2, 390.0, 0), (2, 410.0, 0), (2, 800.0, 9), (2, 900.0, 1), (12, 900.0, 1), (2, 0.1, 0)];
    let run = || {
        let objects: Vec<[u8; 256]> = things
            .iter()
            .map(|t| {
                let mut o = [0u8; 256];
                o[CLASS_AT] = t.2;
                o
            })
            .collect();
        let mut batch: Vec<[u64; 4]> = things
            .iter()
            .zip(&objects)
            .map(|(t, o)| [o.as_ptr() as u64, u64::from(t.1.to_bits()) | 1 << 32, 0xF_FFFF_FFFF << 8 | 255, t.0 << 33])
            .collect();
        assert_eq!(visible_batch_in(batch.as_mut_ptr() as usize, 8, 0, 0, true), 8);
        batch.iter().map(|e| (e[1] >> 32 & 1, e[2] >> 8 != 0, e[2] & 0xFF)).collect::<Vec<_>>()
    };
    let gone = |e: &(u64, bool, u64)| e.0 == 0 && !e.1;
    let now = run();
    assert_eq!(now.iter().map(gone).collect::<Vec<_>>(), [false, false, false, true, true, false, false, false], "{now:?}");
    // What stays is whole, up to the edge.
    assert!(now.iter().filter(|e| !gone(e)).all(|e| e.2 == 255), "{now:?}");
    assert_eq!(VIS_AIRCRAFT.load(Ordering::Relaxed), 1);
    // Before the session nothing goes.
    let far_off = [0u8; 256];
    let one = [far_off.as_ptr() as u64, u64::from(800f32.to_bits()) | 1 << 32, 1 << 8 | 255, 2 << 33];
    let mut batch = [one];
    visible_batch_in(batch.as_mut_ptr() as usize, 1, 0, 0, false);
    assert_eq!(batch[0], one);
}

/// Detours the visible set's batch function in the image at `base` ([`visible_batch`]) when
/// `entity_census=1` or `drop_entity_types` names a type; otherwise places nothing, so
/// the run is as before. Call before the title runs.
pub fn visible_set(blake3_hex: &str, base: usize) {
    let census = larp_core::config::active().entity_census.unwrap_or(false);
    let drop = entity_types(&larp_core::config::active().drop_entity_types.as_deref().unwrap_or_default());
    let far = far_distances(&larp_core::config::active().far_drop.as_deref().unwrap_or_default());
    let hide = larp_core::config::active().hide_covered.unwrap_or(false);
    if !census && drop == 0 && far.is_empty() && !hide {
        return;
    }
    if hide {
        tracing::info!("hook: visible set: what stands hidden behind other things leaves the scene's view (hide_covered)");
    }
    let Some(v) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.visible_set) else {
        tracing::warn!("hook: none for this build (visible set batch): no entity type is counted or dropped");
        return;
    };
    let _ = VIS_LAYOUT.set(v);
    VIS_BASE.store(base, Ordering::Relaxed);
    VIS_DROP.store(drop, Ordering::Relaxed);
    VIS_CENSUS.store(census, Ordering::Relaxed);
    for &(k, d) in &far {
        VIS_FAR[k].store(d.to_bits(), Ordering::Relaxed);
    }
    VIS_FAR_ON.store(!far.is_empty(), Ordering::Relaxed);
    if !far.is_empty() {
        tracing::warn!(?far, "hook: visible set: entities of these types past these distances dropped once the session starts (far_drop); entries under 1 never");
    }
    vis_clock();
    let f = v.batch;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, its entry compared
    // by the call; no title code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, visible_batch as *const () as usize, &VIS_BATCH) } {
        Ok(()) => {
            let types: Vec<u32> = (0..16).filter(|k| drop & (1 << k) != 0).collect();
            tracing::warn!(
                census,
                dropped_types = ?types,
                "hook: visible set batch at title+{:#x}: entity types dropped once the session starts (drop_entity_types), counted (entity_census)",
                f.rva
            );
        }
        Err(e) => tracing::warn!("hook: visible set batch at title+{:#x} not placed: {e}; no entity type is counted or dropped", f.rva),
    }
}

/// geneva (11 Dec 2026): `sun_cascades=1|2|3`, the number of the sun's shadow layers
/// (cascades), 4 on the consoles. The title's start-up stores the count with
/// `mov dword [rip+0x2DD72CB], 4` (10 bytes at RVA 0x5705B63, read in the image on disk); its
/// immediate becomes the asked count. Fewer layers: fewer cascade draws and less cascade compute;
/// the sun's shadows end nearer the camera. The bytes are compared first; other bytes or another
/// build leave the title as it was, with a warning. Unset: nothing is placed. Call before the
/// title runs.
pub fn sun_cascades(blake3_hex: &str, base: usize) {
    const RVA: usize = 0x570_5B63;
    const OLD: [u8; 10] = [0xC7, 0x05, 0xCB, 0x72, 0xDD, 0x02, 0x04, 0x00, 0x00, 0x00];
    let Some(n) = larp_core::config::active().sun_cascades.map(|n| n as u8) else { return };
    if larp_game::hooks::hooks(blake3_hex).is_none() {
        tracing::warn!("hook: none for this build (sun shadow layers): sun_cascades not used");
        return;
    }
    let mut new = OLD;
    new[6] = n;
    // SAFETY: a build we have hooks for, mapped at `base`; the patch compares the whole
    // instruction's bytes first and writes one of the same length; no title code runs yet.
    match unsafe { larp_loader::patch(base + RVA, &OLD, &new) } {
        Ok(()) => tracing::warn!(layers = n, "hook: sun shadow layers at title+{RVA:#x}: {n} instead of 4 (sun_cascades)"),
        Err(e) => tracing::warn!("hook: sun shadow layers at title+{RVA:#x} not patched: {e}; the sun keeps its 4 layers"),
    }
}

/// A `vmovss xmm, [rip+disp]` of 8 bytes at `rva`, aimed at the float at `target` instead.
fn aimed(rva: usize, old: [u8; 8], target: usize) -> [u8; 8] {
    let mut new = old;
    new[4..].copy_from_slice(&((target as i64 - (rva as i64 + 8)) as i32).to_le_bytes());
    new
}

/// geneva (20 Dec 2026): `clock_step_ms`, the most the title's clock steps in one frame.
///
/// The title's timer update takes the lesser of the frame's time and 1/15 s: two loads of the constant
/// 0.0666667 at RVA 0x6159EC0, in the update of the timer at title+0xA958358 (RVA 0x2226833) and in
/// the general update (RVA 0x2226045), each followed by a `vminss` with the frame's time (read in the
/// image on disk). So under 15 frames a second the title's world runs slower than real time: at
/// 117 ms a frame, at 57% of it. That is the slow motion of the runs on this card.
/// 64 other places read that constant, so it stays; each of the two loads is aimed at another constant
/// of the image's own, which is checked to hold the value asked. The cap is the title's guard for its
/// simulation at long frames, so a larger one is the owner's choice and nothing is placed unset.
/// The bytes are compared first; other bytes or another build leave the title as it was, with a
/// warning. Call before the title runs.
pub fn clock_step(blake3_hex: &str, base: usize) {
    const SITES: [(usize, [u8; 8]); 2] = [
        (0x222_6833, [0xC5, 0xFA, 0x10, 0x05, 0x85, 0x36, 0xF3, 0x03]),
        (0x222_6045, [0xC5, 0xFA, 0x10, 0x1D, 0x73, 0x3E, 0xF3, 0x03]),
    ];
    let Some(asked) = larp_core::config::active().clock_step_ms.clone() else { return };
    // Milliseconds, the value in seconds and where the image holds it.
    let (seconds, target) = match asked.as_str() {
        "100" => (0.1f32, 0x615_9DFC),
        "125" => (0.125, 0x615_A6B8),
        "150" => (0.15, 0x615_A224),
        "200" => (0.2, 0x615_9F8C),
        _ => (0.25, 0x615_9CA4),
    };
    if larp_game::hooks::hooks(blake3_hex).is_none() {
        tracing::warn!("hook: none for this build (the clock's largest step): clock_step_ms not used");
        return;
    }
    // SAFETY: a build we have hooks for, mapped at `base`: four bytes of its read-only data.
    let there = unsafe { std::ptr::read_unaligned((base + target) as *const f32) };
    if there != seconds {
        tracing::warn!("hook: the clock's largest step not changed: title+{target:#x} holds {there}, not {seconds}");
        return;
    }
    for (rva, old) in SITES {
        // SAFETY: as above; the patch compares the whole instruction's bytes first and writes one of the
        // same length; no title code runs yet.
        match unsafe { larp_loader::patch(base + rva, &old, &aimed(rva, old, target)) } {
            Ok(()) => tracing::warn!("hook: the clock's largest step at title+{rva:#x}: {asked} ms instead of 66.7 (clock_step_ms)"),
            Err(e) => tracing::warn!("hook: the clock's largest step at title+{rva:#x} not patched: {e}; it stays 66.7 ms"),
        }
    }
    boats_at_anchor(base);
}

/// geneva (2 Jan 2027): boats at anchor stay on the water at the longer steps of [`clock_step`].
///
/// The title does not simulate a boat at anchor that is more than some metres away from the player. It lays it onto the water (RVA
/// 0xFD92E0, which calls 0x85A420), near by at every frame and from 100 m on at every fifth, and each time moves height, tilt and heading
/// by a share of the way to where the water has them: 5 * the step in seconds * those frames. Nothing holds that share at 1. With the
/// title's own cap it is 1.67 at most, and what it goes too far by dies out. From 80 ms on (2.0) it grows instead: 1.35 times as much at
/// each turn at 94 ms, so that three centimetres are ten metres after nine seconds. A marina's boats stood upright in the air.
/// The title's other calls of that function pass 1, straight onto the water, and here the share is held at it. These are the 69 bytes
/// that set the call's arguments, written shorter, with a `vminss` against the image's 1.0 in the room that leaves.
fn boats_at_anchor(base: usize) {
    // SAFETY: a build we have hooks for, mapped at `base` (the caller asked): four bytes of its read-only data.
    let one = unsafe { std::ptr::read_unaligned((base + BOATS_ONE) as *const f32) };
    if one != 1.0 {
        tracing::warn!("hook: boats at anchor left as they are: title+{BOATS_ONE:#x} holds {one}, not 1");
        return;
    }
    // SAFETY: as above; the patch compares all the bytes first and writes as many; no jump leads into them, and no title code runs yet.
    match unsafe { larp_loader::patch(base + BOATS_RVA, &BOATS_OLD, &BOATS_NEW) } {
        Ok(()) => tracing::warn!("hook: boats at anchor at title+{BOATS_RVA:#x}: laid onto the water and never past it (clock_step_ms)"),
        Err(e) => tracing::warn!("hook: boats at anchor at title+{BOATS_RVA:#x} not patched: {e}; far ones may jump out of the water at long frames"),
    }
}

const BOATS_RVA: usize = 0xFD_95B5;
/// 1.0, in the image's read-only data.
const BOATS_ONE: usize = 0x5FC_6ED8;
#[rustfmt::skip]
const BOATS_OLD: [u8; 69] = [
    0x8B, 0x46, 0x78, 0xC5, 0xFA, 0x10, 0x5C, 0x24, 0x4C, 0x48, 0x8B, 0x56, 0x40, 0x48, 0x8D, 0x7C, 0x24, 0x70, 0x49, 0x89, 0xF0, 0xC5, 0xFA,
    0x11, 0x44, 0x24, 0x28, 0xC5, 0xFA, 0x11, 0x74, 0x24, 0x20, 0x48, 0x89, 0xF9, 0xC4, 0xE1, 0xDA, 0x2A, 0xC8, 0xC5, 0xF2, 0x59, 0x0D, 0x66,
    0x59, 0xBE, 0x09, 0xC5, 0xF2, 0x59, 0x15, 0xD6, 0x0C, 0x18, 0x05, 0xC5, 0xFA, 0x11, 0x4C, 0x24, 0x30, 0xC5, 0xFA, 0x11, 0x54, 0x24, 0x38,
];
#[rustfmt::skip]
const BOATS_NEW: [u8; 69] = [
    0x48, 0x8B, 0x56, 0x40, 0x48, 0x8D, 0x7C, 0x24, 0x70, 0xC5, 0xFA, 0x10, 0x5F, 0xDC, 0x49, 0x89, 0xF0, 0xC5, 0xFA, 0x11, 0x47, 0xB8, 0xC5,
    0xFA, 0x11, 0x77, 0xB0, 0x48, 0x89, 0xF9, 0xC5, 0xDA, 0x2A, 0x4E, 0x78, 0xC5, 0xF2, 0x59, 0x0D, 0x6C, 0x59, 0xBE, 0x09, 0xC5, 0xF2, 0x59,
    0x15, 0xDC, 0x0C, 0x18, 0x05, 0xC5, 0xEA, 0x5D, 0x15, 0xE8, 0xD8, 0xFE, 0x04, 0xC5, 0xFA, 0x11, 0x4F, 0xC0, 0xC5, 0xFA, 0x11, 0x57, 0xC8,
];

#[cfg(test)]
mod clock_step_tests {
    /// What the loads at these places of `bytes` (4 bytes of instruction, then the distance) are aimed at.
    fn targets(bytes: &[u8; 69], at: &[usize]) -> Vec<i64> {
        at.iter()
            .map(|&i| super::BOATS_RVA as i64 + i as i64 + 8 + i64::from(i32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap())))
            .collect()
    }

    #[test]
    fn a_boat_at_anchor_gets_the_same_numbers_and_one_limit() {
        // The clock's step and 5.0 a second, as before; then the limit.
        assert_eq!(targets(&super::BOATS_OLD, &[41, 49]), [0xABB_EF4C, 0x615_A2C4]);
        assert_eq!(targets(&super::BOATS_NEW, &[35, 43, 51]), [0xABB_EF4C, 0x615_A2C4, super::BOATS_ONE as i64]);
        // vminss xmm2, xmm2, [..]
        assert_eq!(super::BOATS_NEW[51..55], [0xC5, 0xEA, 0x5D, 0x15]);
    }

    #[test]
    fn a_load_aimed_at_its_own_constant_is_unchanged() {
        for (rva, old) in [(0x222_6833usize, [0xC5u8, 0xFA, 0x10, 0x05, 0x85, 0x36, 0xF3, 0x03]), (0x222_6045, [0xC5, 0xFA, 0x10, 0x1D, 0x73, 0x3E, 0xF3, 0x03])] {
            assert_eq!(super::aimed(rva, old, 0x615_9EC0), old);
            let other = super::aimed(rva, old, 0x615_9F8C);
            assert_eq!(other[..4], old[..4], "the instruction and its register stay");
            assert_eq!(i32::from_le_bytes(other[4..].try_into().unwrap()) - i32::from_le_bytes(old[4..].try_into().unwrap()), 0xCC);
        }
    }
}

/// Replaces the title's band choice of streamed textures in the image at
/// `base` ([`stream_band`]), if it is a build we have it for: the texture
/// detail of the menu then takes effect. Call before the title runs.
pub fn stream_band_choice(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the texture detail option does nothing";
    let Some(f) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.stream_band) else {
        tracing::warn!("hook: none for this build (tex_stream_band_from_thresholds): {WITHOUT}");
        return;
    };
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, its entry compared by
    // the call; the replacement has the function's signature and no title code runs yet.
    match unsafe { larp_loader::replace(base + f.rva, f.entry, stream_band as *const () as usize) } {
        Ok(()) => {
            larp_hle::cardmem::texture_drop_placed();
            tracing::debug!("hook: tex_stream_band_from_thresholds at title+{:#x} replaced (texture detail)", f.rva);
        }
        Err(e) => tracing::warn!("hook: tex_stream_band_from_thresholds at title+{:#x} not replaced: {e}; {WITHOUT}", f.rva),
    }
}

/// `frame_settings_mgr_apply` and `frame_settings_mgr_update` as they were.
static SETTINGS_APPLY: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "diagnostics")]
static SETTINGS_UPDATE: AtomicUsize = AtomicUsize::new(0);
/// `frame_settings_mgr_needs_update` as it was.
static SETTINGS_ASK: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_settings_mgr_apply(manager, settings, flag)`: the
/// layer's settings go into the block (`larp_hle::settings`), then the
/// function applies it. Every reader of the settings reads them from the
/// block this makes current.
extern "system" fn settings_applied(manager: usize, settings: usize, flag: u32) -> u64 {
    // SAFETY: the title's settings block, 0x6F8 bytes, which it is about to
    // read whole on this thread.
    unsafe { larp_hle::settings::applying(settings as *mut u8) };
    // SAFETY: the function as it was, with its own arguments.
    let original: extern "system" fn(usize, usize, u32) -> u64 =
        unsafe { std::mem::transmute(SETTINGS_APPLY.load(Ordering::Acquire)) };
    original(manager, settings, flag)
}

/// In place of `frame_settings_mgr_update(manager)`, in a diagnostics
/// build: counted (`larp_hle::settings`). The function takes its one
/// argument in rcx and returns in al.
#[cfg(feature = "diagnostics")]
extern "system" fn settings_updated(manager: usize) -> u64 {
    // SAFETY: the title's settings manager.
    unsafe { larp_hle::settings::updating(manager) };
    // SAFETY: the function as it was, with its argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(SETTINGS_UPDATE.load(Ordering::Acquire)) };
    original(manager)
}

/// In place of `frame_settings_mgr_needs_update(manager)`, the condition
/// of the update's node: a change of the layer's settings that takes
/// effect in this run goes to the manager's set first
/// (`larp_hle::settings::asking`), then the condition answers with what
/// the set left pending. One argument in rcx; `al` returned.
extern "system" fn settings_asked(manager: usize) -> u64 {
    // SAFETY: the title's settings manager, at the entry of its update's
    // condition.
    unsafe { larp_hle::settings::asking(manager) };
    // SAFETY: the function as it was, with its argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(SETTINGS_ASK.load(Ordering::Acquire)) };
    original(manager)
}

/// `pass_rain_collision_render_prepare_q` as it was.
static RAIN_PREPARE: AtomicUsize = AtomicUsize::new(0);

/// In place of `pass_rain_collision_render_prepare_q(phase)`: the function
/// copies the phase's view for its depth draws, then the layer copies the
/// height range that goes with that view (`larp_hle::rainrange`).
extern "system" fn rain_collision_prepared(phase: usize) -> u64 {
    // SAFETY: the function as it was, with its own argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(RAIN_PREPARE.load(Ordering::Acquire)) };
    let result = original(phase);
    // SAFETY: the rain collision phase object, whose prepare this is.
    unsafe { larp_hle::rainrange::prepared(phase) };
    result
}

/// In place of `pass_rain_collision_phase_get()` at the height map build's
/// two calls: the load after each reads the copy's top or bottom.
extern "system" fn rain_height_range_read() -> usize {
    larp_hle::rainrange::read()
}

/// In place of the title's reading of the card's map at the camera, where it picks the drops of a frame.
unsafe extern "system" fn rain_at(out: *mut [f32; 8], place: *const [f32; 4]) -> usize {
    // SAFETY: the title's own call, its arguments as the function it named takes them.
    unsafe { larp_hle::rainplace::read(out, place) }
}

/// geneva (31 Dec 2026): that one call in the image at `base` goes to the layer (`larp_hle::rainplace`), if it is a build we
/// have it for. Call before the title runs.
pub fn rain_by_place(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "rain as the title finds it on the card's map, none if that never comes";
    let Some(r) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.rain_by_place.as_ref()) else {
        tracing::warn!("hook: none for this build (rain by place): {WITHOUT}");
        return;
    };
    larp_hle::rainplace::hooked(r, base);
    // SAFETY: a direct call of this exact image (its hash), mapped at `base`, its bytes compared by the callee; the hook has the
    // called function's signature; no title code runs yet.
    match unsafe { larp_loader::call_site(base + r.ask.rva, &r.ask.bytes, rain_at as *const () as usize) } {
        Ok(()) => tracing::debug!("hook: the drops' call at title+{:#x} reads the rain at the camera through the layer", r.ask.rva),
        Err(e) => tracing::warn!("hook: the drops' call at title+{:#x} not replaced: {e}; {WITHOUT}", r.ask.rva),
    }
}

/// The title's weather update as it was.
static WEATHER_UPDATE: AtomicUsize = AtomicUsize::new(0);

/// In place of the title's weather update, which takes nothing and gives nothing back: that runs, then the layer looks at the kinds
/// it left active (`larp_hle::rain`), before the title blends their numbers.
extern "system" fn weather_updated() {
    // SAFETY: the function as it was.
    let original: extern "system" fn() = unsafe { std::mem::transmute(WEATHER_UPDATE.load(Ordering::Acquire)) };
    original();
    // SAFETY: the title's thread of the weather, whose update just returned.
    unsafe { larp_hle::rain::updated() };
}

/// geneva (1 Jan 2027): detours the weather's update in the image at `base`, if `rain_fix` is set or the flag `rain_says` is on and
/// it is a build we have it for. Call before the title runs.
pub fn rain_fix(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "wet weathers that carry no rain stay dry";
    if !larp_hle::rain::wanted() {
        return;
    }
    let Some(r) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.weather_rain.as_ref()) else {
        tracing::warn!("hook: none for this build (rain_fix): {WITHOUT}");
        return;
    };
    if !larp_hle::rain::hooked(r, base) {
        tracing::warn!("hook: the weather's numbers are not where the table has them (rain_fix): {WITHOUT}");
        return;
    }
    let f = &r.update;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, the bytes are compared by the callee, and no title
    // code runs yet.
    match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, weather_updated as *const () as usize, &WEATHER_UPDATE) } {
        Ok(()) => tracing::info!("hook: the weather's update at title+{:#x} (rain_fix, rain_says)", f.rva),
        Err(e) => tracing::warn!("hook: the weather's update at title+{:#x} not placed: {e}; {WITHOUT}", f.rva),
    }
}

/// Detours the rain collision phase's prepare and retargets the height
/// map build's two reads of the phase's height range in the image at
/// `base`, if it is a build we have them for: the build then turns a
/// frame's depth into heights with the range that depth was drawn with,
/// not with what the next tick has made of it (`larp_hle::rainrange`).
/// Call before the title runs.
pub fn rain_height_range(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the height map's build reads the range as the tick leaves it (heights off for a frame when it changes)";
    let Some(r) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.rain_height_range.as_ref()) else {
        tracing::warn!("hook: none for this build (rain height range): {WITHOUT}");
        return;
    };
    for site in &r.reads {
        // SAFETY: the table is for this exact image (its hash), mapped at `base`.
        if unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, 5) } != site.bytes {
            tracing::warn!("hook: the height map build's call at title+{:#x} is not the code the table names: {WITHOUT}", site.rva);
            return;
        }
    }
    larp_hle::rainrange::hooked(r);
    let f = &r.prepare;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe {
        larp_loader::detour(base + f.rva, f.entry, f.rip_relative, rain_collision_prepared as *const () as usize, &RAIN_PREPARE)
    } {
        Ok(()) => tracing::debug!("hook: pass_rain_collision_render_prepare_q at title+{:#x} (the height range copied with the view)", f.rva),
        Err(e) => {
            tracing::warn!("hook: pass_rain_collision_render_prepare_q at title+{:#x} not placed: {e}; {WITHOUT}", f.rva);
            return;
        }
    }
    for site in &r.reads {
        // SAFETY: a direct call of this exact image, compared above; the hook has the called
        // function's signature; no title code runs yet.
        match unsafe { larp_loader::call_site(base + site.rva, &site.bytes, rain_height_range_read as *const () as usize) } {
            Ok(()) => tracing::debug!("hook: the height map build's call at title+{:#x} reads the copied height range", site.rva),
            Err(e) => panic!(
                "the height map build's call at title+{:#x} not changed after it was compared: {e}; its two reads would \
                 be of different ranges",
                site.rva
            ),
        }
    }
}

/// Detours the title's settings apply and its settings manager's update
/// in the image at `base`, if it is a build we have them for: the layer's
/// settings (the settings file and the menu, `larp_hle::settings`,
/// among them the frame-rate cap of `frame_rate`) reach the title
/// at its own points. Call before the title runs, after the settings are
/// loaded.
pub fn settings(blake3_hex: &str, base: usize) {
    let Some(m) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.settings.as_ref()) else {
        tracing::warn!("hook: none for this build (frame_settings_mgr_apply): the title's settings are not changed");
        return;
    };
    let f = &m.apply;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe {
        larp_loader::detour(base + f.rva, f.entry, f.rip_relative, settings_applied as *const () as usize, &SETTINGS_APPLY)
    } {
        Ok(()) => tracing::debug!("hook: frame_settings_mgr_apply at title+{:#x} (settings)", f.rva),
        Err(e) => {
            tracing::warn!("settings: frame_settings_mgr_apply at title+{:#x} not placed: {e}; the title's settings are not changed", f.rva);
            return;
        }
    }
    let f = &m.needs_update;
    // SAFETY: as above.
    let live = match unsafe {
        larp_loader::detour(base + f.rva, f.entry, f.rip_relative, settings_asked as *const () as usize, &SETTINGS_ASK)
    } {
        Ok(()) => {
            tracing::debug!("hook: frame_settings_mgr_needs_update at title+{:#x} (settings changed while the title runs)", f.rva);
            true
        }
        Err(e) => {
            tracing::warn!("settings: frame_settings_mgr_needs_update at title+{:#x} not placed: {e}; every change waits for the next start", f.rva);
            false
        }
    };
    #[cfg(feature = "diagnostics")]
    {
        let f = &m.update;
        // SAFETY: as above.
        match unsafe {
            larp_loader::detour(base + f.rva, f.entry, f.rip_relative, settings_updated as *const () as usize, &SETTINGS_UPDATE)
        } {
            Ok(()) => tracing::debug!("hook: frame_settings_mgr_update at title+{:#x} (counted)", f.rva),
            Err(e) => tracing::debug!("settings: frame_settings_mgr_update at title+{:#x} not placed: {e}; its calls are not counted", f.rva),
        }
    }
    larp_hle::settings::hooked(m, live);
}

/// Mip streaming's decisions as they were, for the diagnostics counts
/// (`larp_gpu::texevents::mips`): add entry, eligible, lower caps,
/// records' expiry, handle release, record init, owner band (the swap-in's
/// count is taken by its replacement, `crate::mips`).
#[cfg(feature = "diagnostics")]
static MIP_COUNTS: [AtomicUsize; 7] = [const { AtomicUsize::new(0) }; 7];

/// # Safety
/// Slot `i` of [`MIP_COUNTS`] holds the function as it was, of type `F`.
#[cfg(feature = "diagnostics")]
unsafe fn mip_original<F: Copy>(i: usize) -> F {
    let at = MIP_COUNTS[i].load(Ordering::Acquire);
    // SAFETY: by the contract, a function pointer of type `F`.
    unsafe { std::mem::transmute_copy(&at) }
}

/// In place of `tex_mip_job_add_entry_q(job, texinfo, target, prio)`:
/// four register arguments, nothing read above its return address; `rax`
/// (0 added, 1 the job's pages, 2 its ring) passed back.
#[cfg(feature = "diagnostics")]
extern "system" fn mip_add_entry(job: u64, texinfo: u64, target: u64, prio: u64) -> u64 {
    use larp_hle::texevents::mips;
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 = unsafe { mip_original(0) };
    let queued = mips::queued(texinfo as usize);
    let outcome = original(job, texinfo, target, prio);
    mips::asked(texinfo as usize, target as u8, queued, outcome as u32);
    outcome
}

/// In place of `tex_mip_request_eligible_q(class, slot, job, target,
/// force)`: the fifth argument is on the stack and is passed on there;
/// the result is al.
#[cfg(feature = "diagnostics")]
extern "system" fn mip_eligible(class: u64, slot: u64, job: u64, target: u64, force: u64) -> u64 {
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64, u64, u64, u64, u64) -> u64 = unsafe { mip_original(1) };
    let result = original(class, slot, job, target, force);
    larp_hle::texevents::mips::eligible(
        class as u32,
        slot as u16,
        job as usize,
        target as u8,
        force as u8 != 0,
        result as u8 != 0,
    );
    result
}

/// In place of `tex_stream_budget_lower_caps(&saved, shortfall, lo, hi)`.
#[cfg(feature = "diagnostics")]
extern "system" fn mip_lower_caps(saved: u64, shortfall: u64, lo: u64, hi: u64) -> u64 {
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 = unsafe { mip_original(2) };
    let read = || {
        if saved == 0 {
            return 0;
        }
        // SAFETY: the title's i64 the function adds to, alive through its call.
        unsafe { (saved as *const i64).read_unaligned() }
    };
    let before = read();
    let result = original(saved, shortfall, lo, hi);
    larp_hle::texevents::mips::lowered(shortfall as i64, read().wrapping_sub(before));
    result
}

/// In place of `tex_stream_records_expire_q(map)`: the thread marked while
/// it runs.
#[cfg(feature = "diagnostics")]
extern "system" fn mip_expire(map: u64) -> u64 {
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64) -> u64 = unsafe { mip_original(3) };
    larp_hle::texevents::mips::expiring(true);
    let result = original(map);
    larp_hle::texevents::mips::expiring(false);
    result
}

/// In place of `tex_stream_handle_release(&handle)`: a live handle counted
/// before the call (which clears it).
#[cfg(feature = "diagnostics")]
extern "system" fn mip_release(handle: u64) -> u64 {
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64) -> u64 = unsafe { mip_original(4) };
    // SAFETY: the title's handle dword, alive through its own call.
    if handle != 0 && unsafe { (handle as *const u32).read_unaligned() } & 0x1FFF_FFFF != 0 {
        larp_hle::texevents::mips::released();
    }
    original(handle)
}

/// In place of `tex_stream_record_init_q`: seven arguments, the last three
/// on the stack (the sixth a float, passed on by its bits).
#[cfg(feature = "diagnostics")]
extern "system" fn mip_record_init(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64) -> u64 {
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64, u64, u64, u64, u64, u64, u64) -> u64 = unsafe { mip_original(5) };
    larp_hle::texevents::mips::record_made();
    original(a, b, c, d, e, f, g)
}

/// In place of `tex_stream_owner_set_band(owner, band)`: the owner's band
/// (+13 bits 4-6) read before the call.
#[cfg(feature = "diagnostics")]
extern "system" fn mip_set_band(owner: u64, band: u64) -> u64 {
    // SAFETY: the function as it was (`mip_counts`).
    let original: extern "system" fn(u64, u64) -> u64 = unsafe { mip_original(6) };
    // SAFETY: the title's owner, alive through its own call.
    let old = if owner != 0 { (unsafe { (owner as *const u8).add(13).read() } >> 4) & 7 } else { 4 };
    larp_hle::texevents::mips::band_set(old, band as u8);
    original(owner, band)
}

/// Diagnostics builds: detours mip streaming's decisions and the stream
/// records' life in the image at `base`, if it is a build we have them
/// for, for the counts that follow each mip slot and the stream memory's
/// state (`larp_gpu::texevents::mips`). Call before the title runs.
#[cfg(feature = "diagnostics")]
pub fn mip_counts(blake3_hex: &str, base: usize) {
    let Some(m) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.mip_counts) else {
        tracing::debug!("hook: none for this build (mip counts): mip slots are not followed");
        return;
    };
    larp_hle::texevents::mips::hooked(larp_hle::texevents::mips::Globals {
        slots: base + m.slots,
        classes: base + m.classes,
        limits: base + m.limits,
        starved: base + m.starved,
        pressure: base + m.pressure,
        reserve: base + m.reserve,
        used: base + m.used,
        budget: base + m.budget,
        step: base + m.step,
        view: base + m.view,
        scales: base + m.scales,
        mip_bias: base + m.mip_bias,
        motion: base + m.motion,
    });
    let detours: [(&str, &larp_game::hooks::Function, usize); 7] = [
        ("tex_mip_job_add_entry_q", &m.add_entry, mip_add_entry as *const () as usize),
        ("tex_mip_request_eligible_q", &m.eligible, mip_eligible as *const () as usize),
        ("tex_stream_budget_lower_caps", &m.lower_caps, mip_lower_caps as *const () as usize),
        ("tex_stream_records_expire_q", &m.expire, mip_expire as *const () as usize),
        ("tex_stream_handle_release", &m.release, mip_release as *const () as usize),
        ("tex_stream_record_init_q", &m.record_init, mip_record_init as *const () as usize),
        ("tex_stream_owner_set_band", &m.set_band, mip_set_band as *const () as usize),
    ];
    for (i, (name, f, hook)) in detours.into_iter().enumerate() {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, &MIP_COUNTS[i]) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (mip counts)", f.rva),
            Err(e) => tracing::debug!("hook: {name} at title+{:#x} not placed: {e} (mip counts)", f.rva),
        }
    }
}

/// `tex_bink_writeback_frame_planes` as it was, and where its player's
/// fields are (`larp_game::hooks::VideoPlanes`).
static WRITEBACK: AtomicUsize = AtomicUsize::new(0);
static VIDEO_FIELDS: [AtomicUsize; 9] = [const { AtomicUsize::new(0) }; 9];

/// In place of `tex_bink_writeback_frame_planes(player)`: the function
/// itself (it only writes cache lines back), then, as it decides, the
/// present planes of the set just decoded are told to the texture events
/// (`larp_gpu::texevents::video_written`) with their window-A pointers,
/// or why it did nothing. Wrapped: one argument in rcx, nothing read above
/// its return address; the other argument registers are passed on as they
/// come and `rax` is passed back.
extern "system" fn planes_written_back(player: u64, b: u64, c: u64, d: u64) -> u64 {
    use larp_hle::texevents::VideoSkip;
    // SAFETY: the function as it was.
    let original: extern "system" fn(u64, u64, u64, u64) -> u64 =
        unsafe { std::mem::transmute(WRITEBACK.load(Ordering::Acquire)) };
    let result = original(player, b, c, d);
    let field = |i: usize| VIDEO_FIELDS[i].load(Ordering::Relaxed);
    let [no_textures_at, state_at, playing, set_at, sets_at, set_stride, plane_stride, sets, planes] =
        std::array::from_fn(field);
    let p = player as *const u8;
    if p.is_null() {
        return result;
    }
    // SAFETY: the player the title passed, alive through its own call; the
    // offsets are the build's (`VideoPlanes`).
    let (no_textures, state) = unsafe { (p.add(no_textures_at).read(), p.add(state_at).read()) };
    if no_textures != 0 {
        larp_hle::texevents::video_skipped(VideoSkip::NoTextures);
        return result;
    }
    if usize::from(state) != playing {
        larp_hle::texevents::video_skipped(VideoSkip::NotPlaying);
        return result;
    }
    // SAFETY: as above.
    let set = unsafe { p.add(set_at).cast::<u32>().read_unaligned() };
    if set as usize >= sets {
        larp_hle::texevents::video_skipped(VideoSkip::SetIndex);
        return result;
    }
    let mut present = Vec::with_capacity(planes);
    for plane in 0..planes {
        // SAFETY: as above: the set's planes, 16 bytes each.
        let (buffer, allocate) = unsafe {
            let at = p.add(sets_at + set_stride * set as usize + plane_stride * plane);
            (at.cast::<u64>().read_unaligned(), at.add(8).cast::<u32>().read_unaligned())
        };
        if allocate != 0 && buffer != 0 {
            present.push((plane as u32, buffer as usize));
        }
    }
    larp_hle::texevents::video_written(pager_windows(), player as usize, set, &present);
    result
}

/// Detours the video player's write-back of a decoded frame's planes in
/// the image at `base`, if it is a build we have it for and the pager's
/// windows are known (`streamed_final` placed its detours: the plane
/// pointers are window-A addresses): each plane of the set just decoded
/// goes up whole into the host textures at its window-B address
/// (`larp_gpu::texevents`). Call after `streamed_final`, before the
/// title runs.
pub fn video_planes(blake3_hex: &str, base: usize) {
    let Some(v) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.video_planes) else {
        tracing::warn!("hook: none for this build (video planes): video planes get no statement of their write-back (texture events)");
        return;
    };
    if WINDOW_GLOBALS[0].load(Ordering::Relaxed) == 0 {
        tracing::warn!(
            "hook: tex_bink_writeback_frame_planes not placed: the pager's windows are not known; video \
             planes get no statement of their write-back (texture events)"
        );
        return;
    }
    let fields = [
        v.no_textures_at,
        v.state_at,
        usize::from(v.playing),
        v.set_at,
        v.sets_at,
        v.set_stride,
        v.plane_stride,
        v.sets as usize,
        v.planes as usize,
    ];
    for (slot, value) in VIDEO_FIELDS.iter().zip(fields) {
        slot.store(value, Ordering::Relaxed);
    }
    let f = &v.writeback;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe {
        larp_loader::detour(base + f.rva, f.entry, f.rip_relative, planes_written_back as *const () as usize, &WRITEBACK)
    } {
        Ok(()) => tracing::debug!("hook: tex_bink_writeback_frame_planes at title+{:#x} (texture events)", f.rva),
        Err(e) => tracing::warn!(
            "hook: tex_bink_writeback_frame_planes at title+{:#x} not placed: {e}; video planes get no \
             statement of their write-back (texture events)",
            f.rva
        ),
    }
}

/// TEMPORARY (phone audio): `aud_speech_line_play_q` and the two speech
/// prepares as they were.
#[cfg(feature = "diagnostics")]
static LINE_PLAY: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "diagnostics")]
static PREPARE_SOUND: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "diagnostics")]
static PREPARE_WITH_DSP: AtomicUsize = AtomicUsize::new(0);

/// A title string of at most 96 bytes, or `-` for a null pointer.
#[cfg(feature = "diagnostics")]
fn title_str(at: usize) -> String {
    if at == 0 {
        return "-".into();
    }
    // SAFETY: a string the title reads in the same function.
    let bytes = (0..96).map(|i| unsafe { ((at + i) as *const u8).read() }).take_while(|&b| b != 0);
    String::from_utf8_lossy(&bytes.collect::<Vec<_>>()).into_owned()
}

/// In place of `aud_speech_line_play_q(line, params)`: the function, and a
/// line naming the line, its volume type and route, the player index the
/// route set, the result and the speech sound and owner it made, which the
/// prepare lines name.
#[cfg(feature = "diagnostics")]
extern "system" fn speech_line_play(line: usize, params: usize) -> u64 {
    // SAFETY: the function as it was.
    let original: extern "system" fn(usize, usize) -> u64 = unsafe { std::mem::transmute(LINE_PLAY.load(Ordering::Acquire)) };
    // SAFETY: the title's line and its sound parameters, which the function reads.
    let ((context, other, kind), route, player) = unsafe {
        let desc = ((line + 48) as *const usize).read();
        let names = if desc == 0 {
            ("-".to_string(), "-".to_string(), u32::MAX)
        } else {
            (
                title_str((desc as *const usize).read()),
                title_str(((desc + 8) as *const usize).read()),
                ((desc + 16) as *const u32).read(),
            )
        };
        (names, ((params + 96) as *const u32).read(), ((params + 404) as *const u8).read())
    };
    let result = original(line, params);
    // SAFETY: as above; the sound the function stored, live unless its state is 6.
    let (sound, owner) = unsafe {
        let sound = ((line + 24) as *const usize).read();
        let live = sound != 0 && ((sound + 532) as *const u32).read() != 6;
        (sound, if live { ((sound + 456) as *const usize).read() } else { 0 })
    };
    tracing::debug!(
        %context,
        %other,
        volume_type = kind,
        route = format_args!("{route:#010x}"),
        player,
        played = result as u8,
        sound = format_args!("{sound:#x}"),
        owner = format_args!("{owner:#x}"),
        "speech line"
    );
    result
}

/// The last result each speech owner's prepare gave, by function.
#[cfg(feature = "diagnostics")]
fn speech_prepared(which: &'static str, owner: usize, slot: usize, result: u32) {
    static LAST: std::sync::Mutex<Option<std::collections::HashMap<(&'static str, usize), u32>>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let before = last.get_or_insert_with(Default::default).insert((which, owner), result);
    if before != Some(result) {
        tracing::debug!(
            owner = format_args!("{owner:#x}"),
            slot = format_args!("{slot:#x}"),
            before = ?before,
            result,
            "speech {which}: result changed (0 ready, 1 pending, 2 failed)"
        );
    }
}

#[cfg(feature = "diagnostics")]
extern "system" fn speech_prepare_sound(owner: usize, slot: usize, a3: usize) -> u64 {
    // SAFETY: the function as it was.
    let original: extern "system" fn(usize, usize, usize) -> u64 = unsafe { std::mem::transmute(PREPARE_SOUND.load(Ordering::Acquire)) };
    let result = original(owner, slot, a3);
    speech_prepared("prepare", owner, slot, result as u32);
    result
}

#[cfg(feature = "diagnostics")]
extern "system" fn speech_prepare_with_dsp(owner: usize, slot: usize, a3: usize) -> u64 {
    // SAFETY: the function as it was.
    let original: extern "system" fn(usize, usize, usize) -> u64 = unsafe { std::mem::transmute(PREPARE_WITH_DSP.load(Ordering::Acquire)) };
    let result = original(owner, slot, a3);
    speech_prepared("prepare with DSP presets", owner, slot, result as u32);
    result
}

/// TEMPORARY (phone audio): detours the title's speech line play and its
/// speech prepares, in a diagnostics build, to log what each line does.
/// Call before the title runs.
#[cfg(feature = "diagnostics")]
pub fn speech(blake3_hex: &str, base: usize) {
    let Some(s) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.speech) else {
        tracing::warn!("hook: none for this build (speech): no speech lines are logged");
        return;
    };
    let hooks: [(&str, larp_game::hooks::Function, usize, &AtomicUsize); 3] = [
        ("aud_speech_line_play_q", s.line_play, speech_line_play as *const () as usize, &LINE_PLAY),
        ("aud_speech_prepare_sound_q", s.prepare_sound, speech_prepare_sound as *const () as usize, &PREPARE_SOUND),
        ("aud_speech_prepare_with_dsp_q", s.prepare_with_dsp, speech_prepare_with_dsp as *const () as usize, &PREPARE_WITH_DSP),
    ];
    for (name, f, hook, original) in hooks {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            Ok(()) => tracing::debug!("hook: {name} at title+{:#x} (speech lines)", f.rva),
            Err(e) => tracing::warn!("hook: {name} at title+{:#x} not placed: {e} (speech lines)", f.rva),
        }
    }
}

// geneva (20 Dec 2026): fewer people and vehicles. From VODKA (skuza-oss/vodka, GPL-3.0, its
// `apps/larp/src/hooks.rs` `population`): each of the title's density getters is detoured to a
// stub that calls it and multiplies what it returns by a scale kept here.
static ORIG_PED_DESIRED_SCALE: AtomicUsize = AtomicUsize::new(0);
static ORIG_PED_DENSITY: AtomicUsize = AtomicUsize::new(0);
static ORIG_PED_SCENARIO_DENSITY: AtomicUsize = AtomicUsize::new(0);
static ORIG_VEHICLE_DENSITY: AtomicUsize = AtomicUsize::new(0);
static ORIG_VEHICLE_PARKED_DENSITY: AtomicUsize = AtomicUsize::new(0);

static HOOK_CROWD_CAP: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());
static HOOK_CROWD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());
static HOOK_TRAFFIC: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1.0_f32.to_bits());

macro_rules! pop_density_hook {
    ($name:ident, $orig:ident, $scale:ident) => {
        #[unsafe(naked)]
        extern "C" fn $name() {
            core::arch::naked_asm!(
                "pushfq",
                "sub rsp, 0x20",
                "call qword ptr [rip + {orig}]",
                "vmulss xmm0, xmm0, dword ptr [rip + {scale}]",
                "add rsp, 0x20",
                "popfq",
                "ret",
                orig = sym $orig,
                scale = sym $scale,
            )
        }
    };
}

pop_density_hook!(ped_desired_scale_hook, ORIG_PED_DESIRED_SCALE, HOOK_CROWD_CAP);
pop_density_hook!(ped_density_hook, ORIG_PED_DENSITY, HOOK_CROWD);
pop_density_hook!(ped_scenario_density_hook, ORIG_PED_SCENARIO_DENSITY, HOOK_CROWD);
pop_density_hook!(vehicle_density_hook, ORIG_VEHICLE_DENSITY, HOOK_TRAFFIC);
pop_density_hook!(vehicle_parked_density_hook, ORIG_VEHICLE_PARKED_DENSITY, HOOK_TRAFFIC);

/// `crowd_density` and `traffic_density` (0 to 1.5): the title's population density getters in the
/// image at `base` are detoured so that fewer (or more) pedestrians and vehicles are about. With
/// neither set nothing is detoured. A group (people, vehicles) acts only when all its hooks were
/// placed; one not asked for stays at 1.
pub fn population(blake3_hex: &str, base: usize) {
    let cfg = larp_core::config::active();
    let (crowd, traffic) = (cfg.crowd_density.map(|v| v as f32), cfg.traffic_density.map(|v| v as f32));
    // (`live_tune` may ask for either later: the getters are detoured for it too.)
    if crowd.is_none() && traffic.is_none() && cfg.live_tune.is_none() {
        return;
    }
    let live = cfg.live_tune.is_some();
    let Some(p) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.population) else {
        tracing::warn!("hook: none for this build (population): crowd_density and traffic_density do nothing");
        larp_hle::population::mark_hooked(false, false);
        return;
    };
    let place = |group: &[(&str, larp_game::hooks::Function, usize, &AtomicUsize)]| -> bool {
        group.iter().all(|&(name, f, hook, original)| {
            // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
            // code runs yet.
            match unsafe { larp_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
                Ok(()) => {
                    tracing::debug!("hook: {name} at title+{:#x} (population)", f.rva);
                    true
                }
                Err(e) => {
                    tracing::warn!("hook: {name} at title+{:#x} not placed: {e} (population)", f.rva);
                    false
                }
            }
        })
    };
    let crowd_ok = (crowd.is_some() || live)
        && place(&[
            ("ped desired scale", p.ped_desired_scale, ped_desired_scale_hook as *const () as usize, &ORIG_PED_DESIRED_SCALE),
            ("ped density", p.ped_density, ped_density_hook as *const () as usize, &ORIG_PED_DENSITY),
            ("ped scenario density", p.ped_scenario_density, ped_scenario_density_hook as *const () as usize, &ORIG_PED_SCENARIO_DENSITY),
        ]);
    let traffic_ok = (traffic.is_some() || live)
        && place(&[
            ("vehicle density", p.vehicle_density, vehicle_density_hook as *const () as usize, &ORIG_VEHICLE_DENSITY),
            ("vehicle parked density", p.vehicle_parked_density, vehicle_parked_density_hook as *const () as usize, &ORIG_VEHICLE_PARKED_DENSITY),
        ]);
    larp_hle::population::set_crowd(crowd);
    larp_hle::population::set_traffic(traffic);
    larp_hle::population::mark_hooked(crowd_ok, traffic_ok);
    larp_hle::population::set_hook_targets(&HOOK_CROWD_CAP, &HOOK_CROWD, &HOOK_TRAFFIC);
    tracing::info!(
        ?crowd,
        ?traffic,
        crowd_ok,
        traffic_ok,
        "population: the title's density getters are scaled (crowd_density, traffic_density)"
    );
}

/// Where the image is and what `picture_edges` found in it.
static PICTURE_EDGES: std::sync::OnceLock<(usize, larp_game::hooks::PictureEdges)> = std::sync::OnceLock::new();

/// In place of the title's function that makes the settings of the picture's effects, at its one call.
extern "system" fn picture_settings_made(a: u64, b: u64, c: u64, d: u64) -> u64 {
    // (Set before the call was sent here.)
    let Some(&(base, p)) = PICTURE_EDGES.get() else { return 0 };
    // SAFETY: the function that call named, in the mapped image; it takes nothing, and what the call had is passed on.
    let own = unsafe { std::mem::transmute::<usize, extern "system" fn(u64, u64, u64, u64) -> u64>(base + p.makes) };
    // SAFETY: the title's array and lists in the mapped image. The hour's values are made before this job and no other
    // code of the title names those that change here.
    unsafe { larp_hle::edges::around((base + p.values) as *mut f32, p.asked.map(|at| (base + at) as *const u8), || own(a, b, c, d)) }
}

/// Where the title keeps the bias of its textures, so that a trial can have its samplers made anew (`larp_gpu::sampler`). Call before the
/// title runs.
pub fn texture_bias(blake3_hex: &str, base: usize) {
    if let Some(m) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.mip_counts) {
        larp_hle::sampler::title_keeps_its_bias_at(base + m.mip_bias);
    }
}

/// geneva (28 Dec 2026): `vignette` and `dark_edges` (`larp_gpu::edges`): the one call of the title's function that makes the
/// settings of the picture's effects from the hour's values is sent through the layer. With neither setting given
/// nothing is changed. Call before the title runs.
pub fn picture_edges(blake3_hex: &str, base: usize) {
    let cfg = larp_core::config::active();
    if cfg.vignette.is_none() && cfg.dark_edges.is_none() {
        return;
    }
    let Some(p) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.picture_edges) else {
        tracing::warn!("hook: none for this build (the picture's rim): vignette and dark_edges do nothing");
        return;
    };
    for (number, name) in p.known {
        // SAFETY: the table is for this exact image (its hash), mapped at `base`: a read of its constants.
        let found = unsafe { ((base + p.names + 24 * number) as *const [u32; 2]).read_unaligned() };
        if found != [number as u32, name] {
            tracing::warn!("hook: the hour's value {number:#x} is {found:x?} in the title's table, not {name:#x}: vignette and dark_edges do nothing");
            return;
        }
    }
    if PICTURE_EDGES.set((base, p)).is_err() {
        return;
    }
    // SAFETY: a direct call of this exact image, compared by `call_site`; the function there has the called one's
    // signature; no title code runs yet.
    match unsafe { larp_loader::call_site(base + p.call.rva, &p.call.bytes, picture_settings_made as *const () as usize) } {
        Ok(()) => larp_hle::edges::placed(),
        Err(e) => tracing::warn!("hook: the call at title+{:#x} not changed: {e}: vignette and dark_edges do nothing", p.call.rva),
    }
}

static ORIG_SLOT_FREE: AtomicUsize = AtomicUsize::new(0);
/// Where the pointer to the slot table and the number of owners' slots are, in the mapped image.
static SLOT_TABLE: AtomicUsize = AtomicUsize::new(0);
static SLOTS_OWNED: AtomicUsize = AtomicUsize::new(0);
static EMPTY_SLOTS_FREED: AtomicUsize = AtomicUsize::new(0);

/// Whether slot `slot`, one of the `owned` first of the table, holds nothing: `links` its next and
/// previous range as they lie in its record, `size` its size.
fn slot_empty(slot: u16, owned: u16, links: u32, size: u32) -> bool {
    slot < owned && links == u32::MAX && size == 0
}

/// In place of the title's `free(slot)` ([`larp_game::hooks::BlockSlots`]): nothing for a slot that
/// holds nothing, else the title's own.
extern "system" fn slot_free(slot: u32) {
    let number = slot as u16;
    // SAFETY: the two places are the title's own variables, set before the hook was placed; it calls
    // this under the lock that guards the table, with a slot of the table, whose record it reads next.
    let empty = unsafe {
        let table = *(SLOT_TABLE.load(Ordering::Relaxed) as *const *const u8);
        let owned = *(SLOTS_OWNED.load(Ordering::Relaxed) as *const u16);
        number < owned && !table.is_null() && {
            let record = table.add(usize::from(number) * 20);
            slot_empty(number, owned, record.cast::<u32>().read_unaligned(), record.add(12).cast::<u32>().read_unaligned())
        }
    };
    if empty {
        let n = EMPTY_SLOTS_FREED.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(slot = number, times = n, "block slots: a slot that holds nothing was freed; left as it is");
        }
        return;
    }
    // SAFETY: the detour's way into the title's function, set when it was placed.
    let original: extern "system" fn(u32) = unsafe { std::mem::transmute(ORIG_SLOT_FREE.load(Ordering::Acquire)) };
    original(slot);
}

/// The title's range allocator in the image at `base` frees a slot that holds nothing without
/// following its missing neighbours ([`larp_game::hooks::BlockSlots`]).
pub fn block_slots(blake3_hex: &str, base: usize) {
    let Some(s) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.block_slots) else {
        return;
    };
    SLOT_TABLE.store(base + s.table, Ordering::Relaxed);
    SLOTS_OWNED.store(base + s.owned, Ordering::Relaxed);
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title code runs yet.
    match unsafe { larp_loader::detour(base + s.free.rva, s.free.entry, s.free.rip_relative, slot_free as *const () as usize, &ORIG_SLOT_FREE) } {
        Ok(()) => tracing::info!("hook: slot free at title+{:#x} (block slots)", s.free.rva),
        Err(e) => tracing::warn!("hook: slot free at title+{:#x} not placed: {e} (block slots)", s.free.rva),
    }
}

#[cfg(test)]
mod tests {
    use super::{entity_types, skip_list, slot_empty};

    #[test]
    fn only_a_slot_of_an_owner_with_no_range_is_empty() {
        assert!(slot_empty(0, 2800, u32::MAX, 0), "the crash of 22 December");
        assert!(slot_empty(2799, 2800, u32::MAX, 0));
        assert!(!slot_empty(2800, 2800, u32::MAX, 0), "a free range's record");
        assert!(!slot_empty(5, 2800, u32::MAX, 64), "the only range there is");
        assert!(!slot_empty(5, 2800, 0x0AF0_FFFF, 0), "one neighbour");
        assert!(!slot_empty(5, 2800, 0xFFFF_0AF1, 0), "the other");
    }

    #[test]
    fn entity_types_take_numbers_and_ranges_and_never_characters() {
        assert_eq!(entity_types("12,13"), (1 << 12) | (1 << 13));
        assert_eq!(entity_types("1, 12-13"), (1 << 1) | (1 << 12) | (1 << 13));
        assert_eq!(entity_types("2-4"), (1 << 2) | (1 << 4), "type 3, characters, is never dropped");
        assert_eq!(entity_types("16, x, 9-3"), 0);
        assert_eq!(entity_types(""), 0);
    }

    #[test]
    fn skip_list_takes_numbers_and_ranges() {
        let skip = skip_list("21, 23-26 47");
        let listed: Vec<usize> = (0..256).filter(|&id| skip[id]).collect();
        assert_eq!(listed, [21, 23, 24, 25, 26, 47]);
    }

    #[test]
    fn skip_list_leaves_out_what_is_not_a_phase() {
        let skip = skip_list("300, -1, 9-3, shadows, 255, 0");
        let listed: Vec<usize> = (0..256).filter(|&id| skip[id]).collect();
        assert_eq!(listed, [0, 255]);
        assert!(skip_list("").iter().all(|&s| !s), "unset: nothing skipped");
    }
}
