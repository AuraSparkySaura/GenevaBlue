fn record(handle: u64, view: View) {
    if write_record(handle, view) {
        mirror(handle, host::By::Write);
    }
}

/// Writes `view`'s record at `handle` without making the host slot. False
/// for no slot.
fn write_record(handle: u64, view: View) -> bool {
    if handle == 0 {
        return false;
    }
    // A sampler's slot is 16 bytes; a view's 32, whose words past the
    // record carry nothing.
    let carried = (!matches!(view, View::Sampler(_) | View::ConsoleSampler(_))).then_some([0; 5]);
    let [i, generation] = words_for(view);
    write_words(handle, i, generation, carried);
    true
}

/// Writes the record words of view entry `i` of `generation` at `handle`
/// (not 0); in a view's slot (32 bytes) with the five words `carried`
/// after them ([`Record::carried`]).
fn write_words(handle: u64, i: u32, generation: u32, carried: Option<[u32; 5]>) {
    let _writing = writing(handle);
    match carried {
        Some([a, b, c, d, e]) => {
            // SAFETY: the handle is a view's descriptor slot, 32 bytes.
            unsafe { (handle as *mut [u32; 8]).write_unaligned([VIEW_TAG, i, generation, a, b, c, d, e]) };
        }
        // SAFETY: the handle is a descriptor slot, at least 16 bytes.
        None => unsafe { (handle as *mut [u32; 3]).write_unaligned([VIEW_TAG, i, generation]) },
    }
}

/// A slot's record is read by threads other than the one that writes it:
/// the title writes records on its threads (view creation, descriptor
/// copies) while recording threads make host slots from them at binds and
/// the submitting thread at its drain ([`read_record`]). A record is
/// several words, and a read that met a write half done would take the
/// index of one record with the generation of another: a lookup that
/// misses, or names another view.
///
/// So every write of a record the layer makes is counted in a stripe of
/// record addresses ([`writing`]): the low bits of the stripe's word count
/// the writes under way, the bits above ([`STRIPE_DONE`]) the writes done.
/// A reader reads the stripe's word, the record, and the word again, and
/// keeps what it read only if no write was under way and none finished
/// meanwhile; else it reads again. The reader pays two loads and takes no
/// lock; writers in a stripe count with no lock either, and the stripes
/// are a line of memory each, so writers of slots apart do not share one
/// (slots in a row lie in stripes in a row).
///
/// The title's own stores into records are not counted: the pool's push
/// of a freed slot (`crate::slotfree`) stores one word, the free list's
/// link, over the tag, and the transient tables' fill
/// (`descriptor_table_fill`) copies each record as one 32-byte store. A
/// reader reads a record's first 16 bytes, which hold the tag, index and
/// generation, as one aligned 16-byte load ([`read_words`]), which the
/// processors with AVX the title needs carry out whole; against those
/// stores it reads the record before or after, never a mix.
#[repr(align(128))]
struct Stripe(std::sync::atomic::AtomicU64);
const STRIPES: usize = 64;
static STRIPE: [Stripe; STRIPES] = [const { Stripe(std::sync::atomic::AtomicU64::new(0)) }; STRIPES];
/// A stripe's word: the writes under way below this, the writes done in
/// units of it.
const STRIPE_DONE: u64 = 1 << 16;

/// The stripe of the record at `handle`: by its 32-byte slot.
fn stripe(handle: u64) -> &'static std::sync::atomic::AtomicU64 {
    &STRIPE[(handle >> 5) as usize % STRIPES].0
}

/// A write of the record at a handle under way ([`writing`]).
pub(crate) struct Writing(&'static std::sync::atomic::AtomicU64);

impl Drop for Writing {
    fn drop(&mut self) {
        // The record's words are stored before the write counts done.
        self.0.fetch_add(STRIPE_DONE - 1, std::sync::atomic::Ordering::Release);
    }
}

/// The layer is about to write the record at `handle` (its stores follow,
/// and end when the guard goes): readers of the stripe read again until it
/// is done ([`Stripe`]). Holds no lock; nothing is to be waited for while
/// a guard is held.
pub(crate) fn writing(handle: u64) -> Writing {
    use std::sync::atomic::{Ordering, fence};
    let stripe = stripe(handle);
    stripe.fetch_add(1, Ordering::Relaxed);
    // The count is seen before any of the record's words.
    fence(Ordering::Release);
    Writing(stripe)
}

/// The first `N` words of the record at `handle` (3: tag, index,
/// generation; 8: a view's whole record), never parts of two writes
/// ([`Stripe`]).
pub(crate) fn read_record<const N: usize>(handle: u64) -> [u32; N] {
    use std::sync::atomic::{Ordering, fence};
    let stripe = stripe(handle);
    #[cfg(feature = "diagnostics")]
    let mut again = false;
    loop {
        let before = stripe.load(Ordering::Acquire);
        if before.is_multiple_of(STRIPE_DONE) {
            let words = read_words::<N>(handle);
            // The words are read before the stripe is read again.
            fence(Ordering::Acquire);
            if stripe.load(Ordering::Relaxed) == before {
                #[cfg(feature = "diagnostics")]
                if again {
                    RECORDS[READS_RETRIED].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                return words;
            }
        }
        #[cfg(feature = "diagnostics")]
        {
            again = true;
        }
        std::hint::spin_loop();
    }
}

/// The first `N` words at `handle`: at a 16-byte boundary (a slot of the
/// title's heaps) by 16-byte loads, each one access.
fn read_words<const N: usize>(handle: u64) -> [u32; N] {
    #[cfg(target_arch = "x86_64")]
    if handle.is_multiple_of(16) {
        let mut words = [0; N];
        for (k, part) in words.chunks_mut(4).enumerate() {
            // SAFETY: inside the slot (16 bytes at least, 32 for a view's
            // whole record), aligned; volatile, so one load of the 16 bytes.
            let four: [u32; 4] = unsafe {
                std::mem::transmute(((handle + 16 * k as u64) as *const core::arch::x86_64::__m128i).read_volatile())
            };
            part.copy_from_slice(&four[..part.len()]);
        }
        return words;
    }
    // SAFETY: the handle is a descriptor slot the title passes back.
    unsafe { (handle as *const [u32; N]).read_unaligned() }
}

/// Diagnostics, per frame: record reads that read again for a write of the
/// layer's under way in their stripe ([`read_record`]); records of texture
/// events written ([`event_record`]), and of them those that waited for a
/// making of their slot; ends of a linger refused at the null because the
/// slot was held, shown or made again since (`host::HostHeap::unmake_shown`);
/// slots made again whatever their record ([`remake`]), and of them those
/// kept on what they showed (`host::HostHeap::remake`).
#[cfg(feature = "diagnostics")]
pub(crate) static RECORDS: [std::sync::atomic::AtomicU64; 6] = [const { std::sync::atomic::AtomicU64::new(0) }; 6];
#[cfg(feature = "diagnostics")]
pub(crate) const READS_RETRIED: usize = 0;
#[cfg(feature = "diagnostics")]
pub(crate) const EVENT_WRITES: usize = 1;
#[cfg(feature = "diagnostics")]
pub(crate) const EVENT_WRITES_WAITED: usize = 2;
#[cfg(feature = "diagnostics")]
pub(crate) const LINGER_REFUSED: usize = 3;
#[cfg(feature = "diagnostics")]
pub(crate) const REMADE: usize = 4;
#[cfg(feature = "diagnostics")]
pub(crate) const REMADE_KEPT: usize = 5;

/// The report's line of [`RECORDS`] (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn records_line(frames: f64) {
    let [retried, events, waited, refused, remade, kept] =
        RECORDS.each_ref().map(|c| c.swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    tracing::debug!(
        "  view records per frame: {retried:.2} reads read again for a write under way; {events:.1} written by \
         texture events, {waited:.2} of them after a making of their slot; {refused:.2} ends of a linger refused at \
         the null (the slot held, shown or made again since); {remade:.1} slots made again whatever their record, \
         {kept:.2} of them kept on what they showed"
    );
}

/// Table entries whose view a release ended ([`forget`]): the last
/// [`ENDED_LOG`] of them as (count after it, entry), and in [`ENDED_COUNT`]
/// how many there were. For what keeps, from one frame to the next, what a
/// slot's view reads without a draw naming the slot (`crate::draw`'s pass
/// over the buffer views shaders pick by index): it hears of a release
/// here. A table's entry hears of it at once (`stage::forgot`).
static ENDED: std::sync::Mutex<std::collections::VecDeque<(u64, u32)>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
static ENDED_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Entries [`ENDED`] keeps: after more releases than this between two asks,
/// the asker is told that it does not have them all.
const ENDED_LOG: usize = 1 << 17;

/// How many table entries releases have ended so far. A record read after
/// this count names a view a later release ends only with a later count.
pub(crate) fn ended_count() -> u64 {
    ENDED_COUNT.load(std::sync::atomic::Ordering::SeqCst)
}

/// The table entries whose views releases ended with counts in
/// `(after, upto]`; `None` if the log no longer has them all.
pub(crate) fn ended_in(after: u64, upto: u64) -> Option<Vec<u32>> {
    if upto <= after {
        return Some(Vec::new());
    }
    let log = ENDED.lock().unwrap_or_else(|e| e.into_inner());
    if log.front().is_none_or(|e| e.0 > after + 1) {
        return None;
    }
    Some(log.iter().rev().skip_while(|e| e.0 > upto).take_while(|e| e.0 > after).map(|e| e.1).collect())
}

/// The table entry the record at `handle` names, if it names one: a view of
/// a resource object, which that resource's release ends ([`forget`]). A
/// view its record holds whole is of no resource object.
pub(crate) fn entry_at(handle: u64) -> Option<u32> {
    if handle == 0 {
        return None;
    }
    let [tag, i, generation] = read_record::<3>(handle);
    (tag == VIEW_TAG && generation >> KIND_SHIFT == 0).then_some(i)
}

/// The title released `resource`: the views naming it go stale.
pub(crate) fn forget(resource: usize) {
    WAITING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&resource);
    let mut views = VIEWS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(entries) = views.by_resource.remove(&resource) else {
        return;
    };
    // Under the views' lock, after the generation is changed: a record read
    // after a count names no view this release ended at or before it.
    let mut ended = ENDED.lock().unwrap_or_else(|e| e.into_inner());
    for i in entries {
        let (view, generation) = views.list[i as usize].clone();
        // Entries freed through a view's other resource may hold another
        // view by now.
        if views.index.get(&view) != Some(&i) || !view.resources().contains(&resource) {
            continue;
        }
        views.index.remove(&view);
        // (Below the bits that say a record is no table entry.)
        views.list[i as usize].1 = ((generation + 1) & GENERATIONS).max(1);
        // The view's other resource (a counter) keeps a stale entry, which
        // `forget` of that resource skips.
        views.free.push(i);
        if ended.len() == ENDED_LOG {
            ended.pop_front();
        }
        // (The count is given under the log's lock: the log's are in order.)
        ended.push_back((ENDED_COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1, i));
        // Under the lock: a staged view made of the entry after this asks
        // for its generation and finds the new one.
        stage::forgot(i, generation);
    }
}

/// The view the record words `i` and `generation` name: the one they hold
/// whole, or the view of entry `i` if `generation` is still its own.
fn view_at(i: u32, generation: u32) -> Option<View> {
    match generation >> KIND_SHIFT {
        0 => {
            let views = VIEWS.lock().unwrap_or_else(|e| e.into_inner());
            let (view, current) = views.list.get(i as usize)?;
            (*current == generation).then(|| view.clone())
        }
        CONSTANT => Some(constant_of(i, generation)),
        PLACED | MIP => placed_of(i, generation),
        _ => None,
    }
}

/// Diagnostics: what the record at a handle names ([`named`]).
#[cfg(feature = "diagnostics")]
pub(crate) enum Named {
    /// The handle is no slot of a shader-visible view heap.
    Outside,
    /// No record of ours: the record's first word (0 from the title's free
    /// of the slot until its pool has it back, `crate::slotfree`).
    None(u32),
    /// A record of a view that has ended (its resource was released).
    Ended,
    View(View),
}

/// Diagnostics: what the record at `handle` names, for a reader of slot
/// numbers the title wrote into data (`crate::tableslots`).
#[cfg(feature = "diagnostics")]
pub(crate) fn named(handle: u64) -> Named {
    if !shader_slot(handle).is_some_and(|(heap, _)| !heap.samplers()) {
        return Named::Outside;
    }
    let [tag, i, generation] = read_record::<3>(handle);
    if tag != VIEW_TAG {
        return Named::None(tag);
    }
    view_at(i, generation).map_or(Named::Ended, Named::View)
}

/// The view recorded at `handle`, if one is (and its resource is alive).
pub(crate) fn view(handle: u64) -> Option<View> {
    if handle == 0 {
        return None;
    }
    let [tag, i, generation] = read_record::<3>(handle);
    if tag != VIEW_TAG {
        return None;
    }
    view_at(i, generation)
}

/// The address in the record words `i` and `generation`, if they name a
/// view of placed memory whole ([`placed_words`], [`extent_words`]).
pub(crate) fn placed_address(i: u32, generation: u32) -> Option<u64> {
    (generation >> KIND_SHIFT == PLACED).then(|| address_in(payload(i, generation)))
}

/// A view's record as [`write_words`] wrote it into its 32-byte slot: the
/// words `i` and `generation`, and the five after them. Those carry the
/// staging slot of the host view of a view of per-frame memory, made when
/// the title made the view, or the address and length of the bytes of the
/// fed heap such a view reads (no host view made), or the entry of a shader
/// view of a placed texture or a mip handle (`stage::carry`), for a bind to
/// name without a lookup; zero for any other view. The title's table fill copies a slot's
/// 32 bytes whole (`descriptor_table_fill`) and its device calls copy slots
/// whole ([`copy_simple`]); bytes 12 to 32 are the layer's alone.
#[derive(Clone, Copy)]
pub(crate) struct Record {
    pub(crate) i: u32,
    pub(crate) generation: u32,
    pub(crate) carried: [u32; 5],
}

/// The record at `handle` (a slot of a view heap), if it names a view that
/// is no constant buffer view (those name host memory of the draw's own):
/// what a staged view is found by (`stage`).
pub(crate) fn staged_record(handle: u64) -> Option<Record> {
    // (The handle is a view's descriptor slot the title passes back, 32
    // bytes.)
    let [tag, i, generation, a, b, c, d, e] = read_record::<8>(handle);
    (tag == VIEW_TAG && generation >> KIND_SHIFT != CONSTANT).then_some(Record { i, generation, carried: [a, b, c, d, e] })
}

/// A description of `N` words, if the title passes one.
fn words<const N: usize>(desc: *const [u32; N]) -> Option<[u32; N]> {
    // SAFETY: the title passes a description or null.
    (!desc.is_null()).then(|| unsafe { desc.read_unaligned() })
}
