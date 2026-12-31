//! A console wave run as several narrow host waves, its parts ([`super::with_small_waves`]): where
//! they wait for one another, so that the memory their group shares is written and read in the
//! console's order.
//!
//! The console runs the lanes of a wave in step, and its compiler leaves out the group barriers of
//! a group that is one wave. Run as parts that go ahead on their own, the group has to meet again
//! between two accesses of which one could change what the other gives or leaves: a write and a
//! read of the same dword, an atomic and either. Reads need no order among themselves, nor do
//! atomics.
//!
//! A meeting is a barrier every thread passes, each time. It can stand in any block outside the
//! loops the lanes leave at different times ([`super::bitcode::Module::meet_everywhere`]), so for
//! an access inside such a loop the group meets before the loop.
//!
//! Two writes at addresses worked out as the program runs need an order where the title's source can
//! have had a barrier between them, which leaves no trace in a group of one wave: where a point every
//! lane comes to lies between, and one of them may hit another lane's place, its address being made
//! of what the program read ([`given`]).
//! shortcut: two such writes at addresses made of the thread's own number, constants and what the
//! wave shares are each lane's own places, in one array or another: taken not to meet.

use std::collections::{HashMap, HashSet};

use crate::gfx10::{Fields, Operand};
use crate::ir::{Inst, Program, Reg, Value};
use crate::structure::{LaneExit, Structured};

/// Per IR block what the parts can do there, and whether they need to do anything.
pub(super) struct Places {
    /// The program is exact with every part a wave of its own ([`super::lower::wave_local`]): nothing
    /// it takes from its wave as data has to be put together.
    pub(super) alone: bool,
    /// Every lane runs the block, each time.
    pub(super) every: Vec<bool>,
    /// The block lies in a loop.
    pub(super) in_loop: Vec<bool>,
}

impl Places {
    /// Whether the group can meet in block `b`.
    pub(super) fn meets(&self, b: usize) -> bool {
        self.every.get(b).copied().unwrap_or(false) || !self.in_loop.get(b).copied().unwrap_or(true)
    }
}

/// The meetings: before which instructions (block, place in it), and before which blocks' exits.
#[derive(Default, Debug)]
pub(super) struct Meetings {
    pub(super) before: HashSet<(usize, usize)>,
    pub(super) at_end: HashSet<usize>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Use {
    Read,
    Write,
    Atomic,
}

/// An access of the group's memory.
struct Access {
    at: (usize, usize),
    how: Use,
    /// The bytes, first and one past the last, where the address is a constant.
    bytes: Option<Vec<(u32, u32)>>,
    /// The value its address is, and its bytes from there on.
    base: Option<Value>,
    from: Vec<(u32, u32)>,
    /// The address is the thread's own place ([`given`]).
    own: bool,
}

fn overlap(x: &[(u32, u32)], y: &[(u32, u32)]) -> bool {
    x.iter().any(|&(f, t)| y.iter().any(|&(g, u)| f < u && g < t))
}

/// Whether the two are out of order without a meeting between them. `apart`: a point every lane comes
/// to lies between them on some way from `a` to `b`.
fn in_the_way(a: &Access, b: &Access, apart: bool) -> bool {
    if a.how == b.how && a.how != Use::Write {
        return false;
    }
    match (&a.bytes, &b.bytes) {
        (Some(x), Some(y)) => overlap(x, y),
        (None, None) if a.how == Use::Write && b.how == Use::Write => {
            // (the fields of one record, each lane's own or not, are each a place of their own)
            let fields = a.base.is_some() && a.base == b.base && !overlap(&a.from, &b.from);
            apart && !fields && !(a.own && b.own)
        }
        _ => true,
    }
}

/// The values made of what the program read from memory a lane has to itself, or of which lanes are on: an
/// address made of one may be the place of another lane. The rest are made of the thread's number,
/// constants and what the whole wave shares.
fn given(p: &Program) -> HashSet<Value> {
    let mut given: HashSet<Value> = HashSet::new();
    let exec = |o: &Operand| matches!(o, Operand::Scalar { code: 126 | 127, .. });
    loop {
        let before = given.len();
        for block in &p.blocks {
            for phi in &block.phis {
                if phi.args.iter().any(|a| given.contains(a)) {
                    given.insert(phi.value);
                }
            }
            for inst in &block.insts {
                // (an instruction's reads name the lanes it runs in too: no part of its value)
                let made = || inst.reads.iter().any(|(r, v)| !matches!(r, Reg::S(126 | 127)) && given.contains(v));
                let from = match &inst.fields {
                    Fields::Smem { .. } | Fields::Sopp { .. } | Fields::Exp { .. } => false,
                    Fields::Ds { .. } | Fields::Buffer { .. } | Fields::Image { .. } | Fields::Flat { .. } => true,
                    Fields::Sop { src, .. } => made() || src.iter().any(exec),
                    Fields::Valu(v) => made() || inst.name().starts_with("v_mbcnt") && v.src.iter().any(exec),
                    Fields::Vintrp { .. } => made(),
                };
                if from {
                    given.extend(inst.writes.iter().map(|w| w.1));
                }
            }
        }
        if given.len() == before {
            return given;
        }
    }
}

/// The values that hold one constant in every lane.
fn constants(p: &Program) -> HashMap<Value, u32> {
    let mut known: HashMap<Value, u32> = HashMap::new();
    loop {
        let before = known.len();
        for block in &p.blocks {
            for phi in &block.phis {
                if let Some(&k) = phi.args.first().and_then(|a| known.get(a))
                    && phi.args.iter().all(|a| known.get(a) == Some(&k))
                {
                    known.insert(phi.value, k);
                }
            }
            for inst in &block.insts {
                let (src, dst) = match &inst.fields {
                    Fields::Valu(v) if inst.name() == "v_mov_b32" && v.dpp.is_none() && v.sdwa.is_none() => {
                        (v.src.first(), v.dst.as_ref())
                    }
                    Fields::Sop { src, dst, .. } if inst.name() == "s_mov_b32" => (src.first(), dst.as_ref()),
                    _ => continue,
                };
                let of = |o: &Operand| match *o {
                    Operand::Const(c) => crate::resource::inline(c),
                    Operand::Literal(x) => Some(x),
                    Operand::Vector { reg, .. } => inst.read(Reg::V(reg)).and_then(|v| known.get(&v).copied()),
                    Operand::Scalar { code, .. } => inst.read(Reg::S(code)).and_then(|v| known.get(&v).copied()),
                    _ => None,
                };
                let to = match dst {
                    Some(&Operand::Vector { reg, .. }) => Reg::V(reg),
                    Some(&Operand::Scalar { code, .. }) => Reg::S(code),
                    _ => continue,
                };
                // (written in some lanes only, the others keep what they had: the same, or none)
                let kept = inst.read(to).filter(|_| matches!(to, Reg::V(_)));
                if let (Some(k), Some(w)) = (src.and_then(of), inst.write(to))
                    && kept.is_none_or(|old| known.get(&old) == Some(&k))
                {
                    known.insert(w, k);
                }
            }
        }
        if known.len() == before {
            return known;
        }
    }
}

/// The constant every lane at instruction `i` of `block` holds in `v`, set in the block for the lanes
/// that are on, with none turned on since.
fn set_here(insts: &[Inst], i: usize, reg: u8, v: Value) -> Option<u32> {
    for inst in insts[..i].iter().rev() {
        if inst.write(Reg::V(reg)) == Some(v) {
            return match &inst.fields {
                Fields::Valu(x) if inst.name() == "v_mov_b32" && x.dpp.is_none() && x.sdwa.is_none() => match x.src.first() {
                    Some(&Operand::Const(c)) => crate::resource::inline(c),
                    Some(&Operand::Literal(x)) => Some(x),
                    _ => None,
                },
                _ => None,
            };
        }
        if inst.writes.iter().any(|w| matches!(w.0, Reg::S(126 | 127))) {
            return None;
        }
    }
    None
}

/// What instruction `at.1` of `insts` does with the group's memory.
fn access(insts: &[Inst], at: (usize, usize), known: &HashMap<Value, u32>, given: &HashSet<Value>) -> Option<Access> {
    let inst = &insts[at.1];
    let Fields::Ds { addr, offset0, offset1, .. } = &inst.fields else {
        return None;
    };
    let name = inst.name();
    if name.starts_with("ds_swizzle") || name.contains("permute") {
        return None;
    }
    let how = if name.starts_with("ds_read") {
        Use::Read
    } else if name.starts_with("ds_write") && !name.contains("xchg") {
        Use::Write
    } else {
        Use::Atomic
    };
    let size = match name.rsplit('_').next().unwrap_or("") {
        "b8" | "u8" | "i8" => 1,
        "b16" | "u16" | "i16" => 2,
        "b64" | "u64" | "i64" | "f64" => 8,
        "b96" => 12,
        "b128" => 16,
        _ => 4,
    };
    let (base, fixed) = match addr {
        Some(Operand::Vector { reg, .. }) => {
            let v = inst.read(Reg::V(*reg));
            (v, v.and_then(|v| known.get(&v).copied().or_else(|| set_here(insts, at.1, *reg, v))))
        }
        _ => (None, None),
    };
    let (low, high) = (u32::from(*offset0), u32::from(*offset1));
    let from = |base: u32| {
        let of = |o: u32| (base.wrapping_add(o), base.wrapping_add(o).saturating_add(size));
        if name.contains("read2") || name.contains("write2") || name.contains("xchg2") {
            let unit = if name.contains("st64") { 64 * size } else { size };
            vec![of(low * unit), of(high * unit)]
        } else {
            vec![of(low | high << 8)]
        }
    };
    let own = base.is_some_and(|v| !given.contains(&v));
    Some(Access { at, how, bytes: fixed.map(from), base, from: from(0), own })
}

/// Accesses since the group last met, each with whether a point every lane comes to lies behind it.
type Since = HashSet<(usize, bool)>;

/// Where the parts meet in `p` for its accesses of the group's memory to keep the console's order,
/// or `None` where they cannot: two that are in each other's way in one loop the lanes leave at
/// different times.
pub(super) fn meetings(p: &Program, st: &Structured, places: &Places) -> Option<Meetings> {
    let n = p.blocks.len().min(st.exits.len());
    let (known, given) = (constants(p), given(p));
    let every = |b: usize| places.every.get(b).copied().unwrap_or(false);
    let mut all: Vec<Access> = Vec::new();
    // per block: its accesses, and the program's own barriers (`None`), in their order
    let mut steps: Vec<Vec<Option<usize>>> = vec![Vec::new(); n];
    for (b, block) in p.blocks.iter().enumerate().take(n) {
        for (i, inst) in block.insts.iter().enumerate() {
            if inst.name() == "s_barrier" {
                steps[b].push(None);
            } else if let Some(a) = access(&block.insts, (b, i), &known, &given) {
                steps[b].push(Some(all.len()));
                all.push(a);
            }
        }
    }
    let next: Vec<Vec<usize>> = (0..n)
        .map(|b| {
            let to = match st.exits[b] {
                LaneExit::Jump(t) => vec![t],
                LaneExit::Branch { taken, not_taken, .. } => vec![taken, not_taken],
                LaneExit::End | LaneExit::Indirect => Vec::new(),
            };
            to.into_iter().filter(|&t| t < n).collect()
        })
        .collect();
    // What lies ahead of a block in which the group cannot meet, up to where it can.
    let ahead: Vec<HashSet<usize>> = (0..n)
        .map(|b| {
            let mut found = HashSet::new();
            let (mut seen, mut stack) = (HashSet::new(), vec![b]);
            while let Some(x) = stack.pop() {
                if !places.meets(x) && seen.insert(x) {
                    found.extend(steps[x].iter().flatten().copied());
                    stack.extend(next[x].iter().copied());
                }
            }
            found
        })
        .collect();
    let bad = |since: &Since, a: usize| since.iter().any(|&(x, apart)| in_the_way(&all[x], &all[a], apart));
    let mut made = Meetings::default();
    loop {
        // The accesses since the group last met, at each block's end.
        let walk = |b: usize, mut since: Since, each: &mut dyn FnMut(usize, &Since)| {
            if every(b) {
                since = since.into_iter().map(|(a, _)| (a, true)).collect();
            }
            for step in &steps[b] {
                match *step {
                    None => since.clear(),
                    Some(a) => {
                        if made.before.contains(&all[a].at) {
                            since.clear();
                        }
                        each(a, &since);
                        since.insert((a, every(b)));
                    }
                }
            }
            since
        };
        let mut into: Vec<Since> = vec![Since::new(); n];
        loop {
            let mut changed = false;
            for b in 0..n {
                let mut out = walk(b, into[b].clone(), &mut |_, _| {});
                if made.at_end.contains(&b) {
                    out.clear();
                }
                for &t in &next[b] {
                    for &a in &out {
                        changed |= into[t].insert(a);
                    }
                }
            }
            if !changed {
                break;
            }
        }
        let (mut before, mut at_end, mut stuck) = (Vec::new(), Vec::new(), false);
        for b in 0..n {
            let mut first = true;
            let out = walk(b, into[b].clone(), &mut |a, since| {
                if first && bad(since, a) {
                    // (the ones behind it may be in order once the group meets here)
                    first = false;
                    if places.meets(b) {
                        before.push(all[a].at);
                    } else {
                        stuck = true;
                    }
                }
            });
            if places.meets(b)
                && !made.at_end.contains(&b)
                && next[b].iter().any(|&t| ahead[t].iter().any(|&a| bad(&out, a)))
            {
                at_end.push(b);
            }
        }
        if before.is_empty() && at_end.is_empty() {
            return (!stuck).then_some(made);
        }
        made.before.extend(before);
        made.at_end.extend(at_end);
    }
}
