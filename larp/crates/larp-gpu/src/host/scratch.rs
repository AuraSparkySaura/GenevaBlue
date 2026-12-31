/// One in [`ALIVE`]`[0]` while it lives (a host list), and one in
/// [`LISTS`]`[3]` until it is first reset.
struct Counted {
    /// Not reset since it was made.
    fresh: std::sync::atomic::AtomicBool,
}

impl Counted {
    fn new() -> Counted {
        RUNTIME.alive[0].fetch_add(1, Ordering::Relaxed);
        RUNTIME.lists[3].fetch_add(1, Ordering::Relaxed);
        Counted {
            fresh: std::sync::atomic::AtomicBool::new(true),
        }
    }

    /// The list is reset: it is in use.
    fn used(&self) {
        if self.fresh.swap(false, Ordering::Relaxed) {
            RUNTIME.lists[3].fetch_sub(1, Ordering::Relaxed);
        }
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        RUNTIME.alive[0].fetch_sub(1, Ordering::Relaxed);
        self.used();
    }
}

/// A chunk of upload memory for lists' scratch data: the buffer, its
/// mapping and its host GPU address.
struct Chunk {
    buffer: ID3D12Resource,
    data: usize,
    gpu: u64,
    /// In a GPU upload heap ([`SCRATCH_ON_CARD`]): the card may copy into it
    /// ([`fill_late`]); an upload heap's buffer may only be read.
    card: bool,
    /// A small one made to be kept for good ([`spare_of`]).
    kept: bool,
}

// SAFETY: a D3D12 resource (free-threaded) and its persistent mapping,
// written only by the list that holds the chunk.
unsafe impl Send for Chunk {}

/// Upload chunks handed out front to back: the chunks (each with its
/// bytes), the one in use and the bytes used in it.
#[derive(Default)]
struct Scratch {
    chunks: Vec<(Chunk, u64)>,
    current: usize,
    used: u64,
}

// SAFETY: the chunk pointers are persistent mappings of upload buffers.
unsafe impl Send for Scratch {}

impl Drop for Scratch {
    fn drop(&mut self) {
        give_chunks(std::mem::take(&mut self.chunks));
    }
}

const SCRATCH_CHUNK: u64 = 4 << 20;
/// A list's first chunk: most
/// lists put a few constants or a rectangle's corners there, and every
/// list that did took 4 MiB of the PC's memory for it.
///
/// geneva (27 Dec 2026): 64 KiB, the least a buffer is placed on. Some hundreds of lists hold one at once.
const SCRATCH_FIRST: u64 = 64 << 10;
/// The chunk behind a first one of [`SCRATCH_FIRST`], and the first of a list that asks for more than that at once.
/// The one behind it is [`SCRATCH_CHUNK`], so that a list's scratch memory moves on to a large chunk after two small
/// ones at most: a stage's table lists are gathered into one chunk in three rounds (`crate::draw`), which a row of
/// small chunks would not do.
const SCRATCH_SECOND: u64 = 256 << 10;
/// The most bytes of chunks kept while no list holds them: of the large ones, of the small ones of the old way (test
/// flag `plain_scratch`) and of the small ones kept for good, first and second pieces.
///
/// geneva (27 Dec 2026): each has a limit of its own. Under one for both the large ones filled it, and up to 46 small
/// ones a frame were made and freed. A limit of 48 MiB for the small ones was 192 of them, fewer than a frame has in
/// use, and 100 to 470 a frame were made and freed: each makes the card forget the addresses it has looked up
/// (`crate::made`). The last two limits are not meant to be reached in steady play: 1024 first pieces, 512 second ones.
const SPARE_MOST: [u64; 4] = [128 << 20, 48 << 20, 64 << 20, 128 << 20];

/// Which of the four a chunk of `size` bytes is; `kept`: [`Chunk::kept`].
fn spare_of(size: u64, kept: bool) -> usize {
    match (size <= SCRATCH_SECOND, kept) {
        (false, _) => 0,
        (true, false) => 1,
        (true, true) => 2 + usize::from(size > SCRATCH_FIRST),
    }
}

/// The size of the next chunk of a list that has `chunks` of them, the first of `held` bytes, and asks for `len` bytes
/// that none of them has room for; `first`: the size of a first one.
fn next_chunk(len: u64, chunks: usize, held: u64, first: u64) -> u64 {
    if chunks == 0 && len <= first {
        first
    } else if len <= SCRATCH_SECOND && (chunks == 0 || chunks == 1 && held < SCRATCH_SECOND) {
        SCRATCH_SECOND
    } else {
        SCRATCH_CHUNK
    }
}

/// geneva (27 Dec 2026): test flag `plain_scratch`: small chunks are committed buffers of 256 KiB, kept up to 48 MiB.
static PLAIN_SCRATCH: crate::trial::Quick = crate::trial::Quick::new("plain_scratch");
/// geneva (27 Dec 2026): test flag `scratch_256`: first chunks of 256 KiB, kept for good all the same.
static SCRATCH_256: crate::trial::Quick = crate::trial::Quick::new("scratch_256");

fn first_size() -> u64 {
    if PLAIN_SCRATCH.on() || SCRATCH_256.on() { SCRATCH_SECOND } else { SCRATCH_FIRST }
}

/// Lists given back that had taken scratch memory, since the last line of `crate::made`, by the bytes they had used of
/// it (the ends of chunks passed over count as used): at most 64 KiB, at most 256 KiB, more.
static SCRATCH_USED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

pub(crate) fn scratch_used() -> [u64; 3] {
    std::array::from_fn(|i| SCRATCH_USED[i].swap(0, Ordering::Relaxed))
}

/// geneva (28 Dec 2026): for the memory line of every build: host lists there are, the bytes of their scratch chunks,
/// and of those the bytes no list holds ([`Spare`]).
pub(crate) fn lists_held() -> [u64; 3] {
    [0, 2, 4].map(|i: usize| RUNTIME.alive[i].load(Ordering::Relaxed))
}

impl Scratch {
    /// Counts what the list used into [`SCRATCH_USED`], before it is given back.
    fn note_used(&self) {
        if self.chunks.is_empty() {
            return;
        }
        let used = self.chunks.iter().take(self.current).map(|c| c.1).sum::<u64>() + self.used;
        let which = usize::from(used > SCRATCH_FIRST) + usize::from(used > SCRATCH_SECOND);
        SCRATCH_USED[which].fetch_add(1, Ordering::Relaxed);
    }
}

/// A small chunk as a placed buffer of a heap that stays (`crate::heaps`): making one asks the graphics kernel for
/// nothing while a heap has room. It is a buffer of its own, so that its barriers and its views are its own, as a
/// committed one's are. Its bytes are not zeroed, and need not be: a chunk taken again holds the last list's.
#[track_caller]
fn scratch_piece(host: &Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    let buffer = crate::heaps::buffer(
        &host.device,
        crate::heaps::Kind::Mapped,
        Pool::Bind,
        size,
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_FLAG_NONE,
    )?;
    let mut data = std::ptr::null_mut();
    // SAFETY: a live buffer in memory the CPU maps, mapped whole.
    unsafe { buffer.Map(0, None, Some(&mut data)) }.ok()?;
    note_buffer("mapped in the card's memory", &buffer, size);
    RUNTIME.scratch_on_card[0].fetch_add(1, Ordering::Relaxed);
    RUNTIME.scratch_on_card[1].fetch_add(size, Ordering::Relaxed);
    Some((buffer, data.cast()))
}

#[cfg(test)]
mod scratch_tests {
    use super::*;

    #[test]
    fn a_list_moves_on_to_a_large_chunk_after_two_small_ones() {
        let (first, second, large) = (SCRATCH_FIRST, SCRATCH_SECOND, SCRATCH_CHUNK);
        assert_eq!(next_chunk(256, 0, 0, first), first);
        assert_eq!(next_chunk(first, 0, 0, first), first);
        assert_eq!(next_chunk(first + 256, 0, 0, first), second);
        assert_eq!(next_chunk(second + 256, 0, 0, first), large);
        assert_eq!(next_chunk(256, 1, first, first), second);
        assert_eq!(next_chunk(256, 2, first, first), large);
        assert_eq!(next_chunk(256, 1, second, first), large);
        // As before: first chunks of 256 KiB, then large ones.
        assert_eq!(next_chunk(256, 0, 0, second), second);
        assert_eq!(next_chunk(256, 1, second, second), large);
        assert_eq!([spare_of(first, true), spare_of(second, true), spare_of(second, false)], [2, 3, 1]);
        assert_eq!([spare_of(large, true), spare_of(large, false)], [0, 0]);
    }

    #[test]
    #[ignore = "D3D12 device, no game or cached shader input"]
    fn a_small_chunk_given_back_is_the_next_one() {
        let host = host().expect("graphics device");
        let one = take_chunk(host, SCRATCH_FIRST).expect("a chunk");
        assert!(one.card && one.kept, "a piece in the card's memory");
        let data = one.data;
        // SAFETY: a mapped buffer of that size nothing else uses.
        unsafe { std::ptr::write_bytes(data as *mut u8, 0xA5, SCRATCH_FIRST as usize) };
        give_chunks(vec![(one, SCRATCH_FIRST)]);
        let two = take_chunk(host, SCRATCH_FIRST).expect("a chunk");
        assert_eq!(two.data, data);
        give_chunks(vec![(two, SCRATCH_FIRST)]);
    }
}

// Lists share their scratch chunks: a list takes a chunk when it first
// needs one, a small one first, and gives all of them back when it is
// reset or dropped, for the next list ([`SPARE`]). A list that kept every
// chunk it ever took (4 MiB each) for as long as it lived, used or not,
// and the host lists of held submissions, which live for one submission,
// each making theirs anew: some 57 upload buffers of 4 MiB made, zeroed
// and freed per frame of gameplay.


/// A buffer of `size` bytes for scratch memory: in the card's memory
/// ([`SCRATCH_ON_CARD`]) if the host can, else upload memory.
#[track_caller]
fn scratch_buffer(host: &Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
    if let Some(made) = host.card_mapped_buffer(Pool::Bind, size) {
        crate::made::at("card-mapped buffer", size);
        RUNTIME.scratch_on_card[0].fetch_add(1, Ordering::Relaxed);
        RUNTIME.scratch_on_card[1].fetch_add(size, Ordering::Relaxed);
        return Some(made);
    }
    host.upload_buffer(Pool::Bind, size)
}

/// Things of some sizes that nothing holds now, kept for whoever next asks
/// for one of the same size.
struct Spare<T> {
    kept: Vec<(T, u64)>,
    bytes: u64,
}

impl<T> Spare<T> {
    const fn new() -> Self {
        Spare { kept: Vec::new(), bytes: 0 }
    }

    /// A kept thing of `size` bytes, the one given last.
    fn take(&mut self, size: u64) -> Option<T> {
        let at = self.kept.iter().rposition(|(_, s)| *s == size)?;
        self.bytes -= size;
        Some(self.kept.remove(at).0)
    }

    /// Keeps `thing` (`size` bytes) unless that takes the kept bytes past
    /// `most`: then it comes back.
    fn give(&mut self, thing: T, size: u64, most: u64) -> Option<T> {
        if self.bytes + size > most {
            return Some(thing);
        }
        self.bytes += size;
        self.kept.push((thing, size));
        None
    }
}


/// A scratch chunk of `size` bytes: one kept ([`SPARE`]) or a new one.
fn take_chunk(host: &Host, size: u64) -> Option<Chunk> {
    let kept = !PLAIN_SCRATCH.on();
    let spare = RUNTIME.spare.lock().unwrap_or_else(|e| e.into_inner())[spare_of(size, kept)].take(size);
    if let Some(chunk) = spare {
        RUNTIME.alive[3].fetch_sub(1, Ordering::Relaxed);
        RUNTIME.alive[4].fetch_sub(size, Ordering::Relaxed);
        RUNTIME.alive[5].fetch_add(1, Ordering::Relaxed);
        return Some(chunk);
    }
    let piece = if kept && size <= SCRATCH_SECOND { scratch_piece(host, size) } else { None };
    let (buffer, data) = match piece {
        Some(made) => made,
        None => scratch_buffer(host, size)?,
    };
    name(&buffer, || "list scratch".into());
    // SAFETY: a live buffer.
    let gpu = unsafe { buffer.GetGPUVirtualAddress() };
    // SAFETY: as above; a plain query.
    let card = unsafe {
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        buffer.GetHeapProperties(Some(&mut heap), None).is_ok() && heap.Type.0 == 5 // GPU_UPLOAD
    };
    RUNTIME.alive[1].fetch_add(1, Ordering::Relaxed);
    RUNTIME.alive[2].fetch_add(size, Ordering::Relaxed);
    Some(Chunk {
        buffer,
        data: data as usize,
        gpu,
        card,
        kept,
    })
}

/// A list is done with `chunks` (it was reset after its submissions ran,
/// or dropped): kept for the next list, or freed past [`SPARE_MOST`] and
/// without the pool.
fn give_chunks(chunks: Vec<(Chunk, u64)>) {
    if chunks.is_empty() {
        return;
    }
    let mut freed = Vec::new();
    {
        let mut spare = RUNTIME.spare.lock().unwrap_or_else(|e| e.into_inner());
        for (chunk, size) in chunks {
            let which = spare_of(size, chunk.kept);
            match spare[which].give(chunk, size, SPARE_MOST[which]) {
                None => {
                    RUNTIME.alive[3].fetch_add(1, Ordering::Relaxed);
                    RUNTIME.alive[4].fetch_add(size, Ordering::Relaxed);
                }
                Some(chunk) => {
                    RUNTIME.alive[1].fetch_sub(1, Ordering::Relaxed);
                    RUNTIME.alive[2].fetch_sub(size, Ordering::Relaxed);
                    freed.push(chunk);
                }
            }
        }
    }
    // Freed outside the lock.
    drop(freed);
}

