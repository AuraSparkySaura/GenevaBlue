//! Dispatches that do not need each other, side by side (geneva, 25 Dec 2026; setting `side_by_side`).
//!
//! The title records its dispatches in the order it thinks of them, a stop behind nearly each: 300 to 400 stops of a
//! street's frame stand between two dispatches, 90 in one row of its lighting, and the card runs dry at every one (10 to
//! 17 us on the Arc 140T). Many of those rows are several chains one after another (light clusters, screen probes,
//! shadow tiles, two caches), whose steps wait for the chain before them for no reason but the order.
//!
//! Where the lists of a send are played into one of the card's (`crate::onelist`), every row of dispatches in it is
//! played by what its steps read and write (`crate::draw::touch`, told ahead of each) in place of its order: a step goes
//! into the first level behind all it waits for, the steps of a level run side by side, one stop stands between two
//! levels.
//!
//! What holds:
//! - A row is dispatches, direct or by a record, whose whole reach is told, with the states and stops between them. A
//!   draw, a copy, a clear, a step of the layer's, a legacy barrier, a query or a dispatch with a reach not told ends it
//!   and stays where it is, as do all steps on both its sides.
//! - Two dispatches with a stop of the title's between them keep their order, and get a stop between them, if one writes
//!   bytes or a picture the other touches. (With no stop between them the title lets them run at once: any order.)
//! - Each stop between two levels orders everything any stop of the row orders. A picture's turn from layout to layout
//!   stands behind all dispatches ahead of it that touch the picture and before all behind it that do.
//! - A dispatch runs with the pipeline, root signature and arguments it was recorded with.
//! - Behind the row every state is what it was behind the row as recorded.

use super::op;

/// Marks of a touch's first word (`crate::draw::touch`).
const WRITTEN: u64 = 1 << 63;
const PICTURE: u64 = 1 << 62;
const PLACED: u64 = 1 << 61;
const FLAG: u64 = 1 << 8;
/// In a touch's word of what is left out: the work is a dispatch.
pub(super) const COMPUTE: u32 = 1 << 31;
/// What is left out of a work's touches that ends a row (`crate::draw::touch`'s `unknown`): stores by address or
/// through a picked view, reads by address, the whole heap, other roots, no table, a view picked by a root constant.
pub(super) const HARD: u32 = 1 | 2 | 4 | 8 | 16 | 32 | 64;

/// What is played in place of a row of tapes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// A tape begins: what the ones before it left set is put back.
    Begin,
    /// Words of tape `.0`, from `.1` to `.2`, as they are.
    Same(usize, usize, usize),
    /// Words made here.
    Made(Vec<u64>),
}

/// The words of the call at `at`, its head among them.
pub(super) fn length(words: &[u64], at: usize) -> usize {
    let head = words[at];
    let (flag, a) = (head & FLAG != 0, (head >> 32) as usize);
    let low = |i: usize| words[at + i] as u32 as usize;
    let bytes = |n: usize| n.div_ceil(8);
    let flagged = |n: usize| if flag { n } else { 0 };
    match head as u8 {
        op::DRAW | op::DRAW_INDEXED | op::COPY_RESOURCE | op::BEGIN_QUERY | op::END_QUERY => 3,
        op::DISPATCH | op::MESH | op::PIPELINE | op::SIGNATURE | op::TABLE | op::CONSTANT | op::ROOT_CONSTANTS | op::ROOT_READ
        | op::ROOT_WRITE | op::DEPTH_BOUNDS => 2,
        op::INDIRECT | op::COPY_BUFFER => 6,
        op::COPY_TEXTURE => 14 + flagged(3),
        op::RESOLVE => 4,
        op::RESOLVE_REGION => 6 + flagged(2),
        op::TOPOLOGY | op::STENCIL | op::END_EVENT | op::NOTE => 1,
        op::VIEWPORTS => 1 + 3 * a,
        op::SCISSORS => 1 + 2 * a,
        op::BLEND => 1 + flagged(2),
        op::LEGACY => 1 + 4 * a,
        op::HEAPS => 1 + a,
        op::CONSTANTS => 2 + bytes(4 * low(1)),
        op::INDEX_BUFFER => 1 + flagged(2),
        op::VERTEX_BUFFERS => 2 + flagged(2 * low(1)),
        op::TARGETS => 1 + a + flagged(1),
        op::CLEAR_DEPTH => 4 + 2 * low(3),
        op::CLEAR_COLOUR => 4 + 2 * a,
        op::RESOLVE_QUERY => 5,
        op::MARKER | op::BEGIN_EVENT => 2 + flagged(bytes(low(1))),
        op::RATE => 1 + flagged(1),
        op::IMMEDIATE => 1 + 2 * a + flagged(bytes(4 * a)),
        op::BARRIER => {
            let mut n = 1;
            for _ in 0..a {
                let (kind, count) = (words[at + n] as u32, (words[at + n] >> 32) as usize);
                n += 1 + bytes(count * barrier_bytes(kind));
            }
            n
        }
        op::TOUCH => 2 + 4 * a,
        other => crate::host::fail(format_args!("a recorded list holds call {other} at word {at} of {}", words.len())),
    }
}

const GLOBAL: u32 = 0;
const TEXTURE: u32 = 1;
const GLOBAL_WORDS: usize = 2;
const TEXTURE_WORDS: usize = 8;

fn barrier_bytes(kind: u32) -> usize {
    match kind {
        GLOBAL => 8 * GLOBAL_WORDS,
        TEXTURE => 8 * TEXTURE_WORDS,
        _ => 40,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    /// A dispatch whose whole reach is told.
    Work,
    /// The state of a dispatch.
    Bound,
    Stop,
    /// A state no dispatch sees.
    Drawing,
    /// Nothing is played.
    Silent,
    /// A tape begins.
    Begin,
    /// What a row cannot go over.
    End,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    pub tape: usize,
    pub at: usize,
    pub n: usize,
    pub kind: Kind,
    /// Of a work: its touches, from and to.
    pub told: (usize, usize),
}

/// One argument of the compute root signature: the call that gave it.
#[derive(Clone, Copy, Debug)]
struct Arg {
    index: u32,
    /// The constants it gives (`first`, how many); none for every other kind.
    constants: (u32, u32),
    at: (usize, usize, usize),
}

/// What a dispatch runs with (its heaps are the row's).
#[derive(Clone, Default, Debug)]
pub(super) struct Bound {
    pipeline: u64,
    signature: u64,
    args: Vec<Arg>,
}

impl Bound {
    /// The call `item` gives a state.
    pub(super) fn take(&mut self, words: &[u64], item: &Item) {
        let head = words[item.at];
        let index = (head >> 32) as u32;
        match head as u8 {
            op::PIPELINE => self.pipeline = words[item.at + 1],
            op::SIGNATURE => {
                self.signature = words[item.at + 1];
                self.args.clear();
            }
            op::HEAPS => {}
            kind => {
                let constants = match kind {
                    op::CONSTANT => ((words[item.at + 1] >> 32) as u32, 1),
                    op::CONSTANTS => ((words[item.at + 1] >> 32) as u32, words[item.at + 1] as u32),
                    _ => (0, 0),
                };
                let (first, n) = constants;
                // (What it covers whole is gone; constants it leaves some of stay, ahead of it.)
                self.args.retain(|a| a.index != index || n > 0 && !(first <= a.constants.0 && a.constants.0 + a.constants.1 <= first + n));
                self.args.push(Arg { index, constants, at: (item.tape, item.at, item.n) });
            }
        }
    }

    /// Other view heaps are set: the tables in those before mean nothing.
    pub(super) fn other_heaps(&mut self, tapes: &[&[u64]]) {
        self.args.retain(|a| tapes[a.at.0][a.at.1] as u8 != op::TABLE);
    }

    /// This state, with what it has not set as `other` has it.
    pub(super) fn or(mut self, other: &Bound) -> Self {
        if self.signature == 0 {
            (self.signature, self.args) = (other.signature, other.args.clone());
        }
        if self.pipeline == 0 {
            self.pipeline = other.pipeline;
        }
        self
    }

    /// The calls that take a list from this state to `to`, which it then is.
    pub(super) fn go(&mut self, to: &Bound, tapes: &[&[u64]], out: &mut Vec<u64>) {
        if self.signature != to.signature {
            out.extend([u64::from(op::SIGNATURE), to.signature]);
            self.signature = to.signature;
            self.args.clear();
        }
        if self.pipeline != to.pipeline {
            out.extend([u64::from(op::PIPELINE), to.pipeline]);
            self.pipeline = to.pipeline;
        }
        let call = |a: &Arg| &tapes[a.at.0][a.at.1..a.at.1 + a.at.2];
        for (i, arg) in to.args.iter().enumerate() {
            if to.args[..i].iter().any(|a| a.index == arg.index) {
                continue;
            }
            let wanted = to.args[i..].iter().filter(|a| a.index == arg.index);
            let there = self.args.iter().filter(|a| a.index == arg.index);
            if wanted.clone().map(call).eq(there.map(call)) {
                continue;
            }
            self.args.retain(|a| a.index != arg.index);
            for a in wanted {
                out.extend_from_slice(call(a));
                self.args.push(*a);
            }
        }
    }
}

/// The levels of the dispatches that used a thing in one way: the highest among those of the stretch between two stops
/// they were last recorded in, and the highest among those before it (-1: none).
#[derive(Clone, Copy, Debug)]
struct Used {
    stretch: u32,
    now: i32,
    before: i32,
}

const NEVER: Used = Used { stretch: 0, now: -1, before: -1 };

impl Used {
    fn add(&mut self, stretch: u32, level: i32) {
        if stretch > self.stretch {
            self.before = self.before.max(self.now);
            self.now = level;
            self.stretch = stretch;
        } else {
            self.now = self.now.max(level);
        }
    }

    /// The highest of those recorded ahead of stretch `stretch`.
    fn ahead(&self, stretch: u32) -> i32 {
        if stretch > self.stretch { self.before.max(self.now) } else { self.before }
    }

    fn last(&self) -> i32 {
        self.before.max(self.now)
    }
}

/// Bytes, or a picture, that dispatches of the row touch.
#[derive(Clone, Copy, Debug)]
struct Thing {
    picture: bool,
    /// Bytes: from, to. A picture: its object, its address in title memory (0: none).
    a: u64,
    b: u64,
    /// A picture's texture on the host (0: not known).
    host: u64,
    written: Used,
    read: Used,
}

impl Thing {
    fn of(touch: &[u64]) -> Self {
        let picture = touch[0] & PICTURE != 0;
        Self { picture, a: touch[0] & (PLACED - 1), b: touch[1], host: if picture { touch[3] } else { 0 }, written: NEVER, read: NEVER }
    }

    fn meets(&self, other: &Self) -> bool {
        if self.picture != other.picture {
            return false;
        }
        if self.picture {
            self.a == other.a || self.b != 0 && self.b == other.b || self.host != 0 && self.host == other.host
        } else {
            self.a < other.b && other.a < self.b
        }
    }

    fn same(&self, other: &Self) -> bool {
        (self.picture, self.a, self.b, self.host) == (other.picture, other.a, other.b, other.host)
    }
}

const SYNC_ALL: u32 = 0x1;
const SYNC_COMPUTE: u32 = 0x80;
const SYNC_INDIRECT: u32 = 0x800;
const ACCESS_CONSTANT: u32 = 0x2;
const ACCESS_UNORDERED: u32 = 0x10;
const ACCESS_READ: u32 = 0x80;
const ACCESS_INDIRECT: u32 = 0x200;

/// What the stops of a row order, all of them together: the syncs before and after, the accesses before and after.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct All([u32; 4]);

impl All {
    fn take(&mut self, entry: &[u64]) {
        for (all, bits) in self.0.iter_mut().zip([entry[0] as u32, (entry[0] >> 32) as u32, entry[1] as u32, (entry[1] >> 32) as u32]) {
            *all |= bits;
        }
    }

    /// As one global barrier.
    fn words(&self) -> [u64; GLOBAL_WORDS] {
        let [a, b, c, d] = self.0;
        let [a, b] = [a, b].map(|sync| if sync & SYNC_ALL != 0 { SYNC_ALL } else { sync });
        [u64::from(a) | u64::from(b) << 32, u64::from(c) | u64::from(d) << 32]
    }

    /// Between two dispatches of the row, whose only neighbours are dispatches of the row. (Direct3D takes no sync
    /// whose own accesses are not among those named: one with records only where the row's stops order some.)
    fn inside(&self) -> Self {
        let named = self.0[2] | self.0[3];
        let (sync, records) = if named & ACCESS_INDIRECT != 0 { (SYNC_COMPUTE | SYNC_INDIRECT, ACCESS_INDIRECT) } else { (SYNC_COMPUTE, 0) };
        Self([sync, sync, ACCESS_UNORDERED | records, ACCESS_UNORDERED | ACCESS_READ | named & ACCESS_CONSTANT | records])
    }
}

/// The calls of the tapes, by what they are to a row, and the touches of its works.
fn items(tapes: &[&[u64]]) -> (Vec<Item>, Vec<(Thing, bool)>) {
    let mut out = Vec::new();
    let mut touches = Vec::new();
    for (tape, words) in tapes.iter().enumerate() {
        out.push(Item { tape, at: 0, n: 0, kind: Kind::Begin, told: (0, 0) });
        let mut at = 0;
        // (What was told of the next work: what its touches leave out, and where they begin.)
        let mut left = None;
        let mut from = touches.len();
        while at < words.len() {
            let n = length(words, at);
            let head = words[at];
            let flag = head & FLAG != 0;
            let kind = match head as u8 {
                op::DISPATCH | op::INDIRECT => match left.take() {
                    Some(left) if left & COMPUTE != 0 && left & HARD == 0 => Kind::Work,
                    _ => Kind::End,
                },
                op::TOUCH if flag => Kind::Silent,
                op::TOUCH => {
                    let mut out = left.unwrap_or(0) | words[at + 1] as u32;
                    for touch in words[at + 2..at + n].chunks_exact(4) {
                        // (Which texture of the host's a picture without an object is given is not told.)
                        out |= if touch[0] & PLACED != 0 { HARD } else { 0 };
                        touches.push((Thing::of(touch), touch[0] & WRITTEN != 0));
                    }
                    left = Some(out);
                    Kind::Silent
                }
                op::NOTE => Kind::Silent,
                op::HEAPS | op::PIPELINE => Kind::Bound,
                op::SIGNATURE | op::TABLE | op::CONSTANT | op::CONSTANTS | op::ROOT_CONSTANTS | op::ROOT_READ | op::ROOT_WRITE => {
                    if flag { Kind::Drawing } else { Kind::Bound }
                }
                op::TOPOLOGY | op::VIEWPORTS | op::SCISSORS | op::BLEND | op::STENCIL | op::INDEX_BUFFER | op::VERTEX_BUFFERS | op::TARGETS
                | op::DEPTH_BOUNDS | op::RATE => Kind::Drawing,
                op::BARRIER if plain(&words[at..at + n]) => Kind::Stop,
                _ => {
                    left = None;
                    Kind::End
                }
            };
            let told = if kind == Kind::Work { (from, touches.len()) } else { (0, 0) };
            if kind == Kind::Work || left.is_none() {
                from = touches.len();
            }
            out.push(Item { tape, at, n, kind, told });
            at += n;
        }
    }
    (out, touches)
}

/// The groups of a barrier call: their types and their barriers' words.
fn groups(call: &[u64]) -> impl Iterator<Item = (u32, &[u64])> {
    let mut at = 1;
    (0..call[0] >> 32).map(move |_| {
        let (kind, n) = (call[at] as u32, (call[at] >> 32) as usize);
        let words = (n * barrier_bytes(kind)).div_ceil(8);
        at += 1 + words;
        (kind, &call[at - words..at])
    })
}

/// Whether a barrier call says what it orders: global and texture barriers, none of them with any access (0), with none
/// (a texture that takes over memory) or from or to no sync.
fn plain(call: &[u64]) -> bool {
    const NO_ACCESS: u32 = 1 << 31;
    let named = |e: &[u64]| [e[0] as u32, (e[0] >> 32) as u32, e[1] as u32, (e[1] >> 32) as u32].iter().all(|&x| x != 0 && x != NO_ACCESS);
    groups(call).all(|(kind, words)| match kind {
        GLOBAL => words.chunks_exact(GLOBAL_WORDS).all(named),
        TEXTURE => words.chunks_exact(TEXTURE_WORDS).all(named),
        _ => false,
    })
}

/// What was done, for the report.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Done {
    pub rows: u32,
    pub works: u32,
    pub stops: u32,
    pub left: u32,
}

/// The tapes of one row with the dispatches that do not need each other side by side; `None` where nothing is gained.
pub(super) fn aside(tapes: &[&[u64]], done: &mut Done) -> Option<Vec<Piece>> {
    let (items, touches) = items(tapes);
    let mut out = Vec::new();
    let mut state = Bound::default();
    let mut heaps: &[u64] = &[];
    // The items not yet given out begin here.
    let mut from = 0;
    let mut any = false;
    let mut i = 0;
    while i < items.len() {
        // The row that begins with the next work: up to what ends it, or to heaps that are not those it began with.
        let Some(first) = (i..items.len()).find(|&j| items[j].kind == Kind::Work) else { break };
        for item in &items[i..first] {
            follow(&mut state, &mut heaps, tapes, item);
        }
        let mut end = first;
        while end < items.len() && items[end].kind != Kind::End && !other_heaps(heaps, tapes, &items[end]) {
            end += 1;
        }
        let last = (first..end).rev().find(|&j| items[j].kind == Kind::Work).unwrap_or(first);
        // (The states and stops between the work before the row and its first are the row's.)
        let begin = (from..first).rev().find(|&j| matches!(items[j].kind, Kind::End | Kind::Work)).map_or(from, |j| j + 1);
        let part = Part { items: &items[begin..end], first: first - begin, last: last - begin };
        if let Some(row) = Row::of(tapes, &part, &touches, &state) {
            same(&mut out, &items[from..begin]);
            row.play(tapes, &part, &state, &mut out, done);
            from = end;
            any = true;
        }
        for item in &items[first..end] {
            follow(&mut state, &mut heaps, tapes, item);
        }
        i = end.max(first + 1);
    }
    if !any {
        return None;
    }
    same(&mut out, &items[from..]);
    Some(out)
}

/// The state behind `item`.
fn follow<'a>(state: &mut Bound, heaps: &mut &'a [u64], tapes: &[&'a [u64]], item: &Item) {
    if item.kind == Kind::Bound {
        let words = tapes[item.tape];
        if words[item.at] as u8 == op::HEAPS {
            *heaps = &words[item.at..item.at + item.n];
        }
        state.take(words, item);
    }
}

fn other_heaps(heaps: &[u64], tapes: &[&[u64]], item: &Item) -> bool {
    let call = &tapes[item.tape][item.at..item.at + item.n];
    item.kind == Kind::Bound && call[0] as u8 == op::HEAPS && call != heaps
}

/// `items` as they are.
fn same(out: &mut Vec<Piece>, items: &[Item]) {
    for item in items {
        if item.kind == Kind::Begin {
            out.push(Piece::Begin);
        } else if item.kind != Kind::Silent {
            match out.last_mut() {
                Some(Piece::Same(tape, _, to)) if *tape == item.tape && *to == item.at => *to = item.at + item.n,
                _ => out.push(Piece::Same(item.tape, item.at, item.at + item.n)),
            }
        }
    }
}

/// The calls of a row, and which of them are its first and its last work.
struct Part<'a> {
    items: &'a [Item],
    first: usize,
    last: usize,
}

/// A row, worked out.
struct Row {
    /// Its works: their item, level, stretch and state.
    works: Vec<(usize, i32, u32, Bound)>,
    levels: i32,
    /// Its pictures' turns: the stop they stand at (that ahead of the level of its number) and their words.
    turns: Vec<(i32, [u64; TEXTURE_WORDS])>,
    all: All,
    stops: u32,
    /// Whether a stop stands ahead of it.
    led: bool,
    /// Whether the last level holds a dispatch a stop of the title's stands behind.
    owed: bool,
}

impl Row {
    /// The row `part`, `state` that at its first work. `None` where its order gives as few stops.
    fn of(tapes: &[&[u64]], part: &Part, touches: &[(Thing, bool)], state: &Bound) -> Option<Self> {
        let Part { items, first, last } = *part;
        let led = items[..first].iter().any(|x| x.kind == Kind::Stop);
        let mut row = Self { works: Vec::new(), levels: 0, turns: Vec::new(), all: All::default(), stops: u32::from(led), led, owed: false };
        let mut state = state.clone();
        let mut things: Vec<Thing> = Vec::new();
        let mut turned: Vec<(u64, i32)> = Vec::new();
        // (With no stop ahead of it the row's first stretch runs beside what is before it, and what comes behind a stop
        // of the row's has to wait for that.)
        let floor = |stretch: u32| i32::from(!led && stretch > 0);
        let (mut stretch, mut since) = (0u32, false);
        for (i, item) in items.iter().enumerate() {
            let words = &tapes[item.tape][item.at..item.at + item.n];
            match item.kind {
                Kind::Bound if i > first => state.take(tapes[item.tape], item),
                Kind::Work => {
                    let touches = &touches[item.told.0..item.told.1];
                    let mut level = floor(stretch);
                    for (thing, written) in touches {
                        for seen in things.iter().filter(|s| s.meets(thing)) {
                            level = level.max(seen.written.ahead(stretch) + 1);
                            if *written {
                                level = level.max(seen.read.ahead(stretch) + 1);
                            }
                        }
                        if thing.host != 0 {
                            for &(_, at) in turned.iter().filter(|t| t.0 == thing.host) {
                                level = level.max(at);
                            }
                        }
                    }
                    for &(thing, written) in touches {
                        let at = match things.iter().position(|s| s.same(&thing)) {
                            Some(at) => at,
                            None => {
                                things.push(thing);
                                things.len() - 1
                            }
                        };
                        if written { things[at].written.add(stretch, level) } else { things[at].read.add(stretch, level) }
                    }
                    row.levels = row.levels.max(level + 1);
                    row.works.push((i, level, stretch, state.clone()));
                    since = true;
                }
                Kind::Stop => {
                    if since {
                        stretch += 1;
                        row.stops += 1;
                        since = false;
                    }
                    for (kind, entries) in groups(words) {
                        if kind == GLOBAL {
                            entries.chunks_exact(GLOBAL_WORDS).for_each(|e| row.all.take(e));
                            continue;
                        }
                        for e in entries.chunks_exact(TEXTURE_WORDS) {
                            // (What it orders holds for what stands around it, whichever picture it names.)
                            row.all.take(e);
                            let host = e[3];
                            let used = things.iter().filter(|s| s.picture && s.host == host).map(|s| s.written.last().max(s.read.last()) + 1);
                            let before = turned.iter().filter(|t| t.0 == host).map(|t| t.1);
                            let at = used.chain(before).fold(floor(stretch), i32::max);
                            // (Behind the last work it stands behind them all.)
                            let at = if i > last { row.levels.max(at) } else { at };
                            turned.push((host, at));
                            row.turns.push((at, e.try_into().unwrap_or_default()));
                        }
                    }
                }
                _ => {}
            }
        }
        let stretch = row.works.last().map_or(0, |w| w.2);
        let trailing = items[last..].iter().any(|x| x.kind == Kind::Stop);
        row.owed = trailing || row.turns.iter().any(|t| t.0 >= row.levels) || row.works.iter().any(|w| w.1 + 1 == row.levels && w.2 < stretch);
        (row.works.len() > 1 && row.made() < row.stops).then_some(row)
    }

    /// Its stops.
    fn made(&self) -> u32 {
        self.levels as u32 - 1 + u32::from(self.led) + u32::from(self.owed)
    }

    /// The stop ahead of level `at`, ordering `all`.
    fn stop(&self, at: i32, all: All, words: &mut Vec<u64>) {
        let turns: Vec<_> = self.turns.iter().filter(|t| t.0 == at).map(|t| t.1).collect();
        // (One picture's turns one after another are calls of their own.)
        let mut rest = &turns[..];
        let mut said = false;
        while !rest.is_empty() || !said {
            let n = (1..rest.len()).find(|&n| rest[..n].iter().any(|t| t[3] == rest[n][3])).unwrap_or(rest.len());
            words.push(u64::from(op::BARRIER) | (u64::from(!said) + u64::from(n > 0)) << 32);
            if !said {
                words.push(u64::from(GLOBAL) | 1 << 32);
                words.extend(all.words());
                said = true;
            }
            if n > 0 {
                words.push(u64::from(TEXTURE) | (n as u64) << 32);
                rest[..n].iter().for_each(|t| words.extend(t));
            }
            rest = &rest[n..];
        }
    }

    /// `before`: the state at the first work.
    fn play(&self, tapes: &[&[u64]], part: &Part, before: &Bound, out: &mut Vec<Piece>, done: &mut Done) {
        let Part { items, first, last } = *part;
        let but_stops = |items: &[Item]| -> Vec<Item> { items.iter().filter(|x| x.kind != Kind::Stop).copied().collect() };
        same(out, &but_stops(&items[..first]));
        let mut words = Vec::new();
        let mut state = before.clone();
        let mut outer = true;
        for level in 0..self.levels {
            if level > 0 || self.led {
                // (The first also orders what is before the row, and the last what is behind it.)
                let outer = std::mem::take(&mut outer) || !self.owed && level + 1 == self.levels;
                self.stop(level, if outer { self.all } else { self.all.inside() }, &mut words);
            }
            for (i, _, _, wanted) in self.works.iter().filter(|w| w.1 == level) {
                state.go(wanted, tapes, &mut words);
                let item = &items[*i];
                words.extend_from_slice(&tapes[item.tape][item.at..item.at + item.n]);
            }
        }
        if self.owed {
            self.stop(self.levels, self.all, &mut words);
        }
        // The state behind the last work as recorded, and what was set for draws, each in its tape.
        if let Some((_, _, _, end)) = self.works.last() {
            state.go(end, tapes, &mut words);
        }
        out.push(Piece::Made(words));
        let drawing: Vec<Item> = items[first..last].iter().filter(|x| matches!(x.kind, Kind::Drawing | Kind::Begin)).copied().collect();
        same(out, &drawing);
        same(out, &but_stops(&items[last + 1..]));
        done.rows += 1;
        done.works += self.works.len() as u32;
        done.stops += self.stops;
        done.left += self.made();
    }
}

#[cfg(test)]
#[path = "aside_test.rs"]
pub(super) mod tests;
