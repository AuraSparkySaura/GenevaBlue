//! geneva (25 Dec 2026): the store of bodies bent ahead: its lists by our functions, and by the title's own.

use super::*;

/// A store of `slots` slots as the title sets one up: two entries a slot, then those of the free stretches and
/// the two ends.
struct Made {
    nodes: Vec<Node>,
    total: u32,
    slots: u16,
}

impl Made {
    fn new(slots: u16, total: u32) -> Made {
        let none = Node { next: -1, prev: -1, next_free: -1, prev_free: -1, offset: 0, size: 0, marks: [0; 4] };
        let mut nodes = vec![none; 4 * usize::from(slots) + 3];
        let (first, head, tail) = (2 * slots, 4 * slots + 1, 4 * slots + 2);
        nodes[usize::from(head)] = Node { next: first as i16, next_free: first as i16, ..none };
        nodes[usize::from(tail)] = Node { prev: first as i16, prev_free: first as i16, ..none };
        nodes[usize::from(first)] =
            Node { next: tail as i16, prev: head as i16, next_free: tail as i16, prev_free: head as i16, offset: 0, size: total, ..none };
        Made { nodes, total, slots }
    }

    fn store(&mut self) -> Store {
        Store {
            nodes: self.nodes.as_mut_ptr(),
            count: self.nodes.len(),
            total: self.total,
            first: 2 * self.slots,
            head: 4 * self.slots + 1,
            tail: 4 * self.slots + 2,
        }
    }

    /// Both lists from end to end: every stretch where the one before it ends, each naming the one before, the
    /// free ones in the second list in the same order, no two free ones side by side, the whole buffer covered.
    fn whole(&self) -> Result<(), String> {
        let (first, head, tail) = (2 * self.slots as i16, 4 * self.slots as i16 + 1, 4 * self.slots as i16 + 2);
        let node = |i: i16| self.nodes[i as usize];
        let (mut i, mut before, mut at, mut free, mut free_before) = (node(head).next, head, 0, node(head).next_free, head);
        let mut seen = 0;
        while i != tail {
            let n = self.nodes.get(i as usize).ok_or(format!("{before} names {i}"))?;
            if n.prev != before || n.offset != at || n.size == 0 {
                return Err(format!("{i} behind {before}: {n:?} at {at}"));
            }
            if i >= first {
                if i != free || n.prev_free != free_before || before >= first && before != head {
                    return Err(format!("{i} is free, {free} is the next of them: {n:?}"));
                }
                (free_before, free) = (i, n.next_free);
            }
            (at, before, i) = (at + n.size, i, n.next);
            seen += 1;
            if seen > self.nodes.len() {
                return Err("no end".into());
            }
        }
        if free != tail || node(tail).prev != before || node(tail).prev_free != free_before || at != self.total {
            return Err(format!("the end: {free} {before} {free_before} {at}"));
        }
        let given = self.nodes[..first as usize].iter().filter(|n| n.size != 0).count();
        let free = self.nodes[first as usize..].iter().filter(|n| n.size != 0).count();
        (given + free == seen).then_some(()).ok_or(format!("{given} given and {free} free, {seen} in the list"))
    }
}

/// Numbers without a pattern, the same each time.
struct Dice(u64);

impl Dice {
    fn upto(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as u32 % n
    }
}

/// One thing the title does: gives a slot's stretch back and takes one of another size, or gives it back alone.
fn each(dice: &mut Dice, slots: u16, total: u32) -> (u16, Option<(u32, bool)>) {
    let n = dice.upto(2 * u32::from(slots)) as u16;
    let size = 1 + dice.upto(total / u32::from(slots));
    (n, (dice.upto(4) != 0).then_some((size, n >= slots)))
}

#[test]
fn the_lists_stay_whole() {
    let mut made = Made::new(24, 1000);
    made.whole().unwrap();
    let store = made.store();
    let mut dice = Dice(0x25_12_2026);
    let (mut given, mut refused) = (0, 0);
    for _ in 0..20_000 {
        let (n, take) = each(&mut dice, 24, 1000);
        // SAFETY: the test's own table, on this thread.
        unsafe {
            store.give_back(n).unwrap();
            if let Some((size, high)) = take {
                if store.take(n, size, high).unwrap() {
                    given += 1;
                    assert_eq!((*store.at(n).unwrap()).size, size);
                } else {
                    refused += 1;
                }
            }
        }
        made.whole().unwrap();
    }
    assert!(given > 5000 && refused > 100, "{given} given, {refused} refused");
}

#[test]
fn a_stretch_asked_for_twice_breaks_the_lists_and_they_are_made_anew() {
    let mut made = Made::new(4, 100);
    let store = made.store();
    // SAFETY: the test's own table, on this thread.
    unsafe {
        for (n, size) in [(0, 10), (1, 20), (2, 30)] {
            assert_eq!(store.take(n, size, false), Ok(true));
        }
        assert_eq!(store.take(4, 15, true), Ok(true));
        made.whole().unwrap();
        // As two jobs did: given back once, taken twice.
        store.give_back(1).unwrap();
        assert_eq!(store.take(1, 12, false), Ok(true));
        assert_eq!(store.take(1, 14, false), Ok(true));
        assert!(made.whole().is_err());
        assert_eq!(store.anew(), 0);
        made.whole().unwrap();
        assert_eq!([0, 1, 2, 4].map(|n| made.nodes[n].size), [10, 14, 30, 15], "every slot keeps what it has");
        // Two that lie over each other: the second goes, and its slot can ask again.
        made.nodes[2].offset = made.nodes[1].offset + 3;
        assert_eq!(store.anew(), 1);
        made.whole().unwrap();
        assert_eq!(made.nodes[2].size, 0);
        assert_eq!(store.take(2, 30, false), Ok(true));
        made.whole().unwrap();
    }
}

#[test]
fn a_walk_without_an_end_ends() {
    // SAFETY (all below): the test's own table, on this thread.
    let mut made = Made::new(4, 100);
    let store = made.store();
    let first = usize::from(store.first);
    // A free stretch that names itself.
    made.nodes[first].next_free = first as i16;
    made.nodes[first].size = 5;
    assert_eq!(unsafe { store.take(0, 50, false) }, Err("the list of the free has no end"));
    // The one the title stood on: no entry at all.
    made.nodes[first].next_free = -1;
    assert_eq!(unsafe { store.take(0, 50, false) }, Err("a link to nothing"));
    assert_eq!(unsafe { store.anew() }, 0);
    made.whole().unwrap();
    assert_eq!(unsafe { store.take(0, 50, false) }, Ok(true));
    // An entry of a slot among the free.
    made.nodes[usize::from(store.head)].next_free = 0;
    assert_eq!(unsafe { store.take(1, 50, false) }, Err("a stretch given out stands among the free"));
}

/// The title's own three functions and ours on two tables that begin alike: after each step both are the same,
/// byte for byte. Run by hand with `LARP_TEST_IMAGE` set to the image as the loader prepares it.
#[test]
#[ignore = "needs the title's prepared image (LARP_TEST_IMAGE)"]
fn the_titles_own_code_does_the_same() {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(name: *const u16, file: *mut std::ffi::c_void, flags: u32) -> *mut std::ffi::c_void;
    }
    const DONT_RESOLVE_DLL_REFERENCES: u32 = 1;
    let path = std::env::var_os("LARP_TEST_IMAGE").expect("LARP_TEST_IMAGE");
    let wide: Vec<u16> = path.encode_wide().chain([0]).collect();
    // SAFETY: mapped and moved to its base, none of its code run by the loader.
    let base = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), DONT_RESOLVE_DLL_REFERENCES) } as usize;
    assert_ne!(base, 0, "the image does not load");
    let b = larp_game::hooks::BODY_STORE;
    // SAFETY: the image's own code, named by its table, its first bytes compared.
    let function = |f: larp_game::hooks::Function| unsafe {
        assert_eq!(std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()), f.entry);
        std::mem::transmute::<usize, extern "system" fn(u32, u32) -> u8>(base + f.rva)
    };
    let (low, high, back) = (function(b.take_low), function(b.take_high), function(b.give_back));
    const SLOTS: u16 = 40;
    const TOTAL: u32 = 60_000;
    let (mut theirs, mut ours) = (Made::new(SLOTS, TOTAL), Made::new(SLOTS, TOTAL));
    let store = theirs.store();
    // SAFETY: the image's globals, which nothing else uses here.
    unsafe {
        ((base + b.nodes) as *mut *mut Node).write(store.nodes);
        ((base + b.count) as *mut u32).write(store.count as u32);
        ((base + b.total) as *mut u32).write(store.total);
        ((base + b.first) as *mut u16).write(store.first);
        ((base + b.head) as *mut u16).write(store.head);
        ((base + b.tail) as *mut u16).write(store.tail);
    }
    let store = ours.store();
    let mut dice = Dice(0x1234_5678_9ABC);
    let (mut given, mut refused, mut exact) = (0, 0, 0);
    for step in 0..200_000 {
        let (n, take) = each(&mut dice, SLOTS, TOTAL);
        back(u32::from(n), 0);
        // SAFETY: the test's own table, on this thread; so below.
        unsafe { store.give_back(n) }.unwrap();
        assert!(theirs.nodes == ours.nodes, "step {step}: {n} given back");
        if let Some((mut size, up)) = take {
            // Now and then exactly as much as a free stretch has.
            if dice.upto(4) == 0
                && let Some(free) = ours.nodes[usize::from(store.first)..].iter().filter(|n| n.size != 0).nth(dice.upto(3) as usize)
            {
                (size, exact) = (free.size, exact + 1);
            }
            let title = if up { high } else { low }(u32::from(n), size) != 0;
            let mine = unsafe { store.take(n, size, up) }.unwrap();
            assert_eq!(title, mine, "step {step}: {n} asks for {size}");
            assert!(theirs.nodes == ours.nodes, "step {step}: {n} takes {size}");
            if mine { given += 1 } else { refused += 1 }
        }
    }
    ours.whole().unwrap();
    larp_core::outln!("{given} given, {refused} refused, {exact} exactly a stretch's size: the same each time");
    assert!(given > 50_000 && refused > 500 && exact > 10_000);
}
