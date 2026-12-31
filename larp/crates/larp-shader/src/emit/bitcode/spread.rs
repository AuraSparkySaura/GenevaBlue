//! geneva (23 Dec 2026): a mesh program's vertices as a vertex program ([`Module::by_vertex`]).
//!
//! The lanes of a mesh program's wave are of one group, and what the group has once (its number, its records'
//! addresses, what those say) the console keeps in scalars, which it takes from a lane with
//! `WaveReadLaneFirst`. A vertex program's wave holds whatever vertices came next: of two groups, or ten. So
//!
//! - a read of the first lane is the lane's own value where every lane of the group that gets there holds the
//!   same, and in a loop whose lanes only wait for the round in which it is (`Module::own_turns`);
//! - a descriptor picked by something of the group's is picked per lane (`NonUniformResourceIndex`);
//! - a test on another lane's value that only says whether the vertex is written at all is not made: what the
//!   mesh program does not write no triangle it draws has, and a vertex program may give that vertex anything;
//! - where a program asks whether every lane holds what the first does, with one way for lanes that all do and
//!   another where one does not, a vertex goes the first way, by itself (`Module::alike`);
//! - any other look at another lane, and any effect but the vertex's outputs, has no such form.

use std::collections::HashMap;

use super::opt::{Effect, Tree};
use super::{Bin, Const, Inst, Module, Op, Term, V, for_each_operand, pred, successors};

/// Who holds a value alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    /// Every vertex of the draw.
    Draw,
    /// Those of a group.
    Group,
    /// Nobody: a vertex's own.
    Lane,
}

/// The vertices of a group, as the low bits of a vertex's number.
const IN_GROUP: u32 = crate::emit::MESH_LANES.trailing_zeros();

/// The most lanes a wave has.
const LANES: u32 = 128;

/// What a value of a loop is from round to round ([`Module::own_turns`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// Another in each round.
    Round,
    /// The same in whichever round.
    Same,
    Yes,
    No,
}

impl Turn {
    fn both(self, other: Turn) -> Turn {
        if self == Turn::Round || other == Turn::Round { Turn::Round } else { Turn::Same }
    }

    fn not(self) -> Turn {
        match self {
            Turn::Yes => Turn::No,
            Turn::No => Turn::Yes,
            t => t,
        }
    }

    fn and(self, other: Turn) -> Turn {
        match (self, other) {
            (Turn::No, _) | (_, Turn::No) => Turn::No,
            (Turn::Yes, t) | (t, Turn::Yes) => t,
            _ => self.both(other),
        }
    }

    /// `a` where this holds, `b` where it does not.
    fn pick(self, a: Turn, b: Turn) -> Turn {
        match self {
            Turn::Yes => a,
            Turn::No => b,
            Turn::Same if a == b => a,
            _ => self.both(a.both(b)),
        }
    }
}

/// A branch on whether every lane holds what the first does ([`Module::alike`]).
struct Alike {
    /// The block that asks, and the way of lanes of which one holds another value.
    asks: usize,
    other: usize,
    /// The look at the lanes that says so.
    ballot: u32,
    /// The first lane's value: the lane's own on the way of lanes that all hold it.
    first: u32,
}

/// Whether every path to block `b` goes through `a`.
fn under(tree: &Tree, a: usize, mut b: usize) -> bool {
    loop {
        if a == b {
            return true;
        }
        let up = tree.idom[b];
        if up == b || up == usize::MAX {
            return false;
        }
        b = up;
    }
}

struct Loop {
    blocks: Vec<bool>,
    /// The blocks with a way out.
    exits: Vec<usize>,
}

/// Who holds each value alike where it is made, and who leaves each loop together.
struct Spread {
    of: Vec<Who>,
    at: Vec<usize>,
    loops: Vec<Loop>,
    inside: Vec<Vec<usize>>,
    left: Vec<Who>,
}

impl Spread {
    /// Who holds `v` alike among the lanes that read it in block `b`: lanes that left a loop at different rounds
    /// hold what different rounds made.
    fn read(&self, v: V, b: usize) -> Who {
        let V::Inst(i) = v else { return Who::Draw };
        let mut who = self.of[i as usize];
        let made = self.at[i as usize];
        if made != usize::MAX {
            for &l in &self.inside[made] {
                if !self.loops[l].blocks[b] {
                    who = who.max(self.left[l]);
                }
            }
        }
        who
    }
}

impl Module {
    /// Makes the module one whose lanes may be of different groups, for `passes` of the clean-up; why it cannot be.
    pub(crate) fn by_vertex(&mut self, passes: u32) -> Result<(), &'static str> {
        // (what only the triangles needed is gone after this)
        self.clear_out(passes);
        while self.own_turns() {
            self.clear_out(passes);
        }
        let mut s = self.spread(&[]);
        if self.write_always(&s) {
            self.clear_out(passes);
            s = self.spread(&[]);
        }
        let alike = self.alike();
        // (what only lanes of different values come to)
        let mut gone = vec![false; self.blocks.len()];
        if !alike.is_empty() {
            s = self.spread(&alike);
            let tree = self.dominator_tree();
            for (b, gone) in gone.iter_mut().enumerate() {
                *gone = alike.iter().any(|a| under(&tree, a.other, b));
            }
        }
        let effects = self.effects();
        let mut own = Vec::new();
        let mut picked = Vec::new();
        for (b, block) in self.blocks.iter().enumerate() {
            if s.at.is_empty() {
                break;
            }
            if gone[b] {
                continue;
            }
            for &i in &block.body {
                match &self.insts[i as usize].op {
                    Op::Call(f, args) => {
                        let name = self.funcs[*f as usize].name.as_str();
                        let name = name.strip_prefix("dx.op.").unwrap_or(name);
                        match effects[*f as usize] {
                            Effect::Lanes if name.starts_with("waveReadLaneFirst") => {
                                if s.read(args[1], b) == Who::Lane && !alike.iter().any(|a| a.first == i) {
                                    return Err("a part of a mesh program that takes another vertex's own value");
                                }
                                own.push((i, args[1]));
                            }
                            Effect::Lanes if alike.iter().any(|a| a.ballot == i) => {}
                            Effect::Lanes => return Err("a part of a mesh program that looks at other lanes"),
                            Effect::Writes if !name.starts_with("storeOutput") => {
                                return Err("a part of a mesh program with an effect of its own");
                            }
                            _ => {}
                        }
                        if name.starts_with("createHandleFromHeap") && s.read(args[1], b) != Who::Draw {
                            picked.push(i);
                        }
                    }
                    Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => {
                        return Err("a part of a mesh program that writes memory");
                    }
                    _ => {}
                }
            }
        }
        let per_lane = self.bool(true);
        for i in picked {
            if let Op::Call(_, args) = &mut self.insts[i as usize].op {
                args[3] = per_lane;
            }
        }
        self.in_place_of(&own);
        if !alike.is_empty() {
            let no = self.bool(false);
            for a in &alike {
                if let Some(Term::CondBr(c, _, _)) = &mut self.blocks[a.asks].term {
                    *c = no;
                }
            }
            self.clear_out(passes);
            let effects = self.effects();
            if self.blocks.iter().flat_map(|b| &b.body).any(|&i| self.class(&effects, i) == Effect::Lanes) {
                return Err("a part of a mesh program that looks at other lanes");
            }
        }
        Ok(())
    }

    /// The branches that ask whether a lane holds another value than the first (how many do: none, or not), where the
    /// first lane's value is read nowhere but behind them. The host cuts a group into waves as it likes, and each asks
    /// for itself, so what a vertex is given is the same by either way, whichever others are in its wave; a vertex
    /// alone holds what it holds itself, and goes the way of lanes that all hold the same, where the first
    /// lane's value is each lane's own.
    fn alike(&self) -> Vec<Alike> {
        let op = |v: V| match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        };
        let call = |v: V, name: &str| match op(v)? {
            Op::Call(f, args) if self.funcs[*f as usize].name.starts_with(name) => Some(args.as_slice()),
            _ => None,
        };
        // (how many lanes of the word `word` say yes, of which ballot)
        let counted = |v: V, word: u32| match call(v, "dx.op.unaryBits.")? {
            &[code, x] if self.constant_of(code) == Some(31) => match op(x)? {
                Op::Extract(from, k) if *k == word => Some(*from),
                _ => None,
            },
            _ => None,
        };
        let asked = |c: V| {
            let Op::Cmp(pred::NE, count, none) = op(c)? else { return None };
            let Op::Bin(Bin::Add, low, high) = op(*count)? else { return None };
            let ballot = counted(*low, 0)?;
            if self.constant_of(*none) != Some(0) || counted(*high, 1) != Some(ballot) {
                return None;
            }
            let [_, differs] = *call(ballot, "dx.op.waveActiveBallot")? else { return None };
            let Op::Select(same, no, yes) = op(differs)? else { return None };
            if self.int_k(*no) != Some((1, 0)) || self.int_k(*yes) != Some((1, 1)) {
                return None;
            }
            let Op::Cmp(pred::EQ, x, y) = op(*same)? else { return None };
            let (V::Inst(ballot), V::Inst(same)) = (ballot, *same) else { return None };
            [(*x, *y), (*y, *x)].into_iter().find_map(|(first, own)| match (first, call(first, "dx.op.waveReadLaneFirst")) {
                (V::Inst(first), Some(&[_, of])) if of == own => Some((ballot, same, first)),
                _ => None,
            })
        };
        let found: Vec<(usize, usize, usize, (u32, u32, u32))> = self
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(b, block)| match block.term {
                Some(Term::CondBr(c, other, all)) if other != all => Some((b, other, all, asked(c)?)),
                _ => None,
            })
            .collect();
        if found.is_empty() {
            return Vec::new();
        }
        let tree = self.dominator_tree();
        let behind = |found: &(usize, usize, usize, (u32, u32, u32))| {
            let &(b, other, all, (_, same, first)) = found;
            let on_a_way = |x: usize| under(&tree, other, x) || under(&tree, all, x);
            let reads = |i: u32| {
                let mut it = false;
                for_each_operand(&self.insts[i as usize].op, |v| it |= v == V::Inst(first));
                it
            };
            tree.preds[other] == [b]
                && tree.preds[all] == [b]
                && tree.order.iter().all(|&x| {
                    let block = &self.blocks[x];
                    block.body.iter().all(|&i| i == same || on_a_way(x) || !reads(i))
                        && block.phis.iter().all(|&p| match &self.insts[p as usize].op {
                            Op::Phi(ways) => ways.iter().all(|&(v, from)| v != V::Inst(first) || on_a_way(from)),
                            _ => true,
                        })
                })
        };
        found
            .into_iter()
            .filter(behind)
            .map(|(asks, other, _, (ballot, _, first))| Alike { asks, other, ballot, first })
            .collect()
    }

    /// Loops whose lanes each wait for their turn: `first = WaveReadLaneFirst(own)`, and a lane leaves in the round in
    /// which `first` is its own value, as the console's programs pick a register by a number of the lane's. Where the
    /// loop does nothing but work something out, a lane has all it takes out of it from that one round, which
    /// knows of the other lanes nothing but `first`: the lane's own value there. So `first` is that value, and the
    /// first round is the last. Returns whether there was one.
    fn own_turns(&mut self) -> bool {
        let effects = self.effects();
        let mut found: Vec<(u32, V)> = Vec::new();
        let mut known: Vec<(u32, bool)> = Vec::new();
        'blocks: for (b, block) in self.blocks.iter().enumerate() {
            let Some(Term::CondBr(leaves, t, f)) = block.term else { continue };
            // (a block that comes back to itself, with one way out)
            let gone = match (t == b, f == b) {
                (false, true) => Turn::Yes,
                (true, false) => Turn::No,
                _ => continue,
            };
            let here = |v: V| matches!(v, V::Inst(i) if block.phis.contains(&i) || block.body.contains(&i));
            let mut first = None;
            for &i in &block.body {
                match (self.class(&effects, i), &self.insts[i as usize].op) {
                    (Effect::Pure | Effect::Reads, _) => {}
                    (Effect::Lanes, Op::Call(f, args))
                        if first.is_none()
                            && self.funcs[*f as usize].name.starts_with("dx.op.waveReadLaneFirst")
                            && !here(args[1]) =>
                    {
                        first = Some((i, args[1]));
                    }
                    _ => continue 'blocks,
                }
            }
            let Some((first, own)) = first else { continue };
            // A lane stays until its turn, and goes then.
            let before = self.turns(b, first, own, None);
            let now = self.turns(b, first, own, Some(&before));
            if self.turn_of(&now, leaves) != gone || self.turn_of(&before, leaves) != gone.not() {
                continue;
            }
            // Nothing of any other round goes out with it.
            let mut clean = true;
            let mut look = |v: V| clean &= !here(v) || self.turn_of(&now, v) != Turn::Round;
            for (_, other) in self.blocks.iter().enumerate().filter(|(x, _)| *x != b) {
                for &i in other.phis.iter().chain(&other.body) {
                    for_each_operand(&self.insts[i as usize].op, &mut look);
                }
                if let Some(Term::CondBr(c, _, _)) = other.term {
                    look(c);
                }
            }
            if clean {
                found.push((first, own));
                known.extend(block.body.iter().filter_map(|&i| Some((i, self.is_own(i, first, own)?))));
            }
        }
        for (i, yes) in known {
            found.push((i, self.bool(yes)));
        }
        self.in_place_of(&found);
        !found.is_empty()
    }

    /// Whether `i` asks if `first` is `own` (or if it is not).
    fn is_own(&self, i: u32, first: u32, own: V) -> Option<bool> {
        match self.insts[i as usize].op {
            Op::Cmp(p @ (pred::EQ | pred::NE), x, y) if [(x, y), (y, x)].contains(&(V::Inst(first), own)) => Some(p == pred::EQ),
            _ => None,
        }
    }

    fn turn_of(&self, turns: &HashMap<u32, Turn>, v: V) -> Turn {
        match (v, self.int_k(v)) {
            (V::Inst(i), _) => turns.get(&i).copied().unwrap_or(Turn::Same),
            (_, Some((1, k))) if k != 0 => Turn::Yes,
            (_, Some((1, _))) => Turn::No,
            _ => Turn::Same,
        }
    }

    /// What each value of the loop `b` is in the rounds before a lane's own, or, given those as `before`, in the
    /// lane's own round, in which `first` is its `own` value.
    fn turns(&self, b: usize, first: u32, own: V, before: Option<&HashMap<u32, Turn>>) -> HashMap<u32, Turn> {
        let block = &self.blocks[b];
        let now = before.is_some();
        // (what the rounds before left as it came in)
        let kept = |p: u32| {
            let Op::Phi(ways) = &self.insts[p as usize].op else { return false };
            let stays = |mut v: V| {
                while let V::Inst(i) = v {
                    if i == p {
                        return true;
                    }
                    let (Some(before), Op::Select(c, x, y), true) = (before, &self.insts[i as usize].op, block.body.contains(&i)) else {
                        break;
                    };
                    v = match self.turn_of(before, *c) {
                        Turn::Yes => *x,
                        Turn::No => *y,
                        _ => break,
                    };
                }
                false
            };
            ways.iter().filter(|w| w.1 == b).all(|w| stays(w.0))
        };
        let mut turns: HashMap<u32, Turn> =
            block.phis.iter().map(|&p| (p, if now && kept(p) { Turn::Same } else { Turn::Round })).collect();
        for &i in &block.body {
            let of = |v: V| self.turn_of(&turns, v);
            let op = &self.insts[i as usize].op;
            let turn = match *op {
                _ if i == first => if now { Turn::Same } else { Turn::Round },
                Op::Select(c, x, y) => of(c).pick(of(x), of(y)),
                Op::Bin(Bin::And, x, y) => of(x).and(of(y)),
                Op::Bin(Bin::Or, x, y) => of(x).not().and(of(y).not()).not(),
                Op::Cmp(..) => match self.is_own(i, first, own).map(|yes| yes == now).or_else(|| if now { None } else { self.never_so_far(b, i) }) {
                    Some(true) => Turn::Yes,
                    Some(false) => Turn::No,
                    None => {
                        let mut any = Turn::Same;
                        for_each_operand(op, |v| any = any.both(of(v)));
                        any
                    }
                },
                _ => {
                    let mut any = Turn::Same;
                    for_each_operand(op, |v| any = any.both(of(v)));
                    any
                }
            };
            turns.insert(i, turn);
        }
        turns
    }

    /// What `i` says, if it holds the number of the loop's round against a constant and says the same in every round
    /// a lane may have to wait: fewer than a wave has lanes, for the first lane of each round leaves in it.
    fn never_so_far(&self, b: usize, i: u32) -> Option<bool> {
        let Op::Cmp(p, x, k) = self.insts[i as usize].op else { return None };
        let k = self.constant_of(k)?;
        let one_more = |v: V| match v {
            V::Inst(n) => match self.insts[n as usize].op {
                Op::Bin(Bin::Add, a, one) if self.constant_of(one) == Some(1) => Some(a),
                _ => None,
            },
            _ => None,
        };
        // (counted from nothing, by one a round)
        let round = |v: V| match v {
            V::Inst(n) if self.blocks[b].phis.contains(&n) => match &self.insts[n as usize].op {
                Op::Phi(ways) => ways.iter().all(|&(w, from)| if from == b { one_more(w) == Some(v) } else { self.constant_of(w) == Some(0) }),
                _ => false,
            },
            _ => false,
        };
        let more = if round(x) {
            0
        } else if one_more(x).is_some_and(round) {
            1
        } else {
            return None;
        };
        let says = |n: u32| {
            Some(match p {
                pred::EQ => n == k,
                pred::NE => n != k,
                pred::IUGT => n > k,
                pred::IUGE => n >= k,
                pred::IULT => n < k,
                pred::IULE => n <= k,
                _ => return None,
            })
        };
        let one = says(more)?;
        (more..more + LANES - 1).all(|n| says(n) == Some(one)).then_some(one)
    }

    /// The clean-up, and the branches that stood around what is gone.
    fn clear_out(&mut self, passes: u32) {
        self.optimise(passes);
        self.drop_dead();
        while self.moot() {
            self.optimise(passes);
            self.drop_dead();
        }
    }

    /// Makes every branch whose two ways do nothing and meet with the same values go one of them. Returns whether
    /// there was one.
    fn moot(&mut self) -> bool {
        // (the block a way comes to that does something, and the one before it)
        let end = |b: usize, first: usize| {
            let (mut from, mut to) = (b, first);
            for _ in 0..self.blocks.len() {
                match &self.blocks[to] {
                    x if x.body.is_empty() && x.phis.is_empty() => match x.term {
                        Some(Term::Br(next)) => (from, to) = (to, next),
                        _ => break,
                    },
                    _ => break,
                }
            }
            (from, to)
        };
        let mut found = Vec::new();
        for (b, block) in self.blocks.iter().enumerate() {
            let Some(Term::CondBr(c, t, f)) = block.term else { continue };
            if t == f || matches!(c, V::Const(_)) {
                continue;
            }
            let ((from_t, to_t), (from_f, to_f)) = (end(b, t), end(b, f));
            let same = |&i: &u32| match &self.insts[i as usize].op {
                Op::Phi(ways) => {
                    let of = |p: usize| ways.iter().find(|w| w.1 == p).map(|w| w.0);
                    of(from_t).is_some() && of(from_t) == of(from_f)
                }
                _ => false,
            };
            if to_t == to_f && from_t != from_f && self.blocks[to_t].phis.iter().all(same) {
                found.push(b);
            }
        }
        let yes = self.bool(true);
        for &b in &found {
            if let Some(Term::CondBr(c, _, _)) = &mut self.blocks[b].term {
                *c = yes;
            }
        }
        !found.is_empty()
    }

    /// Takes the way that writes the vertex at every branch, outside the loops, that has one such way and asks
    /// another lane which to take. Returns whether there was one.
    fn write_always(&mut self, s: &Spread) -> bool {
        let effects = self.effects();
        let writes = |i: u32| matches!(&self.insts[i as usize].op, Op::Call(f, _)
            if self.funcs[*f as usize].name.starts_with("dx.op.storeOutput"));
        // What depends on another lane's own value.
        let mut asks = vec![false; self.insts.len()];
        loop {
            let mut changed = false;
            for (b, block) in self.blocks.iter().enumerate() {
                for &i in block.phis.iter().chain(&block.body) {
                    if asks[i as usize] {
                        continue;
                    }
                    let op = &self.insts[i as usize].op;
                    let mut it = match op {
                        Op::Call(f, args) if effects[*f as usize] == Effect::Lanes => {
                            !self.funcs[*f as usize].name.starts_with("dx.op.waveReadLaneFirst")
                                || s.read(args[1], b) == Who::Lane
                        }
                        _ => false,
                    };
                    for_each_operand(op, |v| it |= matches!(v, V::Inst(x) if asks[x as usize]));
                    changed |= it;
                    asks[i as usize] = it;
                }
            }
            if !changed {
                break;
            }
        }
        // The blocks an output is written in or behind.
        let mut leads: Vec<bool> = self.blocks.iter().map(|b| b.body.iter().any(|&i| writes(i))).collect();
        loop {
            let mut changed = false;
            for b in 0..self.blocks.len() {
                if !leads[b] && successors(self.blocks[b].term).iter().any(|&t| leads[t]) {
                    leads[b] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut found = Vec::new();
        for (b, block) in self.blocks.iter().enumerate() {
            if let Some(Term::CondBr(V::Inst(c), t, f)) = block.term
                && asks[c as usize]
                && s.inside[b].is_empty()
                && leads[t] != leads[f]
            {
                found.push((b, leads[t]));
            }
        }
        let any = !found.is_empty();
        for (b, way) in found {
            let way = self.bool(way);
            if let Some(Term::CondBr(c, _, _)) = &mut self.blocks[b].term {
                *c = way;
            }
        }
        any
    }

    /// Gives every use of an instruction of `with` the value beside it, and leaves the instruction out.
    pub(super) fn in_place_of(&mut self, with: &[(u32, V)]) {
        if with.is_empty() {
            return;
        }
        let mut to: Vec<Option<V>> = vec![None; self.insts.len()];
        for &(i, v) in with {
            to[i as usize] = Some(v);
        }
        let end = |mut v: V| {
            while let V::Inst(i) = v {
                match to[i as usize] {
                    Some(n) => v = n,
                    None => break,
                }
            }
            v
        };
        for Inst { op, .. } in &mut self.insts {
            super::map_operands(op, |v| *v = end(*v));
        }
        for b in &mut self.blocks {
            b.body.retain(|&i| to[i as usize].is_none());
            if let Some(Term::CondBr(c, _, _)) = &mut b.term {
                *c = end(*c);
            }
        }
    }

    pub(super) fn constant_of(&self, v: V) -> Option<u32> {
        match v {
            V::Const(c) => match self.consts[c as usize].1 {
                Const::Int(k) => Some(k as u32),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether `v` is the vertex's number, the program's one input.
    fn vertex_number(&self, v: V) -> bool {
        matches!(v, V::Inst(i) if matches!(&self.insts[i as usize].op, Op::Call(f, _)
            if self.funcs[*f as usize].name.starts_with("dx.op.loadInput")))
    }

    /// Who holds what. The least there can be is taken first and raised until every rule holds. What the first
    /// lane says at a branch of `alike` is the group's.
    fn spread(&self, alike: &[Alike]) -> Spread {
        let n = self.blocks.len();
        let mut s = Spread {
            of: vec![Who::Draw; self.insts.len()],
            at: vec![usize::MAX; self.insts.len()],
            loops: Vec::new(),
            inside: vec![Vec::new(); n],
            left: Vec::new(),
        };
        if n == 0 {
            s.at.clear();
            return s;
        }
        let tree = self.dominator_tree();
        let effects = self.effects();
        for (b, block) in self.blocks.iter().enumerate() {
            for &i in block.phis.iter().chain(&block.body) {
                s.at[i as usize] = b;
            }
        }
        // The loops, one per header, and what comes back to each.
        let mut back: Vec<Vec<usize>> = vec![Vec::new(); n];
        for &h in &tree.order {
            back[h] = tree.preds[h].iter().copied().filter(|&p| under(&tree, h, p)).collect();
            if back[h].is_empty() {
                continue;
            }
            let blocks = self.upto(&tree.preds, &back[h], h);
            let exits = (0..n).filter(|&b| blocks[b] && successors(self.blocks[b].term).iter().any(|&t| !blocks[t])).collect();
            for b in (0..n).filter(|&b| blocks[b]) {
                s.inside[b].push(s.loops.len());
            }
            s.loops.push(Loop { blocks, exits });
        }
        s.left = vec![Who::Draw; s.loops.len()];
        // Per block with joins: the branches that say which way in a lane takes.
        let mut choices: Vec<Vec<usize>> = vec![Vec::new(); n];
        for &b in &tree.order {
            if self.blocks[b].phis.is_empty() {
                continue;
            }
            let mut ways: Vec<usize> = tree.preds[b].iter().copied().filter(|p| !back[b].contains(p)).collect();
            let mut region = if ways.len() > 1 { self.upto(&tree.preds, &ways, tree.idom[b]) } else { vec![false; n] };
            ways.clone_from(&back[b]);
            if ways.len() > 1 {
                // (which of a loop's ways back a lane takes)
                for (r, l) in region.iter_mut().zip(self.upto(&tree.preds, &ways, b)) {
                    *r |= l;
                }
            }
            choices[b] = (0..n).filter(|&x| region[x] && matches!(self.blocks[x].term, Some(Term::CondBr(..)))).collect();
        }
        let asks = |s: &Spread, x: usize| match self.blocks[x].term {
            Some(Term::CondBr(c, _, _)) => s.read(c, x),
            _ => Who::Draw,
        };
        loop {
            let mut changed = false;
            for &b in &tree.order {
                let block = &self.blocks[b];
                if !block.phis.is_empty() {
                    let way = choices[b].iter().map(|&x| asks(&s, x)).max().unwrap_or(Who::Draw);
                    for &i in &block.phis {
                        let Op::Phi(from) = &self.insts[i as usize].op else { continue };
                        let who = from.iter().map(|&(v, p)| s.read(v, p)).max().unwrap_or(Who::Draw).max(way);
                        changed |= who > s.of[i as usize];
                        s.of[i as usize] = who.max(s.of[i as usize]);
                    }
                }
                for &i in &block.body {
                    let op = &self.insts[i as usize].op;
                    let mut who = Who::Draw;
                    for_each_operand(op, |v| who = who.max(s.read(v, b)));
                    match op {
                        Op::Call(f, _) => {
                            if self.funcs[*f as usize].name.starts_with("dx.op.loadInput") {
                                who = Who::Lane;
                            } else if matches!(effects[*f as usize], Effect::Writes) {
                                who = Who::Lane;
                            }
                        }
                        Op::Bin(Bin::LShr, v, k)
                            if self.vertex_number(*v) && self.constant_of(*k).is_some_and(|k| (IN_GROUP..32).contains(&k)) =>
                        {
                            who = Who::Group;
                        }
                        Op::Bin(Bin::And, v, k)
                            if self.vertex_number(*v)
                                && self.constant_of(*k).is_some_and(|k| k & ((1 << IN_GROUP) - 1) == 0) =>
                        {
                            who = Who::Group;
                        }
                        Op::Bin(Bin::UDiv, v, k)
                            if self.vertex_number(*v)
                                && self.constant_of(*k).is_some_and(|k| k != 0 && k % (1 << IN_GROUP) == 0) =>
                        {
                            who = Who::Group;
                        }
                        // (the program's own memory: a lane's; a constant table is read by its index alone)
                        Op::Load(_) if !matches!(self.class(&effects, i), Effect::Pure) => who = Who::Lane,
                        Op::AtomicRmw(..) | Op::CmpXchg(..) => who = Who::Lane,
                        _ => {}
                    }
                    if alike.iter().any(|a| a.first == i) {
                        who = Who::Group;
                    }
                    changed |= who > s.of[i as usize];
                    s.of[i as usize] = who.max(s.of[i as usize]);
                }
            }
            for l in 0..s.loops.len() {
                let who = s.loops[l].exits.iter().map(|&x| asks(&s, x)).max().unwrap_or(Who::Draw);
                changed |= who > s.left[l];
                s.left[l] = who.max(s.left[l]);
            }
            if !changed {
                return s;
            }
        }
    }

    /// The blocks that lead to `from` without going through `head`, and `head`.
    pub(super) fn upto(&self, preds: &[Vec<usize>], from: &[usize], head: usize) -> Vec<bool> {
        let mut seen = vec![false; self.blocks.len()];
        seen[head] = true;
        let mut work: Vec<usize> = from.to_vec();
        while let Some(b) = work.pop() {
            if !std::mem::replace(&mut seen[b], true) {
                work.extend(&preds[b]);
            }
        }
        seen
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, Cast, pred};
    use super::*;
    use crate::emit::shader::Shader;

    const PASSES: u32 = super::super::opt::ALL & super::super::opt::MODULE;

    fn vertex(s: &mut Shader) -> V {
        let b = s.entry;
        let (z, u, i32t) = (s.m.i32(0), s.m.i32(0), s.t.i32);
        s.op(b, "loadInput.i32", Attr::ReadNone, i32t, 4, &[z, z, z, u])
    }
    fn first(s: &mut Shader, b: usize, x: V) -> V {
        let i32t = s.t.i32;
        s.op(b, "waveReadLaneFirst.i32", Attr::NoUnwind, i32t, 118, &[x])
    }
    fn out(s: &mut Shader, b: usize, x: V) {
        let (z, void) = (s.m.i32(0), s.t.void);
        s.op(b, "storeOutput.i32", Attr::NoUnwind, void, 5, &[z, z, z, x]);
    }
    /// What a buffer of the heap, picked by `at`, has at `at`.
    fn load(s: &mut Shader, b: usize, at: V) -> V {
        let h = s.heap_handle(b, at, false, false, (11, 0));
        let (u, i32t) = (s.m.i32(0), s.t.i32);
        let r = s.op(b, "rawBufferLoad.f32", Attr::ReadOnly, s.t.res_ret, 139, &[h, at, u, u, u]);
        let f = s.m.extract(b, r, 0);
        s.m.cast(b, Cast::Bitcast, f, i32t)
    }
    fn calls(s: &Shader, name: &str) -> Vec<Vec<V>> {
        let m = &s.m;
        m.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter_map(|&i| match &m.insts[i as usize].op {
                Op::Call(f, a) if m.funcs[*f as usize].name.starts_with(&format!("dx.op.{name}")) => Some(a.clone()),
                _ => None,
            })
            .collect()
    }

    /// The vertex's number, its group's and its own within the group.
    fn numbers(s: &mut Shader) -> (V, V) {
        let v = vertex(s);
        let (seven, low) = (s.m.i32(7), s.m.i32(127));
        let b = s.entry;
        (s.m.bin(b, Bin::LShr, v, seven), s.m.bin(b, Bin::And, v, low))
    }

    #[test]
    fn the_first_lane_of_a_group_s_value_is_the_lane_itself_and_its_buffer_is_picked_per_lane() {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (group, own) = numbers(&mut s);
        let g = first(&mut s, b, group);
        let of_group = load(&mut s, b, g);
        let k = s.m.i32(12);
        let of_draw = load(&mut s, b, k);
        let sum = s.m.bin(b, Bin::Add, of_group, of_draw);
        let sum = s.m.bin(b, Bin::Add, sum, own);
        out(&mut s, b, sum);
        s.m.terminate(b, Term::Ret);
        s.m.by_vertex(PASSES).unwrap();
        assert!(calls(&s, "wave").is_empty());
        let (yes, no) = (s.m.bool(true), s.m.bool(false));
        let mut marks: Vec<V> = calls(&s, "createHandleFromHeap").iter().map(|a| a[3]).collect();
        marks.sort_by_key(|&m| m == yes);
        assert_eq!(marks, [no, yes]);
    }

    #[test]
    fn a_vertex_s_own_value_is_not_the_group_s() {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (_, own) = numbers(&mut s);
        let g = first(&mut s, b, own);
        out(&mut s, b, g);
        s.m.terminate(b, Term::Ret);
        assert!(s.m.by_vertex(PASSES).is_err());
        // (and nobody reads this one: it is gone before anything is asked)
        let mut s = Shader::new(false);
        let b = s.entry;
        let (group, own) = numbers(&mut s);
        first(&mut s, b, own);
        out(&mut s, b, group);
        s.m.terminate(b, Term::Ret);
        assert!(s.m.by_vertex(PASSES).is_ok());
    }

    /// A join behind a branch on `cond(group, own)`, of two values of the group, read by its first lane.
    fn joined(cond: impl Fn(V, V) -> V) -> Result<(), &'static str> {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (group, own) = numbers(&mut s);
        let (one, two, join) = (s.m.new_block(), s.m.new_block(), s.m.new_block());
        let k = s.m.i32(3);
        let c = s.m.cmp(b, pred::IULT, cond(group, own), k);
        s.m.terminate(b, Term::CondBr(c, one, two));
        let x = load(&mut s, one, group);
        let y = s.m.bin(two, Bin::Add, group, k);
        s.m.terminate(one, Term::Br(join));
        s.m.terminate(two, Term::Br(join));
        let i32t = s.t.i32;
        let p = s.m.phi(join, i32t);
        s.m.set_phi(p, vec![(x, one), (y, two)]);
        let g = first(&mut s, join, p);
        out(&mut s, join, g);
        s.m.terminate(join, Term::Ret);
        s.m.by_vertex(PASSES)
    }

    #[test]
    fn a_join_is_the_group_s_only_where_the_group_comes_the_same_way() {
        assert!(joined(|group, _| group).is_ok());
        assert!(joined(|_, own| own).is_err());
    }

    /// A loop that counts up until `stop(count, group, own)`, and what it counted read by its first lane behind it.
    fn counted(inside: bool, by_own: bool) -> Result<(), &'static str> {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (group, own) = numbers(&mut s);
        let (body, after) = (s.m.new_block(), s.m.new_block());
        s.m.terminate(b, Term::Br(body));
        let i32t = s.t.i32;
        let n = s.m.phi(body, i32t);
        let (z, k) = (s.m.i32(0), s.m.i32(1));
        let next = s.m.bin(body, Bin::Add, n, k);
        if inside {
            // (every lane still in the loop is in the same round of it)
            let g = first(&mut s, body, next);
            out(&mut s, body, g);
        }
        let c = s.m.cmp(body, pred::IULT, next, if by_own { own } else { group });
        s.m.terminate(body, Term::CondBr(c, body, after));
        s.m.set_phi(n, vec![(z, b), (next, body)]);
        let g = if inside { group } else { first(&mut s, after, next) };
        out(&mut s, after, g);
        s.m.terminate(after, Term::Ret);
        s.m.by_vertex(PASSES)
    }

    #[test]
    fn what_a_loop_leaves_is_the_group_s_only_where_the_group_leaves_it_together() {
        assert!(counted(true, true).is_ok());
        assert!(counted(true, false).is_ok());
        assert!(counted(false, false).is_ok());
        assert!(counted(false, true).is_err());
    }

    /// The vertex written only where `asks` a lane: with `also`, something else is written where it does not.
    fn guarded(also: bool) -> Result<usize, &'static str> {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (group, own) = numbers(&mut s);
        let (yes, no) = (s.m.new_block(), s.m.new_block());
        let count = first(&mut s, b, own);
        let c = s.m.cmp(b, pred::IULT, own, count);
        s.m.terminate(b, Term::CondBr(c, yes, no));
        out(&mut s, yes, group);
        s.m.terminate(yes, Term::Ret);
        if also {
            out(&mut s, no, own);
        }
        s.m.terminate(no, Term::Ret);
        s.m.by_vertex(PASSES)?;
        Ok(calls(&s, "storeOutput").len())
    }

    #[test]
    fn a_vertex_is_written_whatever_another_lane_says_of_that_alone() {
        assert_eq!(guarded(false), Ok(1));
        assert!(guarded(true).is_err());
    }

    /// What the vertex picks by its own number from what `pick` gives, each lane in its turn: `also` makes what the
    /// lane leaves by of its turn and of whether the loop went `rounds` times round, `out` what it writes of what it
    /// picked and of the number of rounds.
    fn in_turns(
        rounds: u32,
        pick: impl Fn(&mut Shader, usize, V, V, V) -> V,
        also: impl Fn(&mut Shader, usize, V, V) -> V,
        goes_out: impl Fn(&mut Shader, usize, V, V) -> V,
    ) -> Result<Shader, &'static str> {
        in_turns_of(false, rounds, pick, also, goes_out)
    }

    /// [`in_turns`], of a register that every round adds one to (`moves`).
    fn in_turns_of(
        moves: bool,
        rounds: u32,
        pick: impl Fn(&mut Shader, usize, V, V, V) -> V,
        also: impl Fn(&mut Shader, usize, V, V) -> V,
        goes_out: impl Fn(&mut Shader, usize, V, V) -> V,
    ) -> Result<Shader, &'static str> {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (group, own) = numbers(&mut s);
        let (body, after) = (s.m.new_block(), s.m.new_block());
        s.m.terminate(b, Term::Br(body));
        let i32t = s.t.i32;
        let (n, had) = (s.m.phi(body, i32t), s.m.phi(body, i32t));
        let (z, one, most) = (s.m.i32(0), s.m.i32(1), s.m.i32(rounds));
        let g = first(&mut s, body, own);
        let mine = s.m.cmp(body, pred::EQ, g, own);
        let new = pick(&mut s, body, g, group, had);
        let old = if moves { s.m.bin(body, Bin::Add, had, one) } else { had };
        let got = s.m.select(body, mine, new, old);
        let next = s.m.bin(body, Bin::Add, n, one);
        let long = s.m.cmp(body, pred::IUGE, next, most);
        let done = also(&mut s, body, mine, long);
        s.m.terminate(body, Term::CondBr(done, after, body));
        s.m.set_phi(n, vec![(z, b), (next, body)]);
        s.m.set_phi(had, vec![(z, b), (got, body)]);
        let x = goes_out(&mut s, after, got, next);
        out(&mut s, after, x);
        s.m.terminate(after, Term::Ret);
        s.m.by_vertex(PASSES)?;
        Ok(s)
    }

    #[test]
    fn a_loop_in_which_each_lane_waits_for_its_turn_is_the_lane_s_own_pick() {
        // (the third of the table is the register the loop writes: what it was before the loop, at the lane's turn)
        let table = |s: &mut Shader, b: usize, g: V, group: V, had: V| {
            let (z, one, two) = (s.m.i32(0), s.m.i32(1), s.m.i32(2));
            let (is_z, is_one, is_two) = (s.m.cmp(b, pred::EQ, g, z), s.m.cmp(b, pred::EQ, g, one), s.m.cmp(b, pred::EQ, g, two));
            let x = s.m.select(b, is_z, group, z);
            let x = s.m.select(b, is_one, g, x);
            s.m.select(b, is_two, had, x)
        };
        let either = |s: &mut Shader, b: usize, mine: V, long: V| s.m.bin(b, Bin::Or, mine, long);
        let picked = |_: &mut Shader, _: usize, got: V, _: V| got;
        // (as the console's programs do it, whose loops the translator ends after 256 rounds)
        for rounds in [128, 256] {
            let s = in_turns(rounds, table, either, picked).unwrap();
            assert!(calls(&s, "wave").is_empty());
            // Nobody goes round any more.
            let reached = s.m.reached();
            for (b, block) in s.m.blocks.iter().enumerate().filter(|(b, _)| reached[*b]) {
                assert!(block.phis.is_empty() && !matches!(block.term, Some(Term::CondBr(..))), "block {b}");
            }
        }
        // One that a lane may leave before its turn: after fewer rounds than there may be lanes, or by its own will.
        assert!(in_turns(127, table, either, picked).is_err());
        assert!(in_turns(256, table, |s, b, mine, _| {
            let v = s.m.cast(b, Cast::ZExt, mine, s.t.i32);
            let k = s.m.i32(5);
            s.m.cmp(b, pred::IULT, v, k)
        }, picked).is_err());
        // One that takes the number of its round with it.
        assert!(in_turns(256, table, either, |s, b, got, next| s.m.bin(b, Bin::Add, got, next)).is_err());
        // One that writes in every round, and one whose register changes in every round.
        assert!(in_turns(256, |s, b, g, group, _| { out(s, b, g); group }, either, picked).is_err());
        assert!(in_turns_of(true, 256, table, either, picked).is_err());
    }

    /// A group that asks whether all its lanes hold the same own value: what a buffer has at the first lane's where they do
    /// (a value of that read by its first lane once more), and else the least of all lanes. `then` makes what is
    /// written of the first lane's value and of what the two ways meet with; `turned`: the ways the other way round.
    fn asked(turned: bool, then: impl Fn(&mut Shader, usize, V, V) -> V) -> Result<Shader, &'static str> {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (_, own) = numbers(&mut s);
        let (all, other, join) = (s.m.new_block(), s.m.new_block(), s.m.new_block());
        let (z, one) = (s.m.i32(0), s.m.i32(1));
        let (yes, no, i32t) = (s.m.bool(true), s.m.bool(false), s.t.i32);
        let f = first(&mut s, b, own);
        let same = s.m.cmp(b, pred::EQ, f, own);
        let differs = s.m.select(b, same, no, yes);
        let four = s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let r = s.op(b, "waveActiveBallot", Attr::NoUnwind, four, 116, &[differs]);
        let words = [s.m.extract(b, r, 0), s.m.extract(b, r, 1)];
        let counts = words.map(|w| s.op(b, "unaryBits.i32", Attr::ReadNone, i32t, 31, &[w]));
        let count = s.m.bin(b, Bin::Add, counts[0], counts[1]);
        let any = s.m.cmp(b, pred::NE, count, z);
        s.m.terminate(b, if turned { Term::CondBr(any, all, other) } else { Term::CondBr(any, other, all) });
        let at = load(&mut s, all, f);
        let at = first(&mut s, all, at);
        let x = load(&mut s, all, at);
        let x = s.m.bin(all, Bin::Add, x, own);
        s.m.terminate(all, Term::Br(join));
        let y = s.op(other, "waveActiveOp.i32", Attr::NoUnwind, i32t, 119, &[own, one, one]);
        s.m.terminate(other, Term::Br(join));
        let p = s.m.phi(join, i32t);
        s.m.set_phi(p, vec![(x, all), (y, other)]);
        let w = then(&mut s, join, f, p);
        out(&mut s, join, w);
        s.m.terminate(join, Term::Ret);
        s.m.by_vertex(PASSES)?;
        Ok(s)
    }

    #[test]
    fn a_vertex_alone_goes_the_way_of_lanes_that_all_hold_the_same() {
        let s = asked(false, |_, _, _, p| p).unwrap();
        assert!(calls(&s, "wave").is_empty());
        assert_eq!(calls(&s, "storeOutput").len(), 1);
        // Both buffers are picked by what is now each vertex's own.
        let handles = calls(&s, "createHandleFromHeap");
        assert_eq!(handles.len(), 2);
        assert!(handles.iter().all(|a| s.m.int_k(a[3]) == Some((1, 1))));
        // The first lane's value read behind the ways' end as well, and what they meet with read by its first lane:
        // those are another vertex's.
        assert!(asked(false, |s, b, f, p| s.m.bin(b, Bin::Add, f, p)).is_err());
        assert!(asked(false, |s, b, _, p| first(s, b, p)).is_err());
        // The ways the other way round.
        assert!(asked(true, |_, _, _, p| p).is_err());
    }

    #[test]
    fn a_branch_around_nothing_asks_nobody() {
        // (another lane's own value says which of two empty ways to take: they meet with the same value, or not)
        let go = |same: bool| {
            let mut s = Shader::new(false);
            let b = s.entry;
            let (group, own) = numbers(&mut s);
            let (one, two, join) = (s.m.new_block(), s.m.new_block(), s.m.new_block());
            let k = s.m.i32(3);
            let f = first(&mut s, b, own);
            let c = s.m.cmp(b, pred::IULT, f, k);
            s.m.terminate(b, Term::CondBr(c, one, two));
            s.m.terminate(one, Term::Br(join));
            s.m.terminate(two, Term::Br(join));
            let i32t = s.t.i32;
            let p = s.m.phi(join, i32t);
            s.m.set_phi(p, vec![(group, one), (if same { group } else { k }, two)]);
            out(&mut s, join, p);
            s.m.terminate(join, Term::Ret);
            s.m.by_vertex(PASSES)
        };
        assert!(go(true).is_ok());
        assert!(go(false).is_err());
    }

    #[test]
    fn other_looks_at_other_lanes_have_no_such_form() {
        for (name, code) in [("waveAnyTrue", 113), ("quadReadLaneAt.i32", 122), ("waveGetLaneIndex", 111)] {
            let mut s = Shader::new(false);
            let b = s.entry;
            let (group, _) = numbers(&mut s);
            let i32t = s.t.i32;
            let x = s.op(b, name, Attr::NoUnwind, i32t, code, &[group]);
            out(&mut s, b, x);
            s.m.terminate(b, Term::Ret);
            assert!(s.m.by_vertex(PASSES).is_err(), "{name}");
        }
    }
}
