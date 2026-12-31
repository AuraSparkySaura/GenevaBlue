/// The slot of the view record `r` names, if a kept view of the table
/// answers for it or it carries the slot of a view of per-frame memory
/// whose set still has it: one load each. (A bind whose list named the
/// slot already names it so; the first use in a list asks [`take`].)
pub(crate) fn quick(r: &Record) -> Option<Quick> {
    match r.generation >> KIND_SHIFT {
        0 => {
            let key = entry_made(r.i)?.key.load(Acquire);
            let flags = (key >> 32) as u32;
            answers(key, r.generation).then_some(Quick {
                index: key as u32,
                texture: flags & TEXTURE != 0,
                carried: false,
            })
        }
        PLACED | MIP => {
            if r.generation >> KIND_SHIFT == PLACED
                && let Some(c) = carried(r)
            {
                return Some(Quick { index: c.index, texture: false, carried: true });
            }
            let (i, generation) = carried_entry(r)?;
            let key = PLACED_TABLE.made(i)?.key.load(Acquire);
            let flags = (key >> 32) as u32;
            answers(key, generation).then_some(Quick {
                index: key as u32,
                texture: flags & TEXTURE != 0,
                carried: false,
            })
        }
        _ => None,
    }
}

/// A slot carried in a record ([`carry`]).
struct Carried {
    index: u32,
    slot: u32,
    serial: u64,
    /// Its view's place in the set (below [`FRAMED_MOST`]).
    position: u32,
}

/// The words a record carries for a view of per-frame memory: its staging
/// slot, its set's serial (two words), its place in the set, and a check of
/// them all with the record's own.
fn carried_words(r: &Record, c: &Carried) -> [u32; 5] {
    let words = [c.slot, c.serial as u32, (c.serial >> 32) as u32, c.position];
    let mut h = KeyHasher::default();
    h.write_u64(u64::from(r.generation) << 32 | u64::from(r.i));
    h.write_u64(u64::from(words[0]) | u64::from(words[1]) << 32);
    h.write_u64(u64::from(words[2]) | u64::from(words[3]) << 32);
    [words[0], words[1], words[2], words[3], (h.finish() >> 32) as u32 | 1]
}

/// The place a record carries for an entry of [`PLACED_TABLE`] in place of
/// a slot: the words before it are the entry's number and its generation.
/// Above a set's places.
const ENTRY: u32 = 0xFFFF_FE00;

/// The words a record carries for entry `i` of [`PLACED_TABLE`] at
/// `generation`, in the form of [`carried_words`].
fn entry_words(r: &Record, i: u32, generation: u32) -> [u32; 5] {
    carried_words(r, &Carried { index: 0, slot: i, serial: u64::from(generation), position: ENTRY })
}

/// The entry of [`PLACED_TABLE`] record `r` carries and its generation, if
/// it carries one.
fn carried_entry(r: &Record) -> Option<(u32, u32)> {
    let [i, generation, hi, position, check] = r.carried;
    if check == 0 || position != ENTRY || hi != 0 {
        return None;
    }
    (entry_words(r, i, generation)[4] == check).then_some((i, generation))
}

/// The place a record carries for bytes of the fed heap in place of a
/// slot: the words before it are their length and their address.
const BYTES: u32 = 0xFFFF_FD00;

/// The words a record carries for a view of the `len` bytes at `at` of the
/// fed heap (`super::host::fed_bytes`), in the form of [`carried_words`].
fn bytes_words(r: &Record, at: u64, len: u32) -> [u32; 5] {
    carried_words(r, &Carried { index: 0, slot: len, serial: at, position: BYTES })
}

/// The bytes of the fed heap record `r` carries, their address and length,
/// if it carries any: a list names them by their place in the heap view
/// (`crate::draw`, `larp_shader::emit::BYTES_IN_HEAP`).
pub(crate) fn carried_bytes(r: &Record) -> Option<(u64, u32)> {
    let [len, lo, hi, position, check] = r.carried;
    if check == 0 || position != BYTES {
        return None;
    }
    let at = u64::from(lo) | u64::from(hi) << 32;
    (bytes_words(r, at, len)[4] == check).then_some((at, len))
}

/// The slot record `r` carries, if it carries one whose set has it still.
fn carried(r: &Record) -> Option<Carried> {
    let [slot, lo, hi, position, check] = r.carried;
    if check == 0 || position == ENTRY || position == BYTES {
        return None;
    }
    let heap = heap()?;
    let c = Carried {
        index: heap.base.checked_add(slot)?,
        slot,
        serial: u64::from(lo) | u64::from(hi) << 32,
        position,
    };
    if carried_words(r, &c)[4] != check || c.serial == 0 {
        return None;
    }
    (heap.owner.get(slot as usize)?.load(Acquire) == c.serial).then_some(c)
}

/// Diagnostics: whether heap slot `index` is a slot of the sets' whose set
/// ended and which still waits with its view (its owner cleared by
/// [`FrameSet`]'s drop, its view not yet let go by [`Ended`]'s): it waits
/// until no list live at the end is live ([`retire`]), so a list live
/// since before reads the same view at it.
#[cfg(feature = "diagnostics")]
pub(crate) fn of_ended_set(index: u32) -> bool {
    let Some(heap) = heap() else { return false };
    let Some(slot) = index.checked_sub(heap.base).map(|s| s as usize).filter(|&s| s < heap.owner.len()) else {
        return false;
    };
    heap.owner[slot].load(Acquire) == 0 && !heap.framed[slot].load(Acquire).is_null()
}

/// Where a staged slot was found.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Found {
    /// The kept views of table entries.
    Table,
    /// The record carried it.
    Carried,
    /// The binding thread's own views of per-frame memory, or the kept
    /// views of placed memory.
    Fallback,
}

/// A staged view's slot as a live list takes it ([`take`], [`find`]), and
/// what the view is. It is used within the bind that took it.
pub(crate) struct Taken {
    shows: Shows,
    /// Where it was found ([`Found`]); whether it was made now.
    pub(crate) found: Found,
    pub(crate) made: bool,
}

/// What a taken slot shows: a kept view or a view of per-frame memory by
/// where it lies, with no reference count taken. What a live list took is
/// let go only after the list ends ([`Live`]).
enum Shows {
    Kept(*const Kept),
    Framed(*const Framed),
}

/// The view at `p`, which a live list took ([`Shows`]).
fn live_ref<'a, T>(p: *const T) -> &'a T {
    // SAFETY: what a live list found is let go only after the list ends
    // (the module notes, "The order of lists"), and a [`Taken`] is used
    // within the bind that took it, while its list is live.
    unsafe { &*p }
}

impl Taken {
    fn kept(kept: &Arc<Kept>, found: Found, made: bool) -> Self {
        Taken { shows: Shows::Kept(Arc::as_ptr(kept)), found, made }
    }

    fn framed(framed: *const Framed, found: Found, made: bool) -> Self {
        Taken { shows: Shows::Framed(framed), found, made }
    }

    /// The slot's index in the shader-visible view heap, which a list
    /// names.
    pub(crate) fn index(&self) -> u32 {
        match &self.shows {
            Shows::Kept(k) => live_ref(*k).staged.index,
            Shows::Framed(f) => live_ref(*f).index,
        }
    }

    pub(crate) fn view(&self) -> &View {
        match &self.shows {
            Shows::Kept(k) => &live_ref(*k).view,
            Shows::Framed(f) => &live_ref(*f).view,
        }
    }

    /// Its resolved copy, if it has one.
    pub(crate) fn answer(&self) -> Option<Answer<'_>> {
        fn r((copy, at, len): &Resolved) -> (&Arc<crate::shadow::Shadow>, u64, u64) {
            (copy, *at, *len)
        }
        match &self.shows {
            Shows::Kept(k) => {
                let k: &Kept = live_ref(*k);
                k.resolved.as_ref().zip(k.range).map(|(c, range)| (r(c), k.stamp, range))
            }
            Shows::Framed(f) => {
                let f: &Framed = live_ref(*f);
                f.resolved.as_ref().map(|c| (r(c), f.stamp, f.range))
            }
        }
    }

    /// Of a texture view, what a use of it finds it to be, if its making
    /// kept that ([`Kept::texture`]).
    pub(crate) fn texture(&self) -> Option<&super::host::TextureUse> {
        match &self.shows {
            Shows::Kept(k) => live_ref(*k).texture.as_ref(),
            Shows::Framed(_) => None,
        }
    }

    /// Diagnostics: what the making of the view noted
    /// (`crate::nullviews::last`; 0: nothing).
    #[cfg(feature = "diagnostics")]
    pub(crate) fn why(&self) -> u8 {
        match &self.shows {
            Shows::Kept(k) => live_ref(*k).staged.why,
            Shows::Framed(f) => live_ref(*f).why,
        }
    }
}

/// What a record's entry of a table's list is.
pub(crate) enum Got {
    /// A staged view.
    Staged(Taken),
    /// A view to make at a single slot of the list's (no staging slot).
    Direct(View),
    /// A view the host refused: a null view of its kind at a single slot.
    Refused(View),
    /// No view: the null slot.
    Gone,
    /// A view the list makes itself: a constant buffer view (its memory is
    /// the draw's own), or a sampler.
    Other(View),
}

/// The entry of a table's list for record `r` (no constant buffer view:
/// those are the draw's): its staged view, found or made now, for the list
/// `live`, which is live ([`Live::begin`]): what it gives stands until that
/// list ends. Nothing is taken for the list: no lock of what is found, no
/// reference count.
pub(crate) fn take(r: &Record, live: &Live) -> Got {
    debug_assert!(live.serial() != 0, "a staged view taken for a list not live");
    match r.generation >> KIND_SHIFT {
        0 => take_kept(r.i, r.generation),
        PLACED => {
            if let Some(c) = carried(r)
                && let Some(taken) = take_carried(&c)
            {
                return Got::Staged(taken);
            }
            take_entry(r, true)
        }
        MIP => take_entry(r, true),
        _ => Got::Gone,
    }
}

/// The staged view record `r` names, if there is one now; none made. For
/// the list `live`, as [`take`].
pub(crate) fn find(r: &Record, live: &Live) -> Option<Taken> {
    debug_assert!(live.serial() != 0, "a staged view found for a list not live");
    match r.generation >> KIND_SHIFT {
        0 => {
            let e = entry_made(r.i)?;
            let kept = kept_answering(e, e.key.load(Acquire), r.generation, None)?;
            Some(Taken { shows: Shows::Kept(kept), found: Found::Table, made: false })
        }
        PLACED => match carried(r).and_then(|c| take_carried(&c)) {
            Some(taken) => Some(taken),
            None => match take_entry(r, false) {
                Got::Staged(taken) => Some(taken),
                _ => None,
            },
        },
        MIP => match take_entry(r, false) {
            Got::Staged(taken) => Some(taken),
            _ => None,
        },
        _ => None,
    }
}

/// The view of per-frame memory in carried slot `c` of a record, whose
/// set had it at [`carried`]'s look. That look was a live list's: the slot
/// and the view there stay until the list ends ([`Live`]), so the view
/// found by the slot ([`Heap::framed`], stored before the owner) is the
/// set's.
fn take_carried(c: &Carried) -> Option<Taken> {
    let heap = heap()?;
    let framed = heap.framed.get(c.slot as usize)?.load(Acquire).cast_const();
    (!framed.is_null() && live_ref(framed).slot == c.slot).then(|| Taken::framed(framed, Found::Carried, false))
}

/// The frame number a use is noted at.
fn now() -> u64 {
    crate::frame::current() + 1
}

/// A use at frame `now` noted in `used`: written only if it is another
/// frame's, so a view's word is written once a frame, not at every use.
fn touch(used: &AtomicU64, now: u64) {
    if used.load(Relaxed) != now {
        used.store(now, Relaxed);
    }
}

/// Whether kept view `k` is the one an entry whose key is `key` answers
/// with for records of `generation` (`words`: of an entry of
/// [`PLACED_TABLE`], the record's words, whose view it must be).
fn kept_answers(k: &Kept, key: u64, generation: u32, words: Option<u64>) -> bool {
    answers(key, generation)
        && k.staged.index == key as u32
        && match words {
            Some(words) => k.key == words,
            None => (k.key >> 32) as u32 == generation,
        }
}

/// The kept view entry `e` answers with, its key being `key`, as
/// [`kept_answers`]: read from the entry's place for it ([`Entry::view`])
/// with no lock. For a live list's look ([`take`], [`find`]): a view whose
/// place it read is let go only after it ends.
fn kept_answering(e: &Entry, key: u64, generation: u32, words: Option<u64>) -> Option<*const Kept> {
    if !answers(key, generation) {
        return None;
    }
    let kept = e.view.load(Acquire).cast_const();
    (!kept.is_null() && kept_answers(live_ref(kept), key, generation, words)).then_some(kept)
}

/// Puts `kept`, made under entry `e`'s lock (`held`), in the entry under
/// key `new`: its place first, then the key, so a bind that reads the key
/// finds the place. The view it replaces, if any: it answers no more once
/// this returns, and the caller retires it ([`retire`]).
fn put_kept(e: &Entry, held: &mut Option<Arc<Kept>>, kept: &Arc<Kept>, new: u64, now: u64) -> Option<Arc<Kept>> {
    let old = held.replace(kept.clone());
    e.view.store(Arc::as_ptr(kept).cast_mut(), Release);
    e.used.store(now, Relaxed);
    let was = e.key.swap(new, AcqRel);
    if was != 0 && was != new {
        moved_now();
    }
    old
}
