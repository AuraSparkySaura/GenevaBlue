//! geneva (25 Dec 2026): what a work of the title reads and writes, said ahead of it: of every work in the frames written
//! out (`crate::frameout`), where which of the stops between two works wait for something the second touches is worked
//! out afterwards; and of every dispatch where those that do not need each other are played side by side
//! (`crate::onelist::aside`).
//!
//! A touch is four words: the title's address (or a picture's object) under the marks below; where its bytes end (a
//! picture's address in title memory); how it is named ([`how`]) and, from bit 8 on, the part of the picture; the
//! picture's texture on the host.

use super::*;

const WRITTEN: u64 = 1 << 63;
const PICTURE: u64 = 1 << 62;
/// A picture the title views in memory with no object: its address stands in the object's place.
const PLACED: u64 = 1 << 61;

/// How the work names it.
mod how {
    pub const ROOT_CONSTANTS: u64 = 1;
    pub const ROOT_READ: u64 = 2;
    pub const ROOT_WRITE: u64 = 3;
    pub const TABLE: u64 = 4;
    /// An entry of a table the program reaches at places its code does not fix.
    pub const ANY_ENTRY: u64 = 5;
    pub const RECORD: u64 = 6;
    pub const VERTICES: u64 = 7;
    pub const INDICES: u64 = 8;
    pub const TARGET: u64 = 9;
    pub const DEPTH: u64 = 10;
    pub const COUNTER: u64 = 11;
    /// A side of a copy or a resolve, or what a clear clears; the part of a picture is the number of its subresource.
    pub const COPY: u64 = 12;
}

/// What the touches of a work leave out.
mod unknown {
    pub const STORES_BY_ADDRESS: u32 = 1;
    pub const STORES_PICKED: u32 = 2;
    pub const READS_BY_ADDRESS: u32 = 4;
    pub const TAKES_HEAP: u32 = 8;
    pub const OTHER_ROOTS: u32 = 16;
    pub const NO_TABLE: u32 = 32;
    pub const PICKED_BY_ROOT: u32 = 64;
    pub const ANY_ENTRY: u32 = 128;
    pub const REPLACED: u32 = 256;
    pub const NO_VIEW: u32 = 512;
}

/// What a copy, a resolve or a clear of the title's names: a subresource of an object of the title's (a buffer: all of
/// it), or bytes of title memory.
#[derive(Clone, Copy)]
pub(crate) enum Named {
    Object(This, u32),
    Memory(u64, u64),
}

/// The title's copy, resolve or clear about to be recorded into `list` writes `to` and reads `from`.
pub(crate) fn moved(list: &HostList, to: Named, from: Option<Named>) {
    if !crate::frameout::noting() {
        return;
    }
    let mut out = Vec::with_capacity(2);
    for (named, written) in [(Some(to), WRITTEN), (from, 0)] {
        match named {
            Some(Named::Memory(at, len)) => out.push([written | at, at.saturating_add(len), how::COPY, 0]),
            Some(Named::Object(object, sub)) => match crate::resource::buffer_bytes(object) {
                Some((at, len)) => out.push([written | at as u64, (at as u64).saturating_add(len), how::COPY, 0]),
                None => picture(object as usize, written, how::COPY, u64::from(sub) << 8, &mut out),
            },
            None => {}
        }
    }
    crate::onelist::touch(list.raw(), false, 0, &out);
}

/// Whether works are told: every one in the frames written out, every dispatch for `crate::onelist::aside`.
fn told(compute: bool) -> bool {
    crate::frameout::noting() || compute && crate::onelist::side_by_side()
}

/// The part of a picture a view shows: its dimension and the first three numbers of its place there.
fn part(desc: Option<&[u32; 10]>, unordered: bool) -> u64 {
    let Some(d) = desc else { return 0 };
    let at = if unordered { 2 } else { 4 };
    let short = |i: usize| u64::from(d[at + i].min(0xFFFF));
    u64::from(d[1] & 0xFF) | short(0) << 8 | short(1) << 24 | short(2) << 40
}

fn picture(object: usize, written: u64, how: u64, part: u64, out: &mut Vec<[u64; 4]>) {
    if object != 0 {
        let (address, host) = crate::resource::placed_and_hosted(object as This);
        out.push([written | PICTURE | object as u64, address, how | part << 8, host]);
    }
}

fn viewed(view: &View, written: u64, how: u64, out: &mut Vec<[u64; 4]>) {
    if let Some((at, len)) = crate::descriptor::host::buffer_range(view) {
        out.push([written | at, at.saturating_add(len), how, 0]);
        if let View::Unordered(_, counter, _) = view
            && let Some((at, len)) = crate::resource::buffer_bytes(*counter as This)
        {
            out.push([written | at as u64, (at as u64).saturating_add(len), how::COUNTER, 0]);
        }
        return;
    }
    match view {
        View::Constant(at, len) => out.push([written | at, at.saturating_add(u64::from(*len)), how, 0]),
        View::Shader(object, desc) | View::Unordered(object, _, desc) => match crate::resource::buffer_bytes(*object as This) {
            Some((at, len)) => out.push([written | at as u64, (at as u64).saturating_add(len), how, 0]),
            None => picture(*object, written, how, part(desc.as_ref(), matches!(view, View::Unordered(..))), out),
        },
        View::Placed(unordered, _, desc) => {
            let at = u64::from(desc[10]) | u64::from(desc[11]) << 32;
            out.push([written | PICTURE | PLACED | at, at, how | part(desc[..10].try_into().ok().as_ref(), *unordered) << 8, 0]);
        }
        View::Sampler(_) | View::ConsoleSampler(_) => {}
    }
}

impl State {
    /// The work about to be recorded with everything bound for `p`; a record of the title's it is run by was told
    /// before ([`State::touched_record`]).
    pub(super) fn touched(&self, list: &HostList, p: &HostPipeline, compute: bool) {
        if !told(compute) {
            return;
        }
        use larp_shader::emit::{EVERY_ENTRY, SLOT_MEMORY, SLOT_STRIDES};
        let mut out = Vec::with_capacity(32);
        let mut left = 0;
        let mut say = |on: bool, what: u32| left |= if on { what } else { 0 };
        let roots = self.roots_ref(compute);
        for stage in &p.stages {
            let t = stage.translated();
            say(t.writes_memory(), unknown::STORES_BY_ADDRESS);
            say(t.writes_picked(), unknown::STORES_PICKED);
            say(t.replaced, unknown::REPLACED);
            say(t.host.root_srvs.contains(&SLOT_MEMORY), unknown::READS_BY_ADDRESS);
            say(t.heap || t.host.root_srvs.contains(&SLOT_STRIDES), unknown::TAKES_HEAP);
            say(!t.host.root_indexed_views.is_empty(), unknown::PICKED_BY_ROOT);
            say(t.used.iter().any(|u| !matches!(u.root, RootType::Table | RootType::Descriptor)), unknown::OTHER_ROOTS);
            for (views, written, how) in [
                (&stage.root_cbvs, 0, how::ROOT_CONSTANTS),
                (&stage.root_srvs, 0, how::ROOT_READ),
                (&stage.root_uavs, WRITTEN, how::ROOT_WRITE),
            ] {
                for &(slot, _) in views {
                    if slot < larp_shader::emit::SLOT_TRIANGLES
                        && let Some(&Root::View(at, size)) = roots.get(usize::from(slot))
                    {
                        let end = match crate::shadow::extent(at) {
                            _ if how == how::ROOT_CONSTANTS && size > 0 => at.saturating_add(size),
                            Some((start, len)) => start.saturating_add(len),
                            None => at.saturating_add(size.max(1 << 16)),
                        };
                        out.push([written | at, end, how, 0]);
                    }
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table) {
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else { continue };
                match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(view) => viewed(&view, if u.kind == ResourceType::Uav { WRITTEN } else { 0 }, how::TABLE, &mut out),
                    None => say(true, unknown::NO_VIEW),
                }
            }
            // (Every entry of a table it reaches at places its code does not fix.)
            for &(slot, _) in t.host.slot_views.iter().filter(|v| v.1 == EVERY_ENTRY) {
                say(true, unknown::ANY_ENTRY);
                let Some(&Root::Table(table)) = roots.get(usize::from(slot)) else { continue };
                let at = match self.table_slots[usize::from(compute)].get(usize::from(slot)).filter(|s| s.table == table).map(|s| s.described) {
                    Some(Described::Transient(_)) => At::Slot(slot),
                    Some(Described::Persistent(i)) => At::Persistent(i),
                    _ => {
                        say(true, unknown::NO_TABLE);
                        continue;
                    }
                };
                for &e in &self.built_ref(compute, at).entries {
                    if let Some(view) = crate::descriptor::view(table + u64::from(e & crate::tablefill::INDEX) * 32) {
                        viewed(&view, if entry_kind(e) == ResourceType::Uav { WRITTEN } else { 0 }, how::ANY_ENTRY, &mut out);
                    }
                }
            }
        }
        if !compute {
            for &object in &self.targets {
                picture(object, WRITTEN, how::TARGET, 0, &mut out);
            }
            picture(self.depth, if self.depth_state == DEPTH_WRITE { WRITTEN } else { 0 }, how::DEPTH, 0, &mut out);
            for v in self.vertex.iter().filter(|v| v.address != 0 && v.size != 0) {
                out.push([v.address, v.address.saturating_add(u64::from(v.size)), how::VERTICES, 0]);
            }
            if self.index.address != 0 {
                out.push([self.index.address, self.index.address.saturating_add(u64::from(self.index.size)), how::INDICES, 0]);
            }
        }
        out.sort_unstable();
        out.dedup();
        crate::onelist::touch(list.raw(), compute, left, &out);
    }

    /// The title's record `[at, at + len)` runs the next work, by the count at `count` if it has one.
    pub(super) fn touched_record(&self, list: &HostList, compute: bool, (at, len): (u64, u64), count: Option<u64>) {
        if told(compute) {
            let [record, count] = [(at, len), (count.unwrap_or(at), 4)].map(|(at, len)| [at, at.saturating_add(len), how::RECORD, 0]);
            crate::onelist::touch(list.raw(), false, 0, &[record, count]);
        }
    }
}

#[test]
fn the_part_of_a_picture_is_what_its_view_shows() {
    // A read of mips 2 to 4 of a flat picture, a write of its mip 3, a view without a description.
    let read = [28, 4, 0x1688, 0, 2, 3, 0, 0, 0, 0];
    let write = [28, 4, 3, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(part(Some(&read), false), 4 | 2 << 8 | 3 << 24);
    assert_eq!(part(Some(&write), true), 4 | 3 << 8);
    assert_eq!(part(None, true), 0);
    let mut out = Vec::new();
    viewed(&View::Constant(0x5000, 256), 0, how::TABLE, &mut out);
    assert_eq!(out, [[0x5000, 0x5100, how::TABLE, 0]]);
}
