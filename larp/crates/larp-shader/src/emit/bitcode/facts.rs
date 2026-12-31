//! What a module's 32-bit values can be, for the shorter forms of
//! [`super::short`]: the numbers a float lies between and whether it can be
//! a NaN, and the numbers an integer lies between.
//!
//! A register's value is an integer in one place and a float in another
//! (the lowering casts between them, and joins hold integers), so every
//! 32-bit value has both: its bits read as a float, and read as an unsigned
//! integer. What memory, a texture or an input gives can be anything.
//!
//! The bounds are not tight: a function the host computes to some accuracy
//! gets room for it, and a value that grows round a loop is unbounded.

use super::{Bin, Cast, Const, Module, Op, TypeDef, V, pred};

/// A value read as a float: a NaN if `nan`, or a number from `lo` to `hi`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Num {
    pub lo: f32,
    pub hi: f32,
    pub nan: bool,
}

/// The least float that no host takes for a zero.
pub(super) const LEAST: f32 = f32::MIN_POSITIVE;

/// `lo` and `hi` as floats, away from each other where they round.
fn wide(lo: f64, hi: f64) -> (f32, f32) {
    let (l, h) = (lo as f32, hi as f32);
    (
        if f64::from(l) > lo { l.next_down() } else { l },
        if f64::from(h) < hi { h.next_up() } else { h },
    )
}

impl Num {
    pub const ANY: Num = Num { lo: f32::NEG_INFINITY, hi: f32::INFINITY, nan: true };

    /// Any number, but no infinity and no NaN.
    pub const FINITE: Num = Num { lo: -f32::MAX, hi: f32::MAX, nan: false };

    /// What an operation makes of finite numbers where none is taken to overflow.
    fn kept(self) -> Num {
        Num { lo: self.lo.max(-f32::MAX), hi: self.hi.min(f32::MAX), nan: false }
    }

    fn of(bits: u32) -> Num {
        let x = f32::from_bits(bits);
        if x.is_nan() { Num::ANY } else { Num { lo: x, hi: x, nan: false } }
    }

    fn between(lo: f32, hi: f32) -> Num {
        Num { lo, hi, nan: false }
    }

    /// Whether it can compare equal to zero (a denormal does on a host that
    /// flushes them).
    pub fn zero(self) -> bool {
        self.lo < LEAST && self.hi > -LEAST
    }

    /// Whether it comes so near to zero that a number of the picture's sizes divided by it can be past all numbers.
    pub fn small(self) -> bool {
        const NEAR: f32 = 1.0 / (1u64 << 40) as f32;
        self.lo < NEAR && self.hi > -NEAR
    }

    /// Whether it can be an infinity.
    pub fn infinite(self) -> bool {
        self.lo == f32::NEG_INFINITY || self.hi == f32::INFINITY
    }

    /// Whether it can be an infinity or a NaN.
    pub fn wild(self) -> bool {
        self.nan || self.infinite()
    }

    fn or(self, o: Num) -> Num {
        Num { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi), nan: self.nan || o.nan }
    }

    fn neg(self) -> Num {
        Num { lo: -self.hi, hi: -self.lo, nan: self.nan }
    }

    fn abs(self) -> Num {
        let hi = self.hi.abs().max(self.lo.abs());
        let lo = if self.lo > 0.0 { self.lo } else if self.hi < 0.0 { -self.hi } else { 0.0 };
        Num { lo, hi, nan: self.nan }
    }

    fn add(self, o: Num) -> Num {
        let sum = |a: f32, b: f32, none: f32| {
            let s = f64::from(a) + f64::from(b);
            if s.is_nan() { f64::from(none) } else { s }
        };
        let (lo, hi) = wide(sum(self.lo, o.lo, f32::NEG_INFINITY), sum(self.hi, o.hi, f32::INFINITY));
        let opposite = self.lo == f32::NEG_INFINITY && o.hi == f32::INFINITY
            || self.hi == f32::INFINITY && o.lo == f32::NEG_INFINITY;
        Num { lo, hi, nan: self.nan || o.nan || opposite }
    }

    fn mul(self, o: Num) -> Num {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for a in [self.lo, self.hi] {
            for b in [o.lo, o.hi] {
                let p = if a == 0.0 || b == 0.0 { 0.0 } else { f64::from(a) * f64::from(b) };
                (lo, hi) = (lo.min(p), hi.max(p));
            }
        }
        let (lo, hi) = wide(lo, hi);
        let nan = self.nan || o.nan || self.zero() && o.infinite() || o.zero() && self.infinite();
        Num { lo, hi, nan }
    }

    fn div(self, o: Num) -> Num {
        let nan = self.nan || o.nan || self.zero() && o.zero() || self.infinite() && o.infinite();
        if o.zero() {
            return Num { nan, ..Num::ANY };
        }
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for a in [self.lo, self.hi] {
            for b in [o.lo, o.hi] {
                let q = f64::from(a) / f64::from(b);
                // (infinity over infinity: anything the sign allows)
                let q = if q.is_nan() { [0.0, f64::INFINITY * f64::from(a.signum() * b.signum())] } else { [q, q] };
                (lo, hi) = (lo.min(q[0]).min(q[1]), hi.max(q[0]).max(q[1]));
            }
        }
        Num { nan, ..Num::between(wide(lo, hi).0, wide(lo, hi).1).room(1e-6, 0.0) }
    }

    /// The bounds with room for a function a host computes to an accuracy.
    fn room(self, part: f32, more: f32) -> Num {
        let lo = self.lo - self.lo.abs() * part - more;
        let hi = self.hi + self.hi.abs() * part + more;
        // (an infinity less an infinity)
        let lo = if lo.is_nan() { self.lo } else { lo };
        let hi = if hi.is_nan() { self.hi } else { hi };
        Num { lo, hi, nan: self.nan }
    }

    /// Of two values the larger, or the smaller; the other one of a NaN.
    fn pick(self, o: Num, larger: bool) -> Num {
        let f = |a: f32, b: f32| if larger { a.max(b) } else { a.min(b) };
        let mut r = Num { lo: f(self.lo, o.lo), hi: f(self.hi, o.hi), nan: self.nan && o.nan };
        if self.nan {
            (r.lo, r.hi) = (r.lo.min(o.lo), r.hi.max(o.hi));
        }
        if o.nan {
            (r.lo, r.hi) = (r.lo.min(self.lo), r.hi.max(self.hi));
        }
        r
    }

    /// `dx.op.unary.f32` of the operation `code`.
    fn unary(self, code: i64) -> Num {
        let a = self;
        match code {
            // FAbs, Saturate
            6 => a.abs(),
            7 => Num::between(0.0, 1.0),
            // Cos, Sin
            12 | 13 => Num { nan: a.wild(), ..Num::between(-1.01, 1.01) },
            // Exp (of two)
            21 => {
                let p = |x: f32| (f64::from(x)).exp2();
                let (lo, hi) = wide(p(a.lo), p(a.hi));
                Num { nan: a.nan, ..Num::between(lo, hi).room(1e-3, 0.0) }
            }
            // Frc
            22 => Num { nan: a.wild(), ..Num::between(0.0, 1.0) },
            // Log (to two)
            23 => {
                let l = |x: f32| if x >= LEAST { f64::from(x).log2() } else { f64::NEG_INFINITY };
                let (lo, hi) = wide(l(a.lo), l(a.hi));
                let hi = if a.hi >= LEAST { hi } else { -100.0 };
                Num { nan: a.nan || a.lo < 0.0, ..Num::between(lo, hi).room(1e-3, 1e-3) }
            }
            // Sqrt
            24 => {
                let s = |x: f32| if x > 0.0 { x.sqrt() } else { 0.0 };
                Num { nan: a.nan || a.lo < 0.0, ..Num::between(s(a.lo), s(a.hi)).room(1e-3, 0.0) }
            }
            // Rsqrt
            25 if a.lo >= LEAST => {
                let r = |x: f32| 1.0 / x.sqrt();
                Num { nan: a.nan, ..Num::between(r(a.hi), r(a.lo)).room(1e-3, 0.0) }
            }
            // Round_ne, _ni, _pi, _z
            26..=29 => Num { nan: a.nan, ..Num::between(a.lo.floor(), a.hi.ceil()) },
            _ => Num::ANY,
        }
    }
}

/// A value read as an unsigned integer: from `lo` to `hi`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Whole {
    pub lo: u32,
    pub hi: u32,
}

impl Whole {
    pub const ANY: Whole = Whole { lo: 0, hi: u32::MAX };

    fn of(x: u32) -> Whole {
        Whole { lo: x, hi: x }
    }

    fn or(self, o: Whole) -> Whole {
        Whole { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }

    /// Both ends by `f`, or anything where an end does not fit.
    fn ends(lo: Option<u32>, hi: Option<u32>) -> Whole {
        match (lo, hi) {
            (Some(lo), Some(hi)) if lo <= hi => Whole { lo, hi },
            _ => Whole::ANY,
        }
    }

    fn bin(self, op: Bin, o: Whole) -> Whole {
        let (a, b) = (self, o);
        let single = |w: Whole| (w.lo == w.hi).then_some(w.lo);
        // All the bits up to the highest one of `x`.
        let below = |x: u32| u32::MAX.checked_shr(x.leading_zeros()).unwrap_or(0);
        match op {
            Bin::Add => {
                let sum = Whole::ends(a.lo.checked_add(b.lo), a.hi.checked_add(b.hi));
                // Less a constant, as the sum with its complement.
                let less = |x: Whole, k: Option<u32>| {
                    let k = k.filter(|&k| k > i32::MAX as u32)?.wrapping_neg();
                    (x.lo >= k).then(|| Whole { lo: x.lo - k, hi: x.hi - k })
                };
                less(a, single(b)).or_else(|| less(b, single(a))).unwrap_or(sum)
            }
            Bin::Sub if a.lo >= b.hi => Whole { lo: a.lo - b.hi, hi: a.hi - b.lo },
            Bin::Mul => Whole::ends(a.lo.checked_mul(b.lo), a.hi.checked_mul(b.hi)),
            Bin::And => Whole { lo: 0, hi: a.hi.min(b.hi) },
            Bin::Or => Whole { lo: a.lo.max(b.lo), hi: below(a.hi | b.hi) },
            Bin::Xor => Whole { lo: 0, hi: below(a.hi | b.hi) },
            Bin::Shl => match single(b) {
                Some(k) if k < 32 && a.hi.leading_zeros() >= k => Whole { lo: a.lo << k, hi: a.hi << k },
                _ => Whole::ANY,
            },
            Bin::LShr => match single(b) {
                Some(k) if k < 32 => Whole { lo: a.lo >> k, hi: a.hi >> k },
                _ => Whole { lo: 0, hi: a.hi },
            },
            Bin::UDiv if b.lo > 0 => Whole { lo: a.lo / b.hi, hi: a.hi / b.lo },
            Bin::URem if b.lo > 0 => Whole { lo: 0, hi: a.hi.min(b.hi - 1) },
            _ => Whole::ANY,
        }
    }
}

/// What a 32-bit value can be, read either way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fact {
    pub num: Num,
    pub whole: Whole,
}

impl Fact {
    pub const ANY: Fact = Fact { num: Num::ANY, whole: Whole::ANY };

    fn or(self, o: Fact) -> Fact {
        Fact { num: self.num.or(o.num), whole: self.whole.or(o.whole) }
    }
}

impl Module {
    /// The constant table `p` points into.
    fn table_of(&self, p: V) -> Option<u32> {
        let base = match p {
            V::Inst(i) => match &self.insts[i as usize].op {
                Op::Gep(_, base, _) => *base,
                _ => p,
            },
            _ => p,
        };
        let V::Global(g) = base else { return None };
        self.globals[g as usize].init
    }

    /// Whether no word of the constant `c` is an infinity or a NaN where it is read as a float.
    fn sound_table(&self, c: u32) -> bool {
        match &self.consts[c as usize].1 {
            Const::Int(x) => *x as u32 & 0x7f80_0000 != 0x7f80_0000,
            Const::Float(x) => x & 0x7f80_0000 != 0x7f80_0000,
            Const::Aggregate(of) => of.iter().all(|&c| self.sound_table(c)),
            Const::Undef => true,
        }
    }
}

/// How often a join's fact may grow before it is taken for unbounded.
const ROUNDS: u32 = 4;

/// The facts of a module's instructions, by number; `None` for one no path
/// has reached yet.
pub(super) struct Facts {
    of: Vec<Option<Fact>>,
    /// What the program is given are sound numbers ([`super::super::lower::with_sound_numbers`]).
    pub sound: bool,
    /// The memory the threads of a group share, and a thread's own, holds sound numbers alone: the program
    /// stores nothing else in it.
    memory: bool,
}

impl Facts {
    /// The facts of every instruction of `m`'s blocks in `order` (each
    /// after the blocks that dominate it).
    pub fn new(m: &Module, order: &[usize]) -> Facts {
        let f = Facts::found(m, order, true);
        // (an infinity put there to begin with counts, and so does a -1: its bits are a NaN's)
        let stores_wild = |f: &Facts| {
            order.iter().flat_map(|&b| &m.blocks[b].body).any(|&i| match m.insts[i as usize].op {
                Op::Store(_, v) | Op::AtomicRmw(_, _, v) | Op::CmpXchg(_, _, v) => f.get(m, v).num.wild(),
                _ => false,
            })
        };
        if f.sound && f.memory && stores_wild(&f) { Facts::found(m, order, false) } else { f }
    }

    fn found(m: &Module, order: &[usize], memory: bool) -> Facts {
        let mut f = Facts { of: vec![None; m.insts.len()], sound: super::super::lower::sound_numbers(), memory };
        let mut grown = vec![0u32; m.insts.len()];
        loop {
            let mut changed = false;
            for &b in order {
                for &p in &m.blocks[b].phis {
                    let Op::Phi(incoming) = &m.insts[p as usize].op else {
                        continue;
                    };
                    let old = f.of[p as usize];
                    let mut new = old;
                    for &(v, _) in incoming {
                        if let Some(x) = f.known(m, v) {
                            new = Some(new.map_or(x, |n| n.or(x)));
                        }
                    }
                    if new != old {
                        grown[p as usize] += 1;
                        if let (Some(n), Some(o), true) = (&mut new, old, grown[p as usize] > ROUNDS) {
                            let (least, most) = if f.sound && !n.num.wild() { (-f32::MAX, f32::MAX) } else { (f32::NEG_INFINITY, f32::INFINITY) };
                            if n.num.lo < o.num.lo {
                                n.num.lo = least;
                            }
                            if n.num.hi > o.num.hi {
                                n.num.hi = most;
                            }
                            if n.whole != o.whole {
                                n.whole = Whole::ANY;
                            }
                        }
                        f.of[p as usize] = new;
                        changed = true;
                    }
                }
                for &i in &m.blocks[b].body {
                    let new = f.derive(m, i);
                    if f.of[i as usize] != new {
                        f.of[i as usize] = new;
                        changed = true;
                    }
                }
            }
            if !changed {
                return f;
            }
        }
    }

    /// The fact of `v`; `None` while nothing is known to reach it.
    fn known(&self, m: &Module, v: V) -> Option<Fact> {
        match v {
            V::Const(c) => Some(match m.consts[c as usize].1 {
                Const::Int(x) => Fact { num: Num::of(x as u32), whole: Whole::of(x as u32) },
                Const::Float(bits) => Fact { num: Num::of(bits), whole: Whole::of(bits) },
                _ => Fact::ANY,
            }),
            V::Inst(i) => self.of[i as usize],
            _ => Some(Fact::ANY),
        }
    }

    /// The fact of `v` once all are found.
    pub fn get(&self, m: &Module, v: V) -> Fact {
        self.known(m, v).unwrap_or(Fact::ANY)
    }

    /// Notes the fact of the new instruction `v`.
    pub fn add(&mut self, m: &Module, v: V) {
        let V::Inst(i) = v else { return };
        self.of.resize(m.insts.len(), None);
        self.of[i as usize] = Some(self.derive(m, i).unwrap_or(Fact::ANY));
    }

    /// Notes that `v` is no less than `lo` and no more than `hi`.
    pub fn bound(&mut self, m: &Module, v: V, lo: f32, hi: f32) {
        let V::Inst(i) = v else { return };
        let mut fact = self.get(m, v);
        fact.num.lo = fact.num.lo.max(lo);
        fact.num.hi = fact.num.hi.min(hi);
        self.of[i as usize] = Some(fact);
    }

    fn derive(&self, m: &Module, i: u32) -> Option<Fact> {
        let fact = self.derived(m, i)?;
        if !self.sound || fact.num != Num::ANY {
            return Some(fact);
        }
        // What is given is a number like any other, and so are bits put together, packed halves and what
        // the lanes of a wave make of such. (What the program works out as a float and can be an infinity
        // stays one, until [`Module::tame`] has kept it to a bound, and so does all that is made of its bits.)
        let op = &m.insts[i as usize].op;
        let tame = || {
            let mut all = true;
            super::for_each_operand(op, |v| all &= !matches!(v, V::Inst(_)) || self.known(m, v).is_none_or(|x| !x.num.wild()));
            all
        };
        let given = match op {
            Op::Bin(op, a, b) if !matches!(m.types[m.insts[i as usize].ty.0 as usize], TypeDef::Float) => {
                let all_ones = |v: V| m.int_k(v).is_some_and(|k| k.1 & 0x7f80_0000 == 0x7f80_0000);
                !(matches!(op, Bin::Or | Bin::Xor | Bin::Add) && (all_ones(*a) || all_ones(*b))) && tame()
            }
            // (bits read another way are the value they were)
            Op::Cast(op, _) => !matches!(op, Cast::Bitcast),
            // (a half is an infinity from 65,520 on)
            Op::Call(f, args) if m.funcs[*f as usize].name.starts_with("dx.op.legacyF32ToF16") => args.get(1).is_some_and(|&v| {
                let x = self.known(m, v).map_or(Num::FINITE, |f| f.num);
                !x.nan && x.lo > -65504.0 && x.hi < 65504.0
            }),
            Op::Call(f, _) => {
                let name = m.funcs[*f as usize].name.as_str();
                let at = name.strip_prefix("dx.op.").unwrap_or("");
                let is = |names: &[&str]| names.iter().any(|p| at.starts_with(p));
                is(&["rawBufferLoad", "cbufferLoadLegacy", "bufferLoad", "textureLoad", "sample", "textureGather", "loadInput", "attributeAtVertex"])
                    || is(&["legacyF16ToF32", "waveActive", "wavePrefix", "quadOp", "binary.i32", "tertiary.i32", "quaternary.i32", "unary.i32", "unaryBits.i32"]) && tame()
            }
            Op::Load(p) => match m.table_of(*p) {
                Some(table) => m.sound_table(table),
                None => self.memory,
            },
            Op::AtomicRmw(..) | Op::CmpXchg(..) => self.memory,
            _ => false,
        };
        Some(if given { Fact { num: Num::FINITE, ..fact } } else { fact })
    }

    fn derived(&self, m: &Module, i: u32) -> Option<Fact> {
        let inst = &m.insts[i as usize];
        let float = matches!(m.types[inst.ty.0 as usize], TypeDef::Float);
        let num = |n: Num| Fact { num: n, whole: Whole::ANY };
        let whole = |w: Whole| Fact { num: Num::ANY, whole: w };
        Some(match &inst.op {
            Op::Bin(op, a, b) => {
                let (x, y) = (self.known(m, *a)?, self.known(m, *b)?);
                if float {
                    let sound = self.sound && !x.num.wild() && !y.num.wild() && !(matches!(op, Bin::SDiv) && y.num.small());
                    let kept = |n: Num| if sound && matches!(op, Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv) { n.kept() } else { n };
                    return Some(num(kept(match op {
                        // -0.0 - x is how the lowering writes -x.
                        Bin::Sub if x.num.lo == 0.0 && x.num.hi == 0.0 => y.num.neg(),
                        Bin::Add => x.num.add(y.num),
                        Bin::Sub => x.num.add(y.num.neg()),
                        // x times itself is no less than zero.
                        Bin::Mul if a == b => {
                            let s = x.num.abs();
                            let s = s.mul(s);
                            Num { lo: s.lo.max(0.0), ..s }
                        }
                        Bin::Mul => x.num.mul(y.num),
                        // A quotient by what can be zero, or next to it: an infinity, a NaN only of zero by zero.
                        Bin::SDiv if self.sound && y.num.small() && !x.num.wild() && !y.num.wild() => {
                            let lo = if x.num.lo >= 0.0 && y.num.lo >= 0.0 { 0.0 } else { f32::NEG_INFINITY };
                            Num { lo, hi: f32::INFINITY, nan: x.num.zero() && y.num.zero() }
                        }
                        Bin::SDiv => x.num.div(y.num),
                        _ => Num::ANY,
                    })));
                }
                if m.int_bits(inst.ty) != Some(32) {
                    return Some(Fact::ANY);
                }
                // The sign bit cleared, flipped or set.
                let sign = match (op, m.int_k(*a), m.int_k(*b)) {
                    (Bin::And, _, Some((_, 0x7fff_ffff))) => x.num.abs(),
                    (Bin::And, Some((_, 0x7fff_ffff)), _) => y.num.abs(),
                    (Bin::Xor, _, Some((_, 0x8000_0000))) => x.num.neg(),
                    (Bin::Xor, Some((_, 0x8000_0000)), _) => y.num.neg(),
                    (Bin::Or, _, Some((_, 0x8000_0000))) => x.num.abs().neg(),
                    _ => Num::ANY,
                };
                Fact { num: sign, whole: x.whole.bin(*op, y.whole) }
            }
            Op::Cast(op, v) => {
                let x = self.known(m, *v)?;
                let from = m.int_bits(m.type_of(*v));
                match op {
                    Cast::Bitcast => x,
                    Cast::UiToFp if from == Some(32) => {
                        let (lo, hi) = wide(f64::from(x.whole.lo), f64::from(x.whole.hi));
                        num(Num::between(lo, hi))
                    }
                    Cast::SiToFp if from == Some(32) => {
                        let (lo, hi) = if x.whole.hi <= i32::MAX as u32 {
                            (f64::from(x.whole.lo), f64::from(x.whole.hi))
                        } else {
                            (f64::from(i32::MIN), f64::from(i32::MAX))
                        };
                        let (lo, hi) = wide(lo, hi);
                        num(Num::between(lo, hi))
                    }
                    Cast::UiToFp | Cast::SiToFp if float && from == Some(1) => num(Num::between(-2.0, 2.0)),
                    Cast::ZExt if from == Some(1) => whole(Whole { lo: 0, hi: 1 }),
                    _ => Fact::ANY,
                }
            }
            // A bound put on a value by a comparison, which leaves a NaN one.
            Op::Select(c, t, f) if self.sound && matches!(c, V::Inst(c) if matches!(m.insts[*c as usize].op, Op::Cmp(pred::OLT | pred::OGT, x, k) if x == *f && k == *t)) => {
                let (k, x) = (self.known(m, *t)?.num, self.known(m, *f)?.num);
                let V::Inst(c) = c else { return Some(Fact::ANY) };
                num(if k.nan {
                    k.or(x)
                } else if matches!(m.insts[*c as usize].op, Op::Cmp(pred::OLT, ..)) {
                    Num { lo: x.lo.max(k.lo), hi: x.hi.max(k.hi), nan: x.nan }
                } else {
                    Num { lo: x.lo.min(k.lo), hi: x.hi.min(k.hi), nan: x.nan }
                })
            }
            // The larger or the smaller of two as the lowering writes it: of two zeros the one whose sign the
            // console gives, else the host's own: a number the host's own can be, either way.
            Op::Select(c, t, f) if self.sound && m.of_two_zeros(*c, *t, *f) => self.known(m, *f)?,
            Op::Select(_, t, f) => match (self.known(m, *t), self.known(m, *f)) {
                (Some(t), Some(f)) => t.or(f),
                (t, f) => t.or(f)?,
            },
            Op::Call(f, args) => {
                let code = args.first().and_then(|&c| m.int_k(c)).map_or(-1, |k| k.1 as i64);
                let arg = |n: usize| args.get(n).map_or(Some(Fact::ANY), |&v| self.known(m, v));
                match m.funcs[*f as usize].name.as_str() {
                    "dx.op.unary.f32" => {
                        let x = arg(1)?.num;
                        let r = x.unary(code);
                        num(match code {
                            21 if self.sound && !x.wild() => Num { hi: if x.hi < 127.0 { r.hi } else { f32::INFINITY }, ..r.kept() },
                            25 if self.sound && !x.wild() && x.lo < LEAST => Num { lo: 0.0, hi: f32::INFINITY, nan: x.lo < 0.0 },
                            // (what a derivative takes of finite numbers)
                            83..=86 if self.sound && !x.wild() => Num::FINITE,
                            _ => r,
                        })
                    }
                    name if self.sound && ["dx.op.waveReadLaneFirst", "dx.op.waveReadLaneAt", "dx.op.quadReadLaneAt"].iter().any(|p| name.starts_with(p)) => arg(1)?,
                    "dx.op.binary.f32" if matches!(code, 35 | 36) => {
                        num(arg(1)?.num.pick(arg(2)?.num, code == 35))
                    }
                    "dx.op.tertiary.f32" if code == 46 => {
                        let (x, y, z) = (arg(1)?.num, arg(2)?.num, arg(3)?.num);
                        let mut p = x.mul(y);
                        if self.sound && args.get(1) == args.get(2) {
                            p.lo = p.lo.max(0.0);
                        }
                        let r = p.add(z);
                        num(if self.sound && !x.wild() && !y.wild() && !z.wild() { r.kept() } else { r })
                    }
                    "dx.op.binary.i32" => {
                        let (x, y) = (arg(1)?.whole, arg(2)?.whole);
                        match code {
                            39 => whole(Whole { lo: x.lo.max(y.lo), hi: x.hi.max(y.hi) }),
                            40 => whole(Whole { lo: x.lo.min(y.lo), hi: x.hi.min(y.hi) }),
                            _ => Fact::ANY,
                        }
                    }
                    // The numbers a dispatch gives a thread: at most 65,535
                    // groups a side, 1,024 threads in a group.
                    "dx.op.threadId.i32" => whole(Whole { lo: 0, hi: 65_535 * 1_024 - 1 }),
                    "dx.op.groupId.i32" => whole(Whole { lo: 0, hi: 65_534 }),
                    "dx.op.threadIdInGroup.i32" | "dx.op.flattenedThreadIdInGroup.i32" => {
                        whole(Whole { lo: 0, hi: 1_023 })
                    }
                    "dx.op.waveGetLaneIndex" => whole(Whole { lo: 0, hi: 127 }),
                    "dx.op.unaryBits.i32" if code == 31 => whole(Whole { lo: 0, hi: 32 }),
                    _ => Fact::ANY,
                }
            }
            // (one of the four a read gives)
            Op::Extract(v, _) if self.sound => self.known(m, *v)?,
            _ => Fact::ANY,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::shader::Shader;

    #[test]
    fn a_wide_integer_made_a_float_can_be_of_any_size() {
        let mut s = Shader::new(false);
        let (b, f32t) = (s.entry, s.t.f32);
        let long = s.m.int(64);
        let k = s.m.int_const(long, 1000);
        let bit = s.m.bool(true);
        let of_long = s.m.cast(b, Cast::UiToFp, k, f32t);
        let of_bit = s.m.cast(b, Cast::UiToFp, bit, f32t);
        let f = Facts::new(&s.m, &[b]);
        assert_eq!(f.get(&s.m, of_long).num, Num::ANY);
        assert!(f.get(&s.m, of_bit).num.hi <= 2.0);
    }
}
