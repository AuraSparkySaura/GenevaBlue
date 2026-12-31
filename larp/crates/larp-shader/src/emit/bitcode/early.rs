//! geneva (25 Dec 2026): [`EARLY`]: a read goes up to where its address is first known, and stands there with the
//! others known by then.
//!
//! The console's compiler puts a read next to what wants it, often behind a branch, and its cards run on past a
//! read until its value is used. Intel's compiler moves no read over a branch. A thread of a vertex program stood
//! still for 20 to 50 reads one after the other, of which seven follow from each other, and only so many vertices
//! are under way at a time: while the title's streets were drawn the card waited for them half the time.
//!
//! No value changes, nothing is read that was not read before, and no way through the program gets more waits:
//!
//! - A read goes up only to join a wait: the block it goes to reads at least as often, one after the other, as its
//!   address takes there. (Half of a block's reads gone up to a wait of their own left the other half's behind: a
//!   quarter slower.)
//! - A read moves into a block that every way to it leads through, over blocks that write no memory it could have
//!   seen, never into or out of a loop.
//! - Where that block does not always lead to the read, one condition may stand between them ([`PAST`]). The read
//!   then goes by a view that is there on every path (the host's own lists), or its address is picked by that
//!   condition: the read's own if it holds, else one that has been read on every way there.
//! - A read the lanes share must not become one of each lane: the card gets a shared one with a single message. So
//!   its address is never picked by a condition the lanes may differ in.
//! - What waits for its use takes registers, and a program that runs out of them writes them to memory: a read is
//!   not carried past a block that is crowded ([`ROOM`]). The count is ours, not the compiler's; the bound is where
//!   the compiled programs measured stopped growing.

use std::collections::HashMap;

use super::opt::{Effect, Tree};
use super::{Bin, Const, Inst, Module, Op, Term, TypeDef, V, for_each_operand, successors};
use crate::emit::shader::USER_DATA_SPACE;

/// The registers (of 32 bytes, 128 to a thread) the values alive at once may take where a read is carried past.
const ROOM: f32 = 90.0;
/// The conditions a read may be carried over.
const PAST: usize = 1;
/// The most instructions that go up with a read for its address.
const WITH: usize = 40;

/// What a handle is of.
#[derive(Debug, Clone, Copy, PartialEq)]
enum View {
    /// One that is there on every path, and whose end the card keeps.
    Sure,
    /// A root descriptor (by its binding): there where the program reads it, and without an end.
    Root(u32),
    /// The view of the heap in a slot, and what it is read as.
    Heap(V, V),
    Other,
}

/// How a read is made safe where the program as written would not have got to it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    AsItIs,
    /// This offset where the condition fails.
    Offset(V),
    /// This slot where the condition fails.
    Slot(V),
}

/// Somewhere a read can go.
struct Place {
    to: usize,
    /// What its address needs that is made further down, in order.
    with: Vec<u32>,
    when: Option<(V, bool)>,
    how: How,
    /// The blocks it is carried past.
    past: Vec<usize>,
}

/// The program's branches.
struct Shape {
    tree: Tree,
    /// Per block, when a walk down the dominator tree comes to it and leaves it.
    span: Vec<(u32, u32)>,
    /// Per block: the head of the innermost loop it is in.
    inner: Vec<Option<usize>>,
    /// Per block: the next one every way on from it goes through (`blocks.len()`: the end), and its place in the
    /// order that was found in (`usize::MAX`: the end is not reached).
    post: Vec<usize>,
    post_at: Vec<usize>,
}

impl Shape {
    fn of(m: &Module) -> Shape {
        let tree = m.dominator_tree();
        let n = m.blocks.len();
        let mut children = vec![Vec::new(); n];
        for &b in &tree.order[1..] {
            children[tree.idom[b]].push(b);
        }
        let mut span = vec![(u32::MAX, 0); n];
        let mut clock = 0;
        let mut stack = vec![(tree.order[0], 0usize)];
        span[tree.order[0]].0 = 0;
        while let Some(top) = stack.last_mut() {
            let (b, k) = *top;
            top.1 += 1;
            clock += 1;
            match children[b].get(k) {
                Some(&c) => {
                    span[c].0 = clock;
                    stack.push((c, 0));
                }
                None => {
                    span[b].1 = clock;
                    stack.pop();
                }
            }
        }
        let dominates = |a: usize, b: usize| span[a].0 <= span[b].0 && span[b].1 <= span[a].1;
        let mut size = vec![usize::MAX; n];
        let mut inner = vec![None; n];
        let mut bodies: HashMap<usize, Vec<bool>> = HashMap::new();
        for &b in &tree.order {
            for &h in successors(m.blocks[b].term).iter() {
                if dominates(h, b) {
                    let body = bodies.entry(h).or_insert_with(|| {
                        let mut v = vec![false; n];
                        v[h] = true;
                        v
                    });
                    let mut stack = vec![b];
                    while let Some(x) = stack.pop() {
                        if !body[x] {
                            body[x] = true;
                            stack.extend(tree.preds[x].iter().copied());
                        }
                    }
                }
            }
        }
        for (&h, body) in &bodies {
            let count = body.iter().filter(|&&x| x).count();
            for b in (0..n).filter(|&b| body[b]) {
                // (two loops of one size are not one inside the other)
                if count < size[b] {
                    (size[b], inner[b]) = (count, Some(h));
                }
            }
        }
        // The other way round, from the ends.
        let ends: Vec<usize> = tree.order.iter().copied().filter(|&b| successors(m.blocks[b].term).is_empty()).collect();
        let mut seen = vec![false; n];
        let mut back = Vec::new();
        for &e in &ends {
            if seen[e] {
                continue;
            }
            seen[e] = true;
            let mut stack = vec![(e, 0usize)];
            while let Some(top) = stack.last_mut() {
                let (b, k) = *top;
                top.1 += 1;
                match tree.preds[b].get(k) {
                    Some(&p) if !seen[p] => {
                        seen[p] = true;
                        stack.push((p, 0));
                    }
                    Some(_) => {}
                    None => {
                        back.push(b);
                        stack.pop();
                    }
                }
            }
        }
        back.reverse();
        let mut post_at = vec![usize::MAX; n + 1];
        post_at[n] = 0;
        for (k, &b) in back.iter().enumerate() {
            post_at[b] = k + 1;
        }
        let mut post = vec![usize::MAX; n + 1];
        post[n] = n;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in &back {
                let next = successors(m.blocks[b].term);
                let mut new = if next.is_empty() { n } else { usize::MAX };
                for &s in next.iter() {
                    if post[s] == usize::MAX {
                        continue;
                    }
                    if new == usize::MAX {
                        new = s;
                        continue;
                    }
                    let (mut x, mut y) = (s, new);
                    while x != y {
                        while post_at[x] > post_at[y] {
                            x = post[x];
                        }
                        while post_at[y] > post_at[x] {
                            y = post[y];
                        }
                    }
                    new = x;
                }
                if post[b] != new {
                    post[b] = new;
                    changed = true;
                }
            }
        }
        Shape { tree, span, inner, post, post_at }
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        self.span[a].0 <= self.span[b].0 && self.span[b].1 <= self.span[a].1
    }

    /// Whether every way on from `b` goes through `a`.
    fn always_after(&self, a: usize, mut b: usize) -> bool {
        if self.post_at[a] == usize::MAX || self.post_at[b] == usize::MAX {
            return false;
        }
        while self.post_at[b] > self.post_at[a] {
            b = self.post[b];
        }
        a == b
    }

    /// The blocks a way from `a` to `b` can come by, `a` being on every way to `b`; neither of the two.
    fn between(&self, a: usize, b: usize) -> Vec<usize> {
        let mut seen = vec![a, b];
        let mut stack = self.tree.preds[b].clone();
        while let Some(x) = stack.pop() {
            if !seen.contains(&x) {
                seen.push(x);
                stack.extend(self.tree.preds[x].iter().copied());
            }
        }
        seen.split_off(2)
    }
}

/// The reads of a block a thread waits for one after the other.
struct Waits {
    /// Per instruction: those it stands behind, itself among them (none: not in it).
    of: HashMap<u32, u32>,
    all: u32,
}

impl Waits {
    fn before(&self, v: V) -> u32 {
        match v {
            V::Inst(i) => self.of.get(&i).copied().unwrap_or(0),
            _ => 0,
        }
    }
}

/// What is known of each instruction while reads move.
struct Known {
    /// Its block (`usize::MAX`: none).
    at: Vec<usize>,
    /// The lanes hold one value.
    even: Vec<bool>,
    /// The instruction whose registers hold it (a read's own for its parts).
    of: Vec<u32>,
    /// The registers it takes.
    size: Vec<f32>,
}

impl Module {
    /// [`EARLY`], for a program that runs `lanes` lanes to a thread. Returns whether anything changed.
    ///
    /// [`EARLY`]: super::opt::EARLY
    pub(crate) fn early(&mut self, lanes: u32) -> bool {
        if self.blocks.len() < 2 {
            return false;
        }
        let effects = self.effects();
        let every = !self.stores_to_buffers();
        let writing: Vec<bool> = self.funcs.iter().zip(&effects).map(|(f, e)| *e == Effect::Writes && !out_of_memory(&f.name)).collect();
        let writes = |m: &Module, i: u32| match &m.insts[i as usize].op {
            Op::Call(f, _) => writing[*f as usize],
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            _ => false,
        };
        let quiet = !self.blocks.iter().flat_map(|b| &b.body).any(|&i| writes(self, i));
        let shape = Shape::of(self);
        let written: Vec<bool> = self.blocks.iter().map(|b| b.body.iter().any(|&i| writes(self, i))).collect();
        let mut known = self.known(&shape, &effects, lanes);
        let mut crowd = self.crowd(&shape.tree, &known);
        let mut waits: Vec<Waits> = (0..self.blocks.len()).map(|b| self.waits(b)).collect();
        let mut changed = false;
        for &b in &shape.tree.order {
            let mut behind = false;
            for i in self.blocks[b].body.clone() {
                if known.at[i as usize] != b {
                    continue;
                }
                behind |= writes(self, i);
                if !self.goes_up(i) {
                    continue;
                }
                let free = quiet || self.fixed_read(i, every) || self.class(&effects, i) == Effect::Pure;
                if behind && !free {
                    continue;
                }
                let places = self.places(&shape, &effects, &known, &written, i, b, free);
                let cost = known.size[i as usize];
                let place = places.into_iter().rev().find(|p| {
                    self.joins(&waits[p.to], i, p) && p.past.iter().chain([&p.to]).all(|&x| crowd[x] + cost <= ROOM)
                });
                let Some(place) = place else { continue };
                let mut touched: Vec<usize> = place.with.iter().map(|&x| known.at[x as usize]).chain([b, place.to]).collect();
                self.carry(&mut known, i, place);
                touched.sort_unstable();
                touched.dedup();
                for x in touched {
                    waits[x] = self.waits(x);
                }
                crowd = self.crowd(&shape.tree, &known);
                changed = true;
            }
        }
        changed
    }

    /// Whether `i` is a read this moves: of a buffer, of constants, or of a texture at a place and a size it names
    /// itself (one that takes its size from the neighbouring pixels stays among them).
    fn goes_up(&self, i: u32) -> bool {
        let Op::Call(f, _) = &self.insts[i as usize].op else {
            return false;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        ["rawBufferLoad", "bufferLoad", "cbufferLoadLegacy", "textureLoad", "sampleLevel", "sampleGrad", "sampleCmpLevelZero", "textureGather"]
            .iter()
            .any(|n| name.starts_with(n))
    }

    /// The places above its block `b` that the read `i` can go to, the nearest first.
    #[allow(clippy::too_many_arguments)]
    fn places(&self, shape: &Shape, effects: &[Effect], known: &Known, written: &[bool], i: u32, b: usize, free: bool) -> Vec<Place> {
        let mut places = Vec::new();
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return places;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let raw = name.starts_with("dx.op.rawBufferLoad");
        // (a read past the end of one of these gives zeros)
        let ends = raw || name.starts_with("dx.op.bufferLoad") || name.starts_with("dx.op.cbufferLoadLegacy");
        let dwords = self.dwords_read(i);
        let (mut t, mut past, mut when) = (b, Vec::new(), Vec::new());
        while t != shape.tree.order[0] {
            let up = shape.tree.idom[t];
            if shape.inner[up] != shape.inner[b] {
                break;
            }
            if !shape.always_after(t, up) {
                match self.blocks[up].term {
                    Some(Term::CondBr(c, yes, no)) if shape.tree.preds[t] == [up] && (yes == t) != (no == t) => {
                        when.push((c, yes == t));
                    }
                    _ => break,
                }
                if when.len() > PAST {
                    break;
                }
            }
            if t != b {
                past.push(t);
            }
            for x in shape.between(up, t) {
                if !past.contains(&x) {
                    past.push(x);
                }
            }
            if !free && past.iter().any(|&x| written[x]) {
                break;
            }
            t = up;
            let mut with = Vec::new();
            if !args.iter().all(|&v| self.known_at(shape, effects, known, v, t, &mut with, 0)) || with.len() > WITH {
                break;
            }
            let mut how = How::AsItIs;
            if let Some(&(c, _)) = when.first() {
                if !self.known_at(shape, effects, known, c, t, &mut with, 0) || with.len() > WITH {
                    continue;
                }
                // (nor may what its address is made of be read there by a view that is not sure to be one)
                if with.iter().any(|&x| self.by_a_view(x) && !shape.always_after(known.at[x as usize], t)) {
                    continue;
                }
                let even = |v: V| !matches!(v, V::Inst(x) if !known.even[x as usize]);
                // (what one lane alone holds must not pick an address all share)
                let like = |own: V, other: V| !even(own) || even(c) && even(other);
                let found = match self.view(args[1]) {
                    View::Sure if ends => Some(How::AsItIs),
                    // (a root descriptor has no end: a place read there before, and as much of it)
                    View::Root(bind) if raw => self
                        .read_above(shape, t, |view, offset, n| (view == View::Root(bind) && n >= dwords && like(args[2], offset)).then_some(offset))
                        .map(How::Offset),
                    View::Heap(slot, kind) if raw => self
                        .read_above(shape, t, |view, _, _| (view == View::Heap(slot, kind)).then_some(slot))
                        .map(|_| How::AsItIs)
                        .or_else(|| {
                            self.read_above(shape, t, |view, _, _| match view {
                                View::Heap(other, k) if k == kind && like(slot, other) => Some(other),
                                _ => None,
                            })
                            .map(How::Slot)
                        }),
                    _ => None,
                };
                let Some(found) = found else { continue };
                how = found;
            }
            places.push(Place { to: t, with, when: when.first().copied(), how, past: past.clone() });
        }
        places
    }

    /// Whether a thread waits for the call `i`: a read of memory (the user data comes with the thread).
    fn waited_for(&self, i: u32) -> bool {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        if name.starts_with("cbufferLoadLegacy") {
            return self.view(args[1]) != View::Sure;
        }
        ["rawBufferLoad", "bufferLoad", "textureLoad", "textureGather", "sample"].iter().any(|n| name.starts_with(n))
    }

    fn waits(&self, b: usize) -> Waits {
        let mut w = Waits { of: HashMap::new(), all: 0 };
        for &i in &self.blocks[b].body {
            let mut n = 0;
            for_each_operand(&self.insts[i as usize].op, |v| n = n.max(w.before(v)));
            n += u32::from(self.waited_for(i));
            if n > 0 {
                w.of.insert(i, n);
                w.all = w.all.max(n);
            }
        }
        w
    }

    /// Whether the read `i` at `place`, a block with the waits `there`, is over with one of them.
    fn joins(&self, there: &Waits, i: u32, place: &Place) -> bool {
        let mut on_the_way: HashMap<u32, u32> = HashMap::new();
        for &x in &place.with {
            let mut n = 0;
            for_each_operand(&self.insts[x as usize].op, |v| {
                let made = match v {
                    V::Inst(y) => on_the_way.get(&y).copied().unwrap_or(0),
                    _ => 0,
                };
                n = n.max(there.before(v)).max(made);
            });
            on_the_way.insert(x, n + u32::from(self.waited_for(x)));
        }
        let before = |v: V| match v {
            V::Inst(y) => there.before(v).max(on_the_way.get(&y).copied().unwrap_or(0)),
            _ => 0,
        };
        let mut n = 0;
        for_each_operand(&self.insts[i as usize].op, |v| n = n.max(before(v)));
        if let (Some((c, _)), How::Offset(safe) | How::Slot(safe)) = (place.when, place.how) {
            n = n.max(before(c)).max(before(safe));
        }
        n < there.all
    }

    /// Of the raw buffer reads on every way to the end of block `t`: the first `f` gives something for, by its
    /// view, its offset and its dwords.
    fn read_above(&self, shape: &Shape, mut t: usize, f: impl Fn(View, V, f32) -> Option<V>) -> Option<V> {
        loop {
            for &i in &self.blocks[t].body {
                if let Op::Call(g, args) = &self.insts[i as usize].op
                    && self.funcs[*g as usize].name.starts_with("dx.op.rawBufferLoad")
                    && let Some(v) = f(self.view(args[1]), args[2], self.dwords_read(i))
                {
                    return Some(v);
                }
            }
            let up = shape.tree.idom[t];
            if up == t {
                return None;
            }
            t = up;
        }
    }

    /// Whether `v` is known at the end of block `t`, with the instructions `with` brought up there.
    #[allow(clippy::too_many_arguments)]
    fn known_at(&self, shape: &Shape, effects: &[Effect], known: &Known, v: V, t: usize, with: &mut Vec<u32>, deep: u32) -> bool {
        let V::Inst(i) = v else { return true };
        let at = known.at[i as usize];
        if at != usize::MAX && shape.dominates(at, t) || with.contains(&i) {
            return true;
        }
        if at == usize::MAX || deep > 60 || with.len() > WITH || !self.same_anywhere(effects, i) {
            return false;
        }
        let mut all = true;
        for_each_operand(&self.insts[i as usize].op, |x| all = all && self.known_at(shape, effects, known, x, t, with, deep + 1));
        if all {
            with.push(i);
        }
        all
    }

    /// Whether `i` gives the same wherever it stands (what looks at neighbouring pixels does not).
    fn same_anywhere(&self, effects: &[Effect], i: u32) -> bool {
        self.class(effects, i) == Effect::Pure
            && match &self.insts[i as usize].op {
                Op::Call(f, _) => {
                    let name = self.funcs[*f as usize].name.as_str();
                    let name = name.strip_prefix("dx.op.").unwrap_or(name);
                    !["deriv", "calculateLOD", "eval", "quad", "wave", "rayQuery", "allocate"].iter().any(|n| name.starts_with(n))
                }
                _ => true,
            }
    }

    /// Whether `i` reads constants, or a view's size, by a view that may be none where the program does not come to it.
    fn by_a_view(&self, i: u32) -> bool {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return false;
        };
        let name = self.funcs[*f as usize].name.as_str();
        ["dx.op.cbufferLoadLegacy", "dx.op.getDimensions"].iter().any(|n| name.starts_with(n)) && self.view(args[1]) != View::Sure
    }

    fn call_of(&self, v: V, name: &str) -> Option<&[V]> {
        let V::Inst(a) = v else { return None };
        match &self.insts[a as usize].op {
            Op::Call(f, args) if self.funcs[*f as usize].name == name => Some(args),
            _ => None,
        }
    }

    fn view(&self, handle: V) -> View {
        if matches!(handle, V::Inst(h) if self.certain.contains(&h)) {
            return View::Sure;
        }
        let Some(&[_, made, kind]) = self.call_of(handle, "dx.op.annotateHandle") else {
            return View::Other;
        };
        if let Some(args) = self.call_of(made, "dx.op.createHandleFromHeap") {
            return View::Heap(args[1], kind);
        }
        let Some(args) = self.call_of(made, "dx.op.createHandleFromBinding") else {
            return View::Other;
        };
        let V::Const(bind) = args[1] else { return View::Other };
        let Const::Aggregate(fields) = &self.consts[bind as usize].1 else {
            return View::Other;
        };
        let field = |n: usize| match fields.get(n).map(|&f| &self.consts[f as usize].1) {
            Some(Const::Int(x)) => *x as u32,
            _ => u32::MAX,
        };
        // (the user data: a block of the host's own, read at places that are in it)
        if field(3) == 2 && field(2) == USER_DATA_SPACE { View::Sure } else { View::Root(bind) }
    }

    /// Moves the read `i` to `place`.
    fn carry(&mut self, known: &mut Known, i: u32, place: Place) {
        let Place { to, with, when, how, .. } = place;
        for &x in with.iter().chain([&i]) {
            let from = std::mem::replace(&mut known.at[x as usize], to);
            self.blocks[from].body.retain(|&k| k != x);
        }
        self.blocks[to].body.extend(with);
        let first = self.insts.len();
        if let (Some((c, holds)), true) = (when, how != How::AsItIs) {
            let c = if holds {
                c
            } else {
                let t = self.bool(true);
                self.bin(to, Bin::Xor, c, t)
            };
            let Op::Call(_, args) = &self.insts[i as usize].op else { unreachable!("a read") };
            let (handle, offset) = (args[1], args[2]);
            match how {
                How::AsItIs => {}
                How::Offset(safe) => {
                    let picked = self.select(to, c, offset, safe);
                    if let Op::Call(_, args) = &mut self.insts[i as usize].op {
                        args[2] = picked;
                    }
                }
                How::Slot(safe) => {
                    let View::Heap(slot, _) = self.view(handle) else { unreachable!("a view of the heap") };
                    let picked = self.select(to, c, slot, safe);
                    let V::Inst(h) = handle else { unreachable!("a handle") };
                    let Op::Call(_, args) = &self.insts[h as usize].op else { unreachable!("a handle") };
                    let V::Inst(made) = args[1] else { unreachable!("a handle") };
                    let again = |m: &mut Module, x: u32, n: usize, v: V| {
                        let Inst { ty, op } = m.insts[x as usize].clone();
                        let Op::Call(f, mut args) = op else { unreachable!("a handle") };
                        args[n] = v;
                        m.push(to, ty, Op::Call(f, args))
                    };
                    let made = again(self, made, 1, picked);
                    let view = again(self, h, 1, made);
                    if let Op::Call(_, args) = &mut self.insts[i as usize].op {
                        args[1] = view;
                    }
                }
            }
        }
        self.blocks[to].body.push(i);
        for x in first..self.insts.len() {
            let mut even = true;
            for_each_operand(&self.insts[x].op, |v| even &= !matches!(v, V::Inst(y) if !known.even[y as usize]));
            known.at.push(to);
            known.even.push(even);
            known.of.push(x as u32);
            // (a condition, a slot or a handle: an eighth where the lanes share it)
            known.size.push(if even { 0.125 } else { 1.0 });
        }
    }

    fn known(&self, shape: &Shape, effects: &[Effect], lanes: u32) -> Known {
        let n = self.insts.len();
        let mut known = Known { at: vec![usize::MAX; n], even: vec![false; n], of: (0..n as u32).collect(), size: vec![0.0; n] };
        for &b in &shape.tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                known.at[i as usize] = b;
            }
        }
        // The conditions that decide by which way a join is come to (none: a loop's head).
        let mut ways: HashMap<usize, Option<Vec<V>>> = HashMap::new();
        for &b in shape.tree.order.iter().filter(|&&b| !self.blocks[b].phis.is_empty()) {
            let up = shape.tree.idom[b];
            let head = shape.inner[b] == Some(b) || shape.tree.preds[b].iter().any(|&p| shape.dominates(b, p));
            ways.insert(b, (!head).then(|| {
                let on = shape.between(up, b).into_iter().chain([up]);
                on.filter_map(|x| match self.blocks[x].term {
                    Some(Term::CondBr(c, ..)) => Some(c),
                    _ => None,
                })
                .collect()
            }));
        }
        // (what is made of an instruction further down only a loop's head is, which is none)
        for _ in 0..2 {
            for &b in &shape.tree.order {
                for &i in &self.blocks[b].phis {
                    let even = |v: V| !matches!(v, V::Inst(x) if !known.even[x as usize]);
                    let mut all = ways[&b].as_ref().is_some_and(|w| w.iter().all(|&c| even(c)));
                    for_each_operand(&self.insts[i as usize].op, |v| all &= even(v));
                    known.even[i as usize] = all;
                }
                for &i in &self.blocks[b].body {
                    let op = &self.insts[i as usize].op;
                    let own = match (op, self.class(effects, i)) {
                        (Op::Call(f, _), Effect::Pure) => !self.of_a_thread(*f),
                        (Op::Call(f, _), Effect::Lanes) => {
                            let name = self.funcs[*f as usize].name.as_str();
                            if ["dx.op.waveReadLaneFirst", "dx.op.waveActive", "dx.op.waveAll", "dx.op.waveAny"].iter().any(|n| name.starts_with(n)) {
                                known.even[i as usize] = true;
                                continue;
                            }
                            false
                        }
                        (_, Effect::Pure) => true,
                        (_, Effect::Reads) => self.goes_up(i),
                        _ => false,
                    };
                    let mut all = own;
                    for_each_operand(op, |v| all &= !matches!(v, V::Inst(x) if !known.even[x as usize]));
                    known.even[i as usize] = all;
                }
            }
        }
        for i in 0..n {
            // (One the clean-up took out is in no block, and the function it names may be gone too.)
            if known.at[i] == usize::MAX {
                continue;
            }
            let inst = &self.insts[i];
            if let Op::Extract(V::Inst(x), _) = inst.op {
                known.of[i] = x;
            }
            let dwords = match &self.types[inst.ty.0 as usize] {
                TypeDef::Void => 0.0,
                TypeDef::Int(1) => 0.125,
                TypeDef::Int(8 | 16) => 0.5,
                TypeDef::Int(64) | TypeDef::Double => 2.0,
                TypeDef::Struct(..) => self.dwords_read(i as u32),
                _ => 1.0,
            };
            known.size[i] = if known.even[i] { dwords / 8.0 } else { dwords * lanes as f32 / 8.0 };
        }
        // (a part of a part: a 64-bit number read whole)
        for i in 0..n {
            let mut x = known.of[i];
            while known.of[x as usize] != x {
                x = known.of[x as usize];
            }
            known.of[i] = x;
        }
        known
    }

    /// The dwords an instruction that gives several has: a read's by its mask, a handle's none to speak of.
    fn dwords_read(&self, i: u32) -> f32 {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return 2.0;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        if name.starts_with("createHandle") || name.starts_with("annotateHandle") {
            return 0.125;
        }
        if name.starts_with("rawBufferLoad") {
            let n = args.get(4).and_then(|&m| self.int_k(m)).map_or(4, |m| (m.1 & 15).count_ones());
            return if name.ends_with(".i64") { 2.0 * n as f32 } else { n as f32 };
        }
        4.0
    }

    /// Per block: the most registers that values alive at once take in it, in the order it is written.
    fn crowd(&self, tree: &Tree, known: &Known) -> Vec<f32> {
        let (nb, words) = (self.blocks.len(), self.insts.len().div_ceil(64));
        let bit = |set: &[u64], x: u32| set[x as usize / 64] >> (x % 64) & 1 == 1;
        let on = |set: &mut [u64], x: u32| set[x as usize / 64] |= 1 << (x % 64);
        let (mut uses, mut defs, mut ends) = (vec![0u64; nb * words], vec![0u64; nb * words], vec![0u64; nb * words]);
        let row = |b: usize| b * words..(b + 1) * words;
        for &b in &tree.order {
            let block = &self.blocks[b];
            for &i in &block.phis {
                on(&mut defs[row(b)], i);
                if let Op::Phi(ways) = &self.insts[i as usize].op {
                    for &(v, p) in ways {
                        if let V::Inst(x) = v {
                            on(&mut ends[row(p)], known.of[x as usize]);
                        }
                    }
                }
            }
            let mut read = |defs: &[u64], v: V| {
                if let V::Inst(x) = v {
                    let x = known.of[x as usize];
                    if !bit(&defs[row(b)], x) {
                        on(&mut uses[row(b)], x);
                    }
                }
            };
            for &i in &block.body {
                for_each_operand(&self.insts[i as usize].op, |v| read(&defs, v));
                on(&mut defs[row(b)], i);
            }
            if let Some(Term::CondBr(c, ..)) = block.term {
                read(&defs, c);
            }
        }
        let (mut into, mut out) = (uses.clone(), ends.clone());
        let mut changed = true;
        while changed {
            changed = false;
            for &b in tree.order.iter().rev() {
                for w in 0..words {
                    let mut o = ends[b * words + w];
                    for &s in successors(self.blocks[b].term).iter() {
                        o |= into[s * words + w];
                    }
                    let n = uses[b * words + w] | o & !defs[b * words + w];
                    changed |= n != into[b * words + w];
                    (into[b * words + w], out[b * words + w]) = (n, o);
                }
            }
        }
        let mut most = vec![0f32; nb];
        for &b in &tree.order {
            let alive = &mut out[row(b)];
            let mut sum = 0f32;
            for (w, &set) in alive.iter().enumerate() {
                let mut set = set;
                while set != 0 {
                    sum += known.size[w * 64 + set.trailing_zeros() as usize];
                    set &= set - 1;
                }
            }
            let mut top = sum;
            let read = |alive: &mut [u64], sum: &mut f32, v: V| {
                if let V::Inst(x) = v {
                    let x = known.of[x as usize];
                    if !bit(alive, x) {
                        on(alive, x);
                        *sum += known.size[x as usize];
                    }
                }
            };
            if let Some(Term::CondBr(c, ..)) = self.blocks[b].term {
                read(alive, &mut sum, c);
            }
            for &i in self.blocks[b].body.iter().rev() {
                top = top.max(sum);
                if known.of[i as usize] == i && bit(alive, i) {
                    alive[i as usize / 64] &= !(1 << (i % 64));
                    sum -= known.size[i as usize];
                }
                for_each_operand(&self.insts[i as usize].op, |v| read(alive, &mut sum, v));
            }
            most[b] = top.max(sum);
        }
        most
    }
}

/// A call kept for an effect that no read of memory sees: an output, a pixel given up.
fn out_of_memory(name: &str) -> bool {
    let name = name.strip_prefix("dx.op.").unwrap_or(name);
    name.starts_with("storeOutput") || name.starts_with("discard")
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, pred};
    use super::*;
    use crate::emit::shader::Shader;

    /// What a read of the test's program stands behind.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Behind {
        /// A branch whose two ways have met again.
        Join,
        /// The same, one of them having stored to memory.
        Store,
        /// A condition all lanes share.
        Shared,
        /// A condition of each lane's own.
        Own,
        /// A shared condition, and the view was not read before it.
        Unread,
        /// A shared condition, the place read behind it from constants of a view of their own.
        Constants,
        /// Two conditions.
        Two,
        /// The head of a loop.
        Loop,
    }

    /// A program that reads a root view, branches, and reads it again at a place the user data gives. The reads
    /// and the selects its first block ends with.
    fn first_block(behind: Behind) -> (usize, usize) {
        let mut s = Shader::new(false);
        let (top, i32t, void) = (s.entry, s.t.i32, s.t.void);
        let (z, one) = (s.m.i32(0), s.m.i32(1));
        let undef = s.m.undef(i32t);
        s.user_data = 16;
        let user = s.user_data_handle();
        let root = s.root_srv_handle(9);
        let constants = s.root_cbv_handle(8);
        let ret = s.t.res_ret;
        let read = |s: &mut Shader, at: usize, offset: V| {
            let (all, align) = (s.m.i8(15), s.m.i32(4));
            let r = s.op(at, "rawBufferLoad.f32", Attr::ReadOnly, ret, 139, &[root, offset, undef, all, align]);
            let v = s.m.extract(at, r, 0);
            let col = s.m.i8(0);
            s.op(at, "storeOutput.f32", Attr::NoUnwind, void, 5, &[z, z, col, v]);
        };
        let row = s.t.cbuf_ret;
        let row = s.op(top, "cbufferLoadLegacy.i32", Attr::ReadOnly, row, 59, &[user, one]);
        let (x, place) = (s.m.extract(top, row, 0), s.m.extract(top, row, 1));
        if behind != Behind::Unread {
            read(&mut s, top, z);
        }
        let own = s.op(top, "loadInput.i32", Attr::ReadNone, i32t, 4, &[z, z, z, z]);
        let c = s.m.cmp(top, pred::EQ, if behind == Behind::Own { own } else { x }, one);
        let (arm, deeper, after) = (s.m.new_block(), s.m.new_block(), s.m.new_block());
        s.m.terminate(top, Term::CondBr(c, arm, after));
        match behind {
            Behind::Join | Behind::Store => {
                if behind == Behind::Store {
                    let out = s.root_uav_handle(10);
                    let (one8, align) = (s.m.i8(1), s.m.i32(4));
                    let args = [out, z, undef, own, undef, undef, undef, one8, align];
                    s.op(arm, "rawBufferStore.i32", Attr::NoUnwind, void, 140, &args);
                } else {
                    let col = s.m.i8(1);
                    s.op(arm, "storeOutput.i32", Attr::NoUnwind, void, 5, &[z, z, col, own]);
                }
                s.m.terminate(arm, Term::Br(after));
                read(&mut s, after, place);
            }
            Behind::Shared | Behind::Own | Behind::Unread => {
                read(&mut s, arm, place);
                s.m.terminate(arm, Term::Br(after));
            }
            Behind::Constants => {
                let row = s.t.cbuf_ret;
                let row = s.op(arm, "cbufferLoadLegacy.i32", Attr::ReadOnly, row, 59, &[constants, one]);
                let place = s.m.extract(arm, row, 0);
                read(&mut s, arm, place);
                s.m.terminate(arm, Term::Br(after));
            }
            Behind::Two => {
                let c = s.m.cmp(arm, pred::EQ, place, one);
                s.m.terminate(arm, Term::CondBr(c, deeper, after));
                read(&mut s, deeper, place);
                s.m.terminate(deeper, Term::Br(after));
            }
            Behind::Loop => {
                let n = s.m.phi(arm, i32t);
                read(&mut s, arm, place);
                let next = s.m.bin(arm, Bin::Add, n, one);
                let again = s.m.cmp(arm, pred::IULT, next, x);
                s.m.set_phi(n, vec![(z, top), (next, arm)]);
                s.m.terminate(arm, Term::CondBr(again, arm, after));
            }
        }
        s.m.terminate(after, Term::Ret);
        // What the clean-up took out stays in the list, by the number of a function that is gone.
        let ty = s.t.res_ret;
        s.m.insts.push(Inst { ty, op: Op::Call(u32::MAX, Vec::new()) });
        s.m.early(8);
        let count = |f: &dyn Fn(&Op) -> bool| s.m.blocks[top].body.iter().filter(|&&i| f(&s.m.insts[i as usize].op)).count();
        let reads = count(&|op| matches!(op, Op::Call(f, _) if s.m.funcs[*f as usize].name.contains("rawBufferLoad")));
        (reads, count(&|op| matches!(op, Op::Select(..))))
    }

    #[test]
    fn a_read_goes_up_to_where_its_address_is_known() {
        assert_eq!(first_block(Behind::Join), (2, 0));
        // (picked by the condition: where it fails, the place read before)
        assert_eq!(first_block(Behind::Shared), (2, 1));
    }

    #[test]
    fn a_read_stays_where_it_could_give_something_else_or_cost_more() {
        for behind in [Behind::Store, Behind::Own, Behind::Constants, Behind::Two, Behind::Loop] {
            assert_eq!(first_block(behind), (1, 0), "{behind:?}");
        }
        // (nothing known to be there to read instead)
        assert_eq!(first_block(Behind::Unread), (0, 0));
    }
}
