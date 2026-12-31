//! Exact byte masks for batches with a compact range of allocation and page IDs.
//! One bucket spans 64 units. All starts and lengths are multiples of one unit.
//! Wide or sparse batches use the coordinate tree without allocating this table.
use super::{Clock, Job, Mode};

const PROMOTED: u32 = 1 << 31;
const SEARCH: usize = 12;

#[derive(Default, Clone, Copy)]
struct Link {
    mask: u64,
    time: u32,
    prev: u32,
}

#[derive(Default)]
struct Versions {
    // Zero is an empty chain. Large chains become a direct last-touch map.
    links: Vec<Link>,
    dense: Vec<[u32; 64]>,
}

fn each(mut bits: u64, mut visit: impl FnMut(usize)) {
    while bits != 0 {
        visit(bits.trailing_zeros() as usize);
        bits &= bits - 1;
    }
}

impl Versions {
    fn latest(&self, mut id: u32, mask: u64) -> usize {
        if id >= PROMOTED {
            let bytes = &self.dense[(id - PROMOTED) as usize];
            let mut found = 0;
            each(mask, |i| found = found.max(bytes[i]));
            return found as usize;
        }
        while id != 0 {
            let link = self.links[id as usize];
            if link.mask & mask != 0 {
                return link.time as usize;
            }
            id = link.prev;
        }
        0
    }
    fn update(&mut self, head: &mut u32, mask: u64, time: u32) {
        if *head >= PROMOTED {
            let bytes = &mut self.dense[(*head - PROMOTED) as usize];
            each(mask, |i| bytes[i] = time);
            return;
        }
        let mut id = *head;
        let mut uncovered = !mask;
        let mut depth = 0;
        while id != 0 && uncovered != 0 && depth < SEARCH {
            let link = self.links[id as usize];
            uncovered &= !link.mask;
            id = link.prev;
            depth += 1;
        }
        if depth == SEARCH && uncovered != 0 {
            let mut bytes = [0; 64];
            each(mask, |i| bytes[i] = time);
            let mut id = *head;
            let mut remaining = !mask;
            while id != 0 && remaining != 0 {
                let link = self.links[id as usize];
                each(link.mask & remaining, |i| bytes[i] = link.time);
                remaining &= !link.mask;
                id = link.prev;
            }
            *head = PROMOTED + self.dense.len() as u32;
            self.dense.push(bytes);
        } else {
            let prev = if *head != 0 && self.links[*head as usize].mask & !mask == 0 {
                self.links[*head as usize].prev
            } else {
                *head
            };
            *head = self.links.len() as u32;
            self.links.push(Link { mask, time, prev });
        }
    }
}

#[derive(Clone, Copy)]
struct Part {
    index: usize,
    mask: u64,
    mode: Mode,
}

pub(super) fn required(jobs: &[Job]) -> Option<Vec<Clock>> {
    if jobs.len() >= u32::MAX as usize {
        return None;
    }
    let mut count = 0usize;
    let mut alignment = 0u64;
    let (mut base, mut top, mut first, mut end) = (u64::MAX, 0, u64::MAX, 0);
    let mut longest = 0;
    for a in jobs.iter().flat_map(|j| &j.accesses) {
        if a.len == 0 {
            return None;
        }
        let last = a.offset.checked_add(a.len)? - 1;
        base = base.min(a.resource);
        top = top.max(a.resource);
        first = first.min(a.offset);
        end = end.max(last);
        longest = longest.max(a.len);
        alignment |= a.offset | a.len;
        count += 1;
    }
    if count == 0 {
        return Some(vec![[0; 3]; jobs.len()]);
    }
    let shift = alignment.trailing_zeros();
    if longest >> shift > 64 || count >= PROMOTED as usize / 2 {
        return None;
    }
    let origin = (first >> shift) >> 6;
    let width = ((end >> shift) >> 6) - origin + 1;
    let size = (top - base).checked_add(1)?.checked_mul(width)?;
    if size > count as u64 * 4 {
        return None;
    }
    let mut table = vec![[0u32; 6]; size as usize];
    let mut history = Versions {
        links: Vec::with_capacity(1 + count * 2),
        dense: Vec::new(),
    };
    history.links.push(Link::default());
    let mut result = Vec::with_capacity(jobs.len());
    let mut parts = Vec::new();
    for (i, j) in jobs.iter().enumerate() {
        let mut needed = [0; 3];
        parts.clear();
        for a in &j.accesses {
            let lo = a.offset >> shift;
            let n = a.len >> shift;
            let index = ((a.resource - base) * width + ((lo >> 6) - origin)) as usize;
            let bits = lo & 63;
            let mask = (u64::MAX >> (64 - n)) << bits;
            parts.push(Part {
                index,
                mask,
                mode: a.mode,
            });
            if bits + n > 64 {
                parts.push(Part {
                    index: index + 1,
                    mask: u64::MAX >> (128 - bits - n),
                    mode: a.mode,
                });
            }
        }
        // Query the previous jobs before publishing any of this job's writes.
        for &Part { index, mask, mode } in &parts {
            let heads = &table[index];
            for q in 0..3 {
                if heads[q] != 0 {
                    needed[q] = needed[q].max(history.latest(heads[q], mask));
                }
                if mode == Mode::Write && heads[3 + q] != 0 {
                    needed[q] = needed[q].max(history.latest(heads[3 + q], mask));
                }
            }
        }
        for &Part { index, mask, mode } in &parts {
            let lane = j.queue as usize + if mode == Mode::Read { 3 } else { 0 };
            history.update(&mut table[index][lane], mask, (i + 1) as u32);
        }
        result.push(needed);
    }
    Some(result)
}
