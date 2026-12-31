/// The shape numbered `n`.
fn shape_at(n: usize) -> Option<&'static Shape> {
    SHAPE_PAGES.get(n / SHAPE_PAGE)?.get()?.get(n % SHAPE_PAGE)?.get()
}

/// Numbers by the hash of what each numbers, read with no lock: at the place
/// a hash begins and the places after it, a number and one; 0 ends the
/// search. A place is stored once, under the lock of whoever gives the
/// numbers out, after what it numbers is in its page. (A thread's own list
/// holds few of them: what it does not hold is found here, without the lock
/// every recording thread would wait for.)
///
/// geneva (28 Dec 2026): in levels, each made when the numbers reach it. One table for all the numbers there could ever be
/// stood here, 128 MB for the sizes of buffers and 16 for the shapes, and a hash lands anywhere in it: with the 40,000
/// sizes of four minutes some 90 MB of it had been touched, with the 175,000 of three and a half hours 127. The first level
/// takes 349,524 sizes in 2 MB.
struct HashIndex<const LEVELS: usize> {
    /// Each level's places, as a power of two.
    bits: [u32; LEVELS],
    levels: [std::sync::OnceLock<Box<[std::sync::atomic::AtomicU32]>>; LEVELS],
}

/// The numbers a level of `1 << bits` places takes: two thirds, so that a search soon comes to an empty place.
const fn index_room(bits: u32) -> usize {
    (1usize << bits) / 3 * 2
}

/// The level of the number `n`, of levels of `bits`: they fill one after the other, and the last takes the rest.
const fn index_level(n: usize, bits: &[u32]) -> usize {
    let (mut level, mut before) = (0, 0);
    while level + 1 < bits.len() {
        before += index_room(bits[level]);
        if n < before {
            return level;
        }
        level += 1;
    }
    level
}

/// Whether levels of `bits` take `n` numbers.
const fn index_holds(n: usize, bits: &[u32]) -> bool {
    let (mut level, mut room) = (0, 0);
    while level < bits.len() {
        room += index_room(bits[level]);
        level += 1;
    }
    n <= room
}

/// Where a search for `h` begins among `places` (a power of two): at its high bits.
fn index_start(places: usize, h: u64) -> usize {
    (h >> (64 - places.trailing_zeros())) as usize
}

impl<const LEVELS: usize> HashIndex<LEVELS> {
    const fn new(bits: [u32; LEVELS]) -> Self {
        HashIndex { bits, levels: [const { std::sync::OnceLock::new() }; LEVELS] }
    }

    /// The number of hash `h` that is the one looked for (`is`).
    fn find(&self, h: u64, is: impl Fn(usize) -> bool) -> Option<u32> {
        for level in &self.levels {
            // (Made only when those before it are full.)
            let places = level.get()?;
            let mut at = index_start(places.len(), h);
            loop {
                match places[at].load(std::sync::atomic::Ordering::Acquire) {
                    0 => break,
                    n if is(n as usize - 1) => return Some(n - 1),
                    _ => at = (at + 1) & (places.len() - 1),
                }
            }
        }
        None
    }

    /// Puts in `n`, the next number given out, of hash `h`: under the lock of whoever gives them out.
    fn add(&self, h: u64, n: usize) {
        use std::sync::atomic::{AtomicU32, Ordering};
        let level = index_level(n, &self.bits);
        let places = self.levels[level].get_or_init(|| (0..1usize << self.bits[level]).map(|_| AtomicU32::new(0)).collect());
        let mut at = index_start(places.len(), h);
        while places[at].load(Ordering::Relaxed) != 0 {
            at = (at + 1) & (places.len() - 1);
        }
        places[at].store(n as u32 + 1, Ordering::Release);
    }

    /// The bytes of its levels.
    #[cfg(feature = "diagnostics")]
    fn bytes(&self) -> u64 {
        self.levels.iter().filter_map(|l| l.get()).map(|l| l.len() as u64 * 4).sum()
    }
}

#[cfg(test)]
#[test]
fn an_index_grows_by_levels_and_finds_every_number() {
    // 4 numbers, 20 and 170.
    let index = HashIndex::new([3, 5, 8]);
    assert!(index_holds(194, &index.bits) && !index_holds(195, &index.bits));
    // (A quarter of them begin at the last place: searches that go on, and round the end.)
    let hash = |n: usize| if n.is_multiple_of(4) { u64::MAX } else { (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) };
    for n in 0..194 {
        assert_eq!(index.find(hash(n), |m| m == n), None);
        index.add(hash(n), n);
        let made = index.levels.iter().filter(|l| l.get().is_some()).count();
        assert_eq!(made, 1 + usize::from(n >= 4) + usize::from(n >= 24), "after number {n}");
    }
    for n in 0..194 {
        assert_eq!(index.find(hash(n), |m| m == n), Some(n as u32));
    }
    assert_eq!(index.find(hash(0), |_| false), None);
}

/// The shapes' numbers by their words' hash ([`shape_hash`]), given out under [`VIEWS`]' lock.
static SHAPE_INDEX: HashIndex<3> = HashIndex::new(SHAPE_LEVELS);

/// A shape's hash: its low bits place it in a thread's [`SHAPE_NUMBERS`],
/// its high bits in [`SHAPE_INDEX`].
fn shape_hash(shape: &Shape) -> u64 {
    let mut h = u64::from(shape.0);
    for &word in shape.1.iter().chain(&shape.2) {
        h = (h ^ u64::from(word)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
    }
    h
}

/// The number of `shape`, whose hash is `h`, from [`SHAPE_INDEX`]; none if it has none.
fn shape_indexed(shape: &Shape, h: u64) -> Option<u32> {
    SHAPE_INDEX.find(h, |n| shape_at(n) == Some(shape))
}

/// Places of a thread's [`SHAPE_NUMBERS`].
const SHAPE_NUMBERS_KEPT: usize = 1 << 12;

/// Shapes numbered, by where the number was had: the thread's own list,
/// [`SHAPE_INDEX`], under [`VIEWS`]' lock (diagnostics builds).
#[cfg(feature = "diagnostics")]
static SHAPES_NUMBERED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];

/// The report's line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn shapes_line(frames: f64) {
    use std::sync::atomic::Ordering::Relaxed;
    let [own, indexed, locked] = [0, 1, 2].map(|i| SHAPES_NUMBERED[i].swap(0, Relaxed) as f64 / frames);
    tracing::debug!(
        "  placed views' shapes numbered per frame: {own:.0} from the thread's own list, {indexed:.0} from the index, \
         {locked:.1} under the views' lock"
    );
}

thread_local! {
    /// The numbers of the shapes the thread named last, each at the place
    /// its words hash to: a shape's number never changes, so the title's
    /// creates of placed views mostly find it here, with no lock.
    static SHAPE_NUMBERS: std::cell::RefCell<Vec<Option<(Shape, u32)>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The number of `shape` ([`Views::shape`]): from the thread's own list
/// where it is there, else from [`SHAPE_INDEX`], and under [`VIEWS`]' lock
/// only for a shape that has none yet.
fn shape_number(shape: Shape) -> Option<u32> {
    #[cfg(feature = "diagnostics")]
    let had = |by: usize| SHAPES_NUMBERED[by].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let h = shape_hash(&shape);
    let at = h as usize % SHAPE_NUMBERS_KEPT;
    let known = SHAPE_NUMBERS.with_borrow(|kept| match kept.get(at) {
        Some(Some((s, n))) if *s == shape => Some(*n),
        _ => None,
    });
    if known.is_some() {
        #[cfg(feature = "diagnostics")]
        had(0);
        return known;
    }
    let n = match shape_indexed(&shape, h) {
        Some(n) => {
            #[cfg(feature = "diagnostics")]
            had(1);
            n
        }
        None => {
            #[cfg(feature = "diagnostics")]
            had(2);
            VIEWS.lock().unwrap_or_else(|e| e.into_inner()).shape(shape, h)?
        }
    };
    SHAPE_NUMBERS.with_borrow_mut(|kept| {
        if kept.is_empty() {
            kept.resize(SHAPE_NUMBERS_KEPT, None);
        }
        kept[at] = Some((shape, n));
    });
    Some(n)
}

/// The extent numbered `n`.
fn extent_at(n: usize) -> Option<&'static Extent> {
    EXTENT_PAGES.get(n / EXTENT_PAGE)?.get()?.get(n % EXTENT_PAGE)?.get()
}

/// The extents' numbers by their words' hash, as [`SHAPE_INDEX`] has the shapes': given out under [`EXTENTS_HELD`]'s lock.
static EXTENT_INDEX: HashIndex<4> = HashIndex::new(EXTENT_LEVELS);

fn extent_hash(e: &Extent) -> u64 {
    e.iter().fold(0, |h, &word| {
        let h = (h ^ u64::from(word)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^ h >> 29
    })
}

/// The number of `e`, whose hash is `h`, from [`EXTENT_INDEX`]; none if it has none.
fn extent_indexed(e: &Extent, h: u64) -> Option<u32> {
    EXTENT_INDEX.find(h, |n| extent_at(n) == Some(e))
}

/// What the extents' lock guards: how many there are, and for the memory line by shape how many and the last few.
struct Extents {
    count: usize,
    by_shape: std::collections::BTreeMap<u32, (u32, [[u32; 3]; 4])>,
}
static EXTENTS_HELD: std::sync::Mutex<Extents> =
    std::sync::Mutex::new(Extents { count: 0, by_shape: std::collections::BTreeMap::new() });

/// The number of an extent that has none yet; `None` when they are full.
fn new_extent(e: Extent, h: u64) -> Option<u32> {
    let mut held = EXTENTS_HELD.lock().unwrap_or_else(|e| e.into_inner());
    // (Another thread may have numbered it since the caller looked.)
    if let Some(n) = extent_indexed(&e, h) {
        return Some(n);
    }
    let at = held.count;
    if at >= EXTENTS {
        return None;
    }
    let page = EXTENT_PAGES[at / EXTENT_PAGE].get_or_init(|| (0..EXTENT_PAGE).map(|_| std::sync::OnceLock::new()).collect());
    let _ = page[at % EXTENT_PAGE].set(e);
    held.count += 1;
    let of = held.by_shape.entry(e[0]).or_default();
    of.1[of.0 as usize % 4] = [e[1], e[2], e[3]];
    of.0 += 1;
    EXTENT_INDEX.add(h, at);
    Some(at as u32)
}

thread_local! {
    /// The numbers of the extents the thread named last (and one; 0: none), as [`SHAPE_NUMBERS`].
    static EXTENT_NUMBERS: std::cell::RefCell<Vec<(Extent, u32)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The number of `e`, a new one if it has none; `None` when they are full.
fn extent_number(e: Extent) -> Option<u32> {
    let h = extent_hash(&e);
    let at = h as usize % SHAPE_NUMBERS_KEPT;
    let known = EXTENT_NUMBERS.with_borrow(|kept| match kept.get(at) {
        Some(&(k, n)) if n != 0 && k == e => Some(n - 1),
        _ => None,
    });
    if known.is_some() {
        return known;
    }
    let n = match extent_indexed(&e, h) {
        Some(n) => n,
        None => new_extent(e, h)?,
    };
    EXTENT_NUMBERS.with_borrow_mut(|kept| {
        if kept.is_empty() {
            kept.resize(SHAPE_NUMBERS_KEPT, ([0; 4], 0));
        }
        kept[at] = (e, n + 1);
    });
    Some(n)
}

/// Where a buffer has its width in its description (the low word).
const WIDTH: usize = 4;

/// Where a buffer's view has its first element and its number of elements (low words): an unordered access view's
/// union begins two words ahead of a shader resource view's.
const fn extent_places(unordered: bool) -> [usize; 2] {
    if unordered { [2, 4] } else { [4, 6] }
}

/// The record words that name the view of the placed buffer at `address` with `shape`, by its extent's number
/// ([`EXTENT`]); `None` if it is no buffer, its address does not fit, or the numbers have run out.
fn extent_words(mut shape: Shape, address: u64) -> Option<[u32; 2]> {
    const BUFFER: u32 = 1;
    if shape.1[0] != BUFFER || !address.is_multiple_of(4) || address >> (EXTENT_ADDRESS_BITS + 2) != 0 {
        return None;
    }
    let [first, elements] = extent_places(shape.0);
    let size = [
        std::mem::take(&mut shape.1[WIDTH]),
        std::mem::take(&mut shape.2[first]),
        std::mem::take(&mut shape.2[elements]),
    ];
    let n = extent_number([shape_number(shape)?, size[0], size[1], size[2]])?;
    Some(kind_words(PLACED, EXTENT | u64::from(n) << EXTENT_ADDRESS_BITS | address >> 2))
}

/// The address a placed view's 62 bits hold.
fn address_in(payload: u64) -> u64 {
    if payload & EXTENT != 0 {
        (payload & ((1 << EXTENT_ADDRESS_BITS) - 1)) << 2
    } else {
        payload & ((1 << PLACED_ADDRESS_BITS) - 1)
    }
}

/// The shape a placed view's 62 bits name, whole.
fn shape_in(payload: u64) -> Option<Shape> {
    if payload & EXTENT == 0 {
        return shape_at((payload >> PLACED_ADDRESS_BITS) as usize).copied();
    }
    let &[shape, width, first, elements] = extent_at(((payload & !EXTENT) >> EXTENT_ADDRESS_BITS) as usize)?;
    let mut shape = *shape_at(shape as usize)?;
    let at = extent_places(shape.0);
    shape.1[WIDTH] = width;
    shape.2[at[0]] = first;
    shape.2[at[1]] = elements;
    Some(shape)
}

/// For the memory line (every build): what the views' table holds, and of the shape of buffers with the most sizes its
/// words and the last four sizes (width, first element, elements).
pub(crate) fn views_said() -> String {
    let (entries, free, shapes) = {
        let views = VIEWS.lock().unwrap_or_else(|e| e.into_inner());
        (views.list.len(), views.free.len(), views.shapes)
    };
    let held = EXTENTS_HELD.lock().unwrap_or_else(|e| e.into_inner());
    let most = held.by_shape.iter().max_by_key(|s| s.1.0).map_or_else(String::new, |(&n, &(count, last))| {
        let words = shape_at(n as usize).map_or_else(String::new, |s| format!("{} {:x?} {:x?}", if s.0 { "unordered" } else { "read" }, s.1, s.2));
        format!("; the shape with the most, {count}: {words}, the last sizes {last:x?}")
    });
    format!(
        "views' table: {entries} entries, {free} of them free; {shapes} shapes of placed views of {SHAPES}, {} sizes of \
         buffers of {EXTENTS} for {} of the shapes{most}",
        held.count,
        held.by_shape.len()
    )
}

/// Views named whole in their records since the start: constant buffer
/// views, views of placed memory (for the memory line of a diagnostics
/// build; the title's recording threads name tens of thousands a frame,
/// and a count all of them write is a line of memory they pass between
/// them).
#[cfg(feature = "diagnostics")]
static NAMED_WHOLE: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// The two record words of the 62 bits `payload` of kind `kind`.
fn kind_words(kind: u32, payload: u64) -> [u32; 2] {
    [payload as u32, kind << KIND_SHIFT | (payload >> 32) as u32]
}

/// The 62 bits two record words carry beside their kind.
fn payload(i: u32, generation: u32) -> u64 {
    u64::from(generation & GENERATIONS) << 32 | u64::from(i)
}

/// The record words that name the constant buffer view of `size` bytes at
/// `address` whole; `None` if they cannot: an address past 47 bits, or a
/// size of 16 KiB or more that is no multiple of 256 or reaches 4 MiB (the
/// size has 15 bits: bytes below 16 KiB, else units of 256 bytes). Such a
/// view is a table entry.
fn constant_words(address: u64, size: u32) -> Option<[u32; 2]> {
    if address >> CONSTANT_ADDRESS_BITS != 0 {
        return None;
    }
    let code = if size < 1 << 14 {
        u64::from(size)
    } else if size.is_multiple_of(256) && size >> 8 < 1 << 14 {
        1 << 14 | u64::from(size >> 8)
    } else {
        return None;
    };
    Some(kind_words(CONSTANT, code << CONSTANT_ADDRESS_BITS | address))
}

/// The constant buffer view [`constant_words`] named.
fn constant_of(i: u32, generation: u32) -> View {
    let payload = payload(i, generation);
    let code = (payload >> CONSTANT_ADDRESS_BITS) as u32;
    let size = if code >> 14 == 0 { code } else { (code & 0x3fff) << 8 };
    View::Constant(payload & ((1 << CONSTANT_ADDRESS_BITS) - 1), size)
}

/// Of a buffer the title placed, only the words that say something: of its description the kind and the width, of
/// the view the host's fields (`D3D12_SHADER_RESOURCE_VIEW_DESC`, `D3D12_UNORDERED_ACCESS_VIEW_DESC`) and the
/// address. The rest is what the title's stack held between the fields, another each time: the same view then
/// counted as a new one, was numbered under the views' lock and kept for good, 80,000 a minute (24 December 2026).
/// A texture's words stay as they are.
fn only_said(unordered: bool, resource: &mut [u32; 14], desc: &mut [u32; 16]) {
    const BUFFER: u32 = 1;
    if resource[0] != BUFFER {
        return;
    }
    for i in [1, 2, 3, 6, 7, 8, 9, 10, 11, 12, 13] {
        resource[i] = 0;
    }
    // (Between the component mapping and the first element, which an unordered view has at once.)
    if !unordered {
        desc[3] = 0;
    }
    desc[9] = 0;
    desc[12..].fill(0);
}

/// A placed view's shape and its address.
fn shape_of(unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) -> (Shape, u64) {
    let mut rest = [0u32; 14];
    rest[..10].copy_from_slice(&desc[..10]);
    rest[10..].copy_from_slice(&desc[12..]);
    (
        (unordered, *resource, rest),
        u64::from(desc[10]) | u64::from(desc[11]) << 32,
    )
}

/// The record words that name the view of placed memory at `address` with
/// shape number `shape`.
fn placed_words(shape: u32, address: u64) -> [u32; 2] {
    kind_words(PLACED, u64::from(shape) << PLACED_ADDRESS_BITS | address)
}

/// The view of placed memory [`placed_words`] or [`extent_words`] named, or of a mip handle
/// [`mip_words`] named.
fn placed_of(i: u32, generation: u32) -> Option<View> {
    let payload = payload(i, generation);
    let (address, (unordered, resource, rest)) = if generation >> KIND_SHIFT == MIP {
        // (A handle's 62 bits have no [`EXTENT`]: its shape's number lies below it, [`SHAPES`].)
        let bits = payload & ((1 << PLACED_ADDRESS_BITS) - 1);
        (crate::mips::from_record(bits), *shape_at((payload >> PLACED_ADDRESS_BITS) as usize)?)
    } else {
        (address_in(payload), shape_in(payload)?)
    };
    let mut desc = [0u32; 16];
    desc[..10].copy_from_slice(&rest[..10]);
    (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
    desc[12..].copy_from_slice(&rest[10..]);
    Some(View::Placed(unordered, resource, desc))
}

/// The record words that name the view of the mip handle `handle` with
/// shape number `shape`: the handle's [`crate::mips::RECORD_BITS`] bits
/// where a placed view has its address.
fn mip_words(shape: u32, handle: u64) -> [u32; 2] {
    const _: () = assert!(crate::mips::RECORD_BITS == PLACED_ADDRESS_BITS);
    kind_words(MIP, u64::from(shape) << PLACED_ADDRESS_BITS | crate::mips::to_record(handle))
}

impl Views {
    /// The number of `shape`, a new one if it is not there yet; `None` when
    /// the shapes are full (the view is then a table entry).
    fn shape(&mut self, shape: Shape, h: u64) -> Option<u32> {
        // (Another thread may have numbered it since the caller looked.)
        if let Some(n) = shape_indexed(&shape, h) {
            return Some(n);
        }
        if self.shapes >= SHAPES {
            return None;
        }
        let at = self.shapes;
        let page = SHAPE_PAGES[at / SHAPE_PAGE].get_or_init(|| (0..SHAPE_PAGE).map(|_| std::sync::OnceLock::new()).collect());
        let _ = page[at % SHAPE_PAGE].set(shape);
        self.shapes += 1;
        SHAPE_INDEX.add(h, at);
        Some(at as u32)
    }

    /// The record words of `view` as a table entry: its entry (a new or a
    /// freed one if the view is not there yet) and that entry's generation.
    fn entry(&mut self, view: View) -> [u32; 2] {
        let i = match self.index.get(&view) {
            Some(&i) => i,
            None => {
                let i = match self.free.pop() {
                    Some(i) => {
                        self.list[i as usize].0 = view.clone();
                        i
                    }
                    None => {
                        self.list.push((view.clone(), 1));
                        self.list.len() as u32 - 1
                    }
                };
                for r in view.resources().into_iter().filter(|&r| r != 0) {
                    self.by_resource.entry(r).or_default().push(i);
                }
                self.index.insert(view, i);
                i
            }
        };
        [i, self.list[i as usize].1]
    }
}

/// The two words that name `view` in a record: the view itself where its
/// kind allows ([`Views`]), else its table entry.
fn words_for(view: View) -> [u32; 2] {
    match &view {
        View::Constant(address, size) => {
            if let Some(words) = constant_words(*address, *size) {
                #[cfg(feature = "diagnostics")]
                NAMED_WHOLE[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return words;
            }
        }
        View::Placed(unordered, resource, desc) => {
            let (shape, address) = shape_of(*unordered, resource, desc);
            if crate::mips::is_handle(address)
                && let Some(shape) = shape_number(shape)
            {
                return mip_words(shape, address);
            }
            if let Some(words) = extent_words(shape, address) {
                #[cfg(feature = "diagnostics")]
                NAMED_WHOLE[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return words;
            }
            if address >> PLACED_ADDRESS_BITS == 0
                && let Some(shape) = shape_number(shape)
            {
                #[cfg(feature = "diagnostics")]
                NAMED_WHOLE[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return placed_words(shape, address);
            }
        }
        _ => {}
    }
    VIEWS.lock().unwrap_or_else(|e| e.into_inner()).entry(view)
}

#[cfg(test)]
mod extent_tests {
    use super::*;

    /// A buffer's description of `width` bytes, and a view of `n` elements from `first` on at `address`.
    fn buffer(unordered: bool, width: u64, first: u32, n: u32, address: u64) -> View {
        let mut resource = [0u32; 14];
        (resource[0], resource[4], resource[5]) = (1, width as u32, (width >> 32) as u32);
        let mut desc = [0u32; 16];
        let at = extent_places(unordered);
        (desc[0], desc[1], desc[at[0]], desc[at[1]], desc[at[1] + 1]) = (41, 1, first, n, 12);
        (desc[10], desc[11], desc[13]) = (address as u32, (address >> 32) as u32, 7);
        View::Placed(unordered, resource, desc)
    }

    #[test]
    fn a_buffers_size_is_numbered_apart_from_its_shape() {
        let shapes = || VIEWS.lock().unwrap_or_else(|e| e.into_inner()).shapes;
        for unordered in [false, true] {
            // The first names the shape; as many sizes and addresses as one likes add none.
            let named = |k: u64| buffer(unordered, 4096 + k * 12, k as u32, 340 + k as u32, 0x9_5bda_9430 + k * 4);
            let _ = words_for(named(0));
            let before = shapes();
            for k in 0..5000 {
                let view = named(k);
                let [i, generation] = words_for(view.clone());
                assert!(generation >> KIND_SHIFT == PLACED && payload(i, generation) & EXTENT != 0);
                assert_eq!(view_at(i, generation), Some(view.clone()));
                assert_eq!(placed_address(i, generation), Some(0x9_5bda_9430 + k * 4));
                assert_eq!(words_for(view), [i, generation], "the same view, the same words");
            }
            // (Other tests may name shapes of their own meanwhile, but not thousands.)
            assert!(shapes() < before + 1000, "{} shapes for 5000 sizes", shapes() - before);
        }
    }

    #[test]
    fn a_buffer_s_view_is_the_same_whatever_lay_between_its_fields() {
        for unordered in [false, true] {
            let made = |left: u32| {
                let View::Placed(_, mut resource, mut desc) = buffer(unordered, 4096, 3, 64, 0x9_5bda_9430) else { unreachable!() };
                for i in [1, 13] {
                    resource[i] = left;
                }
                for i in [9, 12, 13, 14, 15] {
                    desc[i] = left;
                }
                if !unordered {
                    desc[3] = left;
                }
                only_said(unordered, &mut resource, &mut desc);
                View::Placed(unordered, resource, desc)
            };
            assert_eq!(made(1), made(0x10001));
            assert_eq!(words_for(made(2)), words_for(made(3)));
            // What it reads is what it read before.
            let as_given = buffer(unordered, 4096, 3, 64, 0x9_5bda_9430);
            assert_eq!(host::buffer_range(&made(9)), host::buffer_range(&as_given));
            assert_eq!(host::buffer_extent(&made(9)), host::buffer_extent(&as_given));
        }
        // An unordered view's first element is one of its fields, and a texture keeps every word.
        let (mut resource, mut desc) = ([5; 14], [6; 16]);
        resource[0] = 1;
        only_said(true, &mut resource, &mut desc);
        assert_eq!((resource[4], resource[5], &desc[..9], desc[10], desc[11]), (5, 5, &[6; 9][..], 6, 6));
        let (mut resource, mut desc) = ([3; 14], [6; 16]);
        only_said(false, &mut resource, &mut desc);
        assert_eq!((resource, desc), ([3; 14], [6; 16]));
    }

    #[test]
    fn a_buffer_that_does_not_fit_goes_as_before() {
        // Off the four bytes; past 256 GiB; and a width past 4 GiB, whose high word stays in the shape.
        for (view, extent) in [
            (buffer(false, 4096, 0, 64, 0x9_5bda_9432), false),
            (buffer(false, 4096, 0, 64, 1 << 38), false),
            (buffer(true, 5 << 32 | 16, 3, 64, 0x9_5bda_9430), true),
        ] {
            let [i, generation] = words_for(view.clone());
            assert_eq!(generation >> KIND_SHIFT, PLACED);
            assert_eq!(payload(i, generation) & EXTENT != 0, extent);
            let View::Placed(_, _, desc) = &view else { unreachable!() };
            assert_eq!(placed_address(i, generation), Some(u64::from(desc[10]) | u64::from(desc[11]) << 32));
            assert_eq!(view_at(i, generation), Some(view));
        }
        // A texture keeps its shape whole.
        let mut resource = [0u32; 14];
        (resource[0], resource[4], resource[6]) = (3, 1024, 512);
        let mut desc = [0u32; 16];
        (desc[0], desc[1], desc[10]) = (28, 4, 0x4000_0000);
        let view = View::Placed(false, resource, desc);
        let [i, generation] = words_for(view.clone());
        assert!(payload(i, generation) & EXTENT == 0 && view_at(i, generation) == Some(view));
    }
}

/// For the memory line: the distinct views kept ([`Views`]), those of them
/// free for reuse, and the bytes the table and its index hold for them (an
/// estimate: an entry of the table, and one of the index with its share of
/// a tree node; the shapes, and the pages of their index); then the entries that are constant
/// buffer views and views of placed memory (those that did not fit a
/// record), the shapes of
/// placed views kept, and the views named whole in their records since the
/// start: constant buffer views, views of placed memory.
#[cfg(feature = "diagnostics")]
pub(crate) fn views_kept() -> [u64; 8] {
    use std::sync::atomic::Ordering::Relaxed;
    let views = VIEWS.lock().unwrap_or_else(|e| e.into_inner());
    let each = size_of::<(View, u32)>() as u64;
    let shape = size_of::<Shape>() as u64;
    let (mut constants, mut placed) = (0, 0);
    for (view, _) in &views.list {
        match view {
            View::Constant(..) => constants += 1,
            View::Placed(..) => placed += 1,
            _ => {}
        }
    }
    [
        views.list.len() as u64,
        views.free.len() as u64,
        views.list.capacity() as u64 * each
            + views.index.len() as u64 * each * 3 / 2
            + views.shapes.next_multiple_of(SHAPE_PAGE) as u64 * shape
            + EXTENTS_HELD.lock().unwrap_or_else(|e| e.into_inner()).count.next_multiple_of(EXTENT_PAGE) as u64 * 20
            + SHAPE_INDEX.bytes()
            + EXTENT_INDEX.bytes(),
        constants,
        placed,
        views.shapes as u64,
        NAMED_WHOLE[0].load(Relaxed),
        NAMED_WHOLE[1].load(Relaxed),
    ]
}

impl View {
    /// The resource objects the view names.
    fn resources(&self) -> [usize; 2] {
        match *self {
            View::Shader(r, _) => [r, 0],
            View::Unordered(r, counter, _) => [r, counter],
            _ => [0, 0],
        }
    }

    /// The texture object the view is of, if that texture has no host copy
    /// yet (`crate::resource::host_waits`): a slot written with such a
    /// view is left null until the texture is first used.
    fn waiting_texture(&self) -> Option<usize> {
        match *self {
            View::Shader(r, _) | View::Unordered(r, _, _)
                if crate::resource::host_waits(r as This) =>
            {
                Some(r)
            }
            _ => None,
        }
    }
}

/// Title slots (their handles) written with a view of a texture object
/// that had no host copy then, by texture. A title texture gets its host
/// copy on first use (`resource.rs` `Hosted`), and the title
/// writes each texture's views into its view heap when it creates the
/// texture: making those host slots would make every host copy at once.
/// They are made when the texture is: translated shaders index the heap
/// directly, so a slot is not always made again by the draw that reads it.
/// A texture the title fills gets its copy for them when it has both a
/// statement of the title's and a slot here, whichever comes second: at the
/// view's write if the statement stands (`host::HostHeap::mirror_by`), at
/// the statement if slots wait (`crate::texevents` `feed`). With no
/// statement its slots stay null, which read the zeros its copy would hold.
static WAITING: std::sync::Mutex<std::collections::BTreeMap<usize, Vec<u64>>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Textures given their host copy since [`make_waiting`] last ran.
static MADE_LATE: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Textures the title fills and has stated written whose view a slot made
/// inside a submission's drain was found to hold, with no host copy
/// ([`stated_late`]): the next submission makes their copies.
static STATED_LATE: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
