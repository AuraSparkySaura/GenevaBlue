//! geneva (23 Dec 2026): [`ONCE`]: a loop that serves the lanes of a wave by what their first one holds, and does
//! the same for each of them, is run once.
//!
//! The console takes a texture's descriptor from scalars. Where the lanes may hold different ones its compiler
//! writes a loop: the first lane's is taken, the lanes with the same are served and leave, and the rest go round
//! again. The lowering often finds which heap entry each lane means without the loop, and then every round reads
//! the same texture for every lane left, and drops what it read for all but the first lane's like.
//!
//! What makes a loop one of those, looked at for every way its comparisons can come out:
//!
//! - it asks for the first lane's values of things made before the loop, and only compares them with the lane's
//!   own;
//! - in a round where one of them differs, nothing the lane goes on with changes but the count of rounds, and it
//!   goes round again unless that has reached its limit;
//! - in a round where all are the same, it leaves;
//! - the count is used for its limit alone, which is more rounds than a wave has lanes;
//! - it writes nothing, and looks at other lanes in no other way.
//!
//! Every lane then leaves with what the first round makes of its own values: the comparisons hold.

use std::collections::HashMap;

use super::opt::Effect;
use super::{Bin, Cast, Const, Module, Op, Term, V, for_each_operand, pred};

/// The most comparisons of one loop.
const ASKED: usize = 8;
/// The most lanes of a wave.
const LANES: u32 = 128;

/// What a condition is, where the comparisons are taken as given.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Is {
    Known(bool),
    /// Whatever this value is.
    Same(V),
}

/// One way the comparisons can come out, and the way through the loop that goes with it.
struct Way<'a> {
    m: &'a Module,
    asked: &'a HashMap<u32, bool>,
    bits: u32,
    order: &'a [u32],
    /// Per block come by: the one before it.
    from: HashMap<usize, usize>,
    at: &'a [usize],
    head: usize,
}

impl Way<'_> {
    /// The value `v` is a copy of in this way.
    fn resolve(&self, mut v: V) -> V {
        for _ in 0..64 {
            let V::Inst(i) = v else { return v };
            match &self.m.insts[i as usize].op {
                Op::Select(c, a, b) => match self.is(*c) {
                    Is::Known(c) => v = if c { *a } else { *b },
                    Is::Same(_) if a == b => v = *a,
                    Is::Same(_) => return v,
                },
                Op::Phi(ways) if self.at[i as usize] != self.head => match self.from.get(&self.at[i as usize]) {
                    Some(p) => match ways.iter().find(|w| w.1 == *p) {
                        Some(w) => v = w.0,
                        None => return v,
                    },
                    None => return v,
                },
                _ => return v,
            }
        }
        v
    }

    fn number(&self, v: V) -> Option<u64> {
        match self.resolve(v) {
            V::Const(c) => match self.m.consts[c as usize] {
                (_, Const::Int(k)) => Some(k as u64),
                _ => None,
            },
            V::Inst(i) => match &self.m.insts[i as usize].op {
                Op::Cast(Cast::ZExt, x) if self.m.type_of(*x) == self.m.type_of_bool() => match self.is(*x) {
                    Is::Known(b) => Some(u64::from(b)),
                    Is::Same(_) => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    fn is(&self, v: V) -> Is {
        let v = match v {
            // (a select on conditions is looked at below)
            V::Inst(i) if matches!(self.m.insts[i as usize].op, Op::Phi(_)) => self.resolve(v),
            _ => v,
        };
        match v {
            V::Const(c) => match self.m.consts[c as usize] {
                (_, Const::Int(k)) => Is::Known(k != 0),
                _ => Is::Same(v),
            },
            V::Inst(i) => {
                if let Some(&holds) = self.asked.get(&i) {
                    let k = self.order.iter().position(|&x| x == i).expect("asked");
                    // (`holds`: an equality; its opposite is false where the two are the same)
                    return Is::Known((self.bits >> k & 1 == 1) == holds);
                }
                match &self.m.insts[i as usize].op {
                    Op::Bin(op @ (Bin::And | Bin::Or), a, b) => {
                        let ends = *op == Bin::Or;
                        match (self.is(*a), self.is(*b)) {
                            (Is::Known(x), _) | (_, Is::Known(x)) if x == ends => Is::Known(ends),
                            (Is::Known(_), y) | (y, Is::Known(_)) => y,
                            (x, y) if x == y => x,
                            _ => Is::Same(v),
                        }
                    }
                    Op::Bin(Bin::Xor, a, b) => match (self.is(*a), self.is(*b)) {
                        (Is::Known(x), Is::Known(y)) => Is::Known(x != y),
                        (Is::Known(false), y) | (y, Is::Known(false)) => y,
                        _ => Is::Same(v),
                    },
                    Op::Select(c, a, b) => match self.is(*c) {
                        Is::Known(c) => self.is(if c { *a } else { *b }),
                        c => match (self.is(*a), self.is(*b)) {
                            (x, y) if x == y => x,
                            (Is::Known(true), Is::Known(false)) => c,
                            _ => Is::Same(v),
                        },
                    },
                    Op::Cmp(p @ (pred::EQ | pred::NE), a, b) => match (self.number(*a), self.number(*b)) {
                        (Some(x), Some(y)) => Is::Known((x == y) == (*p == pred::EQ)),
                        _ => Is::Same(v),
                    },
                    _ => Is::Same(v),
                }
            }
            _ => Is::Same(v),
        }
    }
}

impl Module {
    fn type_of_bool(&self) -> super::Ty {
        super::Ty(self.type_ids[&super::TypeDef::Int(1)])
    }

    /// [`ONCE`]. Returns whether anything changed.
    pub(super) fn once(&mut self) -> bool {
        let effects = self.effects();
        let first = |f: u32| self.funcs[f as usize].name.starts_with("dx.op.waveReadLaneFirst");
        if self.blocks.is_empty() || !(0..self.funcs.len() as u32).any(first) {
            return false;
        }
        let tree = self.dominator_tree();
        let mut at = vec![usize::MAX; self.insts.len()];
        for (b, block) in self.blocks.iter().enumerate() {
            for &i in block.phis.iter().chain(&block.body) {
                at[i as usize] = b;
            }
        }
        let dominates = |a: usize, mut b: usize| loop {
            if a == b {
                break true;
            }
            let up = tree.idom[b];
            if up == b || up == usize::MAX {
                break false;
            }
            b = up;
        };
        let mut hold: Vec<(u32, bool)> = Vec::new();
        for &h in &tree.order {
            let back: Vec<usize> = tree.preds[h].iter().copied().filter(|&p| dominates(h, p)).collect();
            if let [latch] = back[..] {
                let blocks = self.upto(&tree.preds, &back, h);
                if let Some(asked) = self.serves_all_alike(&effects, &blocks, &at, h, latch) {
                    hold.extend(asked);
                }
            }
        }
        if hold.is_empty() {
            return false;
        }
        let with: Vec<(u32, V)> = hold.into_iter().map(|(i, holds)| (i, self.bool(holds))).collect();
        self.in_place_of(&with);
        true
    }

    /// The comparisons of the loop of `blocks` (its head `h`, its way back `latch`) with what they come out as,
    /// if it is one of those.
    fn serves_all_alike(
        &self,
        effects: &[Effect],
        blocks: &[bool],
        at: &[usize],
        h: usize,
        latch: usize,
    ) -> Option<Vec<(u32, bool)>> {
        let inside = |v: V| matches!(v, V::Inst(i) if at[i as usize] != usize::MAX && blocks[at[i as usize]]);
        let list: Vec<usize> = (0..blocks.len()).filter(|&b| blocks[b]).collect();
        // The first lane's values, and what is made of them alone with constants and shifts.
        let mut firsts: HashMap<u32, V> = HashMap::new();
        for &b in &list {
            for &i in &self.blocks[b].body {
                match &self.insts[i as usize].op {
                    Op::Call(f, args) => match effects[*f as usize] {
                        Effect::Lanes if self.funcs[*f as usize].name.starts_with("dx.op.waveReadLaneFirst") => {
                            if inside(args[1]) {
                                return None;
                            }
                            firsts.insert(i, args[1]);
                        }
                        Effect::Lanes | Effect::Writes => return None,
                        _ => {}
                    },
                    Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => return None,
                    _ => {}
                }
            }
        }
        if firsts.is_empty() {
            return None;
        }
        // The comparisons, and that nothing else asks for a first lane's value.
        let mut asked: HashMap<u32, bool> = HashMap::new();
        let mut order: Vec<u32> = Vec::new();
        let mut of_first: HashMap<u32, ()> = firsts.keys().map(|&i| (i, ())).collect();
        for &b in &list {
            for &i in &self.blocks[b].body {
                if firsts.contains_key(&i) {
                    continue;
                }
                let op = &self.insts[i as usize].op;
                let mut takes = false;
                for_each_operand(op, |v| takes |= matches!(v, V::Inst(x) if of_first.contains_key(&x)));
                if !takes {
                    continue;
                }
                match op {
                    Op::Cmp(p @ (pred::EQ | pred::NE), a, b) => {
                        if !self.own_of(&firsts, &inside, *a, *b, 8) && !self.own_of(&firsts, &inside, *b, *a, 8) {
                            return None;
                        }
                        asked.insert(i, *p == pred::EQ);
                        order.push(i);
                    }
                    Op::Bin(Bin::Or | Bin::And | Bin::Xor | Bin::Shl | Bin::LShr, ..) | Op::Cast(Cast::ZExt | Cast::Trunc, _) => {
                        of_first.insert(i, ());
                    }
                    _ => return None,
                }
            }
            for &i in &self.blocks[b].phis {
                let mut takes = false;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    takes |= matches!(v, V::Inst(x) if of_first.contains_key(&x));
                });
                if takes {
                    return None;
                }
            }
        }
        // (nor anything behind the loop)
        for (b, block) in self.blocks.iter().enumerate().filter(|(b, _)| !blocks[*b]) {
            let _ = b;
            for &i in block.phis.iter().chain(&block.body) {
                let mut takes = false;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    takes |= matches!(v, V::Inst(x) if of_first.contains_key(&x));
                });
                if takes {
                    return None;
                }
            }
            if let Some(Term::CondBr(V::Inst(x), _, _)) = block.term
                && of_first.contains_key(&x)
            {
                return None;
            }
        }
        if order.is_empty() || order.len() > ASKED {
            return None;
        }
        let count = self.count_of_rounds(blocks, at, h, latch)?;
        for bits in 0..1u32 << order.len() {
            // (the bits say which of the comparisons find the two the same)
            let all = bits == (1 << order.len()) - 1;
            let mut way = Way { m: self, asked: &asked, bits, order: &order, from: HashMap::new(), at, head: h };
            let mut b = h;
            let back = loop {
                let to = match self.blocks[b].term {
                    Some(Term::Br(t)) => t,
                    Some(Term::CondBr(c, t, f)) => match way.is(c) {
                        Is::Known(c) => {
                            if c {
                                t
                            } else {
                                f
                            }
                        }
                        // (round again while the count is below its limit)
                        Is::Same(v) if !all && b == latch && t == h && v == count.goes_on && !blocks[f] => break true,
                        Is::Same(_) => return None,
                    },
                    _ => return None,
                };
                if to == h {
                    break true;
                }
                if !blocks[to] {
                    break false;
                }
                if way.from.insert(to, b).is_some() {
                    return None;
                }
                b = to;
            };
            if back == all {
                return None;
            }
            if back {
                // (it came round by the one way back)
                if b != latch {
                    return None;
                }
                for &i in &self.blocks[h].phis {
                    let Op::Phi(ways) = &self.insts[i as usize].op else { return None };
                    let next = ways.iter().find(|w| w.1 == latch)?.0;
                    if V::Inst(i) != count.phi && way.resolve(next) != V::Inst(i) {
                        return None;
                    }
                }
            }
        }
        Some(order.iter().map(|&i| (i, asked[&i])).collect())
    }

    /// Whether `a` is what `b` is with first lanes' values in place of the lane's own, both made before the loop.
    fn own_of(&self, firsts: &HashMap<u32, V>, inside: &impl Fn(V) -> bool, a: V, b: V, deep: u32) -> bool {
        if a == b {
            return !inside(a) || matches!(a, V::Const(_));
        }
        let V::Inst(i) = a else { return false };
        if let Some(&own) = firsts.get(&i) {
            return own == b;
        }
        let V::Inst(j) = b else { return false };
        if deep == 0 {
            return false;
        }
        let same = |x: V, y: V| self.own_of(firsts, inside, x, y, deep - 1);
        match (&self.insts[i as usize].op, &self.insts[j as usize].op) {
            (Op::Bin(p, x, y), Op::Bin(q, v, w)) => p == q && same(*x, *v) && same(*y, *w),
            (Op::Cast(p, x), Op::Cast(q, v)) => {
                p == q && self.insts[i as usize].ty == self.insts[j as usize].ty && same(*x, *v)
            }
            _ => false,
        }
    }

    /// The loop's count of its rounds: used for its limit, and for nothing else.
    fn count_of_rounds(&self, blocks: &[bool], at: &[usize], h: usize, latch: usize) -> Option<Count> {
        for &p in &self.blocks[h].phis {
            let Op::Phi(ways) = &self.insts[p as usize].op else { continue };
            let next = ways.iter().find(|w| w.1 == latch)?.0;
            let V::Inst(n) = next else { continue };
            let Op::Bin(Bin::Add, a, k) = self.insts[n as usize].op else { continue };
            if a != V::Inst(p) || self.constant_of(k) != Some(1) || at[n as usize] == usize::MAX || !blocks[at[n as usize]] {
                continue;
            }
            let starts = ways.iter().filter(|w| w.1 != latch).all(|w| self.constant_of(w.0) == Some(0));
            // Who reads either.
            let mut limit = None;
            let mut others = false;
            for block in &self.blocks {
                for &i in block.phis.iter().chain(&block.body) {
                    let op = &self.insts[i as usize].op;
                    let mut reads = false;
                    for_each_operand(op, |v| reads |= v == V::Inst(p) || v == next);
                    if !reads || i == n || i == p {
                        continue;
                    }
                    match op {
                        Op::Cmp(pred::IULT, x, k)
                            if *x == next && limit.is_none() && self.constant_of(*k).is_some_and(|k| k > LANES) =>
                        {
                            limit = Some(V::Inst(i));
                        }
                        _ => others = true,
                    }
                }
            }
            if let (Some(goes_on), false, true) = (limit, others, starts) {
                return Some(Count { phi: V::Inst(p), goes_on });
            }
        }
        None
    }
}

struct Count {
    phi: V,
    /// The comparison with the limit.
    goes_on: V,
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, successors};
    use super::*;
    use crate::emit::shader::Shader;

    /// What the loop of a test does differently from one of those.
    #[derive(Clone, Copy, PartialEq)]
    enum Odd {
        Nothing,
        /// The served lanes get what the first lane holds.
        UsesFirst,
        /// Lanes not served yet go on with something new.
        Changes,
        /// The count of rounds is what comes out.
        Counts,
        /// It writes in every round.
        Writes,
        /// It compares with something else than its own.
        Other,
        /// Its limit is less than a wave's lanes.
        Short,
    }

    /// The lowering's loop: `first(x) == x` as two halves of 64 bits each, the result kept where all hold, round
    /// again where not and the count allows. How many loops and first-lane reads are left.
    fn left(odd: Odd) -> (usize, usize) {
        let mut s = Shader::new(false);
        let (b, i32t, void) = (s.entry, s.t.i32, s.t.void);
        let (z, one) = (s.m.i32(0), s.m.i32(1));
        let own = s.op(b, "loadInput.i32", Attr::ReadNone, i32t, 4, &[z, z, z, z]);
        let k: Vec<V> = (0..3).map(|k| s.m.i32(260 + k)).collect();
        let x: Vec<V> = k.iter().map(|&k| s.m.bin(b, Bin::Xor, own, k)).collect();
        let (body, after) = (s.m.new_block(), s.m.new_block());
        s.m.terminate(b, Term::Br(body));
        let (n, kept) = (s.m.phi(body, i32t), s.m.phi(body, i32t));
        let f: Vec<V> = x.iter().map(|&x| s.op(body, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[x])).collect();
        let i64t = s.m.int(64);
        let k32 = s.m.int_const(i64t, 32);
        let wide = |s: &mut Shader, lo: V, hi: V| {
            let (lo, hi) = (s.m.cast(body, Cast::ZExt, lo, i64t), s.m.cast(body, Cast::ZExt, hi, i64t));
            let hi = s.m.bin(body, Bin::Shl, hi, k32);
            s.m.bin(body, Bin::Or, lo, hi)
        };
        let (a, o) = (wide(&mut s, f[0], f[1]), wide(&mut s, x[0], if odd == Odd::Other { x[2] } else { x[1] }));
        let c0 = s.m.cmp(body, pred::EQ, a, o);
        let c1 = s.m.cmp(body, pred::EQ, f[2], x[2]);
        let both = s.m.bin(body, Bin::And, c1, c0);
        let made = s.m.bin(body, Bin::Mul, own, own);
        let made = if odd == Odd::UsesFirst { s.m.bin(body, Bin::Mul, made, f[0]) } else { made };
        let next_kept = match odd {
            Odd::Changes => s.m.bin(body, Bin::Mul, kept, made),
            _ => s.m.select(body, both, made, kept),
        };
        if odd == Odd::Writes {
            s.op(body, "storeOutput.i32", Attr::NoUnwind, void, 5, &[z, z, z, made]);
        }
        // !(c1 && c0), as the lowering has it
        let t = s.m.bool(true);
        let not0 = s.m.bin(body, Bin::Xor, c0, t);
        let stays = s.m.select(body, c1, not0, t);
        let next = s.m.bin(body, Bin::Add, n, one);
        let limit = s.m.i32(if odd == Odd::Short { 8 } else { 256 });
        let below = s.m.cmp(body, pred::IULT, next, limit);
        let again = s.m.bin(body, Bin::And, stays, below);
        s.m.terminate(body, Term::CondBr(again, body, after));
        s.m.set_phi(n, vec![(z, b), (next, body)]);
        s.m.set_phi(kept, vec![(one, b), (next_kept, body)]);
        let out = if odd == Odd::Counts { next } else { next_kept };
        s.op(after, "storeOutput.i32", Attr::NoUnwind, void, 5, &[z, z, z, out]);
        s.m.terminate(after, Term::Ret);
        s.m.optimise(super::super::opt::MODULE);
        let m = &s.m;
        let reached = m.reached();
        let reads = m.blocks.iter().flat_map(|b| &b.body).filter(|&&i| {
            matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name.contains("waveReadLaneFirst"))
        });
        let tree = m.dominator_tree();
        let back = tree.order.iter().filter(|&&b| reached[b] && successors(m.blocks[b].term).iter().any(|&t| t == b)).count();
        (back, reads.count())
    }

    #[test]
    fn a_loop_that_does_the_same_for_every_lane_runs_once() {
        assert_eq!(left(Odd::Nothing), (0, 0));
        for odd in [Odd::UsesFirst, Odd::Changes, Odd::Counts, Odd::Writes, Odd::Other, Odd::Short] {
            assert_eq!(left(odd).0, 1, "{}", odd as u32);
        }
    }
}
