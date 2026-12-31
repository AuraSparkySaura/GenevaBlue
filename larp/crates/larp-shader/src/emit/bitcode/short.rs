//! Shorter forms of what the lowering writes for one console instruction,
//! where the program shows that they give the same value ([`super::facts`]).

use super::facts::Facts;
use super::opt::{map_operands, resolve};
use super::{Attr, Bin, Cast, Const, Inst, Module, Op, Ty, V, for_each_operand, pred};

/// `dx.op.tertiary.f32`: a times b plus c, rounded once.
const MAD: u32 = 46;

/// What an infinity a program makes itself is kept to ([`Module::tame`]): two to the 40th. Three of them
/// multiplied are a number yet, and no distance, light or weight comes near it.
const BOUND: f32 = (1u64 << 40) as f32;
/// ... and a power of two, which may be larger (shadow maps can hold powers up to two to the 115th): two to
/// the 120th.
const POWER: f32 = f32::from_bits(0x7b80_0000);

/// What the instructions that read a value make of it, by the value's
/// instruction.
struct Uses {
    /// Something may tell -0 from +0: what divides by it or stores its bits,
    /// or an operation that passes the sign on to such a one.
    sign: Vec<bool>,
    /// Something may tell a NaN from a zero.
    nan: Vec<bool>,
}

/// What an operand's zero sign means to an instruction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sign {
    /// Nothing.
    Lost,
    /// The result's may depend on it, and nothing else does.
    Kept,
    /// The result depends on it.
    Seen,
}

impl Module {
    /// With sound numbers ([`super::super::lower::with_sound_numbers`]): what can be an infinity or a NaN
    /// though it is worked out of finite numbers (a quotient by what can be zero, one over the root of zero,
    /// a logarithm of zero, a power) is kept to a number out of all bounds. Zero times that is zero, as
    /// the console's multiply has it of an infinity, so no multiply after it needs a guard; anything
    /// else times it is out of all bounds as before. A NaN stays one, and so does what is asked for an
    /// infinity or a NaN by a comparison or by its bits.
    /// `done`: the instructions that have their bound already.
    pub(super) fn tame(&mut self, done: &mut std::collections::HashSet<u32>) -> bool {
        if self.blocks.is_empty() || !super::super::lower::sound_numbers() {
            return false;
        }
        let order = self.dominator_tree().order;
        let mut facts = Facts::new(self, &order);
        let asked = self.asked_wild(&order);
        let minus = self.minus_zero(&order, &facts);
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        for &b in &order {
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                map_operands(&mut self.insts[i as usize].op, |v| resolve(&repl, v));
                let tamed = if asked.get(i as usize) == Some(&true) || done.contains(&i) { None } else { self.tamed(i, &mut kept, &mut facts, &minus, done) };
                repl.resize(self.insts.len(), None);
                if let Some(v) = tamed {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
        }
        if changed {
            self.replace(&repl);
        }
        changed
    }

    /// Instruction `i` again and what keeps it to a finite number behind it, at the end of `body`; none where it is one.
    /// `minus`: what can be -0 ([`Module::minus_zero`]), of which a quotient or a root is the infinity below zero.
    fn tamed(&mut self, i: u32, body: &mut Vec<u32>, facts: &mut Facts, minus: &[bool], done: &mut std::collections::HashSet<u32>) -> Option<V> {
        let (ty, op) = (self.insts[i as usize].ty, self.insts[i as usize].op.clone());
        let float = self.float();
        // (the larger of, the smaller of, whether it can be a NaN)
        let (over, under, nan) = match &op {
            Op::Bin(Bin::SDiv, a, b) if ty == float && facts.get(self, *b).num.small() => {
                let (x, y) = (facts.get(self, *a).num, facts.get(self, *b).num);
                let below = x.lo < 0.0 || y.lo < 0.0 || self.can_be_minus_zero(*b, minus);
                (below.then_some(-BOUND), Some(BOUND), x.nan || y.nan || x.zero() && y.zero())
            }
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.unary.f32" => {
                let x = facts.get(self, args[1]).num;
                let below = x.nan || x.lo < 0.0;
                match self.int_k(args[0])?.1 {
                    21 if x.hi >= 120.0 => (None, Some(POWER), x.nan),
                    23 if x.lo < super::facts::LEAST => (Some(-BOUND), None, below),
                    25 if x.lo < super::facts::LEAST => (self.can_be_minus_zero(args[1], minus).then_some(-BOUND), Some(BOUND), below),
                    _ => return None,
                }
            }
            _ => return None,
        };
        // (the products after a possible NaN keep their guards, so nothing is gained)
        if nan {
            return None;
        }
        let mut v = self.written(ty, op, body, facts);
        if let V::Inst(raw) = v {
            done.insert(raw);
        }
        for (code, bound) in [(35, over), (36, under)] {
            let Some(k) = bound else { continue };
            let k = self.f32(k.to_bits());
            let op = self.dx("binary.f32", float, code, &[v, k]);
            v = self.written(float, op, body, facts);
        }
        facts.bound(self, v, over.unwrap_or(f32::NEG_INFINITY), under.unwrap_or(f32::INFINITY));
        Some(v)
    }

    /// Per instruction: something looks whether it is an infinity or a NaN, by a comparison or by its bits, at
    /// the value itself or at what hands it on as it is (its bits put together, its sign changed, one of
    /// several chosen, another lane's).
    fn asked_wild(&self, order: &[usize]) -> Vec<bool> {
        let mut asked = vec![false; self.insts.len()];
        let mut todo: Vec<u32> = Vec::new();
        // (whether it is above a number past the bound is the same question)
        let large = |v: V| self.float_k(v).or_else(|| self.int_k(v).map(|k| k.1 as u32)).is_some_and(|k| k & 0x7fff_ffff >= BOUND.to_bits());
        let k = |v: V| self.int_k(v).map(|k| k.1 as u32);
        let of_float = |i: u32| matches!(self.types[self.insts[i as usize].ty.0 as usize], super::TypeDef::Float);
        fn ask(v: V, asked: &mut [bool], todo: &mut Vec<u32>) {
            if let V::Inst(i) = v
                && !std::mem::replace(&mut asked[i as usize], true)
            {
                todo.push(i);
            }
        }
        for &b in order {
            for &i in &self.blocks[b].body {
                match &self.insts[i as usize].op {
                    Op::Cmp(p, x, y) => {
                        let of_nan = matches!(*p, pred::ORD | pred::UNO);
                        for (v, o) in [(*x, *y), (*y, *x)] {
                            if of_nan || large(o) {
                                ask(v, &mut asked, &mut todo);
                            }
                        }
                    }
                    // (the exponent alone, or what stands below it)
                    Op::Bin(Bin::And, x, y) => {
                        for (v, o) in [(*x, *y), (*y, *x)] {
                            if matches!(k(o), Some(0x7f80_0000 | 0xff80_0000 | 0x007f_ffff)) {
                                ask(v, &mut asked, &mut todo);
                            }
                        }
                    }
                    Op::Bin(Bin::LShr | Bin::AShr, x, n) if k(*n) == Some(23) => ask(*x, &mut asked, &mut todo),
                    Op::Call(f, args) if self.funcs[*f as usize].name.starts_with("dx.op.isSpecialFloat") => ask(args[1], &mut asked, &mut todo),
                    _ => {}
                }
            }
        }
        while let Some(i) = todo.pop() {
            match &self.insts[i as usize].op {
                Op::Cast(Cast::Bitcast, v) => ask(*v, &mut asked, &mut todo),
                Op::Bin(Bin::Sub, z, v) if of_float(i) && self.float_k(*z).is_some_and(|z| z << 1 == 0) => ask(*v, &mut asked, &mut todo),
                Op::Bin(Bin::And | Bin::Or | Bin::Xor | Bin::Shl | Bin::LShr | Bin::AShr | Bin::Add | Bin::Sub, a, b) if !of_float(i) => {
                    ask(*a, &mut asked, &mut todo);
                    ask(*b, &mut asked, &mut todo);
                }
                Op::Select(_, t, f) => {
                    ask(*t, &mut asked, &mut todo);
                    ask(*f, &mut asked, &mut todo);
                }
                Op::Phi(incoming) => incoming.iter().for_each(|&(v, _)| ask(v, &mut asked, &mut todo)),
                Op::Call(f, args) => {
                    let code = args.first().and_then(|&c| k(c)).unwrap_or(0);
                    match (self.funcs[*f as usize].name.as_str(), code) {
                        ("dx.op.unary.f32", 6) => ask(args[1], &mut asked, &mut todo),
                        ("dx.op.binary.f32", 35 | 36) => args[1..].iter().for_each(|&v| ask(v, &mut asked, &mut todo)),
                        (n, _) if n.starts_with("dx.op.waveReadLane") || n.starts_with("dx.op.quadReadLaneAt") => ask(args[1], &mut asked, &mut todo),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        asked
    }

    /// Rewrites every block with the shorter forms. Returns whether
    /// anything changed.
    pub(super) fn shorten(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let order = self.dominator_tree().order;
        let mut facts = Facts::new(self, &order);
        let uses = self.uses(&order, &facts);
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;
        for &b in &order {
            let body = std::mem::take(&mut self.blocks[b].body);
            let mut kept = Vec::with_capacity(body.len());
            for i in body {
                map_operands(&mut self.insts[i as usize].op, |v| resolve(&repl, v));
                let shorter = self.shorter(i, &mut kept, &mut facts, &uses);
                repl.resize(self.insts.len(), None);
                if let Some(v) = shorter {
                    repl[i as usize] = Some(v);
                    changed = true;
                    continue;
                }
                kept.push(i);
            }
            self.blocks[b].body = kept;
        }
        if changed {
            self.replace(&repl);
        }
        changed
    }

    /// The shorter form of instruction `i`, its instructions put at the end
    /// of `body`.
    fn shorter(&mut self, i: u32, body: &mut Vec<u32>, facts: &mut Facts, uses: &Uses) -> Option<V> {
        match self.insts[i as usize].op {
            Op::Select(c, t, f) => self
                .legacy(i, c, t, f, body, facts, uses)
                .or_else(|| self.extreme(i, c, t, f, body, facts, uses)),
            Op::Call(..) => self.within(i, facts),
            Op::Bin(Bin::And, x, k) => {
                // The low bits of a number that has no others.
                let (32, k) = self.int_k(k)? else { return None };
                ((k + 1).is_power_of_two() && u64::from(facts.get(self, x).whole.hi) <= k).then_some(x)
            }
            _ => None,
        }
    }

    /// The larger or the smaller of two unsigned numbers where one is known
    /// to be it (an index kept inside a table it never leaves, an offset of
    /// a thread's number kept below a view's end).
    fn within(&self, i: u32, facts: &Facts) -> Option<V> {
        let Op::Call(g, args) = &self.insts[i as usize].op else {
            return None;
        };
        let &[code, a, b] = &args[..] else { return None };
        if self.funcs[*g as usize].name != "dx.op.binary.i32" {
            return None;
        }
        let (x, y) = (facts.get(self, a).whole, facts.get(self, b).whole);
        match self.int_k(code)?.1 {
            39 if x.lo >= y.hi => Some(a),
            39 if y.lo >= x.hi => Some(b),
            40 if x.hi <= y.lo => Some(a),
            40 if y.hi <= x.lo => Some(b),
            _ => None,
        }
    }

    /// Whether `c ? t : f` is the larger or the smaller of two floats as the lowering writes it
    /// ([`Module::extreme`]): `f` the host's own operation, `t` one of two zeros' bits.
    pub(super) fn of_two_zeros(&self, c: V, t: V, f: V) -> bool {
        let inst = |v: V| match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        };
        let Some(Op::Call(g, args)) = inst(f) else { return false };
        let &[code, a, b] = &args[..] else { return false };
        if self.funcs[*g as usize].name != "dx.op.binary.f32" || !matches!(self.int_k(code), Some((_, 35 | 36))) {
            return false;
        }
        let Some(&Op::Cmp(pred::EQ, m, z)) = inst(c) else { return false };
        let Some(&Op::Bin(Bin::And, either, all)) = inst(m) else { return false };
        let Some(&Op::Bin(Bin::Or, x, y)) = inst(either) else { return false };
        let Some(&Op::Cast(Cast::Bitcast, sign)) = inst(t) else { return false };
        let of = |v: V, f: V| match inst(v) {
            Some(&Op::Cast(Cast::Bitcast, x)) => x == f,
            _ => self.int_k(v).is_some_and(|k| self.float_k(f) == Some(k.1 as u32)),
        };
        self.int_k(z).is_some_and(|k| k.1 == 0)
            && self.int_k(all).is_some_and(|k| k.1 == 0x7fff_ffff)
            && (of(x, a) && of(y, b) || of(x, b) && of(y, a))
            && (sign == either || matches!(inst(sign), Some(&Op::Bin(Bin::And, p, q)) if p == x && q == y || p == y && q == x))
    }

    /// The larger or the smaller of two floats, as the lowering writes it:
    /// of two zeros the one whose sign the console gives, else the host's
    /// own operation, which may give either zero. It is the host's operation
    /// alone where one side is never a zero, or nothing asks for the sign of
    /// a zero; and the larger of a value and +0 is never -0.
    fn extreme(&mut self, i: u32, c: V, t: V, f: V, body: &mut Vec<u32>, facts: &mut Facts, uses: &Uses) -> Option<V> {
        let V::Inst(r) = f else { return None };
        let Op::Call(g, args) = &self.insts[r as usize].op else {
            return None;
        };
        let &[code, a, b] = &args[..] else { return None };
        if self.funcs[*g as usize].name != "dx.op.binary.f32" {
            return None;
        }
        let larger = match self.int_k(code) {
            Some((_, 35)) => true,
            Some((_, 36)) => false,
            _ => return None,
        };
        // (a | b) & 0x7fffffff == 0 ? a & b : larger; a | b for the smaller
        let inst = |v: V| match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        };
        let Some(&Op::Cmp(pred::EQ, m, z)) = inst(c) else {
            return None;
        };
        let Some(&Op::Bin(Bin::And, either, all)) = inst(m) else {
            return None;
        };
        if self.int_k(z)?.1 != 0 || self.int_k(all)?.1 != 0x7fff_ffff {
            return None;
        }
        let Some(&Op::Bin(Bin::Or, x, y)) = inst(either) else {
            return None;
        };
        let Some(&Op::Cast(Cast::Bitcast, sign)) = inst(t) else {
            return None;
        };
        let bits = |v: V, f: V| match inst(v) {
            Some(&Op::Cast(Cast::Bitcast, x)) => x == f,
            _ => self.int_k(v).is_some_and(|k| self.float_k(f) == Some(k.1 as u32)),
        };
        if !(bits(x, a) && bits(y, b) || bits(x, b) && bits(y, a)) {
            return None;
        }
        let of_two = if larger { Bin::And } else { Bin::Or };
        match inst(sign) {
            Some(&Op::Bin(op, p, q)) if op == of_two && (p == x && q == y || p == y && q == x) => {}
            Some(_) if sign == either && !larger => {}
            _ => return None,
        }
        if !facts.get(self, a).num.zero() || !facts.get(self, b).num.zero() || !uses.sign[i as usize] {
            return Some(f);
        }
        if larger && (self.float_k(a) == Some(0) || self.float_k(b) == Some(0)) {
            let (float, zero) = (self.float(), self.f32(0));
            return Some(self.written(float, Op::Bin(Bin::Add, f, zero), body, facts));
        }
        None
    }

    /// The console's multiply where zero times anything is zero, as the
    /// lowering writes it: `a == 0 || b == 0 ? 0 : a * b`. The plain product
    /// differs from it in two ways: zero times an infinity or a NaN is a
    /// NaN, and zero times a negative number is -0. So a side needs its
    /// guard only where it can be zero and the other an infinity or a NaN,
    /// and what reads the product does not take a NaN for a zero; and where
    /// something asks for the sign of a zero, adding +0 to the product (in
    /// the same instruction) makes +0 of -0 and changes nothing else.
    fn legacy(&mut self, i: u32, c: V, t: V, f: V, body: &mut Vec<u32>, facts: &mut Facts, uses: &Uses) -> Option<V> {
        if self.float_k(t) != Some(0) {
            return None;
        }
        let V::Inst(m) = f else { return None };
        let Op::Bin(Bin::Mul, a, b) = self.insts[m as usize].op else {
            return None;
        };
        let guards = self.zero_guards(c, a, b)?;
        let (x, y) = (facts.get(self, a).num, facts.get(self, b).num);
        let asked = uses.nan[i as usize];
        let needs = [asked && x.zero() && y.wild(), asked && y.zero() && x.wild()];
        if guards.len() == usize::from(needs[0]) + usize::from(needs[1]) {
            return None;
        }
        let zero = self.f32(0);
        let float = self.float();
        let r = if uses.sign[i as usize] {
            let op = self.dx("tertiary.f32", float, MAD, &[a, b, zero]);
            self.written(float, op, body, facts)
        } else {
            f
        };
        // (the guard that is left, if the lowering wrote it)
        let left = guards.into_iter().find(|&(_, v)| needs[0] && v == a || needs[1] && v == b);
        Some(match left {
            Some((g, _)) => self.written(float, Op::Select(g, zero, r), body, facts),
            None => r,
        })
    }

    /// Per instruction: whether it can be -0. (Least fixed point: a join is it where one of its values is.)
    fn minus_zero(&self, order: &[usize], facts: &Facts) -> Vec<bool> {
        let mut is = vec![false; self.insts.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order {
                for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    if !is[i as usize] && self.makes_minus_zero(i, &is, facts) {
                        is[i as usize] = true;
                        changed = true;
                    }
                }
            }
        }
        is
    }

    /// Whether `v` can be -0, by what is known of the instructions (`is`).
    fn can_be_minus_zero(&self, v: V, is: &[bool]) -> bool {
        match v {
            // (one made since is not in the list)
            V::Inst(i) => is.get(i as usize).copied().unwrap_or(true),
            V::Const(_) => self.float_k(v).or_else(|| self.int_k(v).map(|k| k.1 as u32)).is_none_or(|k| k == 0x8000_0000),
            _ => true,
        }
    }

    fn makes_minus_zero(&self, i: u32, is: &[bool], facts: &Facts) -> bool {
        let m = |v: V| self.can_be_minus_zero(v, is);
        // A product, or a quotient: -0 of two of one sign never.
        let product = |a: V, b: V| {
            let above = |v: V| facts.get(self, v).num.lo >= 0.0 && !facts.get(self, v).num.nan && !m(v);
            a != b && !(above(a) && above(b))
        };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], super::TypeDef::Float);
        match &inst.op {
            Op::Bin(Bin::Add, a, b) if float => m(*a) && m(*b),
            Op::Bin(Bin::Sub, a, _) if float => m(*a),
            Op::Bin(Bin::Mul | Bin::SDiv, a, b) if float => product(*a, *b),
            // (not where a constant clears the sign)
            Op::Bin(Bin::And, a, b) => ![*a, *b].iter().any(|&k| self.int_k(k).is_some_and(|k| k.1 >> 31 & 1 == 0)),
            Op::Cast(Cast::UiToFp | Cast::SiToFp, _) => false,
            Op::Cast(Cast::Bitcast, v) => m(*v),
            Op::Select(_, t, f) => m(*t) || m(*f),
            Op::Phi(incoming) => incoming.iter().any(|&(v, _)| m(v)),
            Op::Call(f, args) => {
                let code = args.first().and_then(|&c| self.int_k(c)).map_or(-1, |k| k.1 as i64);
                match (self.funcs[*f as usize].name.as_str(), code) {
                    // FAbs, Exp, Rsqrt
                    ("dx.op.unary.f32", 6 | 21 | 25) => false,
                    // Saturate, Frc, Sqrt
                    ("dx.op.unary.f32", 7 | 22 | 24) => m(args[1]),
                    ("dx.op.binary.f32", 35 | 36) => m(args[1]) || m(args[2]),
                    ("dx.op.tertiary.f32", 46) => product(args[1], args[2]) && m(args[3]),
                    (name, _) if name.starts_with("dx.op.waveReadLane") || name.starts_with("dx.op.quadReadLaneAt") => m(args[1]),
                    _ => true,
                }
            }
            _ => true,
        }
    }

    /// With sound numbers: what the sign of a zero in operand `k` means to instruction `i` where more is known
    /// than its kind ([`Module::sign_of`]): a sum is -0 only of two -0, a divisor that is never zero has no
    /// sign of one, a value read from another lane is the value it was.
    fn sign_known(&self, i: u32, k: usize, is: &[bool], facts: &Facts) -> Sign {
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], super::TypeDef::Float);
        let m = |v: V| self.can_be_minus_zero(v, is);
        let zero = |v: V| facts.get(self, v).num.zero();
        match &inst.op {
            Op::Bin(Bin::Add, a, b) if float && !m(if k == 0 { *b } else { *a }) => Sign::Lost,
            Op::Bin(Bin::Sub, a, _) if float && k == 1 && !m(*a) => Sign::Lost,
            Op::Bin(Bin::SDiv, _, b) if float && k == 1 && !zero(*b) => Sign::Lost,
            Op::Call(f, args) => {
                let code = args.first().and_then(|&c| self.int_k(c)).map_or(-1, |c| c.1 as i64);
                match (self.funcs[*f as usize].name.as_str(), code) {
                    ("dx.op.unary.f32", 25) if !zero(args[1]) => Sign::Lost,
                    ("dx.op.tertiary.f32", 46) if matches!(k, 1 | 2) && (args[1] == args[2] || !m(args[3])) => Sign::Lost,
                    ("dx.op.tertiary.f32", 46) if k == 3 && args[1] == args[2] => Sign::Lost,
                    // (the larger of it and a number above zero is no zero)
                    // (unless that is a NaN: then it is the zero)
                    ("dx.op.binary.f32", 35) if matches!(k, 1 | 2) && !facts.get(self, args[3 - k]).num.nan && facts.get(self, args[3 - k]).num.lo >= super::facts::LEAST => Sign::Lost,
                    ("dx.op.binary.f32", 36) if matches!(k, 1 | 2) && !facts.get(self, args[3 - k]).num.nan && facts.get(self, args[3 - k]).num.hi <= -super::facts::LEAST => Sign::Lost,
                    (name, _) if k == 1 && (name.starts_with("dx.op.waveReadLane") || name.starts_with("dx.op.quadReadLaneAt")) => Sign::Kept,
                    _ => self.sign_of(i, k),
                }
            }
            _ => self.sign_of(i, k),
        }
    }

    fn uses(&self, order: &[usize], facts: &Facts) -> Uses {
        let n = self.insts.len();
        let minus = if facts.sound { self.minus_zero(order, facts) } else { Vec::new() };
        let mut uses = Uses { sign: vec![false; n], nan: vec![false; n] };
        let mut work: Vec<u32> = Vec::new();
        let mut kept: Vec<Vec<u32>> = vec![Vec::new(); n];
        for &b in order {
            for &i in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                let mut k = 0;
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(x) = v {
                        match if facts.sound { self.sign_known(i, k, &minus, facts) } else { self.sign_of(i, k) } {
                            Sign::Lost => {}
                            Sign::Kept => kept[i as usize].push(x),
                            Sign::Seen if uses.sign[x as usize] => {}
                            Sign::Seen => {
                                uses.sign[x as usize] = true;
                                work.push(x);
                            }
                        }
                        if !self.nan_is_zero(i, k) {
                            uses.nan[x as usize] = true;
                        }
                    }
                    k += 1;
                });
            }
        }
        while let Some(i) = work.pop() {
            for &x in &kept[i as usize] {
                if !std::mem::replace(&mut uses.sign[x as usize], true) {
                    work.push(x);
                }
            }
        }
        uses
    }

    /// What the sign of a zero in operand `k` means to instruction `i`.
    /// Integers that hold a float's bits count as the float.
    fn sign_of(&self, i: u32, k: usize) -> Sign {
        let inst = &self.insts[i as usize];
        let whole = self.int_bits(inst.ty).is_some();
        match &inst.op {
            Op::Bin(op, a, b) if whole => match op {
                // Bit by bit: the sign's only makes the result's.
                Bin::And => {
                    let other = if k == 0 { *b } else { *a };
                    match self.int_k(other) {
                        Some((32, m)) if m >> 31 == 0 => Sign::Lost,
                        _ => Sign::Kept,
                    }
                }
                Bin::Or | Bin::Xor => Sign::Kept,
                Bin::Shl if k == 0 && self.int_k(*b).is_some_and(|n| n.1 > 0) => Sign::Lost,
                _ => Sign::Seen,
            },
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, ..) => Sign::Kept,
            Op::Bin(Bin::SDiv, ..) if k == 0 => Sign::Kept,
            Op::Cast(Cast::Bitcast, _) | Op::Phi(_) => Sign::Kept,
            Op::Cast(Cast::FpToUi | Cast::FpToSi, _) => Sign::Lost,
            Op::Cmp(p, ..) if *p <= pred::TRUE => Sign::Lost,
            Op::Select(..) => Sign::Kept,
            Op::Call(f, args) => {
                let code = args.first().and_then(|&c| self.int_k(c)).map_or(0, |k| k.1);
                let name = self.funcs[*f as usize].name.as_str();
                match name.strip_prefix("dx.op.").unwrap_or(name) {
                    "unary.f32" => match code {
                        // FAbs, the tests of a class, Cos, Exp, Log
                        6 | 8..=12 | 21 | 23 => Sign::Lost,
                        // Saturate, Sin, Frc, Sqrt, the roundings
                        7 | 13 | 22 | 24 | 26..=29 => Sign::Kept,
                        _ => Sign::Seen,
                    },
                    "binary.f32" | "tertiary.f32" => Sign::Kept,
                    n if n.starts_with("sample") || n.starts_with("textureLoad") || n.starts_with("textureGather") => Sign::Lost,
                    // Sound numbers: no reader of a picture, a target or a vertex' values tells the two zeros apart.
                    n if super::super::lower::sound_numbers() && ["textureStore", "storeOutput", "storeVertexOutput"].iter().any(|p| n.starts_with(p)) => Sign::Lost,
                    // (A stored float keeps the sign of its zero.)
                    _ => Sign::Seen,
                }
            }
            _ => Sign::Seen,
        }
    }

    /// Whether instruction `i` makes of a NaN in operand `k` what it makes of
    /// a zero.
    fn nan_is_zero(&self, i: u32, k: usize) -> bool {
        match &self.insts[i as usize].op {
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.unary.f32" => {
                args.first().and_then(|&c| self.int_k(c)).is_some_and(|c| c.1 == 7)
            }
            // The larger of it and a number not below zero, the smaller of it
            // and one not above: the number.
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.binary.f32" && matches!(k, 1 | 2) => {
                let other = self.float_value(args[3 - k]);
                match (args.first().and_then(|&c| self.int_k(c)).map(|c| c.1), other) {
                    (Some(35), Some(x)) => x >= 0.0 && !(x == 0.0 && x.is_sign_negative()),
                    (Some(36), Some(x)) => x < 0.0,
                    _ => false,
                }
            }
            // A comparison neither holds for.
            Op::Cmp(p, a, b) if *p <= pred::TRUE => {
                let (p, other) = if k == 0 { (*p, *b) } else { (turned(*p), *a) };
                match (p, self.float_value(other)) {
                    (pred::OGT, Some(x)) => x >= 0.0,
                    (pred::OLT, Some(x)) => x <= 0.0,
                    (pred::OGE, Some(x)) => x > 0.0,
                    (pred::OLE, Some(x)) => x < 0.0,
                    (pred::OEQ, Some(x)) => x != 0.0 && !x.is_nan(),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// The comparisons with zero `c` is made of, each with the side of the
    /// product it asks about; `None` where `c` is anything else.
    fn zero_guards(&self, c: V, a: V, b: V) -> Option<Vec<(V, V)>> {
        let one = |v: V| {
            let V::Inst(i) = v else { return None };
            let Op::Cmp(pred::OEQ, x, z) = self.insts[i as usize].op else {
                return None;
            };
            (matches!(self.float_k(z), Some(0 | 0x8000_0000)) && (x == a || x == b)).then_some((v, x))
        };
        if let Some(g) = one(c) {
            return Some(vec![g]);
        }
        let V::Inst(i) = c else { return None };
        let Op::Bin(Bin::Or, l, r) = self.insts[i as usize].op else {
            return None;
        };
        Some(vec![one(l)?, one(r)?])
    }

    /// The bits of a float constant.
    pub(super) fn float_k(&self, v: V) -> Option<u32> {
        let V::Const(c) = v else { return None };
        match self.consts[c as usize].1 {
            Const::Float(bits) => Some(bits),
            _ => None,
        }
    }

    /// The call of `dx.op.<name>`, an operation without an effect.
    fn dx(&mut self, name: &str, ret: Ty, code: u32, args: &[V]) -> Op {
        let code = self.i32(code);
        let params = std::iter::once(&code).chain(args).map(|&a| self.type_of(a)).collect();
        let ty = self.func_ty(ret, params);
        self.ptr(ty);
        let V::Func(f) = self.function(&format!("dx.op.{name}"), ty, Some(Attr::ReadNone), false) else {
            unreachable!("a function")
        };
        Op::Call(f, std::iter::once(code).chain(args.iter().copied()).collect())
    }

    /// A new instruction at the end of `body`.
    fn written(&mut self, ty: Ty, op: Op, body: &mut Vec<u32>, facts: &mut Facts) -> V {
        let i = self.insts.len() as u32;
        self.insts.push(Inst { ty, op });
        body.push(i);
        let v = V::Inst(i);
        facts.add(self, v);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::super::Term;
    use super::*;
    use crate::emit::shader::Shader;

    #[test]
    fn a_product_that_is_put_out_keeps_the_console_s_zero() {
        let mut s = Shader::new(false);
        let (b, f32t, void) = (s.entry, s.t.f32, s.t.void);
        let z = s.m.i32(0);
        let a = s.op(b, "loadInput.f32", Attr::ReadNone, f32t, 4, &[z, z, z, z]);
        let (k, zero) = (s.m.f32((-2.0f32).to_bits()), s.m.f32(0));
        let (ga, gk) = (s.m.cmp(b, pred::OEQ, a, zero), s.m.cmp(b, pred::OEQ, k, zero));
        let either = s.m.bin(b, Bin::Or, ga, gk);
        let p = s.m.bin(b, Bin::Mul, a, k);
        let r = s.m.select(b, either, zero, p);
        s.op(b, "storeOutput.f32", Attr::NoUnwind, void, 5, &[z, z, z, r]);
        s.m.terminate(b, Term::Ret);
        s.m.shorten();
        let m = &s.m;
        assert!(m.blocks[b].body.iter().any(|&i| {
            matches!(&m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.tertiary.f32")
        }));
    }

    /// The console's product of input 0, put through `of`, and input 1, put out, after the passes: how many choices are
    /// left in it, and how many times the larger or the smaller of two is taken.
    fn product(sound: bool, of: impl Fn(&mut Shader, V) -> V) -> (usize, usize) {
        let made = || {
            let mut s = Shader::new(false);
            let (b, f32t, void) = (s.entry, s.t.f32, s.t.void);
            let (z, one) = (s.m.i32(0), s.m.i32(1));
            let x = s.op(b, "loadInput.f32", Attr::ReadNone, f32t, 4, &[z, z, z, z]);
            let y = s.op(b, "loadInput.f32", Attr::ReadNone, f32t, 4, &[one, z, z, z]);
            let x = of(&mut s, x);
            let zero = s.m.f32(0);
            let (gx, gy) = (s.m.cmp(b, pred::OEQ, x, zero), s.m.cmp(b, pred::OEQ, y, zero));
            let either = s.m.bin(b, Bin::Or, gx, gy);
            let p = s.m.bin(b, Bin::Mul, x, y);
            let r = s.m.select(b, either, zero, p);
            s.op(b, "storeOutput.f32", Attr::NoUnwind, void, 5, &[z, z, z, r]);
            s.m.terminate(b, Term::Ret);
            s.m.tame(&mut std::collections::HashSet::new());
            s.m.shorten();
            let m = &s.m;
            let count = |f: &dyn Fn(&Op) -> bool| m.blocks[b].body.iter().filter(|&&i| f(&m.insts[i as usize].op)).count();
            (
                count(&|op| matches!(op, Op::Select(..))),
                count(&|op| matches!(op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.binary.f32")),
            )
        };
        if sound { crate::emit::with_sound_numbers(made) } else { made() }
    }

    #[test]
    fn with_sound_numbers_a_product_of_given_ones_needs_no_guard() {
        assert_eq!(product(false, |_, x| x), (1, 0), "an infinity could be given");
        assert_eq!(product(true, |_, x| x), (0, 0));
    }

    /// One over the root of `x` kept from 0 to 1.
    fn one_over_the_root(s: &mut Shader, x: V) -> V {
        let (b, f32t) = (s.entry, s.t.f32);
        let x = s.op(b, "unary.f32", Attr::ReadNone, f32t, 7, &[x]);
        s.op(b, "unary.f32", Attr::ReadNone, f32t, 25, &[x])
    }

    #[test]
    fn an_infinity_the_program_can_make_is_kept_to_a_bound_and_so_is_no_guard() {
        assert_eq!(product(false, one_over_the_root), (1, 0));
        let (choices, bounds) = product(true, one_over_the_root);
        assert_eq!(choices, 0);
        assert!(bounds >= 1);
    }

    #[test]
    fn what_is_asked_for_an_infinity_stays_one() {
        // (its exponent looked at: all ones of an infinity or a NaN)
        let asked = |s: &mut Shader, x: V| {
            let r = one_over_the_root(s, x);
            let (b, i32t, void) = (s.entry, s.t.i32, s.t.void);
            let bits = s.m.cast(b, Cast::Bitcast, r, i32t);
            let mask = s.m.i32(0x7f80_0000);
            let e = s.m.bin(b, Bin::And, bits, mask);
            let z = s.m.i32(0);
            s.op(b, "storeOutput.i32", Attr::NoUnwind, void, 5, &[z, z, z, e]);
            r
        };
        assert_eq!(product(true, asked), (1, 0), "no bound, so the guard stays");
    }
}

/// The float comparison `p` with its operands the other way round.
fn turned(p: u8) -> u8 {
    match p {
        pred::OGT => pred::OLT,
        pred::OLT => pred::OGT,
        pred::OGE => pred::OLE,
        pred::OLE => pred::OGE,
        p => p,
    }
}
