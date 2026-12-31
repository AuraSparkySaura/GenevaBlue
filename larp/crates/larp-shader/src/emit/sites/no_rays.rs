//! geneva (31 Dec 2026): the programs that trace rays, on a machine that traces none.
//!
//! The title puts part of its light and shadow together with rays. Its console compiler wrote every ray query into the
//! program as a walk of the console's own ray structure, and before each walk the title's own code reads the root of
//! that structure: where it is nought the structure is empty, nothing can be hit, and the walk is left out. With host
//! ray tracing left off no structure is ever built, so that is what each of these programs is told here: every root
//! reads nought. The walk behind it, which nothing can reach any more, is taken out of the program as well, so that no
//! card has to compile it and none can hang in it. What stays is the title's own answer for a ray that meets nothing:
//! the sky's light, what a probe holds, no shadow.
//!
//! A walk counts its steps and gives up at a limit, and the code behind it asks whether it did. Where the walk is left
//! out that answer has to be left behind all the same ([`left_behind`]): the register still holds something else
//! otherwise, a ray that meets nothing may pass for one that gave up, and the title takes that for a hit at the ray's
//! end.
//!
//! Leaving these programs out altogether is no way: the passes that put the picture's light together are among them,
//! and without them the world is black.
//!
//! [`WALKS`] names the places, offsets in the console code of the one build each program's hash names: per walk the
//! loads of the root, the block its loop is entered at, and the block it leaves to. They are those of the ray-query
//! tables of the public forks (NOTICES.md).

use super::{Source, drop_unreachable, encoded, replace_load};
use crate::ShaderError;
use crate::gfx10::{Encoding, Fields, Operand};
use crate::ir::{Block, Exit, Inst, Program, Reg};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};

/// (hash, its walks: the root's loads, the walk's entry, its exit)
type Walks = (u64, &'static [(&'static [usize], usize, usize)]);
const WALKS: &[Walks] = include!("walks.rs");

/// No ray is traced on this machine: set by the host device before the first translation, as the other things a
/// translation goes by.
static OFF: AtomicBool = AtomicBool::new(false);

pub fn set_no_rays(off: bool) {
    OFF.store(off, Ordering::Relaxed);
}

fn walks(hash: u64) -> Option<&'static [(&'static [usize], usize, usize)]> {
    WALKS.binary_search_by_key(&hash, |w| w.0).ok().map(|k| WALKS[k].1)
}

/// Whether the program with this hash (as logs name it) is translated without its rays: it is made and dispatched as
/// any other program then.
pub fn without_rays(hash: u64) -> bool {
    OFF.load(Ordering::Relaxed) && walks(hash).is_some()
}

/// Of [`crate::emit::rules_for`].
pub(in crate::emit) fn feed(hash: u64, f: &mut crate::emit::by_hash::Feed) -> bool {
    if !OFF.load(Ordering::Relaxed) {
        return false;
    }
    let Some(walks) = walks(hash) else { return false };
    f.u64(9);
    f.list(walks, |f, (roots, entry, exit)| {
        f.list(roots, |f, &root| f.usize(root));
        f.usize(*entry);
        f.usize(*exit);
    });
    true
}

/// The registers the walk between these two places leaves at nought when its structure is empty and the code behind it
/// reads: the mark that the walk gave up, made anew at every step (`v_and_b32 m, s, 1` .. `v_cndmask_b32 m, 0, -1`), and
/// the copy of the count of steps (`v_mov_b32 c, s`, where `s` goes up by one a step and is held against the limit).
fn left_behind(blocks: &[Block], entry: usize, exit: usize) -> BTreeSet<u8> {
    let walk = || blocks.iter().filter(|b| (entry..exit).contains(&b.offset));
    let from = |i: &Inst| match &i.fields {
        Fields::Valu(v) => v.src.clone(),
        Fields::Sop { src, .. } => src.clone(),
        _ => Vec::new(),
    };
    let into = |i: &Inst| match i.writes.first() {
        Some((Reg::V(r), _)) => Some(*r),
        _ => None,
    };
    let mut left = BTreeSet::new();
    let mut counts = BTreeSet::new();
    for block in walk() {
        let mut marks = BTreeSet::new();
        for inst in &block.insts {
            match (inst.name(), into(inst), &from(inst)[..]) {
                ("v_and_b32", Some(m), [Operand::Scalar { .. }, Operand::Const(129)]) => {
                    marks.insert(m);
                }
                ("v_cndmask_b32", Some(m), [Operand::Const(128), Operand::Const(193), ..]) if marks.contains(&m) => {
                    left.insert(m);
                }
                ("s_add_i32", None, [Operand::Scalar { code, .. }, Operand::Const(129)]) if inst.write(Reg::S(*code)).is_some() => {
                    counts.insert(*code);
                }
                _ => {}
            }
        }
    }
    let held = |s: u8| {
        walk().flat_map(|b| &b.insts).any(|i| matches!(i.name(), "s_cmpk_lt_u32" | "s_cmp_gt_u32") && i.read(Reg::S(s)).is_some())
    };
    counts.retain(|&s| held(s));
    for inst in walk().flat_map(|b| &b.insts).filter(|i| i.name() == "v_mov_b32") {
        if let (Some(c), [Operand::Scalar { code, .. }]) = (into(inst), &from(inst)[..]) {
            if counts.contains(code) {
                left.insert(c);
            }
        }
    }
    left
}

/// `p`, the program with this hash, without its walks; none for any other program, or where rays are traced.
pub(super) fn applied(hash: u64, p: &Program) -> Option<Result<Program, ShaderError>> {
    if !OFF.load(Ordering::Relaxed) {
        return None;
    }
    let walks = walks(hash)?;
    Some(crate::ir::rebuilt(p, |blocks| {
        for (roots, entry, exit) in walks {
            for &root in *roots {
                replace_load(blocks, root, Source::Const(0), p.wave64, p.vgprs)?;
            }
            let at = |offset: usize| blocks.iter().position(|b| b.offset == offset);
            let (e, x) = (at(*entry).ok_or("a walk's entry")?, at(*exit).ok_or("a walk's exit")?);
            let left = left_behind(blocks, *entry, *exit);
            // (v_mov_b32 v, 0)
            let nought = |v: &u8| encoded(vec![0x7E00_0280 | u32::from(*v) << 17], Encoding::Vop1, 1, "v_mov_b32", *entry, p.wave64, p.vgprs);
            blocks[e].insts = left.iter().map(nought).collect::<Result<_, _>>()?;
            blocks[e].exit = Exit::Jump(x);
        }
        drop_unreachable(blocks);
        Ok(())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_walks_are_in_order_and_each_ends_behind_its_entry() {
        assert_eq!(WALKS.len(), 64);
        assert!(WALKS.windows(2).all(|w| w[0].0 < w[1].0), "searched by halves");
        for (hash, walks) in WALKS {
            assert!(!walks.is_empty(), "{hash:016x}");
            for (roots, entry, exit) in *walks {
                assert!(!roots.is_empty() && entry < exit, "{hash:016x} {entry:#x}");
                assert!(roots.iter().all(|r| r < entry), "{hash:016x}: a root is read before its walk");
            }
        }
    }

    #[test]
    fn a_walk_left_out_leaves_no_word_that_it_gave_up() {
        // s_mov_b32 s2, 0; the walk from 4: v_mov_b32 v5, s2; s_add_i32 s2, s2, 1; v_and_b32 v6, s1, 1; v_cmp_eq_u32 vcc, 1, v6;
        // v_cndmask_b32 v6, 0, -1, vcc; v_mov_b32 v7, s1; s_cmpk_lt_u32 s2, 0xffff; s_cbranch_scc1 4; behind it: s_endpgm
        let words: [u32; 14] = [
            0xBE82_0380, 0x7E0A_0202, 0x8102_8102, 0xD51B_0006, 0x0001_0201, 0x7D84_0C81, 0xD501_0006, 0x01A9_8280, 0x7E0E_0201,
            0xB682_FFFF, 0xBF85_FFF6, 0xBF81_0000, 0xBF9F_0000, 0xBF9F_0000,
        ];
        let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let p = crate::ir::build(&code, false, 8).unwrap();
        let names: Vec<_> = p.blocks.iter().flat_map(|b| &b.insts).map(|i| i.name()).collect();
        assert!(names.contains(&"v_cndmask_b32") && names.contains(&"s_cmpk_lt_u32"), "{names:?}");
        assert_eq!(left_behind(&p.blocks, 4, 0x2c), BTreeSet::from([5, 6]), "not v7: s1 is no count");
        assert!(left_behind(&p.blocks, 0x2c, 0x30).is_empty());
    }

    #[test]
    fn a_program_loses_its_rays_only_where_none_is_traced() {
        let hash = WALKS[0].0;
        assert!(!without_rays(hash) && !without_rays(1));
        set_no_rays(true);
        let off = (without_rays(hash), without_rays(1));
        set_no_rays(false);
        assert_eq!(off, (true, false));
    }
}
