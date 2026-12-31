//! Where the card's time goes: as zones in the profiler (builds that are
//! its client, `larp_tracy::ON`), and in any build with
//! `card_times` set as sums by what ran, printed with the frame
//! line ([`report`]). Nothing otherwise.
//!
//! A host list recorded while a profiler is connected, or with the sums
//! on, takes a timestamp
//! of the card's clock at its start ([`START`]) and wherever the work
//! recorded into it becomes another kind ([`mark`]): draws into another set of targets, dispatches of
//! another program, work of the layer's own, the title's next render
//! phase ([`title_records`]). Each of these places ends the host's render
//! pass anyway, or follows a call that did. The list's close takes the last
//! one and copies them all into its part of a buffer that stays mapped
//! ([`Block`]).
//!
//! Nothing waits for them. When the list's flight lands
//! ([`landed`], the thread that lands flights) the values are there, and
//! each stretch between two of them goes to the profiler as a zone on the
//! row of the host queue that ran the list, inside a zone for the title's
//! phase where one was named.
//!
//! What a zone's length is: the time between two timestamps on one queue.
//! The card runs both queues at once, so a zone holds whatever the other
//! queue's work took from it.
//! A list holds at most [`limit`] marks; what it records past them is in
//! the last zone.
//!
//! The layer's own lists, those no title list is recorded into, take
//! timestamps the same way ([`layer`]): each is one kind of work under a
//! name of its own, its first timestamp at its start, the last at its
//! close ([`layer_close`]). They are the sends ahead of a submission's
//! lists on the graphics queue (uploads into texture objects, the texture
//! events' uploads, readback objects' bytes,
//! card copies brought up to date, copies between card copies), and among
//! its lists on its queue the title's waits recorded again, the state
//! preludes, the copies back behind the lists, the compare of card copies,
//! and the present's copy. Their marks are kept on the thread that
//! prepares the submission ([`LAYERS`]) and go with its flight
//! ([`layers_sent`]), whose landing lands them in the order the queues ran
//! them ([`layers_landed`]). The time between two lists' zones on a queue
//! is the card idle, or lists that take no timestamps: the copy queue's
//! (below), those of the layer's that are no flight's (the relay's fetch of card
//! copies' pieces, frame generation's), and every list of a submission
//! that was waited for at once, which lands nothing.
//!
//! The copy queue's lists take none. Its timestamps are a query heap of
//! their own kind, and under vkd3d-proton the copy queue is the card's
//! transfer-only queue family where it has one (`device.c`,
//! `VKD3D_QUEUE_FAMILY_TRANSFER`), while the runtime resets and reads a
//! timestamp heap with `vkCmdResetQueryPool` and
//! `vkCmdCopyQueryPoolResults` in the list's own command buffer
//! (`command.c`, `d3d12_command_list_EndQuery`, `_ResolveQueryData`),
//! commands Vulkan allows on graphics and compute queues only. With them
//! on the copy queue's lists the card stopped at the third frame on the
//! NVIDIA driver. What the copy queue costs the host queues is in the time
//! their submissions stand behind a wait for it ([`behind`]).
//!
//! The sums (`card_times`, [`times`]): each stretch between two
//! timestamps is added to its mark's name when the list lands, by queue, and
//! the frame line is followed by the heaviest forty. Dispatches go under
//! their program, and with the sums on so do draws, under their pipeline's
//! programs (not their set of targets, the profiler's coarser zones): a
//! timestamp wherever the draws change pipeline. Under vkd3d-proton that
//! does not end its render pass: a timestamp whose index the list has not
//! used yet is written inside the open pass, its reset moved to the list's
//! start (`d3d12_command_list_EndQuery`). A stretch runs to the
//! next mark, so it holds what the title recorded after the work it is
//! named for (clears, copies, barriers) and the layer's own work there.
//! Marks a full list could not take are counted ([`FULL`]): their work is
//! in the stretch of the list's last mark. With the sums on, the time
//! between the end of one list and the start of the next on a queue goes
//! there too ([`BETWEEN`], [`between`]): what no timestamp accounts for.
//! It is told apart by how the next list came to the queue ([`sending`]):
//! between two lists of one submission, which the queue had together;
//! before a submission's first list, the part before the submission was
//! sent, where the queue had nothing to run, and the part after, where it
//! had the list and did not begin it, by the waits the queue was told to
//! make ahead of the submission ([`behind`]: for the copy queue's fence,
//! the other queue's, the relay's fetch), with how long the submission
//! had been sent when the list ahead of it ended: one sent long before
//! did not stand for work that was sent just ahead of it. What else stands where the queue
//! had the list: lists that take no timestamps, the host's own step from
//! one list to the next, and the read-back of the list before, which is
//! behind its last timestamp. That last is measured: one
//! close in [`PROBE_EVERY`] reads its timestamps back twice with a
//! timestamp between, and the report scales what the first took.

use crate::host::HostList;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK, D3D12_QUERY_HEAP_DESC,
    D3D12_QUERY_HEAP_TYPE_TIMESTAMP, D3D12_QUERY_TYPE_TIMESTAMP, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12GraphicsCommandList, ID3D12QueryHeap,
    ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

/// The mark at the start of a list ([`own`]): what the title records before
/// its first draw or dispatch there (clears, copies, barriers).
pub(crate) const START: &str = "list start, before a draw or dispatch";

/// Whether the card's time is summed by what ran (`card_times`
/// set and not 0).
pub(crate) fn times() -> bool {
    larp_core::config::active().card_times.unwrap_or(false)
}

/// Whether lists take timestamps at all in this run.
#[inline(always)]
fn on() -> bool {
    larp_tracy::ON || times() || pass_timer()
}

/// geneva (22 Dec 2026): `arc_timers = trial`: lists take timestamps only while the trial flag `timers`
/// is on. A timestamp between two dispatches makes the second wait for the first: 100 chained reads,
/// 2,000 dispatches, 0.03 us each side by side and 6.88 with a timestamp before each (Arc 140T,
/// `cardcost`, rows `TIMER`; draws 0.14 and 0.13). A run with every phase in detail held 1,800 of them
/// a frame, 390 at dispatches, and so was slower than the same run unmeasured.
///
/// `arc_timers = phases` (23 Dec 2026): each phase of the title's always, and its programs one by one only
/// while the flag is on ([`detail_phase`]): some hundred timestamps a frame, none between two programs.
fn wanted() -> bool {
    larp_core::config::active().arc_timers.as_deref() != Some("trial") || crate::trial::looking() || crate::trial::flag("timers")
}

/// Whether a draw is marked by its pipeline and not by its targets.
#[inline(always)]
pub(crate) fn draws_by_pipeline() -> bool {
    times() || selected_phase(SCOPE.get(), detail_phase())
}

// A phase can contain many pipelines. Only pay for their separate timestamps
// where requested. A label can have a description after the numeric ID.
#[inline]
fn detail_set() -> Option<&'static [u64; 4]> {
    let profile = larp_core::config::active();
    profile.arc_detail_phase.as_ref().filter(|_| profile.arc_pass_times == Some(true))
}

/// [`detail_set`], while its phases are marked program by program ([`wanted`]).
#[inline]
fn detail_phase() -> Option<&'static [u64; 4]> {
    let always = larp_core::config::active().arc_timers.as_deref() != Some("phases");
    detail_set().filter(|_| always || crate::trial::looking() || crate::trial::flag("timers"))
}

fn phase_id(scope: Option<&str>) -> Option<u8> {
    let label = scope?.strip_prefix("phase ")?;
    label.split_once(':').map_or(label, |(number, _)| number).parse().ok()
}

fn selected_id(scope: Option<&str>, selected: Option<&[u64; 4]>) -> Option<u8> {
    let mask = selected?;
    let id = phase_id(scope)?;
    (mask[usize::from(id / 64)] & (1u64 << (id % 64)) != 0).then_some(id)
}

fn selected_phase(scope: Option<&str>, selected: Option<&[u64; 4]>) -> bool {
    selected_id(scope, selected).is_some()
}

#[cfg(test)]
fn mask(id: u8) -> [u64; 4] {
    let mut mask = [0; 4];
    mask[usize::from(id / 64)] |= 1u64 << (id % 64);
    mask
}

/// Marks a list keeps: one timestamp each and one at the close. By
/// pipeline a list marks far more often than for the profiler's zones.
fn limit() -> usize {
    // (By the run's settings, not by the flag: a list's room is made once.)
    if times() { 4095 } else if detail_set().is_some() { 1023 } else if pass_timer() && !larp_tracy::ON { 63 } else { 255 }
}

/// Marks not taken since the last report because their list was full.
static FULL: AtomicU64 = AtomicU64::new(0);

/// Frames presented since the last report: what the sums are divided by.
/// (The frame line's own count is of its last second only, and the line
/// and the report come every five.)
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// At each frame presented.
#[inline(always)]
pub(crate) fn frame() {
    if times() || pass_timer() {
        FRAMES.fetch_add(1, Ordering::Relaxed);
        crate::cardmarks::frame();
    }
}

thread_local! {
    /// What the title is recording on this thread ([`title_records`]).
    static SCOPE: Cell<Option<&'static str>> = const { Cell::new(None) };
}

/// Says what the title records on this thread from here on (`None`:
/// nothing named), and what was said before: the name of a zone around
/// the work recorded meanwhile. For a hook around a stretch of the
/// title's recording, which puts back what it got.
pub fn title_records(what: Option<&'static str>) -> Option<&'static str> {
    crate::turns::records(phase_id(what));
    SCOPE.replace(what)
}

/// The number of the title's render phase recorded on this thread now, if one is.
pub(crate) fn recorded_phase() -> Option<u8> {
    phase_id(SCOPE.get())
}

/// The timestamps of a list and where they are read: its part of a [`Block`].
struct Stamps {
    heap: ID3D12QueryHeap,
    /// The first of its timestamps in `heap`, and how many it has.
    first: u32,
    count: u32,
    /// From byte `from` on, room for its timestamps twice: a close reads
    /// them back into the first half, and a close that measures the
    /// read-back ([`PROBE_EVERY`]) into the second half first.
    back: ID3D12Resource,
    from: u64,
    /// That room, mapped for as long as `back` lives.
    at: *const u64,
}

/// geneva (28 Dec 2026): a heap of timestamps and the buffer they are read back into, for `lists` lists with `count` each;
/// `given` of them have theirs.
///
/// Each list had both for itself, and for good from the first look at slow frames that met it (`slow_look`: eight frames,
/// up to twenty times a run): 64 KiB of the PC's memory where 16 are used, 50 to 58 MB from a run's first look on, 86 after
/// the sixth, and the heaps on the card besides (some 15 MB). Now 31 lists share 512 KiB, and a list lets go of its part
/// when the look is over ([`OnList::reset`]); a block goes with the last of its lists.
struct Block {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    /// `back`, mapped.
    at: usize,
    count: u32,
    lists: u32,
    given: u32,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Block {}

/// The most bytes of a block's buffer that more than one list shares.
const BLOCK: u64 = 512 << 10;

/// The bytes a list with room for `count` timestamps has of a block's buffer ([`Stamps::back`]).
fn room_of(count: u32) -> u64 {
    u64::from(count) * 8 * 2
}

/// How many such lists share a block.
fn sharing(count: u32) -> u32 {
    (BLOCK / room_of(count)).clamp(1, 64) as u32
}

/// Trial flag `own_stamps`: each list has a heap and a buffer of its own, for the run, as before.
static OWN_STAMPS: crate::trial::Quick = crate::trial::Quick::new("own_stamps");

#[cfg(test)]
#[test]
fn lists_share_a_block_of_timestamps() {
    // (A list with phases in detail, one of the layer's own, one with the sums on, one too large to share.)
    assert_eq!((sharing(1025), sharing(3), sharing(4097), sharing(100_000)), (31, 64, 7, 1));
    for count in [3, 65, 257, 1025, 4097] {
        assert!(u64::from(sharing(count)) * room_of(count) <= BLOCK && room_of(count).is_multiple_of(8));
    }
}

/// A place in a list where its work became another kind.
struct Mark {
    scope: Option<&'static str>,
    name: Cow<'static, str>,
}

#[derive(Default)]
struct Marks {
    stamps: Option<Stamps>,
    /// Mark `i` is at timestamp `i`.
    marks: Vec<Mark>,
    /// Whether this recording takes timestamps: a profiler was connected
    /// at its first mark.
    on: bool,
    /// Timestamps the close copied out (0: none): one for each mark and
    /// the close's.
    closed: usize,
    /// The close measured its read-back ([`PROBE_EVERY`]): one more
    /// timestamp is behind those, taken after a read-back.
    probed: bool,
}

// SAFETY: the pointer is into a mapped buffer the struct owns.
unsafe impl Send for Marks {}

/// A host list's marks.
#[derive(Default)]
pub(crate) struct OnList {
    /// What the last mark was for (0: none since the reset).
    key: AtomicU64,
    validations: AtomicU64,
    marks: Mutex<Marks>,
}

impl OnList {
    fn marks(&self) -> std::sync::MutexGuard<'_, Marks> {
        self.marks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// For a list taken into use again.
    pub(crate) fn reset(&self) {
        if !on() {
            return;
        }
        self.key.store(0, Ordering::Relaxed);
        self.validations.store(0, Ordering::Relaxed);
        let mut m = self.marks();
        m.marks.clear();
        (m.on, m.closed, m.probed) = (false, 0, false);
        // (The look is over, and the card is done with the list's last recording: its room goes. Asked only where it has some.)
        if m.stamps.is_some() && !wanted() && !OWN_STAMPS.on() {
            m.stamps = None;
        }
    }
}

/// Room for `count` timestamps of a list and for reading them back: one
/// for each mark the list may take, the close's, and the one a close that
/// measures its read-back takes.
fn stamps(count: u32) -> Option<Stamps> {
    /// The blocks not all given out, one of each `count`.
    static ROOM: Mutex<Vec<Block>> = Mutex::new(Vec::new());
    let mut room = ROOM.lock().unwrap_or_else(|e| e.into_inner());
    let i = match room.iter().position(|b| b.count == count) {
        Some(i) => i,
        None => {
            room.push(block(count, if OWN_STAMPS.on() { 1 } else { sharing(count) })?);
            room.len() - 1
        }
    };
    let b = &mut room[i];
    let (first, from) = (b.given * count, u64::from(b.given) * room_of(count));
    let at = (b.at + from as usize) as *const u64;
    let stamps = Stamps { heap: b.heap.clone(), first, count, back: b.back.clone(), from, at };
    b.given += 1;
    if b.given == b.lists {
        room.swap_remove(i);
    }
    Some(stamps)
}

/// A block for `lists` lists with `count` timestamps each.
fn block(count: u32, lists: u32) -> Option<Block> {
    let device = &crate::host::host()?.device;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: room_of(count) * u64::from(lists),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut at = std::ptr::null_mut();
    // SAFETY: plain object creation; a read-back buffer may stay mapped.
    unsafe {
        device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count * lists, NodeMask: 0 },
                &mut heap,
            )
            .ok()?;
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        back.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
    }
    crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &readback, back.as_ref()?);
    Some(Block { heap: heap?, back: back?, at: at as usize, count, lists, given: 0 })
}

/// Before work of kind `what` (not 0) is recorded into `list`: a mark
/// named by `name` if the last one was for another kind or under another
/// phase of the title's.
#[inline(always)]
pub(crate) fn mark(list: &HostList, what: u64, name: impl FnOnce() -> Cow<'static, str>) {
    list.is_of(crate::turns::step());
    mark_work(list, what, false, name);
}

#[inline(always)]
fn mark_work(list: &HostList, what: u64, owned: bool, name: impl FnOnce() -> Cow<'static, str>) {
    if crate::frameout::noting() {
        let name = name();
        crate::onelist::note(list.list(), || format!("{}\t{name}", SCOPE.get().unwrap_or("-")));
        return mark_timed(list, what, owned, move || name);
    }
    mark_timed(list, what, owned, name);
}

#[inline(always)]
fn mark_timed(list: &HostList, what: u64, owned: bool, name: impl FnOnce() -> Cow<'static, str>) {
    if !on() {
        return;
    }
    let scope = SCOPE.get();
    crate::pipestats::phase(list.raw(), &list.stats, scope);
    // One mark per phase change. Preserve the detailed profiler when requested.
    if pass_timer() && !times() && !larp_tracy::ON
        && !(owned && detail_phase().is_some()) && !selected_phase(scope, detail_phase()) {
        let key = scope.map_or(1, |s| s.as_ptr() as u64 + 2);
        if list.zones.key.load(Ordering::Relaxed) != key {
            marked(list.list(), &list.zones, key, scope, Cow::Borrowed(scope.unwrap_or("unscoped")));
        }
        return;
    }
    let key = (what ^ scope.map_or(0, |s| (s.as_ptr() as u64).rotate_left(32))) | 1;
    if list.zones.key.load(Ordering::Relaxed) != key {
        marked(list.list(), &list.zones, key, scope, name());
    }
}

/// [`mark`] for work of the layer's own, by its name.
#[inline(always)]
pub(crate) fn own(list: &HostList, name: &'static str) {
    mark_work(list, name.as_ptr() as u64, true, || Cow::Borrowed(name));
}

/// A mark of `zones`, the marks of `list`, open.
fn marked(
    list: &ID3D12GraphicsCommandList,
    zones: &OnList,
    key: u64,
    scope: Option<&'static str>,
    name: Cow<'static, str>,
) {
    zones.key.store(key, Ordering::Relaxed);
    let mut m = zones.marks();
    if m.marks.is_empty() {
        m.on = (times() || pass_timer() || larp_tracy::connected()) && wanted();
        if m.on && m.stamps.is_none() {
            m.stamps = stamps(limit() as u32 + 2);
            m.on = m.stamps.is_some();
            if !m.on && pass_timer() {
                PASS_MISSED.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    if !m.on {
        return;
    }
    if m.marks.len() == limit() {
        FULL.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let at = m.marks.len() as u32;
    if let Some(stamps) = &m.stamps {
        // SAFETY: an open list and its own part of a heap.
        unsafe { list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, stamps.first + at) };
    }
    m.marks.push(Mark { scope, name });
}

/// At the close of `list`, behind everything recorded into it: the last
/// timestamp, and all of them into the list's buffer.
pub(crate) fn close(list: &HostList) {
    if !on() {
        return;
    }
    close_on(list.list(), &list.zones);
}

/// [`close`] of `list`, whose marks are `zones`.
fn close_on(list: &ID3D12GraphicsCommandList, zones: &OnList) {
    let mut m = zones.marks();
    let count = m.marks.len() as u32;
    if !m.on || count == 0 {
        return;
    }
    let Some(stamps) = &m.stamps else {
        return;
    };
    // One close in so many measures what the read-back takes: the same
    // read-back first, into the buffer's second half, and a timestamp
    // behind it. The read-back that counts then takes that timestamp too.
    let probed = times() && PROBES.fetch_add(1, Ordering::Relaxed) % PROBE_EVERY == 0;
    let (first, from) = (stamps.first, stamps.from);
    // SAFETY: an open list, its own parts of a heap and of a read-back buffer.
    unsafe {
        list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, first + count);
        if probed {
            let half = from + u64::from(stamps.count) * 8;
            list.ResolveQueryData(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, first, count + 1, &stamps.back, half);
            list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, first + count + 1);
        }
        list.ResolveQueryData(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, first, count + 1 + u32::from(probed), &stamps.back, from);
    }
    (m.closed, m.probed) = (count as usize + 1, probed);
}

/// A list's read-back of its timestamps is on the card behind its last
/// timestamp, in the time before the next list ([`between`]). One close in
/// this many measures it, on lists as they come.
const PROBE_EVERY: u64 = 8;

/// The closes since the start, for [`PROBE_EVERY`].
static PROBES: AtomicU64 = AtomicU64::new(0);

/// What the measured read-backs took since the last report, per host queue.
static READ_BACKS: [Mutex<Sum>; 2] = [const { Mutex::new(Sum { stretches: 0, ticks: 0, longest: 0 }) }; 2];

/// A list of the layer's own ([`layer`]), one recording of it: its one
/// mark, the host queue that runs it, and where among its submission's
/// lists it runs.
pub(crate) struct Layer {
    /// The list, for [`layer_close`] to find it by.
    list: usize,
    zones: OnList,
    queue: usize,
    /// Sent to the graphics queue at once, ahead of its submission's
    /// lists; else among them, on the submission's queue.
    ahead: bool,
    /// Among them: before the submission's title list of this place in
    /// the order they run (their number: behind all of them). Set by
    /// [`layers_before`].
    at: Option<usize>,
    /// Sent ahead: how it was sent, a submission of its own. Among the
    /// submission's lists, it is sent as they are.
    sent: Sending,
}

thread_local! {
    /// The layer's own lists recorded on this thread for the submission
    /// it prepares, in the order they were closed ([`layers_sent`] takes
    /// them).
    static LAYERS: RefCell<Vec<Layer>> = const { RefCell::new(Vec::new()) };
}

/// Layers whose runs were read, or will not be: their timestamps are
/// used again by the next [`layer`].
static SPARE: Mutex<Vec<Layer>> = Mutex::new(Vec::new());

/// At the start of `list`, a list of the layer's own, open and recorded
/// while a submission is prepared on this thread (or, the present's copy,
/// right before it): its first timestamp, under `name`. `ahead`: the list
/// goes to the graphics queue at once, ahead of the submission's lists;
/// else it runs among them. [`layer_close`] takes its last.
pub(crate) fn layer(list: &ID3D12GraphicsCommandList, ahead: bool, name: &'static str) {
    crate::marks::own_opened(list, name);
    crate::host::label(list, name);
    if crate::frameout::noting() {
        crate::onelist::note(list, || format!("-\t{name}"));
    }
    // (Nothing is made while no list takes timestamps: a heap and a buffer cost more than the list.)
    if !on() || !wanted() || !(times() || detail_phase().is_some() || larp_tracy::connected()) {
        return;
    }
    let spare = SPARE.lock().unwrap_or_else(|e| e.into_inner()).pop();
    let mut layer = match spare {
        Some(layer) => layer,
        None => {
            // One mark, the close's, and a measured read-back's.
            let Some(stamps) = stamps(3) else {
                return;
            };
            let zones = OnList::default();
            zones.marks().stamps = Some(stamps);
            Layer { list: 0, zones, queue: 0, ahead: false, at: None, sent: Sending::default() }
        }
    };
    layer.zones.reset();
    (layer.list, layer.queue, layer.ahead, layer.at) = (list.as_raw() as usize, crate::queues::GRAPHICS, ahead, None);
    layer.sent = Sending::default();
    marked(list, &layer.zones, name.as_ptr() as u64 | 1, None, Cow::Borrowed(name));
    LAYERS.with(|l| l.borrow_mut().push(layer));
}

/// Before `list`, a list of the layer's own that [`layer`] began, is
/// closed: [`close`] for it.
pub(crate) fn layer_close(list: &ID3D12GraphicsCommandList) {
    crate::marks::own_closes(list);
    if !on() {
        return;
    }
    let at = list.as_raw() as usize;
    LAYERS.with(|layers| {
        if let Some(layer) = layers.borrow_mut().iter_mut().rev().find(|x| x.list == at && x.zones.marks().closed == 0) {
            close_on(list, &layer.zones);
            // (A send ahead goes to its queue right after its close.)
            if layer.ahead
                && (times() || lighting())
                && let Some(host) = crate::host::host()
            {
                layer.sent = Sending::now(host, crate::queues::GRAPHICS);
            }
        }
    });
}

/// The [`layer`] of `list`, closed on this thread, which prepares no submission: a list made ahead of a
/// title's while the title closes it, on a thread of the title's. It goes with that list, to
/// [`layer_at`]. (Left here, nothing would take it: 100 heaps and buffers a frame were lost so.)
pub(crate) fn layer_taken(list: &ID3D12GraphicsCommandList) -> Option<Layer> {
    if !on() {
        return None;
    }
    let at = list.as_raw() as usize;
    LAYERS.with(|layers| {
        let mut layers = layers.borrow_mut();
        let i = layers.iter().rposition(|x| x.list == at)?;
        Some(layers.remove(i))
    })
}

/// In a submission's preparing on host queue `queue`: `layer` ([`layer_taken`]) runs right before its title
/// list of place `run`.
pub(crate) fn layer_at(mut layer: Layer, run: usize, queue: usize) {
    (layer.at, layer.queue) = (Some(run), queue);
    LAYERS.with(|l| l.borrow_mut().push(layer));
}

/// `layer` ([`layer_taken`]) was never sent: its timestamps are used again.
pub(crate) fn layer_back(layer: Layer) {
    SPARE.lock().unwrap_or_else(|e| e.into_inner()).push(layer);
}

/// A wait a host queue was told to make before it runs what is sent to it
/// from then on ([`behind`]): for the copy queue's fence.
pub(crate) const WAIT_COPY: u8 = 1;
/// For the other host queue's fence.
pub(crate) const WAIT_OTHER: u8 = 2;
/// The compute queue's, for the relay's fetch of card copies.
pub(crate) const WAIT_FETCH: u8 = 4;

/// The waits (`WAIT_`) put on each host queue since a submission's first
/// lists were last sent to it.
static WAITS: [AtomicU8; 2] = [const { AtomicU8::new(0) }; 2];

/// Host queue `queue` was told to make the wait `what` (a `WAIT_`): the
/// next submission sent to it stands behind it. With the sums on only.
pub(crate) fn behind(queue: usize, what: u8) {
    if times() || lighting() {
        WAITS[queue].fetch_or(what, Ordering::Relaxed);
    }
}

/// What a submission stood behind, for the report: the waits `behind`
/// (`WAIT_` bits) put on its queue ahead of it.
fn behind_name(behind: u8) -> &'static str {
    match behind {
        0 => "no wait put on the queue",
        WAIT_COPY => "behind a wait for the copy queue",
        WAIT_OTHER => "behind a wait for the other queue",
        WAIT_FETCH => "behind a wait for the relay's fetch",
        _ => "behind waits of several kinds",
    }
}

/// How lists came to their queue: the submission they were sent as, by a
/// number of its own (0: none taken); what the queue's clock read before
/// the call that sent its first lists (0: not read); and the waits put on
/// the queue ahead of them (`WAIT_` bits).
#[derive(Clone, Copy, Default)]
pub(crate) struct Sending {
    submission: u64,
    clock: u64,
    behind: u8,
}

impl Sending {
    /// A submission about to go to host queue `queue`.
    fn now(host: &crate::host::Host, queue: usize) -> Self {
        static SUBMISSIONS: AtomicU64 = AtomicU64::new(0);
        Sending {
            submission: SUBMISSIONS.fetch_add(1, Ordering::Relaxed) + 1,
            clock: host.queue_clock(queue).map_or(0, |(now, _)| now),
            behind: WAITS[queue].swap(0, Ordering::Relaxed),
        }
    }
}

thread_local! {
    /// How the submission this thread prepares was sent, from its first
    /// lists' send on.
    static SENT: Cell<Sending> = const { Cell::new(Sending { submission: 0, clock: 0, behind: 0 }) };
}

/// Before lists of the submission this thread prepares go to host queue
/// `queue`: noted at the first of them, for the time between lists
/// ([`between`]). With the sums on only.
pub(crate) fn sending(host: &crate::host::Host, queue: usize) {
    // geneva (28 Dec 2026): nor while no list takes timestamps (`arc_timers = trial` and the flag `timers` off):
    // nothing reads what is noted here then, and the clock is a question to the graphics kernel at every submission,
    // on the title's sending thread: 1.9 and 2.7% of its time in two looks at it (27 Dec), a millisecond a frame.
    if (!times() && !lighting()) || !wanted() {
        return;
    }
    if SENT.get().submission == 0 {
        SENT.set(Sending::now(host, queue));
    } else {
        // A wait put between a submission's sends holds lists inside it,
        // not the next submission.
        WAITS[queue].store(0, Ordering::Relaxed);
    }
}

/// What [`sending`] noted for the submission this thread prepared, for its
/// flight, which lands its lists with it ([`landed`]).
pub(crate) fn sent_at() -> Sending {
    SENT.take()
}

/// In a submission's preparing on host queue `queue`, once the lists of
/// the layer's own that run before its title list of place `run` (in the
/// order they run) are recorded: those not placed yet are placed there.
pub(crate) fn layers_before(run: usize, queue: usize) {
    if !on() {
        return;
    }
    LAYERS.with(|layers| {
        for layer in layers.borrow_mut().iter_mut().filter(|x| !x.ahead && x.at.is_none()) {
            (layer.at, layer.queue) = (Some(run), queue);
        }
    });
}

/// At the end of a submission's preparing on host queue `queue`, with
/// `runs` title lists: the lists of the layer's own it recorded, those not
/// placed yet behind every title list, in the order the queues run them
/// (the sends ahead first). For its flight, which lands them
/// ([`layers_landed`]).
pub(crate) fn layers_sent(runs: usize, queue: usize) -> Vec<Layer> {
    if !on() {
        return Vec::new();
    }
    layers_before(runs, queue);
    let mut layers = LAYERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    layers.sort_by_key(|l| (l.at.unwrap_or(0), !l.ahead));
    layers
}

/// At the end of a submission waited for at once, once it has run: the
/// lists of the layer's own it recorded are not read, as its title lists
/// are not.
pub(crate) fn layers_unread() {
    if !on() {
        return;
    }
    SENT.take();
    let layers = LAYERS.with(|l| std::mem::take(&mut *l.borrow_mut()));
    SPARE.lock().unwrap_or_else(|e| e.into_inner()).extend(layers);
}

/// As a flight lands, before its title list of place `run` in the order
/// they ran (`usize::MAX`: behind the last): its lists of the layer's own
/// that ran before it ([`layers_sent`]), each as [`landed`] lands a list.
/// `sent`: the flight's [`sent_at`].
pub(crate) fn layers_landed(layers: &mut Vec<Layer>, run: usize, sent: Sending) {
    if layers.is_empty() {
        return;
    }
    let n = layers.iter().take_while(|l| l.at.unwrap_or(0) <= run).count();
    let done: Vec<Layer> = layers.drain(..n).collect();
    for layer in &done {
        landed_on(layer.queue, &layer.zones, if layer.ahead { layer.sent } else { sent });
    }
    SPARE.lock().unwrap_or_else(|e| e.into_inner()).extend(done);
}

/// A host queue's row in the profiler, and when the profiler was last told
/// what the queue's clock reads.
struct Row {
    row: larp_tracy::CardRow,
    synced: Mutex<std::time::Instant>,
}

/// Host queue `queue`'s row, made at its first use; the profiler is told
/// the clock's reading again every second.
fn row(queue: usize) -> Option<&'static larp_tracy::CardRow> {
    static ROWS: [OnceLock<Option<Row>>; 2] = [const { OnceLock::new() }; 2];
    let host = crate::host::host()?;
    let row = ROWS[queue]
        .get_or_init(|| {
            let made = host.queue_clock(queue).and_then(|(now, hz)| {
                let name = ["card: graphics queue", "card: compute queue"][queue];
                larp_tracy::CardRow::new(name, now as i64, (1e9 / hz.max(1) as f64) as f32)
            });
            if made.is_none() {
                tracing::warn!(queue, "card time zones: none for this queue; its clock could not be read against ours");
            }
            made.map(|row| Row { row, synced: Mutex::new(std::time::Instant::now()) })
        })
        .as_ref()?;
    let mut synced = row.synced.lock().unwrap_or_else(|e| e.into_inner());
    if synced.elapsed().as_secs() >= 1
        && let Some((now, _)) = host.queue_clock(queue)
    {
        row.row.sync(now as i64);
        *synced = std::time::Instant::now();
    }
    Some(&row.row)
}

/// After the card ran `list` on host queue `queue`, lists in the order it
/// ran them: the list's zones, to the profiler. `sent`: how the list's
/// submission was sent ([`sent_at`]).
pub(crate) fn landed(queue: usize, list: &HostList, sent: Sending) {
    if !on() {
        return;
    }
    landed_on(queue, &list.zones, sent);
}

/// [`landed`] for a list whose marks are `zones`.
fn landed_on(queue: usize, zones: &OnList, sent: Sending) {
    let m = zones.marks();
    let Some(stamps) = m.stamps.as_ref().filter(|_| m.closed == m.marks.len() + 1) else {
        return;
    };
    // SAFETY: the mapped buffer the list's run copied `closed` timestamps
    // into; the run is over.
    let t = unsafe { std::slice::from_raw_parts(stamps.at, m.closed + usize::from(m.probed)) };
    crate::cardmarks::landed(queue, m.marks.iter().map(|m| (m.scope, &*m.name)), &t[..m.closed]);
    if pass_timer() {
        pass_sum(queue, &m.marks, t, sent, zones.validations.load(Ordering::Relaxed));
        if times() {
            inside_sum(queue, &m.marks, t);
        }
    }
    if times() {
        sum(queue, &m.marks, t);
        // The list's end: its close, or behind the read-back a close that
        // measured it took first, so that the time to the next list holds
        // one read-back as any list's does.
        let mut end = t[m.closed - 1];
        if m.probed {
            READ_BACKS[queue].lock().unwrap_or_else(|e| e.into_inner()).add(t[m.closed].saturating_sub(end));
            end = end.max(t[m.closed]);
        }
        SPANS[queue].lock().unwrap_or_else(|e| e.into_inner()).spans.push(Span {
            start: t[0],
            end,
            sent,
            post_start: phase15(m.marks.first().and_then(|m| m.scope)),
            post_end: phase15(m.marks.last().and_then(|m| m.scope)),
            last: m.marks[m.marks.len() - 1].name.clone(),
        });
    }
    if !larp_tracy::ON || !larp_tracy::connected() {
        return;
    }
    let Some(row) = row(queue) else {
        return;
    };
    let same = |a: Option<&str>, b: Option<&str>| a.map(str::as_ptr) == b.map(str::as_ptr);
    let mut i = 0;
    while i < m.marks.len() {
        let scope = m.marks[i].scope;
        let end = (i + 1..m.marks.len()).find(|&j| !same(m.marks[j].scope, scope)).unwrap_or(m.marks.len());
        if let Some(scope) = scope {
            row.begin(scope, t[i] as i64);
        }
        for k in i..end {
            row.begin(&m.marks[k].name, t[k] as i64);
            row.end(t[k + 1] as i64);
        }
        if scope.is_some() {
            row.end(t[end] as i64);
        }
        i = end;
    }
}

/// What the card's time by what ran holds of one kind of work on one queue
/// since the last report: its stretches, their ticks, the longest one's.
#[derive(Default, Clone, Copy)]
struct Sum {
    stretches: u64,
    ticks: u64,
    longest: u64,
}

// Phase aggregation on the existing cardzones query/landing path. No new queue waits.
fn pass_timer() -> bool {
    larp_core::config::active().arc_pass_times.unwrap_or(false)
}

fn depth_atlas(width: u64, height: u32, flags: u32) -> bool {
    flags & 2 != 0 && width > 0 && width.checked_mul(4) == Some(u64::from(height))
}

/// Quality indices need not increase the shadow map size. Check the actual
/// allocation when comparing phase timings. Shape alone cannot identify its use.
pub(crate) fn note_atlas(width: u64, height: u32, flags: u32, format: u32) {
    if depth_atlas(width, height, flags) && pass_timer() {
        tracing::info!(width, height, format, "arc.atlas depth target created");
    }
}

// Lighting profiling is opt-in. Keep queue arrivals outside the timestamp
// intervals. A fence ahead of a submission is only a possible cause of delay.
fn lighting() -> bool {
    detail_phase().is_some_and(|mask| mask[0] & 2 != 0)
}

// Count submission traffic at the native ExecuteCommandLists sites. A batch
// of several lists is one API call. The copy queue has no comparable timer.
static SUBMITTED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

pub(crate) fn submitted(queue: usize, lists: usize) {
    crate::queues::SENDS[queue][0].fetch_add(1, Ordering::Relaxed);
    if detail_set().is_some() {
        SUBMITTED[queue].fetch_add(lists as u64, Ordering::Relaxed);
    }
}

// Charge actual nonempty validation dispatches to the host list, including
// its ahead prelude. A replay of a recorded list runs those dispatches again.
// Timestamp markers can coalesce and must never be used to count dispatches.
pub(crate) fn validated(list: &HostList, count: u64) {
    if detail_set().is_some() {
        list.zones.validations.fetch_add(count, Ordering::Relaxed);
    }
}

pub(crate) fn mark_clamp(list: &HostList) {
    if detail_phase().is_some() {
        own(list, "layer: indirect validation and barrier");
    }
}

struct LightList {
    start: u64,
    end: u64,
    enters: bool,
    sent: Sending,
}

#[derive(Default, Debug, PartialEq)]
struct LightGaps {
    lists: u64,
    measured: u64,
    overlap: u64,
    wait: u64,
    unsent: u64,
    other: u64,
}

fn light_gaps(lists: &mut [LightList]) -> LightGaps {
    // Only use complete neighbouring lists on one queue in this reporting
    // window. A previous window may still have flights landing out of order.
    lists.sort_unstable_by_key(|s| (s.start, s.end));
    let mut g = LightGaps::default();
    let mut prior: Option<&LightList> = None;
    for s in lists.iter() {
        if s.enters {
            g.lists += 1;
            if let Some(p) = prior {
                if s.start < p.end {
                    g.overlap += 1;
                } else {
                    g.measured += 1;
                    let gap = s.start - p.end;
                    let had = s.start - s.sent.clock.clamp(p.end, s.start);
                    let [wait, unsent, other] = post_gap(gap, had, p.sent.submission, &s.sent);
                    g.wait += wait;
                    g.unsent += unsent;
                    g.other += other;
                }
            }
        }
        if prior.is_none_or(|p| s.end >= p.end) { prior = Some(s); }
    }
    g
}

#[test]
fn lighting_gaps_exclude_in_list_time_and_overlaps() {
    let row = |start, end, enters, submission, clock, behind| LightList {
        start, end, enters, sent: Sending { submission, clock, behind },
    };
    let mut lists = [
        row(75, 90, true, 3, 0, WAIT_COPY),
        row(10, 20, false, 1, 1, 0),
        row(30, 40, true, 2, 24, WAIT_OTHER),
        row(45, 50, true, 2, 24, WAIT_OTHER),
        row(46, 49, true, 2, 24, WAIT_OTHER),
        row(60, 70, true, 4, 44, 0),
        row(100, 120, false, 5, 99, WAIT_OTHER),
    ];
    assert_eq!(light_gaps(&mut lists), LightGaps {
        lists: 5, measured: 4, overlap: 1, wait: 6, unsent: 4, other: 20,
    });
    assert_eq!(light_gaps(&mut []), LightGaps::default());
}

#[derive(Default)]
struct PhaseSums {
    light: Vec<LightList>,
    phases: std::collections::HashMap<&'static str, Sum>,
    detail: std::collections::BTreeMap<u8, std::collections::HashMap<Cow<'static, str>, Sum>>,
    layer: Sum,
    starts: Sum,
    validation_time: Sum,
    landed: u64,
    validations: u64,
}
static PASS_SUMS: [Mutex<Option<PhaseSums>>; 2] = [const { Mutex::new(None) }; 2];
static PASS_MISSED: AtomicU64 = AtomicU64::new(0);
static PASS_DRAWN: AtomicU64 = AtomicU64::new(0);

fn add_passes(sums: &mut PhaseSums, marks: &[Mark], stamps: &[u64], selected: Option<&[u64; 4]>) -> u64 {
    let mut invalid = 0;
    for (m, pair) in marks.iter().zip(stamps.windows(2)) {
        if pair[0] == 0 || pair[1] < pair[0] {
            invalid += 1;
            continue;
        }
        let delta = pair[1] - pair[0];
        let record = |v: &mut Sum| {
            v.ticks = v.ticks.saturating_add(delta);
            v.stretches += 1;
            v.longest = v.longest.max(delta);
        };
        record(sums.phases.entry(m.scope.unwrap_or("unscoped")).or_default());
        if selected.is_some() {
            if m.name == START {
                record(&mut sums.starts);
            } else if m.name.starts_with("layer:") {
                record(&mut sums.layer);
                if m.name == "layer: indirect validation and barrier"
                    || m.name == "layer: indirect records clamped ahead of a list" {
                    record(&mut sums.validation_time);
                }
            }
        }
        if let Some(id) = selected_id(m.scope, selected) {
            record(sums.detail.entry(id).or_default().entry(m.name.clone()).or_default());
        }
    }
    invalid
}

/// With both timers on (`card_times`, `arc_pass_times`): the card's time by phase and what
/// ran in it, per host queue.
type Inside = std::collections::HashMap<(&'static str, String), Sum>;
static INSIDE: [Mutex<Option<Inside>>; 2] = [const { Mutex::new(None) }; 2];

/// The longest a single stretch counts: one over this is a list that stood, not a program's work
/// (a first use after a load read as minutes).
const STRETCH_MOST_MS: u64 = 1500;

fn inside_sum(queue: usize, marks: &[Mark], stamps: &[u64]) {
    let Some(hz) = crate::host::host().and_then(|h| h.queue_clock(queue)).map(|(_, f)| f).filter(|&f| f > 0) else { return };
    let mut sums = INSIDE[queue].lock().unwrap_or_else(|e| e.into_inner());
    let sums = sums.get_or_insert_with(Default::default);
    for (m, pair) in marks.iter().zip(stamps.windows(2)) {
        let Some(ticks) = pair[1].checked_sub(pair[0]).filter(|&t| pair[0] != 0 && t * 1000 < hz * STRETCH_MOST_MS) else {
            continue;
        };
        let v = sums.entry((m.scope.unwrap_or("unscoped"), m.name.as_ref().to_owned())).or_default();
        v.ticks += ticks;
        v.stretches += 1;
        v.longest = v.longest.max(ticks);
    }
}

fn csv_path() -> Option<&'static std::path::Path> {
    static PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        use std::path::PathBuf;
        let setting = larp_core::config::active().phase_csv.clone().map(std::path::PathBuf::into_os_string)?;
        if setting.is_empty() || setting == "0" { return None; }
        let dir = if setting == "1" {
            PathBuf::from(larp_core::config::active().compile_journal.clone().map(std::path::PathBuf::into_os_string)?).parent()?.to_owned()
        } else { PathBuf::from(setting) };
        if !dir.is_absolute() || !dir.is_dir() {
            tracing::warn!(?dir, "arc.csv needs an existing absolute run directory");
            return None;
        }
        Some(dir.join("phase-costs.csv"))
    }).as_deref()
}

fn hashes(name: &str) -> String {
    name.split(|c: char| !c.is_ascii_hexdigit()).filter(|s| s.len() == 16).collect::<Vec<_>>().join("+")
}

fn phase15(scope: Option<&str>) -> bool {
    scope.is_some_and(|s| s == "phase 15" || s.starts_with("phase 15:"))
}

#[test]
fn phase_csv_keys() {
    assert!(phase15(Some("phase 15: post")));
    assert!(!phase15(Some("phase 150")));
    assert_eq!(hashes("mesh 1234567890abcdef + pixel 0123456789abcdef]"), "1234567890abcdef+0123456789abcdef");
}

// Aggregate after landing, never open a file while holding a list or queue lock.
#[derive(Default)]
struct CsvWindow {
    start: Option<std::time::Instant>,
    frames: u64,
    rows: std::collections::BTreeMap<(usize, String, String), (f64, u64, f64)>,
}

fn csv_report(frames: u64, maps: &[Inside; 2], gaps: &[[u64; 3]; 2]) {
    let Some(path) = csv_path() else { return };
    static WINDOW: Mutex<Option<CsvWindow>> = Mutex::new(None);
    let mut lock = WINDOW.lock().unwrap_or_else(|e| e.into_inner());
    let w = lock.get_or_insert_with(Default::default);
    w.frames += frames;
    for (q, map) in maps.iter().enumerate() {
        let Some(hz) = crate::host::host().and_then(|h| h.queue_clock(q)).map(|(_, f)| f).filter(|&f| f > 0) else { continue };
        let scale = 1000.0 / hz as f64;
        let mut post = 0.0;
        for ((scope, name), sum) in map {
            let row = w.rows.entry((q, scope.to_string(), name.clone())).or_default();
            row.0 += sum.ticks as f64 * scale;
            row.1 += sum.stretches;
            row.2 = row.2.max(sum.longest as f64 * scale);
            if phase15(Some(scope)) { post += sum.ticks as f64 * scale; }
        }
        let n = frames.max(1) as f64;
        let [wait, unsent, other] = gaps[q].map(|t| t as f64 * scale / n);
        tracing::info!(q, frames, marked_ms=post/n, wait_candidate_ms=wait, unsent_ms=unsent,
            other_gap_ms=other, "arc.post phase 15 adjacent gaps outside marks");
    }
    if w.start.get_or_insert_with(std::time::Instant::now).elapsed().as_secs() < 30 { return; }
    let batch = std::mem::take(w);
    w.start = Some(std::time::Instant::now());
    drop(lock);
    let result = (|| -> std::io::Result<()> {
        use std::io::Write;
        let f = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
        let header = f.metadata()?.len() == 0;
        let mut out = std::io::BufWriter::new(f);
        if header { writeln!(out,"unix_ms,frames,phase,queue,hash,name,ms,stretches,longest")?; }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        for ((q, scope, name), (ms, count, longest)) in &batch.rows {
            writeln!(out,"{stamp},{},\"{}\",{q},{},\"{}\",{:.8},{count},{longest:.8}",
                batch.frames, scope.replace('"',"\"\""), hashes(name), name.replace('"',"\"\""), ms / batch.frames.max(1) as f64)?;
        }
        out.flush()
    })();
    match result {
        Ok(()) => tracing::info!(?path, frames=batch.frames, rows=batch.rows.len(), "arc.csv appended"),
        Err(e) => tracing::warn!(?path, %e, "arc.csv lost window"),
    }
}

/// Retain the existing short console report.
fn inside_report(frames: u64, maps: &[Inside; 2]) {
    let mut phases = std::collections::BTreeMap::<(&str, usize), Vec<(f64, f64, f64, String)>>::new();
    for (q, map) in maps.iter().enumerate() {
        let Some(hz) = crate::host::host().and_then(|h| h.queue_clock(q)).map(|(_, f)| f).filter(|&f| f > 0) else { continue };
        let ms = |ticks: u64| ticks as f64 * 1000.0 / hz as f64;
        for ((phase, name), v) in map {
            let n = frames.max(1) as f64;
            phases.entry((phase, q)).or_default().push((ms(v.ticks) / n, v.stretches as f64 / n, ms(v.longest), name.clone()));
        }
    }
    let mut phases: Vec<_> = phases.into_iter().map(|(k, rows)| (rows.iter().map(|r| r.0).sum::<f64>(), k, rows)).collect();
    phases.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (all, (phase, q), mut rows) in phases.into_iter().take(10) {
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        let kinds = rows.len();
        let heaviest: Vec<String> =
            rows.iter().take(24).map(|(ms, n, most, name)| format!("{name} {ms:.3} ({n:.1}, {most:.2})")).collect();
        tracing::info!(
            "arc.inside {phase}{}: {all:.2} ms a frame in {kinds} kinds; ms a frame (stretches, longest): {}",
            ["", " (compute queue)"][q],
            heaviest.join("; ")
        );
    }
}

fn pass_sum(queue: usize, marks: &[Mark], stamps: &[u64], sent: Sending, validations: u64) {
    let mut sums = PASS_SUMS[queue].lock().unwrap_or_else(|e| e.into_inner());
    let map = sums.get_or_insert_with(Default::default);
    map.landed += 1;
    map.validations += validations;
    let invalid = add_passes(map, marks, stamps, detail_phase());
    if lighting() && invalid == 0 && !marks.is_empty() && stamps.len() > marks.len() {
        map.light.push(LightList {
            start: stamps[0], end: stamps[marks.len()], sent,
            enters: phase_id(marks.iter().find_map(|m| m.scope)) == Some(1),
        });
    }
    if invalid > 0 {
        PASS_MISSED.fetch_add(invalid, Ordering::Relaxed);
    }
}

// Keep both halves of the old fog interval visible even if a single long
// wait on each of six unrelated pipelines would push them out of the report.
fn report_interval(rank: usize, name: &str) -> bool {
    rank < 6 || matches!(name, "layer: fog" | "layer: edge smoothing" | "layer: FSR upscale")
}

// A short repeated interval can use more GPU time than a single long wait.
// Select on both rankings. Names break ties deterministically across windows.
fn top_totals(intervals: &mut [(Cow<'static, str>, Sum)]) -> Vec<Cow<'static, str>> {
    intervals.sort_unstable_by(|(a, x), (b, y)| y.ticks.cmp(&x.ticks).then_with(|| a.cmp(b)));
    intervals.iter().take(6).map(|(name, _)| name.clone()).collect()
}

#[test]
fn repeated_intervals_survive_larger_peaks() {
    let mut v: Vec<_> = ["a", "b", "c", "d", "e", "f"].into_iter()
        .map(|name| (Cow::Borrowed(name), Sum { longest: 10, ticks: 10, stretches: 1 })).collect();
    v.push((Cow::Borrowed("repeat"), Sum { longest: 2, ticks: 100, stretches: 50 }));
    let totals = top_totals(&mut v);
    assert_eq!(totals.len(), 6);
    assert_eq!(totals[0], "repeat");
    assert!(!report_interval(6, "repeat"));
}

fn pass_report(frames: u64) {
    let drawn = crate::draw::drawn();
    let draws = drawn.saturating_sub(PASS_DRAWN.swap(drawn, Ordering::Relaxed));
    let mut issues = PASS_MISSED.swap(0, Ordering::Relaxed);
    let mut sums = std::collections::BTreeMap::<&str, [f64; 2]>::new();
    for (q, slot) in PASS_SUMS.iter().enumerate() {
        let Some(map) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else { continue };
        let Some(hz) = crate::host::host().and_then(|h| h.queue_clock(q)).map(|(_, f)| f).filter(|&f| f > 0) else {
            issues += 1;
            continue;
        };
        let queue = ["graphics", "compute"][q];
        let ms = |ticks: u64| ticks as f64 * 1000.0 / hz as f64;
        if detail_set().is_some() {
            tracing::info!(queue, frames, landed = map.landed, validations = map.validations,
                layer_ms = ms(map.layer.ticks), start_ms = ms(map.starts.ticks),
                validation_ms = ms(map.validation_time.ticks), starts = map.starts.stretches,
                "arc.whole interval totals");
        }
        let mut light = map.light;
        for (phase, entries) in map.detail {
            let mut intervals: Vec<_> = entries.into_iter().collect();
            let totals = top_totals(&mut intervals);
            intervals.sort_by_key(|(_, v)| std::cmp::Reverse((v.longest, v.ticks)));
            if phase == 1 {
                let g = light_gaps(&mut light);
                tracing::info!(queue, frames, lists = g.lists, measured = g.measured, overlap = g.overlap,
                    wait_ms = ms(g.wait), unsent_ms = ms(g.unsent), other_ms = ms(g.other),
                    "arc.light gaps before lists whose first scoped phase is lighting");
            }
            // Preserve all requested labels. For the all-phases mode, keep
            // the full focus phases and a shortlist elsewhere to bound logs.
            let all = detail_set() == Some(&[u64::MAX; 4]);
            let peaks = intervals.iter().enumerate()
                .filter(|(i, (name, _))| !all || matches!(phase, 1 | 15 | 67) || report_interval(*i, name) || totals.contains(name))
                .map(|(_, (name, v))| format!("{name} {:.3}/{:.3}/{}", ms(v.longest), ms(v.ticks), v.stretches))
                .collect::<Vec<_>>().join(" | ");
            tracing::info!(phase, queue, frames, kinds = intervals.len(),
                "arc.detail longest_ms/total_ms/intervals between marks (includes waits) {peaks}");
        }
        for (name, v) in map.phases {
            sums.entry(name).or_default()[q] = v.ticks as f64 * 1000.0 / hz as f64 / frames.max(1) as f64;
        }
    }
    let mut rows: Vec<_> = sums.into_iter().collect();
    rows.sort_by(|a, b| (b.1[0] + b.1[1]).total_cmp(&(a.1[0] + a.1[1])));
    if detail_set().is_some() {
        let [graphics, compute, copy] = SUBMITTED.each_ref().map(|x| x.swap(0, Ordering::Relaxed));
        tracing::info!(frames, graphics, compute, copy, "arc.submitted command lists");
    }
    let full = if times() { FULL.load(Ordering::Relaxed) } else { FULL.swap(0, Ordering::Relaxed) };
    let scoped = rows.iter().filter(|r| r.0 != "unscoped").count();
    let rates = rows.iter().map(|(n, [g, c])| format!("{n}={g:.3}/{c:.3}")).collect::<Vec<_>>().join(" | ");
    tracing::info!(frames, draws, busy = draws > 3500 * frames, scoped, full, issues,
        "arc.pass graphics_ms/compute_ms per real frame (queue intervals overlap) {rates}");
}

#[test]
fn whole_frame_includes_unselected_and_unscoped_layer_work_once() {
    let selected = [0x8002, 8, 0, 0];
    let marks = [
        (None, START),
        (Some("phase 1: lighting"), "shared"),
        (Some("phase 15: post"), "shared"),
        (Some("phase 67"), "shared"),
        (Some("phase 76"), "layer: indirect validation and barrier"),
        (Some("phase 76"), "unselected title work"),
        (None, "layer: preludes"),
        (Some("phase 67"), START),
        (Some("phase 1"), "layer: fog"),
    ].map(|(scope, name)| Mark { scope, name: Cow::Borrowed(name) });
    let stamps = [1, 3, 13, 33, 63, 68, 69, 76, 79, 90];
    for selection in [selected, [u64::MAX; 4]] {
        let mut sums = PhaseSums::default();
        assert_eq!(add_passes(&mut sums, &marks, &stamps, Some(&selection)), 0);
        assert_eq!(sums.phases.values().map(|v| v.ticks).sum::<u64>(), 89);
        assert_eq!((sums.layer.ticks, sums.starts.ticks, sums.starts.stretches), (23, 5, 2));
        assert_eq!(sums.validation_time.ticks, 5);
        for (phase, ticks) in [(1, 10), (15, 20), (67, 30)] {
            assert_eq!(sums.detail[&phase]["shared"].ticks, ticks);
        }
        assert_eq!(sums.detail.contains_key(&76), selection != selected);
    }
}

#[test]
fn pass_totals_retain_long_intervals_and_ignore_the_readback_probe() {
    let marks = ["first", "second"].map(|name| Mark { scope: Some("phase 81"), name: Cow::Borrowed(name) });
    let mut m = PhaseSums::default();
    // One tick per microsecond. The fourth stamp measures read-back after close.
    assert_eq!(add_passes(&mut m, &marks, &[10, 35, 9_700_035, 19_900_035], None), 0);
    let total = m.phases["phase 81"];
    assert_eq!((total.ticks, total.stretches, total.longest), (9_700_025, 2, 9_700_000));
    assert!(m.detail.is_empty());
}

#[test]
fn arc_phase_intervals() {
    let marks = [Some("a"), None, Some("a"), Some("bad")].map(|scope| Mark { scope, name: Cow::Borrowed("") });
    let mut m = PhaseSums::default();
    assert_eq!(add_passes(&mut m, &marks, &[1, 3, 8, 11, 2], None), 1);
    assert_eq!((m.phases["a"].ticks, m.phases["a"].stretches, m.phases["a"].longest), (5, 2, 3));
    assert_eq!(m.phases["unscoped"].ticks, 5);
}

#[test]
fn only_four_high_depth_atlases_are_reported_with_pass_times() {
    for width in [640, 768, 1024, 1280, 1536, 2048, 4096] {
        let height = width as u32 * 4;
        assert!(depth_atlas(width, height, 2));
        assert!(depth_atlas(width, height, 6));
        assert!(!depth_atlas(width, height, 4));
        assert!(!depth_atlas(width, height / 4, 2));
    }
    assert!(!depth_atlas(0, 0, 2));
    assert!(!depth_atlas(u64::MAX, 4, 2));
}

#[test]
fn dispatch_boundaries_separate_fog_from_upscaling_without_changing_post_time() {
    let scope = "phase 15: scene, post effects";
    let marks = ["layer: fog", "layer: FSR upscale", "layer: after upscale"]
        .map(|name| Mark { scope: Some(scope), name: Cow::Borrowed(name) });
    let mut m = PhaseSums::default();
    assert_eq!(add_passes(&mut m, &marks, &[10, 18, 238, 240], Some(&mask(15))), 0);
    assert_eq!(m.detail[&15]["layer: fog"].ticks, 8);
    assert_eq!(m.detail[&15]["layer: FSR upscale"].ticks, 220);
    assert_eq!(m.phases[scope].ticks, 230);
    assert!(report_interval(0, "draw"));
    assert!(!report_interval(6, "draw"));
    assert!(report_interval(6, "layer: fog"));
    assert!(report_interval(6, "layer: edge smoothing"));
    assert!(report_interval(7, "layer: FSR upscale"));
    assert!(!report_interval(8, "layer: after upscale"));
    for label in ["phase 67", "phase 67: g-buffer, opaque geometry"] {
        assert!(selected_phase(Some(label), Some(&mask(67))));
        assert!(!selected_phase(Some(label), Some(&mask(6))));
    }
}

#[test]
fn selected_phase_keeps_long_stops_separate_from_other_phases_and_bad_stamps() {
    let marks = [
        (Some("phase 81"), "draw"),
        (Some("phase 81"), "copy"),
        (Some("phase 8"), "draw"),
        (None, "draw"),
        (Some("phase 81"), "draw"),
        (Some("phase 81"), "invalid"),
    ].map(|(scope, name)| Mark { scope, name: Cow::Borrowed(name) });
    let mut m = PhaseSums::default();
    assert_eq!(add_passes(&mut m, &marks, &[1, 9_700_001, 9_700_003, 9_700_011, 9_700_015, 9_700_018, 0], Some(&mask(81))), 1);
    assert_eq!(m.detail[&81].len(), 2);
    let draw = m.detail[&81]["draw"];
    assert_eq!((draw.longest, draw.ticks, draw.stretches), (9_700_000, 9_700_003, 2));
    assert_eq!(m.detail[&81]["copy"].ticks, 2);
    assert_eq!(m.phases["phase 81"].ticks, draw.ticks + m.detail[&81]["copy"].ticks);
    assert!(selected_phase(Some("phase 8: sky"), Some(&mask(8))));
    assert!(!selected_phase(Some("phase 81"), Some(&mask(8))));
    assert!(!selected_phase(Some("phase 81"), None));
}

/// [`Sum`]s by mark name, per host queue.
static SUMS: [Mutex<Option<std::collections::HashMap<String, Sum>>>; 2] = [const { Mutex::new(None) }; 2];

/// Adds a landed list's stretches to the sums of `queue`.
fn sum(queue: usize, marks: &[Mark], t: &[u64]) {
    let mut sums = SUMS[queue].lock().unwrap_or_else(|e| e.into_inner());
    let sums = sums.get_or_insert_with(Default::default);
    for (k, mark) in marks.iter().enumerate() {
        let ticks = t[k + 1].saturating_sub(t[k]);
        let s = match sums.get_mut(mark.name.as_ref()) {
            Some(s) => s,
            None => sums.entry(mark.name.as_ref().to_owned()).or_default(),
        };
        s.stretches += 1;
        s.ticks += ticks;
        s.longest = s.longest.max(ticks);
    }
}

/// The name of the time on a queue between its lists ([`between`]).
const BETWEEN: &str = "between lists";

/// A list landed on a host queue: its first and last timestamp, how it was
/// sent, and the name of its last mark.
struct Span {
    post_start: bool,
    post_end: bool,
    start: u64,
    end: u64,
    sent: Sending,
    last: Cow<'static, str>,
}

/// A host queue's lists landed since the last report, and of those before
/// the one that reached furthest: its last timestamp, its last mark and
/// its submission.
struct Spans {
    post_end: bool,
    spans: Vec<Span>,
    reach: u64,
    last: Cow<'static, str>,
    submission: u64,
}

/// [`Spans`] per host queue.
static SPANS: [Mutex<Spans>; 2] =
    [const { Mutex::new(Spans { post_end: false, spans: Vec::new(), reach: 0, last: Cow::Borrowed(""), submission: 0 }) }; 2];

fn post_gap(gap: u64, had: u64, last: u64, sent: &Sending) -> [u64; 3] {
    if sent.submission == 0 || sent.submission == last || sent.clock == 0 { return [0, 0, gap]; }
    let wait = if sent.behind != 0 { had } else { 0 };
    [wait, gap - had, had - wait]
}

#[test]
fn post_classes_partition_time() {
    let mut sent = Sending { submission: 2, clock: 10, behind: 1 };
    assert_eq!(post_gap(12, 9, 1, &sent), [9, 3, 0]);
    assert_eq!(post_gap(12, 12, 2, &sent), [0, 0, 12]);
    sent.behind = 0;
    assert_eq!(post_gap(12, 9, 1, &sent), [0, 3, 9]);
    sent.clock = 0;
    assert_eq!(post_gap(12, 0, 1, &sent), [0, 0, 12]);
}

/// The time on a host queue that no landed list's timestamps cover
/// ([`between`]).
#[derive(Default)]
struct Gaps {
    post: [u64; 3],
    all: Sum,
    /// Between two lists of one submission.
    inside: Sum,
    /// Before a submission's first list, until the submission was sent:
    /// the queue had nothing to run.
    unsent: Sum,
    /// Before a submission's first list, from when it was sent; and by the
    /// waits put on the queue ahead of the submission (`WAIT_` bits).
    sent: Sum,
    sent_behind: [Sum; 8],
    /// Of `sent_behind`, the stretches before a submission sent less than
    /// [`SENT_LATE_MS`] before the list ahead of it ended, or after: what
    /// the queue was told to wait for may still have been running.
    sent_late: [Sum; 8],
    /// By the same waits: how long a submission had been sent when the
    /// list ahead of it ended, of those sent before that.
    sent_lead: [Sum; 8],
    /// Before a submission's first list, when it was sent not read.
    unknown: Sum,
    /// `inside` and `sent`, by the last kind of work before the stretch.
    after: std::collections::HashMap<String, Sum>,
}

impl Sum {
    fn add(&mut self, ticks: u64) {
        if ticks > 0 {
            self.stretches += 1;
            self.ticks += ticks;
            self.longest = self.longest.max(ticks);
        }
    }
}

/// A submission sent less than this before the list ahead of it ended is
/// counted apart ([`Gaps`]): the copies and the other queue's work it was
/// put behind are sent just ahead of it, and take about this long or less.
const SENT_LATE_MS: u64 = 1;

/// The time on host queue `queue` since the last report that no landed
/// list's timestamps cover: each stretch from the end of one list to the
/// start of the next, in the order of their timestamps, by how the next
/// came to the queue ([`Gaps`]). The clock at a send is read on the
/// sending thread before the call that sends, so what the host's own
/// queueing of the call takes counts as time the queue had the list.
/// `late`: [`SENT_LATE_MS`] in the queue's ticks.
fn between(queue: usize, late: u64) -> Gaps {
    let mut spans = SPANS[queue].lock().unwrap_or_else(|e| e.into_inner());
    let mut landed = std::mem::take(&mut spans.spans);
    landed.sort_unstable_by_key(|s| s.start);
    let mut gaps = Gaps::default();
    for s in landed {
        if spans.reach != 0 && s.start > spans.reach {
            let gap = s.start - spans.reach;
            gaps.all.add(gap);
            let had = if s.sent.submission != 0 && s.sent.submission == spans.submission {
                gaps.inside.add(gap);
                gap
            } else if s.sent.clock == 0 {
                gaps.unknown.add(gap);
                0
            } else {
                let cut = s.sent.clock.clamp(spans.reach, s.start);
                gaps.unsent.add(cut - spans.reach);
                gaps.sent.add(s.start - cut);
                let behind = usize::from(s.sent.behind & 7);
                gaps.sent_behind[behind].add(s.start - cut);
                let lead = spans.reach.saturating_sub(s.sent.clock);
                gaps.sent_lead[behind].add(lead);
                if lead < late {
                    gaps.sent_late[behind].add(s.start - cut);
                }
                s.start - cut
            };
            if spans.post_end && s.post_start {
                let split = post_gap(gap, had, spans.submission, &s.sent);
                for (sum, value) in gaps.post.iter_mut().zip(split) { *sum += value; }
            }
            if had > 0 {
                match gaps.after.get_mut(spans.last.as_ref()) {
                    Some(sum) => sum.add(had),
                    None => gaps.after.entry(spans.last.as_ref().to_owned()).or_default().add(had),
                }
            }
        }
        if s.end >= spans.reach {
            spans.post_end = s.post_end;
            (spans.reach, spans.last, spans.submission) = (s.end, s.last, s.sent.submission);
        }
    }
    gaps
}

/// With `card_times`, behind the frame line: the card's time since
/// the last report by what ran, over the frames presented since. Per queue the sum of all
/// stretches a frame and the marks full lists did not take; then the
/// heaviest forty kinds of both queues with their milliseconds a frame,
/// stretches a frame and longest stretch, the time between lists
/// ([`between`]) among them but not in the queue's sum (all of it, its
/// parts, what the lists' read-backs took by those measured, and on the
/// graphics queue the three heaviest kinds of work that the time a list
/// was the queue's and not begun followed); then the draws
/// summed over all pipelines by the program of their last stage, the
/// heaviest thirty.
pub(crate) fn report() {
    if !times() && !pass_timer() {
        return;
    }
    let count = FRAMES.swap(0, Ordering::Relaxed);
    if pass_timer() {
        pass_report(count);
        if !times() {
            return;
        }
    }
    let maps = std::array::from_fn(|q| INSIDE[q].lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default());
    if pass_timer() { inside_report(count, &maps); }
    let mut post = [[0; 3]; 2];
    let frames = count.max(1) as f64;
    let mut all: Vec<(f64, f64, f64, String)> = Vec::new();
    let mut queues = [(0.0, 0); 2];
    // The draws again by the program of their last stage: one pixel
    // program is in many pipelines, each too light for the forty.
    let mut last_stage: std::collections::HashMap<String, f64> = Default::default();
    // Per queue, by the waits put on it: how its submissions stood.
    let mut stood: Vec<String> = Vec::new();
    for queue in 0..2 {
        let hz = crate::host::host().and_then(|h| h.queue_clock(queue)).map(|(_, hz)| hz).filter(|&hz| hz != 0);
        let gaps = between(queue, hz.map_or(0, |hz| hz * SENT_LATE_MS / 1000));
        post[queue] = gaps.post;
        let Some(sums) = SUMS[queue].lock().unwrap_or_else(|e| e.into_inner()).take() else {
            continue;
        };
        let Some(hz) = hz else {
            continue;
        };
        let ms = |ticks: u64| ticks as f64 * 1e3 / hz as f64;
        queues[queue] = (sums.values().map(|s| ms(s.ticks)).sum::<f64>() / frames, sums.len());
        let tag = ["", " (compute queue)"][queue];
        for (name, s) in &sums {
            if let Some(programs) = name.strip_prefix(DRAWS) {
                let last = programs.rsplit(" + ").next().unwrap_or(programs);
                *last_stage.entry(last.to_owned()).or_default() += ms(s.ticks) / frames;
            }
        }
        all.extend(
            sums.into_iter()
                .map(|(name, s)| (ms(s.ticks) / frames, s.stretches as f64 / frames, ms(s.longest), format!("{name}{tag}"))),
        );
        let mut gap = |s: Sum, name: String| {
            if s.stretches > 0 {
                all.push((ms(s.ticks) / frames, s.stretches as f64 / frames, ms(s.longest), name));
            }
        };
        gap(gaps.all, format!("{BETWEEN}{tag}"));
        gap(gaps.inside, format!("{BETWEEN}: lists of one submission{tag}"));
        gap(gaps.unsent, format!("{BETWEEN}: a submission not yet sent{tag}"));
        gap(gaps.sent, format!("{BETWEEN}: a submission sent and not begun{tag}"));
        for (behind, s) in gaps.sent_behind.into_iter().enumerate() {
            if s.stretches > 0 {
                let (late, lead) = (gaps.sent_late[behind], gaps.sent_lead[behind]);
                stood.push(format!(
                    "{}{tag} {:.3} ms in {:.1} stretches, of them {:.3} ms in {:.1} before a submission sent under \
                     {SENT_LATE_MS} ms before the list ahead of it ended or after; {:.1} were sent before that, by {:.2} \
                     ms on average and {:.2} at most",
                    behind_name(behind as u8),
                    ms(s.ticks) / frames,
                    s.stretches as f64 / frames,
                    ms(late.ticks) / frames,
                    late.stretches as f64 / frames,
                    lead.stretches as f64 / frames,
                    ms(lead.ticks) / lead.stretches.max(1) as f64,
                    ms(lead.longest),
                ));
            }
            gap(s, format!("{BETWEEN}: a submission sent and not begun, {}{tag}", behind_name(behind as u8)));
        }
        gap(gaps.unknown, format!("{BETWEEN}: when a submission was sent not read{tag}"));
        // What the read-backs of all the lists took, by those measured.
        let mut read = std::mem::take(&mut *READ_BACKS[queue].lock().unwrap_or_else(|e| e.into_inner()));
        (read.ticks, read.stretches) = (read.ticks * PROBE_EVERY, read.stretches * PROBE_EVERY);
        gap(read, format!("{BETWEEN}: the lists' read-backs of their timestamps, by one in {PROBE_EVERY} measured{tag}"));
        if queue == crate::queues::GRAPHICS {
            let mut after: Vec<(String, Sum)> = gaps.after.into_iter().collect();
            after.sort_by_key(|(_, s)| std::cmp::Reverse(s.ticks));
            for (name, s) in after.into_iter().take(3) {
                gap(s, format!("{BETWEEN}: a list the queue had and not begun, after {name}"));
            }
        }
    }
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    let heaviest: Vec<String> =
        all.iter().take(40).map(|(ms, n, longest, name)| format!("{name} {ms:.3} ({n:.1}, {longest:.3})")).collect();
    let mut last_stage: Vec<(String, f64)> = last_stage.into_iter().collect();
    last_stage.sort_by(|a, b| b.1.total_cmp(&a.1));
    let draws: Vec<String> = last_stage.iter().take(30).map(|(name, ms)| format!("{name} {ms:.3}")).collect();
    tracing::info!(
        "the card's time by what ran (card_times), per frame over {frames:.0} frames: graphics queue {:.2} ms in {} kinds, compute \
         queue {:.2} ms in {} kinds, {:.1} marks not taken (list full); the heaviest as ms a frame (stretches a \
         frame, the longest stretch in ms): {}; the draws of all pipelines by their last stage's program (the pixel \
         program where there is one), the heaviest thirty of {} as ms a frame: {}",
        queues[0].0,
        queues[0].1,
        queues[1].0,
        queues[1].1,
        FULL.swap(0, Ordering::Relaxed) as f64 / frames,
        heaviest.join("; "),
        last_stage.len(),
        draws.join("; ")
    );
    if pass_timer() { csv_report(count, &maps, &post); }
    crate::framewaits::report(frames);
    crate::tablefill::report(frames);
    crate::descriptor::stage::ways::report(frames);
    if !stood.is_empty() {
        tracing::info!(
            "the time submissions stood sent and not begun (card_times), per frame over {frames:.0} frames, by the \
             waits put on their queue ahead of them: {}",
            stood.join("; ")
        );
    }
}

/// What the name of a graphics pipeline's work starts with ([`pipeline`];
/// [`report`] finds the draws by it).
const DRAWS: &str = "draws: ";

/// What a pipeline's work goes under: its programs, each by [`program`]
/// and joined by " + ". Made once per pipeline and kept.
pub(crate) fn pipeline(p: &crate::pipeline::host::HostPipeline) -> Cow<'static, str> {
    Cow::Borrowed(p.card_name.get_or_init(|| {
        let programs: Vec<Cow<'static, str>> = p.stages.iter().map(|s| program(s.shader.stage, &s.shader.hash)).collect();
        let text = match (p.compute, programs.is_empty()) {
            (true, true) => "dispatches".to_owned(),
            (true, false) => programs.join(" + "),
            (false, true) => "draws".to_owned(),
            (false, false) => format!("{DRAWS}{}", programs.join(" + ")),
        };
        Box::leak(text.into_boxed_str())
    }))
}

/// A program's name in a mark: the name the names file gives its hash
/// (`shader_names`: a file of lines `hash<TAB>name`, read once),
/// else its stage and hash. With the sums on, the stage and hash follow a
/// name: the sums are read to find a program by.
pub(crate) fn program(stage: &str, hash: &str) -> Cow<'static, str> {
    static NAMES: OnceLock<std::collections::HashMap<String, String>> = OnceLock::new();
    let names = NAMES.get_or_init(|| {
        let text = larp_core::config::active().shader_names.clone().map(std::path::PathBuf::into_os_string).and_then(|path| std::fs::read_to_string(path).ok());
        text.iter()
            .flat_map(|t| t.lines())
            .filter_map(|line| {
                let mut columns = line.split('\t');
                let (hash, name) = (columns.next()?, columns.next()?);
                // Accept the full program index as well as the legacy two-column file.
                let name = if csv_path().is_some() {
                    columns.nth(2).filter(|v| !v.is_empty()).unwrap_or(name)
                } else { name };
                (!name.is_empty()).then(|| (hash.to_owned(), name.to_owned()))
            })
            .collect()
    });
    match names.get(hash) {
        Some(name) if times() || lighting() => Cow::Owned(format!("{name} [{stage} {hash}]")),
        Some(name) => Cow::Owned(name.clone()),
        None => Cow::Owned(format!("{stage} {hash}")),
    }
}

/// The layer's own lists recorded on a thread that prepares no submission. Each test in a process of its
/// own, for a run has one profile.
#[cfg(test)]
mod layers {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::{D3D12_COMMAND_LIST_TYPE_DIRECT, ID3D12CommandAllocator, ID3D12PipelineState};

    /// A list made ahead of a title's, `rounds` times, as `HostList::ahead_close` records it.
    fn rounds(timers: Option<&str>, rounds: usize, each: impl Fn(usize, Option<Layer>)) {
        let profile = larp_core::config::Profile {
            arc_pass_times: Some(true),
            arc_detail_phase: Some([u64::MAX; 4]),
            arc_timers: timers.map(str::to_owned),
            ..Default::default()
        };
        larp_core::config::install(profile).expect("a process of its own");
        let device = &crate::host::host().expect("graphics device").device;
        // SAFETY: plain creation, and lists that are recorded and never sent.
        unsafe {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            for round in 0..rounds {
                let list: ID3D12GraphicsCommandList = device
                    .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None::<&ID3D12PipelineState>)
                    .unwrap();
                layer(&list, false, "layer: triangles made ahead of a list");
                layer_close(&list);
                list.Close().unwrap();
                each(round, layer_taken(&list));
                assert_eq!(LAYERS.with(|l| l.borrow().len()), 0, "round {round}: nothing stays on this thread");
            }
        }
    }

    fn spare() -> usize {
        SPARE.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    #[test]
    #[ignore = "requires a local graphics device and a process of its own"]
    fn with_the_timers_off_nothing_is_made() {
        rounds(Some("trial"), 100, |round, layer| {
            assert!(layer.is_none(), "round {round}");
            assert_eq!(spare(), 0, "round {round}");
        });
    }

    #[test]
    #[ignore = "requires a local graphics device and a process of its own"]
    fn with_the_timers_on_one_set_does_for_all() {
        rounds(None, 100, |round, layer| {
            let layer = layer.expect("timed");
            // Every third is recorded and never sent.
            if round % 3 == 2 {
                layer_back(layer);
            } else {
                layer_at(layer, 3, 1);
                let mut sent = layers_sent(5, 0);
                assert_eq!(sent.iter().map(|l| (l.at, l.queue)).collect::<Vec<_>>(), [(Some(3), 1)]);
                layers_landed(&mut sent, 2, Sending::default());
                assert_eq!(sent.len(), 1, "not before the list it runs ahead of");
                layers_landed(&mut sent, 3, Sending::default());
                assert!(sent.is_empty());
            }
            assert_eq!(spare(), 1, "round {round}: the same timestamps again");
        });
    }
}
