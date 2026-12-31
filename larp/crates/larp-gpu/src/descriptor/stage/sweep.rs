/// Every [`SWEEP_FRAMES`] frames: lets go of the kept views no list used
/// for [`IDLE_FRAMES`] frames and of those that answer no more, and ends
/// the sets of threads that make views no more. Called before a submission
/// starts, by the thread that submits.
pub(crate) fn sweep() {
    static SWEPT: AtomicU64 = AtomicU64::new(0);
    let frame = crate::frame::current();
    let last = SWEPT.load(Relaxed);
    if frame < last + SWEEP_FRAMES || SWEPT.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let now = frame + 1;
    for (table, ranged, let_go) in [(&TABLE, &RANGED, N::LetGo), (&PLACED_TABLE, &RANGED_ENTRIES, N::LetGoPlaced)] {
        for (p, page) in table.0.iter().enumerate() {
            let Some(page) = page.get() else { continue };
            for (n, e) in page.iter().enumerate() {
                let used = e.used.load(Relaxed);
                if used == 0 {
                    continue;
                }
                let key = e.key.load(Acquire);
                if key != 0 && (used + IDLE_FRAMES >= now || e.key.compare_exchange(key, 0, AcqRel, Relaxed).is_err()) {
                    continue;
                }
                if key != 0 {
                    moved_now();
                }
                // (Busy: a making; looked at again next time.)
                let Ok(mut held) = e.kept.try_lock() else { continue };
                if e.key.load(Acquire) != 0 {
                    continue;
                }
                e.used.store(0, Relaxed);
                // Its key cleared, then its place: it answers no more, and
                // ends.
                e.view.store(std::ptr::null_mut(), Release);
                if let Some(kept) = held.take() {
                    count(let_go);
                    retire(Ended::Kept(kept));
                }
                // Under the entry's lock: a making of it inserts its range so.
                if let Some(ranged) = ranged.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    ranged.remove((p * PAGE + n) as u32);
                }
            }
        }
    }
    for shared in &SHARED {
        // (Retired and let go after the locks.)
        let mut gone: Vec<Arc<Kept>> = Vec::new();
        let mut unindexed: Vec<Arc<Kept>> = Vec::new();
        if let Some(shared) = shared.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let idle: Vec<u64> = shared
                .iter()
                .filter(|(_, view)| view.used.load(Relaxed) + IDLE_FRAMES < now)
                .map(|(key, _)| *key)
                .collect();
            gone.extend(idle.iter().filter_map(|key| shared.remove(key)));
            if gone.iter().any(|view| view.range.is_some())
                && let Some(ranged) = RANGED_PLACED.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
            {
                unindexed.extend(gone.iter().filter(|view| view.range.is_some()).filter_map(|view| ranged.remove(view.key)));
            }
            count_n(N::LetGoPlaced, gone.len() as u64);
        }
        // Out of their map and its index, they end.
        retire_all(gone.into_iter().map(Ended::Kept));
        drop(unindexed);
    }
    // Threads that make views of per-frame memory no more: their sets end.
    let mines: Vec<Arc<Mutex<Mine>>> = MINES.lock().unwrap_or_else(|e| e.into_inner()).clone();
    for mine in mines {
        let Ok(mut mine) = mine.try_lock() else { continue };
        if frame >= mine.framed_in + 4 * SWEEP_FRAMES {
            mine.next_set(frame);
        }
    }
}

/// What [`carry`] made of a placed buffer view named whole in its record,
/// at the title's call: bytes of the fed heap, or why not.
#[derive(Clone, Copy)]
pub(crate) enum Way {
    /// Bytes of the fed heap: the record carries their place and no view
    /// is made.
    Bytes,
    /// Made as a view: typed; unordered access; its buffer or bytes not
    /// wholly in the fed heap (outside the graphics heap, or no heap fed).
    Typed,
    Unordered,
    Outside,
}

/// The counts of [`Way`]. The title's recording threads make tens of
/// thousands of these views a frame: each thread counts for itself and adds
/// to the totals [`ways::TOGETHER`] at a time (a report is short of what
/// threads still hold), and only where a report is printed (a diagnostics
/// build, or with the card's time, `crate::cardzones::times`), as
/// `crate::tablefill` counts.
pub(crate) mod ways {
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::Way;

    const N: usize = Way::Outside as usize + 1;
    static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

    struct Local {
        counts: [Cell<u64>; N],
        adds: Cell<u32>,
    }

    thread_local! {
        static LOCAL: Local = const { Local { counts: [const { Cell::new(0) }; N], adds: Cell::new(0) } };
    }

    /// A thread's counts go to the totals after this many.
    pub(crate) const TOGETHER: u32 = 256;

    pub(crate) fn add(way: Way) {
        if !(cfg!(feature = "diagnostics") || crate::cardzones::times()) {
            return;
        }
        LOCAL.with(|l| {
            let c = &l.counts[way as usize];
            c.set(c.get() + 1);
            l.adds.set(l.adds.get() + 1);
            if l.adds.get() == TOGETHER {
                l.adds.set(0);
                for (total, mine) in TOTAL.iter().zip(&l.counts) {
                    match mine.replace(0) {
                        0 => {}
                        v => {
                            total.fetch_add(v, Relaxed);
                        }
                    }
                }
            }
        });
    }

    /// The counts since the last call with `seen`, per frame, as text.
    fn text(seen: &Mutex<[u64; N]>, frames: f64) -> String {
        let v: [f64; N] = {
            let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
            std::array::from_fn(|i| {
                let now = TOTAL[i].load(Relaxed);
                let n = now.wrapping_sub(seen[i]);
                seen[i] = now;
                n as f64 / frames.max(1.0)
            })
        };
        let at = |w: Way| v[w as usize];
        format!(
            "{:.0} of bytes of the fed heap, no view made (their records carry the bytes' place); made as views: {:.0} \
             typed, {:.0} unordered, {:.0} outside the fed heap",
            at(Way::Bytes),
            at(Way::Typed),
            at(Way::Unordered),
            at(Way::Outside),
        )
    }

    /// The diagnostics report's line.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn line(frames: f64) {
        static SEEN: Mutex<[u64; N]> = Mutex::new([0; N]);
        tracing::debug!("  placed buffer views at the title's making per frame: {}", text(&SEEN, frames));
    }

    /// Behind the report of the card's time (`card_times`): the
    /// counts since the last report, `frames` being the frames of that time.
    pub(crate) fn report(frames: f64) {
        static SEEN: Mutex<[u64; N]> = Mutex::new([0; N]);
        tracing::info!(
            "placed buffer views at the title's making (card_times), per frame over {frames:.0} frames: {}",
            text(&SEEN, frames)
        );
    }
}

/// Counts for the report (diagnostics builds; nothing otherwise).
#[derive(Clone, Copy)]
#[allow(dead_code)]
enum N {
    /// Kept views made: table entries' buffer views, their texture views,
    /// placed buffer views, placed texture views (kept by address); the
    /// title's null views.
    Made = 0,
    Nulls = 4,
    /// Not staged: no staging slot free; the view's making refused, by
    /// what it views ([`refused_kind`]).
    Direct = 5,
    Refused = 6,
    /// The record names no view (any more); a kept view of placed memory
    /// found at a use with a change having met it.
    Gone = 12,
    Stale = 13,
    /// Changes and releases told; views they cleared; views met by a
    /// change while they were made.
    Releases = 14,
    Cleared = 15,
    MetWhileMade = 16,
    /// Let go by the sweep: kept views of the table, of placed memory.
    LetGo = 17,
    LetGoPlaced = 18,
    /// Views of per-frame memory: made at the title's making, its record
    /// carrying the slot; found and made at a bind (none carried); sets
    /// begun.
    Carried = 19,
    FallbackFound = 20,
    FallbackMade = 21,
    Sets = 22,
    /// Placed buffer views made, by [`memory_class`]: kept, carried.
    PlacedClass = 23,
    CarriedClass = 26,
    /// What the changes told looked at: kept views of the table with a
    /// range, views of per-frame memory; changes outside the memory of
    /// every view of per-frame memory; views kept by address and entries
    /// of placed textures with a range; the size classes of the range
    /// indexes searched (a class none of
    /// whose blocks a change touches is not).
    Looked = 29,
    LookedFramed = 30,
    PastFrames = 31,
    LookedPlaced = 32,
    Searched = 33,
    /// Entries of [`PLACED_TABLE`]: given at a view's write, a write of a
    /// record that had one, ended at their texture's leaving; binds of a
    /// record whose entry had ended.
    Named = 34,
    NamedAgain = 35,
    NamedEnded = 36,
    NamedGone = 37,
    /// Of those given or written again: views of pieces of streamed
    /// buffers.
    NamedPieces = 38,
    /// Ended and waiting for the lists that may name them ([`retire`]):
    /// kept views, sets of views of per-frame memory.
    EndedViews = 39,
    EndedSets = 40,
    /// Views kept by address a change met at its event ([`changed`]): each
    /// moved [`MOVED`].
    MetPlaced = 41,
    End = 42,
}

#[cfg(feature = "diagnostics")]
static COUNTS: [AtomicU64; N::End as usize] = [const { AtomicU64::new(0) }; N::End as usize];

fn count(n: impl Into<usize>) {
    count_n(n, 1);
}

#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn count_n(n: impl Into<usize>, by: u64) {
    #[cfg(feature = "diagnostics")]
    COUNTS[n.into()].fetch_add(by, Relaxed);
}

impl From<N> for usize {
    fn from(n: N) -> usize {
        n as usize
    }
}

impl std::ops::Add<usize> for N {
    type Output = usize;
    fn add(self, k: usize) -> usize {
        self as usize + k
    }
}

/// The report's lines (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn line(frames: f64) {
    super::host::shifts_line(frames);
    super::shapes_line(frames);
    super::records_line(frames);
    let c: Vec<u64> = COUNTS.iter().map(|c| c.swap(0, Relaxed)).collect();
    let per = |n: usize| c[n] as f64 / frames;
    static SEEN: AtomicU64 = AtomicU64::new(0);
    let changes = SEQ.load(Relaxed);
    let changes = changes - SEEN.swap(changes, Relaxed);
    let mut kept = 0;
    for page in TABLE.0.iter().filter_map(OnceLock::get) {
        kept += page.iter().filter(|e| e.key.load(Relaxed) != 0).count();
    }
    let mut kept_named = 0;
    for page in PLACED_TABLE.0.iter().filter_map(OnceLock::get) {
        kept_named += page.iter().filter(|e| e.key.load(Relaxed) != 0).count();
    }
    let named = NAMED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |n| n.by_record.len());
    tracing::debug!(
        "  entries of views of placed memory whose end is told (placed textures, mip handles, pieces of streamed \
         buffers) per frame: {:.1} given at a view's write and {:.1} writes of a record that had one ({:.1} of both \
         views of pieces), {:.1} ended at the leaving of what they view, {:.1} binds of a record whose entry had \
         ended (named by its words); now {named} entries, {kept_named} with a kept view",
        per(N::Named.into()),
        per(N::NamedAgain.into()),
        per(N::NamedPieces.into()),
        per(N::NamedEnded.into()),
        per(N::NamedGone.into()),
    );
    // The views kept by address, by what they view and where: these are
    // the ones a bind still searches for ([`take_placed`]).
    {
        let mut views: Vec<(bool, bool, Option<u64>, [bool; 3])> = Vec::new();
        let mut in_pieces = 0u32;
        for shared in &SHARED {
            if let Some(shared) = shared.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                views.extend(shared.values().map(|k| {
                    let texture = super::host::is_texture_view(&k.view);
                    let unordered = matches!(k.view, View::Placed(true, ..));
                    let copy = k.resolved.as_ref().map(|(copy, ..)| [copy.window(), copy.owned(), copy.fed()]);
                    (texture, unordered, k.range.map(|r| r.0), copy.unwrap_or([false; 3]))
                }));
            }
        }
        let [mut textures, mut unordered, mut in_buffer, mut window, mut owned, mut fed, mut unresolved] = [0u32; 7];
        for (texture, is_unordered, at, [is_window, is_owned, is_fed]) in &views {
            textures += u32::from(*texture);
            unordered += u32::from(*is_unordered);
            in_buffer += u32::from(at.is_some_and(|at| crate::shadow::extent(at).is_some()));
            in_pieces += u32::from(at.is_some_and(|at| crate::pieces::holds(at, 1)));
            window += u32::from(*is_window);
            owned += u32::from(*is_owned);
            fed += u32::from(*is_fed);
            unresolved += u32::from(!(*is_window || *is_owned || *is_fed) && !*texture);
        }
        tracing::debug!(
            "  views kept by address now (a bind searches for each): {} in all, {textures} of textures, {unordered} \
             unordered; {in_buffer} begin inside a title buffer registered at its address, {in_pieces} in the range of \
             the streamed buffers' pieces; by their host copy: \
             {window} a window of memory outside buffers, {owned} a buffer the GPU owns, {fed} the fed heap's, \
             {unresolved} of buffers with another copy or none resolved",
            views.len()
        );
    }
    let ranged = RANGED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, Ranged::len);
    let ranged_placed = RANGED_PLACED.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, Ranged::len);
    let placed: usize =
        SHARED.iter().map(|m| m.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, HashMap::len)).sum();
    let (taken, back, slots) = heap().map_or((0, 0, 0), |h| {
        (h.next.load(Relaxed), h.free.lock().unwrap_or_else(|e| e.into_inner()).len(), h.slots)
    });
    let refused: u64 = c[N::Refused as usize..N::Refused as usize + 6].iter().sum();
    tracing::debug!(
        "  staged views per frame: {:.0} kept views made (table entries' buffer views {:.0} and texture views {:.0}, \
         placed buffer views {:.0} and placed texture views {:.0} kept by address, the title's null views {:.0}), {:.0} \
         made at a single slot (no staging slot), {:.0} refused by their making (shader views of textures {:.0} and of \
         buffers {:.0}, unordered views of textures {:.0} and of buffers {:.0}, placed buffer views {:.0}, placed \
         texture views {:.0}), {:.0} records naming no view; {:.1} changes and {:.1} releases of resources with views \
         told ({:.1} of the changes outside the memory of all views of per-frame memory; the changes searched {:.1} size \
         classes of the kept views' ranges and looked at {:.1} \
         kept views of table entries, {:.1} kept by address and {:.1} views of per-frame memory), {:.1} staged views \
         they cleared at the event and {:.1} kept by address they met at the event, {:.1} met by one while made, {:.1} \
         kept by address found met at a use; let go {:.1} \
         kept views of table entries and {:.1} kept by address (idle {IDLE_FRAMES} frames, or cleared); now {kept} kept \
         views of table entries ({ranged} with a range), {placed} kept by address ({ranged_placed} with a range), {taken} of \
         {slots} staging slots handed out ({back} given back)",
        per(N::Made + 0) + per(N::Made + 1) + per(N::Made + 2) + per(N::Made + 3) + per(N::Nulls.into()),
        per(N::Made + 0),
        per(N::Made + 1),
        per(N::Made + 2),
        per(N::Made + 3),
        per(N::Nulls.into()),
        per(N::Direct.into()),
        refused as f64 / frames,
        per(N::Refused + 0),
        per(N::Refused + 1),
        per(N::Refused + 2),
        per(N::Refused + 3),
        per(N::Refused + 4),
        per(N::Refused + 5),
        per(N::Gone.into()),
        changes as f64 / frames,
        per(N::Releases.into()),
        per(N::PastFrames.into()),
        per(N::Searched.into()),
        per(N::Looked.into()),
        per(N::LookedPlaced.into()),
        per(N::LookedFramed.into()),
        per(N::Cleared.into()),
        per(N::MetPlaced.into()),
        per(N::MetWhileMade.into()),
        per(N::Stale.into()),
        per(N::LetGo.into()),
        per(N::LetGoPlaced.into()),
    );
    let [alive, _, given_back, given] = SETS.each_ref().map(|n| n.load(Relaxed));
    let held: usize = {
        let open: Vec<Arc<FrameSet>> =
            OPEN_SETS.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(Weak::upgrade).collect();
        open.iter().map(|set| set.len()).sum()
    };
    tracing::debug!(
        "  views of per-frame memory per frame (placed buffer views in the title's graphics heap, in a slot of a \
         thread's set for the frame): {:.0} made at the title's making of the view, its record carrying the slot (in \
         the transient pool {:.0}, elsewhere in the graphics heap {:.0}); {:.0} made at a bind (no slot carried, or one \
         a change met) and {:.0} found again so; placed buffer views kept by address, by where their memory lies: \
         transient pool {:.0}, elsewhere in the graphics heap {:.0}, anywhere else {:.0}; {:.1} sets begun; now \
         {alive} sets not ended with {held} slots; since the start {given_back} sets given back with {given} slots",
        per(N::Carried.into()),
        per(N::CarriedClass + 0),
        per(N::CarriedClass + 1),
        per(N::FallbackMade.into()),
        per(N::FallbackFound.into()),
        per(N::PlacedClass + 0),
        per(N::PlacedClass + 1),
        per(N::PlacedClass + 2),
        per(N::Sets.into()),
    );
    let (waiting, live, oldest, serial) = {
        let order = ORDER.lock().unwrap_or_else(|e| e.into_inner());
        (order.ended.len(), order.live.len(), order.live.first().copied(), order.serial)
    };
    let oldest = oldest.map_or_else(|| "none".to_owned(), |first| format!("made live {} lists ago", serial - first));
    static SERIAL_SEEN: AtomicU64 = AtomicU64::new(0);
    let made_live = serial - SERIAL_SEEN.swap(serial, Relaxed);
    tracing::debug!(
        "  the order of lists (staged views are given back only when no list that may name them is live) per frame: \
         {:.0} lists made live, {:.0} kept views and {:.1} sets of views of per-frame memory ended; now {waiting} \
         wait, {live} lists are live, the oldest {oldest}",
        made_live as f64 / frames,
        per(N::EndedViews.into()),
        per(N::EndedSets.into()),
    );
    ways::line(frames);
}
