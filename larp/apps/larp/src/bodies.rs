//! geneva (25 Dec 2026): the title's store for the bodies of people bent ahead, kept whole.
//!
//! The title bends the bodies of people near the camera once a frame, ahead of the passes that draw them, into
//! one buffer. The buffer is given out in stretches: a person's slot has two of its own. A stretch is an entry
//! of a table and stands in a list in the order of the buffer; the free ones between stand in a second list as
//! well, which the two functions that give a stretch out walk until one is large enough. One lock guards both.
//!
//! The function that sees to a slot's room before a body is bent ([`BodyStore::room`]) looks at the sizes
//! without that lock, then gives the old stretch back and takes a new one, the lock taken and let go for each.
//! Two jobs on one person at once give it back once and take it twice, the second time while it stands in the
//! list already. From then on the lists are wrong, and a later walk finds no end: a run of 25 December stood for
//! 30 s with the lock held, until the title's own watch ended it (one run of 46).
//!
//! So the lock is held here over the whole of that function (it counts what its owner takes, the functions
//! underneath take it again), and the three functions that change the lists are ours: the same lists by the same
//! rules (compared with the title's own code, stretch by stretch, by `the_titles_own_code_does_the_same`), but a
//! stretch that is still given out is given back before it is given again, a walk ends, and lists found wrong
//! are made anew from the stretches that are given out. Each of the three is said in the log.

use std::sync::OnceLock;
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize};

use larp_game::hooks::BodyStore;

/// A stretch of the buffer as the title keeps it: its neighbours in the order of the buffer, then those in the
/// list of the free, by their numbers in the table (-1: none), where it begins and how long it is.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Node {
    next: i16,
    prev: i16,
    next_free: i16,
    prev_free: i16,
    offset: u32,
    size: u32,
    marks: [u8; 4],
}

/// What is wrong with the lists.
type Wrong = &'static str;

/// The store by its globals. The entries under `first` are the slots' own, given out or empty; from there up lie
/// the free stretches' entries, and `head` and `tail`, the two ends of both lists.
#[derive(Clone, Copy)]
struct Store {
    nodes: *mut Node,
    count: usize,
    /// How long the buffer is.
    total: u32,
    first: u16,
    head: u16,
    tail: u16,
}

// The entries are reached through raw pointers alone: the title reads some of them without the lock.
impl Store {
    fn at(&self, i: u16) -> Result<*mut Node, Wrong> {
        if usize::from(i) < self.count {
            // SAFETY: within the table, `count` entries long.
            Ok(unsafe { self.nodes.add(usize::from(i)) })
        } else {
            Err("an entry past the end of the table")
        }
    }

    /// The number a link holds, if it is one of the table's.
    fn number(&self, link: i16) -> Result<u16, Wrong> {
        u16::try_from(link).ok().filter(|&i| usize::from(i) < self.count).ok_or("a link to nothing")
    }

    /// Whether entry `i` is a free stretch's.
    fn is_free(&self, i: u16) -> bool {
        i >= self.first && i != self.head && i != self.tail
    }

    /// Whether the entry stands in a list or has a size: given out, or free.
    unsafe fn stands(node: *mut Node) -> bool {
        // SAFETY: an entry of the table, by contract.
        let n = unsafe { *node };
        n.size != 0 || [n.next, n.prev, n.next_free, n.prev_free] != [-1; 4]
    }

    unsafe fn unlink(node: *mut Node) {
        // SAFETY: an entry of the table, by contract.
        unsafe {
            (*node).next = -1;
            (*node).prev = -1;
            (*node).next_free = -1;
            (*node).prev_free = -1;
        }
    }

    /// Takes the free stretch `i` out of the list of the free, its links with it.
    unsafe fn free_no_more(&self, i: u16) -> Result<(), Wrong> {
        let node = self.at(i)?;
        // SAFETY: entries of the table (`at`), under the title's lock.
        unsafe {
            let (before, after) = (self.at(self.number((*node).prev_free)?)?, self.at(self.number((*node).next_free)?)?);
            (*before).next_free = (*node).next_free;
            (*after).prev_free = (*node).prev_free;
            Self::unlink(node);
        }
        Ok(())
    }

    /// Gives `size` of the first free stretch that is long enough to entry `n`, from its lower end; from the
    /// upper end of the last such one with `high`. `false`: there is none. After `Err` the lists stand as they
    /// did or are to be made anew ([`Store::anew`]).
    unsafe fn take(&self, n: u16, size: u32, high: bool) -> Result<bool, Wrong> {
        let piece = self.at(n)?;
        let (from, to) = if high { (self.tail, self.head) } else { (self.head, self.tail) };
        // SAFETY: entries of the table (`at`), under the title's lock; so are all below.
        let step = |i: u16| unsafe {
            let node = self.at(i)?;
            self.number(if high { (*node).prev_free } else { (*node).next_free })
        };
        let mut i = step(from)?;
        let mut left = self.count;
        let free = loop {
            if i == to {
                return Ok(false);
            }
            if !self.is_free(i) {
                return Err("a stretch given out stands among the free");
            }
            let node = self.at(i)?;
            // SAFETY: as above.
            if unsafe { (*node).size } >= size {
                break node;
            }
            left = left.checked_sub(1).ok_or("the list of the free has no end")?;
            i = step(i)?;
        };
        // SAFETY: as above.
        unsafe {
            let (before, after) = (self.at(self.number((*free).prev)?)?, self.at(self.number((*free).next)?)?);
            let rest = (*free).size - size;
            (*piece).size = size;
            (*free).size = rest;
            if high {
                (*piece).offset = (*free).offset.wrapping_add(rest);
                (*piece).next = (*free).next;
                (*after).prev = n as i16;
                if rest == 0 {
                    (*piece).prev = (*free).prev;
                    (*before).next = n as i16;
                    self.free_no_more(i)?;
                } else {
                    (*piece).prev = i as i16;
                    (*free).next = n as i16;
                }
            } else {
                (*piece).offset = (*free).offset;
                (*free).offset = (*free).offset.wrapping_add(size);
                (*piece).prev = (*free).prev;
                (*before).next = n as i16;
                if rest == 0 {
                    (*piece).next = (*free).next;
                    (*after).prev = n as i16;
                    self.free_no_more(i)?;
                } else {
                    (*piece).next = i as i16;
                    (*free).prev = n as i16;
                }
            }
        }
        Ok(true)
    }

    /// Makes one of two stretches that lie side by side, `b` behind `a`, at least one of them free: the free
    /// one's entry (`a`'s where both are) goes on for both, the other's is empty.
    unsafe fn join(&self, a: u16, b: u16) -> Result<(), Wrong> {
        let (left, right) = (self.at(a)?, self.at(b)?);
        // SAFETY: entries of the table (`at`), under the title's lock.
        unsafe {
            if a < self.first {
                let before = self.at(self.number((*left).prev)?)?;
                (*right).size = (*right).size.wrapping_add((*left).size);
                (*right).offset = (*left).offset;
                (*left).size = 0;
                (*right).prev = (*left).prev;
                (*before).next = b as i16;
                Self::unlink(left);
            } else {
                let after = self.at(self.number((*right).next)?)?;
                if b >= self.first {
                    let after_free = self.at(self.number((*right).next_free)?)?;
                    (*left).next_free = (*right).next_free;
                    (*after_free).prev_free = a as i16;
                }
                (*left).size = (*left).size.wrapping_add((*right).size);
                (*right).size = 0;
                (*left).next = (*right).next;
                (*after).prev = a as i16;
                Self::unlink(right);
            }
        }
        Ok(())
    }

    /// Gives back the stretch of entry `n`; nothing if it has none.
    unsafe fn give_back(&self, n: u16) -> Result<(), Wrong> {
        let node = self.at(n)?;
        // SAFETY: entries of the table (`at`), under the title's lock.
        unsafe {
            if !Self::stands(node) {
                return Ok(());
            }
            let (prev, next) = (self.number((*node).prev)?, self.number((*node).next)?);
            match (self.is_free(prev), self.is_free(next)) {
                (true, true) => {
                    self.join(prev, n)?;
                    self.join(prev, next)
                }
                (true, false) => self.join(prev, n),
                (false, true) => self.join(n, next),
                (false, false) => {
                    // An entry of its own for the free stretch, and its place among the free: behind the last
                    // free one before it, or the head.
                    let empty = |i: &u16| self.is_free(*i) && self.at(*i).is_ok_and(|e| (*e).size == 0);
                    let i = (self.first..=u16::MAX).take_while(|&i| usize::from(i) < self.count).find(empty);
                    let i = i.ok_or("no entry left for a free stretch")?;
                    let mut before = prev;
                    let mut left = self.count;
                    while before < self.first {
                        before = self.number((*self.at(before)?).prev)?;
                        left = left.checked_sub(1).ok_or("the list has no beginning")?;
                    }
                    let behind = self.number((*self.at(before)?).next_free)?;
                    let free = self.at(i)?;
                    (*free).size = (*node).size;
                    (*free).offset = (*node).offset;
                    (*free).next = (*node).next;
                    (*free).prev = (*node).prev;
                    (*node).size = 0;
                    (*node).next = -1;
                    (*node).prev = -1;
                    (*self.at(prev)?).next = i as i16;
                    (*self.at(next)?).prev = i as i16;
                    (*free).prev_free = before as i16;
                    (*free).next_free = behind as i16;
                    (*self.at(before)?).next_free = i as i16;
                    (*self.at(behind)?).prev_free = i as i16;
                    Ok(())
                }
            }
        }
    }

    /// Makes both lists anew from the stretches that are given out: each keeps its place, what lies between them
    /// is free. One that lies over another, or past the end, is taken from its slot (the title gives it a new one
    /// when it next asks); returns how many.
    unsafe fn anew(&self) -> usize {
        // SAFETY: entries of the table (`at`, or numbers under `count`), under the title's lock.
        unsafe {
            let node = |i: u16| self.nodes.add(usize::from(i));
            let last = self.count.min(usize::from(u16::MAX)) as u16;
            let mut given: Vec<(u32, u32, u16)> =
                (0..self.first.min(last)).map(|i| ((*node(i)).offset, (*node(i)).size, i)).filter(|g| g.1 != 0).collect();
            given.sort_unstable();
            for i in 0..last {
                Self::unlink(node(i));
                if self.is_free(i) {
                    (*node(i)).size = 0;
                }
            }
            let (mut before, mut before_free, mut at, mut lost) = (self.head, self.head, 0u32, 0);
            let mut spare = (self.first..last).filter(|&i| self.is_free(i));
            let link = |before: &mut u16, i: u16| {
                (*node(*before)).next = i as i16;
                (*node(i)).prev = *before as i16;
                *before = i;
            };
            let mut free = |before: &mut u16, at: u32, size: u32| {
                // (One more than there can be stretches between the slots' own.)
                let Some(i) = spare.next() else { return };
                ((*node(i)).offset, (*node(i)).size) = (at, size);
                link(before, i);
                (*node(before_free)).next_free = i as i16;
                (*node(i)).prev_free = before_free as i16;
                before_free = i;
            };
            for (offset, size, i) in given {
                let end = offset.checked_add(size).filter(|&end| offset >= at && end <= self.total);
                let Some(end) = end else {
                    (*node(i)).size = 0;
                    lost += 1;
                    continue;
                };
                if offset > at {
                    free(&mut before, at, offset - at);
                }
                link(&mut before, i);
                at = end;
            }
            if at < self.total {
                free(&mut before, at, self.total - at);
            }
            link(&mut before, self.tail);
            (*node(before_free)).next_free = self.tail as i16;
            (*node(self.tail)).prev_free = before_free as i16;
            lost
        }
    }
}

/// Where the store's globals and functions lie in the image as it is mapped.
struct Places {
    nodes: usize,
    count: usize,
    total: usize,
    first: usize,
    head: usize,
    tail: usize,
    lock: usize,
    take_lock: extern "system" fn(usize),
    let_go: extern "system" fn(usize),
}

static PLACES: OnceLock<Places> = OnceLock::new();
/// [`BodyStore::room`] as it was.
static ROOM: AtomicUsize = AtomicUsize::new(0);

/// The store now. Under its lock.
fn store() -> Option<Store> {
    let p = PLACES.get()?;
    // SAFETY: globals of the mapped image, read whole as the title reads them.
    let store = unsafe {
        Store {
            nodes: (p.nodes as *const *mut Node).read_volatile(),
            count: (p.count as *const u32).read_volatile() as usize,
            total: (p.total as *const u32).read_volatile(),
            first: (p.first as *const u16).read_volatile(),
            head: (p.head as *const u16).read_volatile(),
            tail: (p.tail as *const u16).read_volatile(),
        }
    };
    let ends = |i: u16| usize::from(i) < store.count && i >= store.first;
    (!store.nodes.is_null() && ends(store.head) && ends(store.tail)).then_some(store)
}

/// Counts one in `n`; `Some` with the count when it is to be said (1, 2, 4, 8 and so on).
fn counted(n: &AtomicU64) -> Option<u64> {
    let n = n.fetch_add(1, Relaxed) + 1;
    n.is_power_of_two().then_some(n)
}

/// The lists were found wrong: they are made anew.
unsafe fn mended(store: &Store, why: Wrong) {
    static TIMES: AtomicU64 = AtomicU64::new(0);
    // SAFETY: under the title's lock, by contract.
    let lost = unsafe { store.anew() };
    if let Some(times) = counted(&TIMES) {
        tracing::warn!(times, lost, "bodies bent ahead: their store's lists were wrong ({why}) and are made anew: the title would have stood here");
    }
}

fn taken(n: u32, size: u32, high: bool) -> u64 {
    static TWICE: AtomicU64 = AtomicU64::new(0);
    let Some(store) = store() else { return 0 };
    let n = n as u16;
    // SAFETY: the callers hold the store's lock (both are in the title's functions that take it first).
    unsafe {
        if n < store.first && store.at(n).is_ok_and(|node| Store::stands(node)) {
            if let Some(times) = counted(&TWICE) {
                tracing::warn!(times, "bodies bent ahead: a stretch asked for while it is given out is given back first");
            }
            if let Err(why) = store.give_back(n) {
                if let Ok(node) = store.at(n) {
                    (*node).size = 0;
                }
                mended(&store, why);
            }
        }
        let given = store.take(n, size, high).or_else(|why| {
            mended(&store, why);
            store.take(n, size, high)
        });
        u64::from(given.unwrap_or(false))
    }
}

/// In place of [`BodyStore::take_low`].
extern "system" fn take_low(n: u32, size: u32) -> u64 {
    taken(n, size, false)
}

/// In place of [`BodyStore::take_high`].
extern "system" fn take_high(n: u32, size: u32) -> u64 {
    taken(n, size, true)
}

/// In place of [`BodyStore::give_back`].
extern "system" fn given_back(n: u32) -> u64 {
    let Some(store) = store() else { return 0 };
    let n = n as u16;
    // SAFETY: the callers hold the store's lock, as for `taken`.
    unsafe {
        if let Err(why) = store.give_back(n) {
            if let Ok(node) = store.at(n) {
                (*node).size = 0;
            }
            mended(&store, why);
        }
    }
    0
}

/// The person's slot in the object [`BodyStore::room`] is given first.
const SLOT_AT: usize = 0x54;

/// In place of [`BodyStore::room`]: the same under the store's lock, one job after the other.
extern "system" fn room(person: usize, size: u32, draw: usize, r9: usize) -> usize {
    /// Jobs at work on a slot, by the lowest bits of its number: only to say how often two meet.
    static AT: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];
    static MET: AtomicU64 = AtomicU64::new(0);
    // SAFETY: the function as it was, with the arguments that came.
    let original: extern "system" fn(usize, u32, usize, usize) -> usize = unsafe { std::mem::transmute(ROOM.load(Acquire)) };
    let Some(places) = PLACES.get() else { return original(person, size, draw, r9) };
    // SAFETY: the function reads the same field, always.
    let slot = unsafe { ((person + SLOT_AT) as *const u32).read_volatile() };
    let at = &AT[slot as usize & 255];
    let met = at.fetch_add(1, Relaxed) != 0;
    (places.take_lock)(places.lock);
    let result = original(person, size, draw, r9);
    (places.let_go)(places.lock);
    at.fetch_sub(1, Relaxed);
    if met && let Some(times) = counted(&MET) {
        tracing::info!(times, slot, "bodies bent ahead: two jobs asked for one person's room at once; the second waited");
    }
    result
}

/// Puts the store's functions in the image at `base` under one lock and the three that change its lists in our
/// hands, if it is a build we have them for. All four or none. Call before the title runs.
pub fn install(blake3_hex: &str, base: usize) {
    const WITHOUT: &str = "the store of bodies bent ahead is the title's own";
    let Some(b) = larp_game::hooks::hooks(blake3_hex).and_then(|h| h.body_store) else {
        tracing::warn!("hook: none for this build (body store): {WITHOUT}");
        return;
    };
    let all = [
        ("take_low", b.take_low, take_low as *const () as usize),
        ("take_high", b.take_high, take_high as *const () as usize),
        ("give_back", b.give_back, given_back as *const () as usize),
        ("room", b.room, room as *const () as usize),
    ];
    // SAFETY: the table is for this exact image (its hash), mapped at `base`; each entry's bytes are read.
    let same = |f: &larp_game::hooks::Function| unsafe {
        std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) == f.entry
    };
    if let Some((name, f, _)) = all.iter().find(|(_, f, _)| !same(f)) {
        tracing::warn!("hook: body store {name} at title+{:#x} is not the code the table names: {WITHOUT}", f.rva);
        return;
    }
    let BodyStore { lock, take_lock, let_go, nodes, count, total, first, head, tail, .. } = b;
    // SAFETY: functions of the image, `fn(lock)`, checked by hand for this build.
    let function = |rva: usize| unsafe { std::mem::transmute::<usize, extern "system" fn(usize)>(base + rva) };
    let _ = PLACES.set(Places {
        nodes: base + nodes,
        count: base + count,
        total: base + total,
        first: base + first,
        head: base + head,
        tail: base + tail,
        lock: base + lock,
        take_lock: function(take_lock),
        let_go: function(let_go),
    });
    for (name, f, ours) in all {
        // SAFETY: as above, the entries compared; the replacements have the functions' signatures and do what
        // their callers rely on; no title code runs yet.
        let placed = unsafe {
            if name == "room" {
                larp_loader::detour(base + f.rva, f.entry, f.rip_relative, ours, &ROOM)
            } else {
                larp_loader::replace(base + f.rva, f.entry, ours)
            }
        };
        if let Err(e) = placed {
            // (What stands already is whole by itself: ours change the lists by the title's own rules.)
            tracing::warn!("hook: body store {name} at title+{:#x} not placed: {e}", f.rva);
            return;
        }
    }
    tracing::info!("hook: body store at title+{:#x}: one job at a time sees to a person's room, its lists guarded", b.room.rva);
}

#[cfg(test)]
#[path = "bodies_test.rs"]
mod tests;
