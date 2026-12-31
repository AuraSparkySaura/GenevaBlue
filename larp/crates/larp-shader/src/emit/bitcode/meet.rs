//! Group barriers in branches: [`Module::meet_everywhere`] makes one that
//! only some lanes come by into one that every thread of the group passes.
//!
//! A console wave runs its lanes in step, so a branch may write and read
//! group memory without a barrier. Run as several host waves it needs one
//! between the write and the read, and a barrier has to be passed by every
//! thread. The branch is cut in two there: the lanes that were in it and
//! those that went past it come together, wait for the group, and go on
//! where each was going.

use std::collections::{HashMap, HashSet};

use super::opt::resolve;
use super::{Inst, Module, Op, Term, TypeDef, V, for_each_operand, map_operands, pred, successors};

impl Module {
    /// Marks the group barrier `v`, in a block that not every lane runs, for
    /// [`Module::meet_everywhere`].
    pub fn meeting(&mut self, v: V) {
        if let V::Inst(i) = v {
            self.meetings.push(i);
        }
    }

    /// Makes every marked barrier one that all lanes pass, each once.
    /// Returns whether it could: not in a loop, which the lanes may leave at
    /// different times.
    pub fn meet_everywhere(&mut self) -> bool {
        let marked = std::mem::take(&mut self.meetings);
        marked.into_iter().all(|i| self.meet(i))
    }

    fn meet(&mut self, barrier: u32) -> bool {
        let place = self.blocks.iter().enumerate().find_map(|(b, blk)| {
            blk.body.iter().position(|&i| i == barrier).map(|k| (b, k))
        });
        let Some((b, k)) = place else {
            return true;
        };
        let n = self.blocks.len();
        let tree = self.dominator_tree();
        let mut reached = vec![false; n];
        for &x in &tree.order {
            reached[x] = true;
        }
        if !reached[b] {
            return true;
        }
        // The blocks a lane may still come by it from.
        let mut before = vec![false; n];
        before[b] = true;
        let mut stack = vec![b];
        while let Some(x) = stack.pop() {
            for &p in &tree.preds[x] {
                if !std::mem::replace(&mut before[p], true) {
                    stack.push(p);
                }
            }
        }
        // (it lies in a loop: a way leads from it back to it)
        if successors(self.blocks[b].term).iter().any(|&s| before[s]) {
            return false;
        }
        // The edges on which a lane leaves those ways: (from, to).
        let mut leaves: Vec<(usize, usize)> = Vec::new();
        for &u in tree.order.iter().filter(|&&u| before[u] && u != b) {
            for &v in successors(self.blocks[u].term).iter() {
                if !before[v] {
                    leaves.push((u, v));
                }
            }
        }
        if leaves.is_empty() {
            return true;
        }
        // An aggregate cannot be joined: its parts are taken where it is
        // made.
        self.take_apart(&before, (b, k));
        let k = self.blocks[b].body.iter().position(|&i| i == barrier).unwrap_or(k);

        // The block is cut at the barrier: `b` up to it, `meet` with it,
        // `after` with the rest.
        let after = self.new_block();
        let meet = self.new_block();
        let rest = self.blocks[b].body.split_off(k);
        self.blocks[meet].body.push(rest[0]);
        self.blocks[after].body = rest[1..].to_vec();
        let term = self.blocks[b].term.take();
        for &s in successors(term).iter() {
            self.rename_edge(s, b, after);
        }
        self.blocks[after].term = term;
        self.blocks[b].term = Some(Term::Br(meet));

        // Where the lanes go from there, and the block each goes from.
        let mut to = vec![after];
        for &(_, v) in &leaves {
            if !to.contains(&v) {
                to.push(v);
            }
        }
        let ways: Vec<(usize, usize)> = std::iter::once((b, after)).chain(leaves.iter().copied()).collect();
        let (i1, i32t) = (self.int(1), self.int(32));
        let mut last = meet;
        let mut from: HashMap<usize, usize> = HashMap::new();
        if to.len() == 2 {
            let go = self.phi(meet, i1);
            let incoming = ways.iter().map(|&(u, v)| (self.bool(v == after), u)).collect();
            self.set_phi(go, incoming);
            self.blocks[meet].term = Some(Term::CondBr(go, after, to[1]));
            from.insert(after, meet);
            from.insert(to[1], meet);
        } else {
            let way = self.phi(meet, i32t);
            let number = |v: usize| to.iter().position(|&t| t == v).unwrap_or(0) as u32;
            let incoming = ways.iter().map(|&(u, v)| (self.i32(number(v)), u)).collect();
            self.set_phi(way, incoming);
            for (n, &v) in to.iter().enumerate() {
                if n + 1 == to.len() {
                    self.blocks[last].term = Some(Term::Br(v));
                    from.insert(v, last);
                    break;
                }
                let this = self.i32(n as u32);
                let here = self.cmp(last, pred::EQ, way, this);
                from.insert(v, last);
                let next = if n + 2 == to.len() { to[n + 1] } else { self.new_block() };
                self.blocks[last].term = Some(Term::CondBr(here, v, next));
                if n + 2 == to.len() {
                    from.insert(next, last);
                    break;
                }
                last = next;
            }
        }
        // Each edge that left goes to the meeting; what it brought to a join
        // comes by there.
        for &(u, v) in &leaves {
            self.blocks[u].term = self.blocks[u].term.map(|t| match t {
                Term::Br(x) if x == v => Term::Br(meet),
                Term::CondBr(c, x, y) => {
                    Term::CondBr(c, if x == v { meet } else { x }, if y == v { meet } else { y })
                }
                t => t,
            });
        }
        for &v in &to[1..] {
            for p in self.blocks[v].phis.clone() {
                let Op::Phi(incoming) = self.insts[p as usize].op.clone() else {
                    continue;
                };
                let ty = self.insts[p as usize].ty;
                let left = |u: usize| leaves.iter().any(|&l| l == (u, v));
                let brought: Vec<(V, usize)> = ways
                    .iter()
                    .map(|&(u, x)| {
                        let own = (x == v).then(|| incoming.iter().find(|i| i.1 == u)).flatten();
                        (own.map_or_else(|| self.undef(ty), |i| i.0), u)
                    })
                    .collect();
                let joined = self.phi(meet, ty);
                self.set_phi(joined, brought);
                let mut incoming: Vec<(V, usize)> = incoming.into_iter().filter(|i| !left(i.1)).collect();
                incoming.push((joined, from[&v]));
                self.insts[p as usize].op = Op::Phi(incoming);
            }
        }
        self.join_over(meet, &before);
        true
    }

    /// The blocks that name `was` as the way into `block` name `is`.
    fn rename_edge(&mut self, block: usize, was: usize, is: usize) {
        for p in self.blocks[block].phis.clone() {
            if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                for i in incoming.iter_mut().filter(|i| i.1 == was) {
                    i.1 = is;
                }
            }
        }
    }

    /// Moves every part taken of an aggregate made in a block of `before` (up
    /// to `cut` in its block), where it is taken past the cut, to where the
    /// aggregate is made.
    fn take_apart(&mut self, before: &[bool], cut: (usize, usize)) {
        let mut made: HashMap<u32, usize> = HashMap::new();
        for (b, blk) in self.blocks.iter().enumerate().filter(|x| before[x.0]) {
            let end = if b == cut.0 { cut.1 } else { blk.body.len() };
            for &i in &blk.body[..end] {
                if matches!(self.types[self.insts[i as usize].ty.0 as usize], TypeDef::Struct(..)) {
                    made.insert(i, b);
                }
            }
        }
        let mut moved: Vec<(u32, u32, usize)> = Vec::new();
        for (b, blk) in self.blocks.iter().enumerate() {
            let start = if b == cut.0 { cut.1 } else { 0 };
            if before[b] && b != cut.0 {
                continue;
            }
            for &i in &blk.body[start..] {
                if let Op::Extract(V::Inst(x), _) = self.insts[i as usize].op
                    && let Some(&at) = made.get(&x)
                {
                    moved.push((i, x, at));
                }
            }
        }
        for (i, x, at) in moved {
            for blk in &mut self.blocks {
                blk.body.retain(|&j| j != i);
            }
            let body = &mut self.blocks[at].body;
            let k = body.iter().position(|&j| j == x).map_or(body.len(), |k| k + 1);
            body.insert(k, i);
        }
    }

    /// Values made in the blocks `before`, on some of the ways to `meet`
    /// only, and read past it: joined there (those that cannot be, as a
    /// handle, are made there again).
    fn join_over(&mut self, meet: usize, before: &[bool]) {
        let tree = self.dominator_tree();
        let n = self.blocks.len();
        let mut block_of: HashMap<u32, usize> = HashMap::new();
        for &b in &tree.order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                block_of.insert(i, b);
            }
        }
        let mut depth = vec![0u32; n];
        for &b in &tree.order[1..] {
            depth[b] = depth[tree.idom[b]] + 1;
        }
        let dominates = |a: usize, mut b: usize| {
            while depth[b] > depth[a] {
                b = tree.idom[b];
            }
            a == b
        };
        let is_before = |b: usize| before.get(b).copied().unwrap_or(false);
        // What is read past the meeting and not made on every way to it.
        let mut wanted: Vec<u32> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::new();
        let mut want = |v: V, seen: &mut HashSet<u32>| {
            if let V::Inst(i) = v
                && block_of.get(&i).is_some_and(|&d| is_before(d) && !dominates(d, meet))
                && seen.insert(i)
            {
                wanted.push(i);
            }
        };
        for &b in tree.order.iter().filter(|&&b| !is_before(b)) {
            for &p in &self.blocks[b].phis {
                if let Op::Phi(incoming) = &self.insts[p as usize].op {
                    for &(v, u) in incoming.iter().filter(|i| !is_before(i.1)) {
                        let _ = u;
                        want(v, &mut seen);
                    }
                }
            }
            for &i in &self.blocks[b].body {
                for_each_operand(&self.insts[i as usize].op, |v| want(v, &mut seen));
            }
            if let Some(Term::CondBr(c, ..)) = self.blocks[b].term {
                want(c, &mut seen);
            }
        }
        if wanted.is_empty() {
            return;
        }
        let mut now: HashMap<u32, V> = HashMap::new();
        let mut code: Vec<u32> = Vec::new();
        let ways = tree.preds[meet].clone();
        for i in wanted {
            self.past(i, meet, &ways, &block_of, &dominates, &mut now, &mut code);
        }
        // (behind the barrier, before what reads them)
        let at = 1.min(self.blocks[meet].body.len());
        self.blocks[meet].body.splice(at..at, code.iter().copied());
        let made: HashSet<u32> = code.into_iter().collect();
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        for (i, v) in now {
            repl[i as usize] = Some(v);
        }
        for &b in tree.order.iter().filter(|&&b| !is_before(b)) {
            for p in self.blocks[b].phis.clone() {
                if let Op::Phi(incoming) = &mut self.insts[p as usize].op {
                    for i in incoming.iter_mut().filter(|i| !is_before(i.1)) {
                        i.0 = resolve(&repl, i.0);
                    }
                }
            }
            for i in self.blocks[b].body.clone() {
                if !made.contains(&i) {
                    map_operands(&mut self.insts[i as usize].op, |v| *v = resolve(&repl, *v));
                }
            }
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                self.blocks[b].term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
    }

    /// What value `i` is past `meet`: itself where it is made on every way
    /// there, else a join of it, or it made again in `code`.
    #[allow(clippy::too_many_arguments)]
    fn past(
        &mut self,
        i: u32,
        meet: usize,
        ways: &[usize],
        block_of: &HashMap<u32, usize>,
        dominates: &impl Fn(usize, usize) -> bool,
        now: &mut HashMap<u32, V>,
        code: &mut Vec<u32>,
    ) -> V {
        if let Some(&v) = now.get(&i) {
            return v;
        }
        let Some(&made) = block_of.get(&i) else {
            return V::Inst(i);
        };
        if dominates(made, meet) {
            return V::Inst(i);
        }
        let Inst { ty, op } = self.insts[i as usize].clone();
        let v = if matches!(self.types[ty.0 as usize], TypeDef::Int(_) | TypeDef::Float | TypeDef::Double) {
            let incoming = ways
                .iter()
                .map(|&u| (if dominates(made, u) { V::Inst(i) } else { self.undef(ty) }, u))
                .collect();
            let v = self.phi(meet, ty);
            self.set_phi(v, incoming);
            v
        } else {
            // A handle, or the place of a dword of group memory.
            let mut op = op;
            let mut operands: Vec<V> = Vec::new();
            for_each_operand(&op, |v| operands.push(v));
            let mut again = operands.into_iter().map(|v| match v {
                V::Inst(x) => self.past(x, meet, ways, block_of, dominates, now, code),
                v => v,
            }).collect::<Vec<_>>().into_iter();
            map_operands(&mut op, |v| *v = again.next().unwrap_or(*v));
            let k = self.insts.len() as u32;
            self.insts.push(Inst { ty, op });
            for marks in [&mut self.unchanging, &mut self.rows, &mut self.certain] {
                if marks.contains(&i) {
                    marks.insert(k);
                }
            }
            code.push(k);
            V::Inst(k)
        };
        now.insert(i, v);
        v
    }
}
