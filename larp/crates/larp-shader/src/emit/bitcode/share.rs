//! Work done once for several places: [`LIFT`], a value that several
//! branches work out alike, made above them; [`JOIN`], neighbouring reads
//! of one buffer made one read.
//!
//! The console's compiler repeats a descriptor's load and the constants it
//! wants in every branch, as its scalar loads cost it next to nothing. On an
//! Intel Arc each is an address, a message and a wait of its own, and a
//! program with few threads runs as fast as its code is fetched (about 10 ns
//! an instruction).

use std::collections::{HashMap, HashSet};

use super::opt::{Effect, JOIN, Key, LIFT, map_operands};
use super::{Attr, Bin, Cast, Inst, Module, Op, Ty, TypeDef, V, for_each_operand, successors};

/// The most bytes of values [`Module::lift`] keeps in registers over the
/// code they are lifted past.
const LIFTED: u32 = 256;

/// A buffer read [`Module::join`] may join with others.
struct Read {
    /// Its place in the block's code.
    at: usize,
    inst: u32,
    /// Its first byte past the group's base, and its dwords.
    k: u32,
    n: u32,
    /// Its base is a multiple of 16 bytes.
    rows: bool,
}

/// What reads must share to be joined: the function, the buffer, the base
/// of their offsets, and the stores they stand between (0 for reads of
/// memory nothing changes).
type Of = (u32, V, Option<V>, u32);

impl Module {
    /// [`LIFT`] and [`JOIN`], by `passes`. Returns whether anything changed.
    pub(super) fn share(&mut self, passes: u32) -> bool {
        let mut changed = false;
        if passes & LIFT != 0 {
            changed |= self.lift();
        }
        if passes & JOIN != 0 {
            changed |= self.join();
        }
        changed
    }

    /// Per instruction: whether it gives every thread of the dispatch the
    /// same value, made of constants, root values and memory that nothing
    /// changes while the program runs, by operations without an effect.
    /// (Joins are none: which way in was taken is a thread's own.)
    fn settled(&self, order: &[usize]) -> Vec<bool> {
        let effects = self.effects();
        let every = !self.stores_to_buffers();
        let mut settled = vec![false; self.insts.len()];
        for &b in order {
            for &i in &self.blocks[b].body {
                let own = match self.class(&effects, i) {
                    Effect::Pure => match &self.insts[i as usize].op {
                        Op::Call(f, _) => !self.of_a_thread(*f),
                        _ => true,
                    },
                    Effect::Reads => self.fixed_read(i, every),
                    _ => false,
                };
                let mut all = own;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(x) = v {
                        all &= settled[x as usize];
                    }
                });
                settled[i as usize] = all;
            }
        }
        settled
    }

    /// Whether function `f`, one without an effect, may give each thread its
    /// own value for the same operands.
    pub(super) fn of_a_thread(&self, f: u32) -> bool {
        const SAME: [&str; 18] = [
            "createHandle",
            "annotateHandle",
            "cbufferLoadLegacy",
            "unary.",
            "binary.",
            "tertiary.",
            "quaternary.",
            "dot2",
            "dot3",
            "dot4",
            "unaryBits",
            "bitcast",
            "legacy",
            "isSpecialFloat",
            "makeDouble",
            "splitDouble",
            "binaryWithCarry",
            "getDimensions",
        ];
        let name = self.funcs[f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        !SAME.iter().any(|s| name.starts_with(s))
    }

    /// A value that is the same for the whole dispatch and that several
    /// branches work out, or a loop works out every time round, is made
    /// once: at the end of the last block every one of those places is
    /// reached through, outside every loop. Where a thread takes none of the
    /// branches that is work for nothing; where it takes two it is work
    /// saved, and the program is shorter either way.
    fn lift(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let settled = self.settled(&tree.order);
        let mut depth = vec![0u32; self.blocks.len()];
        for &b in &tree.order[1..] {
            depth[b] = depth[tree.idom[b]] + 1;
        }
        let dominates = |a: usize, mut b: usize| {
            while depth[b] > depth[a] {
                b = tree.idom[b];
            }
            a == b
        };
        let above = |mut a: usize, mut b: usize| {
            while a != b {
                if depth[a] >= depth[b] {
                    a = tree.idom[a];
                } else {
                    b = tree.idom[b];
                }
            }
            a
        };
        // The innermost loop of each block, by its first block.
        let mut inner: Vec<Option<usize>> = vec![None; self.blocks.len()];
        let mut size = vec![usize::MAX; self.blocks.len()];
        let mut bodies: HashMap<usize, HashSet<usize>> = HashMap::new();
        for &b in &tree.order {
            for &h in successors(self.blocks[b].term).iter() {
                if dominates(h, b) {
                    let body = bodies.entry(h).or_insert_with(|| HashSet::from([h]));
                    let mut stack = vec![b];
                    while let Some(x) = stack.pop() {
                        if body.insert(x) {
                            stack.extend(tree.preds[x].iter().copied());
                        }
                    }
                }
            }
        }
        for (&h, body) in &bodies {
            for &b in body {
                if body.len() < size[b] {
                    (size[b], inner[b]) = (body.len(), Some(h));
                }
            }
        }
        let outside = |mut b: usize| {
            while let Some(h) = inner[b] {
                b = tree.idom[h];
            }
            b
        };
        // The places that work out each value, in the order of the first.
        let mut first: Vec<u32> = (0..self.insts.len() as u32).collect();
        let mut seen: HashMap<Key, usize> = HashMap::new();
        let mut values: Vec<(u32, Vec<(usize, u32)>)> = Vec::new();
        for &b in &tree.order {
            for &i in &self.blocks[b].body {
                if !settled[i as usize] {
                    continue;
                }
                let mut inst = self.insts[i as usize].clone();
                map_operands(&mut inst.op, |v| match v {
                    V::Inst(x) => V::Inst(first[x as usize]),
                    _ => v,
                });
                let Some(key) = self.key_of(&inst) else {
                    continue;
                };
                let n = *seen.entry(key).or_insert_with(|| {
                    values.push((i, Vec::new()));
                    values.len() - 1
                });
                first[i as usize] = values[n].0;
                values[n].1.push((b, i));
            }
        }
        // Where each value is once this is done.
        let mut place: HashMap<u32, usize> = HashMap::new();
        let mut kept = LIFTED;
        let mut gone: HashSet<u32> = HashSet::new();
        let mut put: Vec<(usize, u32)> = Vec::new();
        for (i, places) in &values {
            let here = places[0].0;
            let shared = places[1..].iter().fold(here, |a, p| above(a, p.0));
            let to = outside(shared);
            // (a read goes to where a thread may not have wanted it only if
            // what it reads is there)
            let mut ready = places.iter().all(|p| p.0 != to) && self.safe_anywhere(*i);
            for_each_operand(&self.insts[*i as usize].op, |v| {
                if let V::Inst(x) = v {
                    let x = first[x as usize];
                    ready &= place.get(&x).is_some_and(|&p| dominates(p, to));
                }
            });
            let bytes = self.read_bytes(*i);
            if !ready || bytes > kept {
                // (each place keeps its own)
                for p in places {
                    first[p.1 as usize] = p.1;
                    place.insert(p.1, p.0);
                }
                continue;
            }
            kept -= bytes;
            place.insert(*i, to);
            gone.extend(places.iter().map(|p| p.1));
            put.push((to, *i));
        }
        if put.is_empty() {
            return false;
        }
        for blk in &mut self.blocks {
            blk.body.retain(|i| !gone.contains(i));
        }
        for (b, i) in put {
            self.blocks[b].body.push(i);
        }
        let repl: Vec<Option<V>> = (0..self.insts.len() as u32)
            .map(|i| (gone.contains(&i) && first[i as usize] != i).then(|| V::Inst(first[i as usize])))
            .collect();
        self.replace(&repl);
        true
    }

    /// Whether `i` is no read, or one of a view that is there on every path.
    fn safe_anywhere(&self, i: u32) -> bool {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return true;
        };
        let name = self.funcs[*f as usize].name.as_str();
        let name = name.strip_prefix("dx.op.").unwrap_or(name);
        if !(name.starts_with("rawBufferLoad") || name.starts_with("bufferLoad")) {
            return true;
        }
        matches!(args.get(1), Some(V::Inst(h)) if self.certain.contains(h))
    }

    /// The bytes a buffer read gives a thread (0 for anything else).
    fn read_bytes(&self, i: u32) -> u32 {
        self.raw_read(i).map_or(0, |r| 4 * r.1)
    }

    /// Of a raw buffer read of whole 32-bit numbers: its function, its
    /// dwords, its handle and its offset.
    fn raw_read(&self, i: u32) -> Option<(u32, u32, V, V)> {
        let Op::Call(f, args) = &self.insts[i as usize].op else {
            return None;
        };
        if self.funcs[*f as usize].name != "dx.op.rawBufferLoad.f32" {
            return None;
        }
        let &[_, handle, offset, _, mask, _] = &args[..] else {
            return None;
        };
        let n = match self.int_k(mask)?.1 {
            1 => 1,
            3 => 2,
            7 => 3,
            15 => 4,
            _ => return None,
        };
        Some((*f, n, handle, offset))
    }

    /// Reads of one buffer at one base and constant offsets from it, in one
    /// block with no store between them, are one read where they are
    /// neighbours: up to four dwords, and for a value every thread shares
    /// (two rows of constants) up to eight, as four 64-bit numbers. A read
    /// gives zeros for the dwords past its view's end and the others as they
    /// are, so the joined one gives what each gave.
    fn join(&mut self) -> bool {
        let order = self.dominator_tree().order;
        let settled = self.settled(&order);
        let effects = self.effects();
        let every = !self.stores_to_buffers();
        // Reads whose parts alone are read.
        let mut whole = vec![false; self.insts.len()];
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                let part = matches!(self.insts[i as usize].op, Op::Extract(_, k) if k < 4);
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let (V::Inst(x), false) = (v, part) {
                        whole[x as usize] = true;
                    }
                });
            }
        }
        // Per joined read: the values of its dwords.
        let mut parts: HashMap<u32, Vec<V>> = HashMap::new();
        for &b in &order {
            let mut groups: HashMap<Of, Vec<Read>> = HashMap::new();
            let mut stores = 1;
            for (at, &i) in self.blocks[b].body.iter().enumerate() {
                if self.class(&effects, i) == Effect::Writes {
                    stores += 1;
                    continue;
                }
                if whole[i as usize] {
                    continue;
                }
                let Some((f, n, handle, offset)) = self.raw_read(i) else {
                    continue;
                };
                let (base, k) = match offset {
                    V::Const(_) => (None, self.int_k(offset).map_or(0, |k| k.1 as u32)),
                    V::Inst(o) => match self.insts[o as usize].op {
                        Op::Bin(Bin::Add, x, k) if self.int_k(k).is_some() => {
                            (Some(x), self.int_k(k).map_or(0, |k| k.1 as u32))
                        }
                        _ => (Some(offset), 0),
                    },
                    _ => (Some(offset), 0),
                };
                // (One that would end past the last offset is left as it is: its end has no number.)
                if k.checked_add(4 * n).is_none() {
                    continue;
                }
                let between = if self.fixed_read(i, every) { 0 } else { stores };
                let rows = self.rows.contains(&i);
                groups.entry((f, handle, base, between)).or_default().push(Read { at, inst: i, k, n, rows });
            }
            // (new code, by the place it goes before)
            let mut new: HashMap<usize, Vec<u32>> = HashMap::new();
            let mut gone: HashSet<u32> = HashSet::new();
            let mut groups: Vec<(Of, Vec<Read>)> = groups.into_iter().filter(|g| g.1.len() > 1).collect();
            groups.sort_by_key(|g| g.1[0].at);
            for ((f, handle, base, between), mut reads) in groups {
                reads.sort_by_key(|r| (r.k, r.at));
                let shared = settled[reads[0].inst as usize];
                let wide = shared && reads.iter().all(|r| r.rows);
                let mut from = 0;
                while from < reads.len() {
                    let start = reads[from].k;
                    let mut end = start + 4 * reads[from].n;
                    let mut to = from + 1;
                    while let Some(r) = reads.get(to) {
                        let most = if wide && start.is_multiple_of(8) { 32 } else { 16 };
                        let next = end.max(r.k.saturating_add(4 * r.n));
                        // (a gap costs every lane a register, a shared value none to speak of)
                        if next - start > most || !shared && r.k > end {
                            break;
                        }
                        end = next;
                        to += 1;
                    }
                    let run = &reads[from..to];
                    from = to;
                    if run.len() < 2 {
                        continue;
                    }
                    let first = run.iter().min_by_key(|r| r.at).map_or(0, |r| r.at);
                    let args = {
                        let i = self.blocks[b].body[first];
                        let Op::Call(_, args) = &self.insts[i as usize].op else {
                            unreachable!("a read")
                        };
                        args.clone()
                    };
                    let mut code = Vec::new();
                    let k = self.i32(start);
                    let offset = match base {
                        None => k,
                        Some(x) if start == 0 => x,
                        Some(x) => {
                            let ty = self.type_of(x);
                            self.put(&mut code, ty, Op::Bin(Bin::Add, x, k))
                        }
                    };
                    let dwords = self.joined(&mut code, (f, handle, offset), &args, (end - start) / 4, between == 0);
                    for r in run {
                        let at = ((r.k - start) / 4) as usize;
                        parts.insert(r.inst, dwords[at..at + r.n as usize].to_vec());
                        gone.insert(r.inst);
                    }
                    new.entry(first).or_default().extend(code);
                }
            }
            if gone.is_empty() {
                continue;
            }
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut out = Vec::with_capacity(body.len());
            for (at, i) in body.into_iter().enumerate() {
                out.extend(new.remove(&at).into_iter().flatten());
                if !gone.contains(&i) {
                    out.push(i);
                }
            }
            self.blocks[b].body = out;
        }
        if parts.is_empty() {
            return false;
        }
        let repl: Vec<Option<V>> = (0..self.insts.len())
            .map(|i| match self.insts[i].op {
                Op::Extract(V::Inst(r), k) => parts.get(&r).and_then(|p| p.get(k as usize)).copied(),
                _ => None,
            })
            .collect();
        for blk in &mut self.blocks {
            blk.body.retain(|&i| repl[i as usize].is_none());
        }
        self.replace(&repl);
        true
    }

    /// A read of `n` dwords (up to eight) at `offset`, put at the end of
    /// `code`: as floats, one value a dword. `args`: those of a read of the
    /// same buffer by function `f`; `fixed`: of memory nothing changes.
    fn joined(&mut self, code: &mut Vec<u32>, (f, handle, offset): (u32, V, V), args: &[V], n: u32, fixed: bool) -> Vec<V> {
        let float = self.float();
        if n <= 4 {
            let mask = self.i8((1 << n) - 1);
            let ret = self.named_result(f);
            let r = self.put(code, ret, Op::Call(f, vec![args[0], handle, offset, args[3], mask, args[5]]));
            if fixed {
                self.unchanging(r);
            }
            return (0..n).map(|k| self.put(code, float, Op::Extract(r, k))).collect();
        }
        let (long, int) = (self.int(64), self.int(32));
        let ret = self.named_struct("dx.types.ResRet.i64", vec![long, long, long, long, int]);
        let pairs = n.div_ceil(2);
        let mask = self.i8((1 << pairs) - 1);
        let align = self.i32(8);
        let all = vec![args[0], handle, offset, args[3], mask, align];
        let params = all.iter().map(|&a| self.type_of(a)).collect();
        let ty = self.func_ty(ret, params);
        self.ptr(ty);
        let V::Func(g) = self.function("dx.op.rawBufferLoad.i64", ty, Some(Attr::ReadOnly), false) else {
            unreachable!("a function")
        };
        let r = self.put(code, ret, Op::Call(g, all));
        self.unchanging(r);
        let half = self.int_const(long, 32);
        let mut out = Vec::with_capacity(2 * pairs as usize);
        for k in 0..pairs {
            let both = self.put(code, long, Op::Extract(r, k));
            let low = self.put(code, int, Op::Cast(Cast::Trunc, both));
            let high = self.put(code, long, Op::Bin(Bin::LShr, both, half));
            let high = self.put(code, int, Op::Cast(Cast::Trunc, high));
            for x in [low, high] {
                out.push(self.put(code, float, Op::Cast(Cast::Bitcast, x)));
            }
        }
        out
    }

    /// What function `f` returns.
    fn named_result(&self, f: u32) -> Ty {
        match self.types[self.funcs[f as usize].ty.0 as usize] {
            TypeDef::Func(ret, _) => ret,
            _ => unreachable!("a function's type"),
        }
    }

    /// A new instruction at the end of `code`.
    fn put(&mut self, code: &mut Vec<u32>, ty: Ty, op: Op) -> V {
        let i = self.insts.len() as u32;
        self.insts.push(Inst { ty, op });
        code.push(i);
        V::Inst(i)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Term;
    use super::*;
    use crate::emit::shader::Shader;

    /// A dword read at each of `at` in one buffer, each put out: how many reads are left once joined.
    fn left(at: &[u32]) -> usize {
        let mut s = Shader::new(false);
        let (b, i32t, void) = (s.entry, s.t.i32, s.t.void);
        let z = s.m.i32(0);
        let own = s.op(b, "loadInput.i32", Attr::ReadNone, i32t, 4, &[z, z, z, z]);
        let h = s.heap_handle(b, own, false, false, (11, 0));
        for &k in at {
            let (k, u, mask, align) = (s.m.i32(k), s.m.undef(i32t), s.m.i8(1), s.m.i32(4));
            let r = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, k, u, mask, align]);
            // (the offset as written, whatever limit the host's bounds put on it)
            let V::Inst(i) = r else { unreachable!("a read") };
            let Op::Call(_, args) = &mut s.m.insts[i as usize].op else { unreachable!("a read") };
            args[2] = k;
            let x = s.m.extract(b, r, 0);
            s.op(b, "storeOutput.f32", Attr::NoUnwind, void, 5, &[z, z, z, x]);
        }
        s.m.terminate(b, Term::Ret);
        s.m.share(JOIN);
        let m = &s.m;
        let reads = m.blocks.iter().flat_map(|b| &b.body).filter(|&&i| {
            matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name.starts_with("dx.op.rawBufferLoad"))
        });
        reads.count()
    }

    #[test]
    fn reads_at_the_end_of_the_offsets_are_left_as_they_are() {
        assert_eq!(left(&[0, 4]), 1);
        assert_eq!(left(&[0xFFFF_FFF8, 0xFFFF_FFFC]), 2);
        assert_eq!(left(&[0, 4, 0xFFFF_FFFC]), 2);
    }
}

