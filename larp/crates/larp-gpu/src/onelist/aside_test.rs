//! Rows of dispatches side by side: what is played is what was recorded, in an order that keeps every tie. Thousands of
//! made-up rows of tapes are played by a machine that notes what every call runs with and what stands between two calls.
use super::*;
use std::collections::BTreeMap;

pub(in crate::onelist) struct Dice(pub(in crate::onelist) u64);
impl Dice {
    pub(in crate::onelist) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }
    pub(in crate::onelist) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub(in crate::onelist) fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

pub(in crate::onelist) fn head(op: u8, flag: bool, a: u64) -> u64 {
    u64::from(op) | if flag { FLAG } else { 0 } | a << 32
}

type Touch = [u64; 4];

fn bytes(from: u64, to: u64, written: bool) -> Touch {
    [from | if written { WRITTEN } else { 0 }, to, 4, 0]
}

fn picture(n: u64, written: bool) -> Touch {
    [PICTURE | 0x100 * (n + 1) | if written { WRITTEN } else { 0 }, 0x10_0000 * (n + 1), 4, 0x7000 + n]
}

/// A dispatch told with `touches`; `id` is its first dimension.
fn dispatch(out: &mut Vec<u64>, id: u64, left: u32, touches: &[Touch]) {
    out.extend([head(op::TOUCH, false, touches.len() as u64), u64::from(left | COMPUTE)]);
    touches.iter().for_each(|t| out.extend(t));
    out.extend([head(op::DISPATCH, false, id), 1 | 1 << 32]);
}

pub(in crate::onelist) fn global(out: &mut Vec<u64>, sync: [u64; 2], access: [u64; 2]) {
    out.extend([head(op::BARRIER, false, 1), 1 << 32, sync[0] | sync[1] << 32, access[0] | access[1] << 32]);
}

/// Picture `n` from layout to layout; `id` stands in its flags.
fn turn(out: &mut Vec<u64>, n: u64, id: u64, layout: [u64; 2]) {
    let entry = [0x80 | 0x80 << 32, 0x10 | 0x80 << 32, layout[0] | layout[1] << 32, 0x7000 + n, u64::from(u32::MAX), 0, 0, id];
    out.extend([head(op::BARRIER, false, 1), 1 | 1 << 32]);
    out.extend(entry);
}

fn made_up(dice: &mut Dice) -> Vec<Vec<u64>> {
    let mut id = 0;
    let mut layouts = [1u64; 6];
    (0..1 + dice.below(4))
        .map(|_| {
            let mut t = vec![head(op::HEAPS, false, 2), if dice.chance(4) { 0xB } else { 0xA }, 0xC];
            t.extend([head(op::SIGNATURE, false, 0), 0x50 + dice.below(2)]);
            for _ in 0..dice.below(60) {
                id += 1;
                match dice.below(100) {
                    0..=44 => {
                        if dice.chance(80) {
                            t.extend([head(op::PIPELINE, false, 0), 0x900 + dice.below(5)]);
                        }
                        if dice.chance(20) {
                            t.extend([head(op::SIGNATURE, false, 0), 0x50 + dice.below(3)]);
                        }
                        for _ in 0..dice.below(5) {
                            let index = dice.below(3);
                            match dice.below(4) {
                                0 => t.extend([head(op::TABLE, false, 10 + index), dice.below(9)]),
                                1 => t.extend([head(op::ROOT_WRITE, false, 20 + index), dice.below(9)]),
                                2 => t.extend([head(op::CONSTANT, false, index), dice.below(99) | dice.below(6) << 32]),
                                _ => {
                                    let (n, at) = (1 + dice.below(5), dice.below(3));
                                    t.extend([head(op::CONSTANTS, false, index), n | at << 32]);
                                    (0..n.div_ceil(2)).for_each(|_| t.push(dice.below(99) | dice.below(99) << 32));
                                }
                            }
                        }
                        let touches: Vec<Touch> = (0..dice.below(5))
                            .map(|_| {
                                let written = dice.chance(40);
                                if dice.chance(60) {
                                    let from = 0x1000 * (1 + dice.below(12)) + 0x100 * dice.below(4);
                                    bytes(from, from + 0x100 * (1 + dice.below(8)), written)
                                } else {
                                    picture(dice.below(6), written)
                                }
                            })
                            .collect();
                        dispatch(&mut t, id, if dice.chance(3) { 1 << dice.below(7) } else { 0 }, &touches);
                    }
                    45..=74 => {
                        // (Syncs with accesses of theirs.)
                        let before = [[0x80, 0x10], [0x1000, 0x10], [0x40, 0x8], [0x880, 0x210], [0x200, 0x400]][dice.below(5) as usize];
                        let after = [[0x80, 0x90], [0x1000, 0x92], [0x880, 0x290], [0x800, 0x200], [0x80, 0x10], [0x10, 0x80]][dice.below(6) as usize];
                        global(&mut t, [before[0], after[0]], [before[1], after[1]]);
                    }
                    75..=86 => {
                        let n = dice.below(6) as usize;
                        let to = 1 + 2 * dice.below(2);
                        turn(&mut t, n as u64, id, [layouts[n], to]);
                        layouts[n] = to;
                    }
                    87..=93 => match dice.below(5) {
                        0 => t.extend([head(op::TARGETS, true, 1), dice.below(9), dice.below(9)]),
                        1 => t.extend([head(op::TABLE, true, dice.below(3)), dice.below(9)]),
                        2 => t.push(head(op::STENCIL, false, dice.below(9))),
                        3 => t.extend([head(op::SIGNATURE, true, 0), dice.below(3)]),
                        _ => t.extend([head(op::VIEWPORTS, false, 1), dice.below(9), 0, 0]),
                    },
                    94 | 95 => {
                        t.extend([head(op::PIPELINE, false, 0), 0x990 + dice.below(3)]);
                        t.extend([head(op::DRAW, false, id), 1, 0]);
                    }
                    96 => t.extend([head(op::COPY_RESOURCE, false, id), 1, 2]),
                    97 => t.extend([head(op::LEGACY, false, 1), id, 0, 0, 0]),
                    98 => global(&mut t, [1, 1], [0, 0]),
                    _ => t.push(head(op::NOTE, false, 7)),
                }
            }
            t
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::onelist) struct With {
    pub(in crate::onelist) heaps: Vec<u64>,
    pub(in crate::onelist) pipeline: u64,
    pub(in crate::onelist) signature: u64,
    pub(in crate::onelist) args: BTreeMap<(u32, u32), (u8, u64)>,
    pub(in crate::onelist) drawing: BTreeMap<(u8, u32), Vec<u64>>,
}

#[derive(Clone, Debug)]
pub(in crate::onelist) enum Event {
    Work(u64, With),
    /// Syncs before and after, accesses before and after; the turns by picture and number.
    Stop([u32; 4], Vec<(u64, u64)>),
    Other(Vec<u64>, With),
}

pub(in crate::onelist) struct Machine {
    with: With,
    pub(in crate::onelist) events: Vec<Event>,
}

impl Machine {
    pub(in crate::onelist) fn begin(&mut self) {
        // (What `Left::put_back` puts back.)
        self.with.drawing.retain(|k, _| k.0 == op::TABLE || k.0 == op::SIGNATURE || k.0 == op::TOPOLOGY);
    }

    pub(in crate::onelist) fn play(&mut self, words: &[u64]) {
        let mut at = 0;
        while at < words.len() {
            let n = length(words, at);
            let call = &words[at..at + n];
            at += n;
            let (flag, a) = (call[0] & FLAG != 0, (call[0] >> 32) as u32);
            let w = &mut self.with;
            match call[0] as u8 {
                op::HEAPS => w.heaps = call.to_vec(),
                op::PIPELINE => w.pipeline = call[1],
                op::SIGNATURE if flag => {
                    w.drawing.retain(|k, _| k.0 != op::TABLE);
                    w.drawing.insert((op::SIGNATURE, 0), call.to_vec());
                }
                op::SIGNATURE => {
                    w.signature = call[1];
                    w.args.clear();
                }
                op::TABLE if flag => drop(w.drawing.insert((op::TABLE, a), call.to_vec())),
                kind @ (op::TABLE | op::ROOT_WRITE) => drop(w.args.insert((a, 0), (kind, call[1]))),
                op::CONSTANT => drop(w.args.insert((a, 1 + (call[1] >> 32) as u32), (0, call[1] & 0xFFFF_FFFF))),
                op::CONSTANTS => {
                    let (n, first) = (call[1] as u32, (call[1] >> 32) as u32);
                    for i in 0..n {
                        let value = call[2 + i as usize / 2] >> (32 * (i % 2)) & 0xFFFF_FFFF;
                        w.args.insert((a, 1 + first + i), (0, value));
                    }
                }
                op::DISPATCH => self.events.push(Event::Work(u64::from(a), self.with.clone())),
                op::BARRIER => {
                    let mut all = [0u32; 4];
                    let mut turns = Vec::new();
                    let mut at = 1;
                    for _ in 0..a {
                        let (kind, n) = (call[at] as u32, (call[at] >> 32) as usize);
                        at += 1;
                        for _ in 0..n {
                            let e = [call[at] as u32, (call[at] >> 32) as u32, call[at + 1] as u32, (call[at + 1] >> 32) as u32];
                            assert!(taken(e[0], e[2]) && taken(e[1], e[3]), "Direct3D takes no such stop: {e:x?}");
                            all.iter_mut().zip(e).for_each(|(a, b)| *a |= b);
                            if kind == 1 {
                                turns.push((call[at + 3], call[at + 7]));
                            }
                            at += if kind == 1 { 8 } else { 2 };
                        }
                    }
                    self.events.push(Event::Stop(all, turns));
                }
                op::TARGETS | op::STENCIL | op::VIEWPORTS => drop(w.drawing.insert((call[0] as u8, 0), call.to_vec())),
                op::NOTE | op::TOUCH => {}
                _ => self.events.push(Event::Other(call.to_vec(), self.with.clone())),
            }
        }
    }
}

/// Whether every sync has an access of its own among `access`, which Direct3D asks for (it refuses the list otherwise).
fn taken(sync: u32, access: u32) -> bool {
    let shading = 0x92;
    let own = [(0x10, shading), (0x20, 0x60), (0x40, 0x8), (0x80, shading), (0x200, 0xC00), (0x800, 0x200), (0x1000, shading)];
    access == 0 || sync & 1 != 0 || own.iter().all(|&(s, a)| sync & s == 0 || access & a != 0)
}

pub(in crate::onelist) fn machine() -> Machine {
    Machine { with: With::default(), events: Vec::new() }
}

/// The touches of every dispatch by its number, and whether its reach is known.
fn told(tapes: &[Vec<u64>]) -> BTreeMap<u64, (Vec<Touch>, bool)> {
    let mut out = BTreeMap::new();
    for words in tapes {
        let (mut at, mut touches, mut left) = (0, Vec::new(), 0u32);
        while at < words.len() {
            let n = length(words, at);
            match words[at] as u8 {
                op::TOUCH => {
                    left |= words[at + 1] as u32;
                    touches.extend(words[at + 2..at + n].chunks(4).map(|t| Touch::try_from(t).unwrap()));
                }
                op::DISPATCH => drop(out.insert(words[at] >> 32, (std::mem::take(&mut touches), std::mem::take(&mut left) & HARD == 0))),
                _ => {}
            }
            at += n;
        }
    }
    out
}

fn meet(a: &Touch, b: &Touch) -> bool {
    let marks = WRITTEN | PICTURE;
    if (a[0] ^ b[0]) & PICTURE != 0 {
        false
    } else if a[0] & PICTURE != 0 {
        a[0] & !marks == b[0] & !marks || a[1] == b[1] || a[3] == b[3]
    } else {
        a[0] & !marks < b[1] && b[0] & !marks < a[1]
    }
}

/// Everything that must hold of `new` against `old`.
fn check(tapes: &[Vec<u64>], old: &Machine, new: &Machine) {
    let told = told(tapes);
    let place = |m: &Machine| -> BTreeMap<u64, usize> {
        m.events.iter().enumerate().filter_map(|(i, e)| if let Event::Work(id, _) = e { Some((*id, i)) } else { None }).collect()
    };
    let (was, is) = (place(old), place(new));
    assert_eq!(was.keys().collect::<Vec<_>>(), is.keys().collect::<Vec<_>>(), "the same dispatches");
    assert_eq!(new.events.iter().filter(|e| matches!(e, Event::Work(..))).count(), is.len(), "each once");
    let work = |m: &Machine, at: usize| if let Event::Work(_, with) = &m.events[at] { with.clone() } else { unreachable!() };
    for (id, &at) in &was {
        let (a, b) = (work(old, at), work(new, is[id]));
        assert_eq!((&a.heaps, a.pipeline, a.signature), (&b.heaps, b.pipeline, b.signature), "dispatch {id} runs with what it was recorded with");
        for (place, value) in &a.args {
            assert_eq!(b.args.get(place), Some(value), "argument {place:?} of dispatch {id}");
        }
    }
    let between = |m: &Machine, a: usize, b: usize| {
        let mut all = [0u32; 4];
        let mut any = false;
        for e in &m.events[a + 1..b] {
            if let Event::Stop(bits, _) = e {
                any = true;
                all.iter_mut().zip(bits).for_each(|(a, b)| *a |= b);
            }
        }
        (any, all)
    };
    // Two dispatches with a stop between them that touch the same thing: their order, and a stop that says so.
    for (a, &from) in &was {
        for (b, &to) in was.range(a + 1..) {
            if !between(old, from, to).0 {
                continue;
            }
            let (x, y) = (&told[a], &told[b]);
            let tied = !x.1 || !y.1 || x.0.iter().any(|s| y.0.iter().any(|t| (s[0] | t[0]) & WRITTEN != 0 && meet(s, t)));
            if tied {
                assert!(is[a] < is[b], "dispatches {a} and {b} keep their order");
                let (any, all) = between(new, is[a], is[b]);
                assert!(any, "a stop stands between dispatches {a} and {b}");
                let was = between(old, from, to).1;
                let covered = was.iter().zip(all).enumerate().all(|(i, (&w, n))| w & !n == 0 || i < 2 && n & 1 != 0);
                // (Between two whose reach is known a stop for dispatches will do.)
                let records = (was[2] | was[3]) & 0x200 == 0 || all[0] & 0x801 != 0 && all[1] & 0x801 != 0 && all[2] & all[3] & 0x200 != 0;
                let dispatches = all[0] & 0x1081 != 0 && all[1] & 0x1081 != 0 && all[2] & 0x10 != 0 && was[3] & 0x292 & !all[3] == 0 && records;
                assert!(covered || x.1 && y.1 && dispatches, "the stop between {a} and {b}: {was:x?}, now {all:x?}");
            }
        }
    }
    // Every other call: in its place among the dispatches, with what it was recorded with, and ordered as it was.
    let others = |m: &Machine| -> Vec<(usize, Vec<u64>, With)> {
        m.events.iter().enumerate().filter_map(|(i, e)| if let Event::Other(w, with) = e { Some((i, w.clone(), with.clone())) } else { None }).collect()
    };
    let (olds, news) = (others(old), others(new));
    assert_eq!(olds.iter().map(|o| &o.1).collect::<Vec<_>>(), news.iter().map(|o| &o.1).collect::<Vec<_>>(), "the other calls in their order");
    let covers = |a: usize, b: usize, c: usize, d: usize, what: &str| {
        let (was, bits) = between(old, a, b);
        let (is, now) = between(new, c, d);
        assert!(!was || is, "a stop {what}");
        assert!(bits.iter().zip(now).enumerate().all(|(i, (&b, n))| b & !n == 0 || i < 2 && n & 1 != 0), "the stops {what} order {bits:x?}, now {now:x?}");
    };
    for (o, n) in olds.iter().zip(&news) {
        assert_eq!((&o.2.drawing, o.2.pipeline, &o.2.heaps), (&n.2.drawing, n.2.pipeline, &n.2.heaps), "a call that is no dispatch runs with what it was recorded with");
        for (id, &at) in &was {
            assert_eq!(at < o.0, is[id] < n.0, "dispatch {id} stays on its side");
            if at < o.0 { covers(at, o.0, is[id], n.0, "behind a dispatch") } else { covers(o.0, at, n.0, is[id], "ahead of a dispatch") }
        }
    }
    // A picture's turns: in their order, and among the dispatches that touch it as they were.
    let turns = |m: &Machine| -> Vec<(u64, u64, usize)> {
        m.events.iter().enumerate().flat_map(|(i, e)| if let Event::Stop(_, t) = e { t.iter().map(|t| (t.0, t.1, i)).collect() } else { Vec::new() }).collect()
    };
    let (olds, news) = (turns(old), turns(new));
    assert_eq!(olds.len(), news.len());
    for n in 0..6 {
        let of = |t: &[(u64, u64, usize)]| t.iter().filter(|t| t.0 == 0x7000 + n).copied().collect::<Vec<_>>();
        let (a, b) = (of(&olds), of(&news));
        assert_eq!(a.iter().map(|t| t.1).collect::<Vec<_>>(), b.iter().map(|t| t.1).collect::<Vec<_>>(), "the turns of picture {n} in their order");
        for (o, w) in a.iter().zip(&b) {
            for (id, &at) in &was {
                if told[id].0.iter().any(|t| t[0] & PICTURE != 0 && t[3] == 0x7000 + n) {
                    assert_eq!(at < o.2, is[id] < w.2, "dispatch {id} and turn {} of picture {n}", o.1);
                }
            }
        }
    }
    // The end.
    let (a, b) = (&old.with, &new.with);
    assert_eq!((&a.heaps, a.pipeline, a.signature, &a.drawing), (&b.heaps, b.pipeline, b.signature, &b.drawing), "the state behind it all");
    for (place, value) in &a.args {
        assert_eq!(b.args.get(place), Some(value), "argument {place:?} behind it all");
    }
}

fn played(tapes: &[Vec<u64>]) -> (Machine, Machine, Done) {
    let mut old = machine();
    for t in tapes {
        old.begin();
        old.play(t);
    }
    let slices: Vec<&[u64]> = tapes.iter().map(|t| &t[..]).collect();
    let mut done = Done::default();
    let mut new = machine();
    match aside(&slices, &mut done) {
        None => tapes.iter().for_each(|t| {
            new.begin();
            new.play(t);
        }),
        Some(pieces) => {
            for p in &pieces {
                match p {
                    Piece::Begin => new.begin(),
                    Piece::Same(tape, from, to) => new.play(&tapes[*tape][*from..*to]),
                    Piece::Made(words) => new.play(words),
                }
            }
        }
    }
    (old, new, done)
}

/// A1 | A2 | A3 | B1 | B2 | B3 |, and with `led` a stop ahead: how many stops are left, and the order.
fn two_chains(led: bool) -> (Done, Vec<u64>) {
    let mut t = vec![head(op::HEAPS, false, 1), 1, head(op::SIGNATURE, false, 0), 5];
    if led {
        global(&mut t, [0x40, 0x1000], [0x8, 0x80]);
    }
    for chain in 0..2u64 {
        for i in 0..3u64 {
            let at = 0x10000 * (chain + 1) + 0x1000 * i;
            t.extend([head(op::PIPELINE, false, 0), 0x100 + i, head(op::CONSTANT, false, 0), chain * 10 + i]);
            let mut touches = vec![bytes(at + 0x1000, at + 0x1800, true)];
            if i > 0 {
                touches.push(bytes(at, at + 0x800, false));
            }
            dispatch(&mut t, chain * 10 + i, 0, &touches);
            global(&mut t, [0x1000, 0x1000], [0x10, 0x90]);
        }
    }
    let tapes = [t];
    let (old, new, done) = played(&tapes);
    check(&tapes, &old, &new);
    (done, new.events.iter().filter_map(|e| if let Event::Work(id, _) = e { Some(*id) } else { None }).collect())
}

#[test]
fn two_chains_run_side_by_side() {
    let (done, order) = two_chains(true);
    assert_eq!(done, Done { rows: 1, works: 6, stops: 7, left: 4 });
    assert_eq!(order, [0, 10, 1, 11, 2, 12]);
    // (With no stop ahead of the row the first runs beside what is before it, and B1, behind a stop, must not.)
    let (done, order) = two_chains(false);
    assert_eq!(done, Done { rows: 1, works: 6, stops: 6, left: 4 });
    assert_eq!(order, [0, 1, 10, 2, 11, 12]);
}

#[test]
fn made_up_rows_keep_every_tie() {
    let mut all = Done::default();
    let rounds = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(1500);
    for seed in 1..=rounds {
        let mut dice = Dice(u64::wrapping_mul(seed, 0x9E37_79B9_7F4A_7C15));
        let tapes = made_up(&mut dice);
        let (old, new, done) = played(&tapes);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| check(&tapes, &old, &new)));
        if let Err(e) = result {
            larp_core::outln!("round {seed}");
            std::panic::resume_unwind(e);
        }
        all.rows += done.rows;
        all.works += done.works;
        all.stops += done.stops;
        all.left += done.left;
    }
    larp_core::outln!("{all:?}");
    assert!(all.rows > 100 && all.left < all.stops);
}

/// Two hundred links of chains that cross each other, a stop behind each, on the card: what is left in the end is what the
/// links leave one after another; and without the stops it is not, so a link that starts too early would be seen.
#[test]
#[ignore = "needs the card"]
fn chains_on_the_card_end_as_they_would_one_after_another() {
    use super::super::{Calls, play_row};
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
    use windows::core::Interface;
    const PLACES: usize = 24;
    const EACH: usize = 1024;
    const BYTES: u64 = (PLACES * EACH * 4) as u64;
    let host = crate::host::host().expect("graphics device");
    let d = &host.device;
    let buffer = |heap, flags, state| -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: BYTES,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut made = None;
        let of = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        unsafe { d.CreateCommittedResource(&of, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    };
    let start = buffer(D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let places = buffer(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    let back = buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    let mapped = |of: &ID3D12Resource| {
        let mut at = std::ptr::null_mut();
        unsafe { of.Map(0, None, Some(&mut at)) }.unwrap();
        at.cast::<u32>()
    };
    let (first, end) = (mapped(&start), mapped(&back));
    let mut dice = Dice(77);
    let begin: Vec<u32> = (0..PLACES * EACH).map(|_| dice.next() as u32).collect();
    unsafe { std::ptr::copy_nonoverlapping(begin.as_ptr(), first, begin.len()) };
    let (root, pipeline, queue, fence) = unsafe {
        let parameters = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 4 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 2, pParameters: parameters.as_ptr(), ..Default::default() };
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1_0, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = d.CreateRootSignature(0, bytes).unwrap();
        let code = include_bytes!("aside.compute.dxil");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        let pipeline: ID3D12PipelineState = d.CreateComputePipelineState(&desc).unwrap();
        let queue: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        (root, pipeline, queue, d.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).unwrap())
    };
    let address = unsafe { places.GetGPUVirtualAddress() };
    // The links: from one place to another, and what the places hold behind all of them.
    let turns = |i: u32| 40 + 60 * (i % 7);
    let mut held = begin.clone();
    let mut tape = vec![head(op::SIGNATURE, false, 0), root.as_raw() as u64, head(op::PIPELINE, false, 0), pipeline.as_raw() as u64];
    tape.extend([head(op::ROOT_WRITE, false, 1), address]);
    let stop = |out: &mut Vec<u64>| global(out, [0x80, 0x80], [0x10, 0x10]);
    stop(&mut tape);
    for i in 0..200u32 {
        let (from, to) = (dice.below(PLACES as u64) as usize, dice.below(PLACES as u64) as usize);
        let salt = dice.next() as u32;
        tape.extend([head(op::CONSTANTS, false, 0), 4, (from * EACH * 4) as u64 | ((to * EACH * 4) as u64) << 32, u64::from(turns(i)) | u64::from(salt) << 32]);
        let of = |place: usize, written| bytes(0x10_0000 + (place * EACH * 4) as u64, 0x10_0000 + ((place + 1) * EACH * 4) as u64, written);
        dispatch(&mut tape, (EACH / 64) as u64, 0, &[of(from, false), of(to, false), of(to, true)]);
        stop(&mut tape);
        for j in 0..EACH {
            let mut x = held[from * EACH + j] ^ salt;
            (0..turns(i)).for_each(|_| x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223) ^ x >> 13);
            held[to * EACH + j] = held[to * EACH + j].wrapping_add(x);
        }
    }
    let bare: Vec<u64> = {
        let (mut at, mut out) = (0, Vec::new());
        while at < tape.len() {
            let n = length(&tape, at);
            if tape[at] as u8 != op::BARRIER {
                out.extend_from_slice(&tape[at..at + n]);
            }
            at += n;
        }
        out
    };
    let mut done = Done::default();
    assert!(aside(&[&tape[..]], &mut done).is_some());
    larp_core::outln!("{done:?}");
    assert!((done.works, done.stops) == (200, 201) && done.left < 150);
    let mut value = 0;
    let mut run = |words: &[u64], side: bool| -> (Vec<u32>, f64) {
        let list: ID3D12GraphicsCommandList7 = crate::allocators::closed_list(crate::allocators::DIRECT, d).unwrap().cast().unwrap();
        let base: ID3D12GraphicsCommandList = list.cast().unwrap();
        let lease = crate::allocators::open(crate::allocators::DIRECT, &base).unwrap();
        let begun = std::time::Instant::now();
        unsafe {
            let turn = |of: &ID3D12Resource, from, to| D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(of),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: from,
                        StateAfter: to,
                    }),
                },
            };
            base.CopyBufferRegion(&places, 0, &start, 0, BYTES);
            base.ResourceBarrier(&[turn(&places, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            play_row(&[words], side, &Calls::of(&list), &mut None);
            base.ResourceBarrier(&[turn(&places, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            base.CopyBufferRegion(&back, 0, &places, 0, BYTES);
            base.Close().unwrap();
            lease.closed();
            queue.ExecuteCommandLists(&[Some(base.cast().unwrap())]);
            value += 1;
            queue.Signal(&fence, value).unwrap();
            fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default()).unwrap();
            (std::slice::from_raw_parts(end, begin.len()).to_vec(), begun.elapsed().as_secs_f64() * 1e3)
        }
    };
    let mut times = [Vec::new(), Vec::new()];
    for _ in 0..12 {
        for side in [false, true] {
            let (left, ms) = run(&tape, side);
            assert!(left == held, "played {}", if side { "side by side" } else { "in order" });
            times[usize::from(side)].push(ms);
        }
    }
    let (left, _) = run(&bare, false);
    assert!(left != held, "without its stops the card runs the links at once, and that is seen");
    let least = |t: &[f64]| t.iter().copied().fold(f64::MAX, f64::min);
    larp_core::outln!("in order {:.2} ms, side by side {:.2} ms", least(&times[0]), least(&times[1]));
}
