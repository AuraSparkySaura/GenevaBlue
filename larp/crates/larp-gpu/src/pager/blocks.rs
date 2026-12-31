use super::{BTreeSet, MAX_ORDER, PAGE};

/// The longest run of free slots in a small page's bitmap: its start and
/// length.
pub(super) fn longest_free(used: u16) -> (u32, u32) {
    let (mut best, mut at, mut run) = ((0, 0), 0, 0);
    for slot in 0..16 {
        if used >> slot & 1 == 0 {
            if run == 0 {
                at = slot;
            }
            run += 1;
            if run > best.1 {
                best = (at, run);
            }
        } else {
            run = 0;
        }
    }
    best
}

/// The first run of `n` free slots in a small page's bitmap.
pub(super) fn first_fit(used: u16, n: u32) -> Option<u32> {
    let mask = ((1u32 << n) - 1) as u16;
    (0..=16 - n).find(|&slot| used & (mask << slot) == 0)
}

/// The buddy allocator over the arena's pages: free blocks by order, each
/// at a page aligned to its size.
pub(super) struct Buddy {
    free: Vec<BTreeSet<u32>>,
}

impl Buddy {
    pub(super) fn new(pages: u32) -> Buddy {
        let mut free = vec![BTreeSet::new(); MAX_ORDER + 1];
        let mut at = 0u32;
        while at < pages {
            let order = (0..=MAX_ORDER as u32)
                .rev()
                .find(|&k| at % (1 << k) == 0 && at as u64 + (1u64 << k) <= pages as u64)
                .unwrap_or(0);
            free[order as usize].insert(at);
            at += 1 << order;
        }
        Buddy { free }
    }

    /// A block of 2^`order` pages: the lowest free one that fits.
    pub(super) fn take(&mut self, order: usize) -> Option<u32> {
        let (mut k, at) =
            (order..=MAX_ORDER).filter_map(|k| Some((k, *self.free[k].first()?))).min_by_key(|&(_, at)| at)?;
        self.free[k].remove(&at);
        while k > order {
            k -= 1;
            self.free[k].insert(at + (1 << k));
        }
        Some(at)
    }

    pub(super) fn give(&mut self, mut at: u32, mut order: usize) {
        while order < MAX_ORDER {
            let buddy = at ^ (1 << order);
            if !self.free[order].remove(&buddy) {
                break;
            }
            at = at.min(buddy);
            order += 1;
        }
        self.free[order].insert(at);
    }
}

/// The order of the block for `bytes`: the power of two of pages that holds
/// them.
pub(super) fn order_for(bytes: u64) -> usize {
    let pages = bytes.div_ceil(PAGE as u64).max(1);
    pages.next_power_of_two().trailing_zeros() as usize
}

pub(super) fn round64k(bytes: u64) -> u64 {
    bytes.wrapping_add(0xFFFF) & !0xFFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_blocks_match_a_page_bitmap() {
        // An odd arena exercises the tail which can never be coalesced.
        let mut pages = [false; 139];
        let mut live = Vec::<(usize, usize)>::new();
        let mut alloc = Buddy::new(pages.len() as u32);
        let mut seed = 117u64;
        for _ in 0..100_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            if seed >> 62 == 0 && !live.is_empty() {
                let (at, order) = live.swap_remove((seed as usize >> 8) % live.len());
                alloc.give(at as u32, order);
                pages[at..at + (1 << order)].fill(false);
            } else {
                let order = (seed >> 52) as usize % 9;
                let n = 1 << order;
                let first = pages.chunks_exact(n).position(|p| !p.contains(&true)).map(|p| p*n);
                assert_eq!(alloc.take(order).map(|p| p as usize), first);
                if let Some(at) = first {
                    pages[at..at+n].fill(true);
                    live.push((at, order));
                }
            }
        }
    }

    #[test]
    fn tiny_arena_and_oversize_requests() {
        let mut q = Buddy::new(1);
        assert_eq!(q.take(1), None);
        assert_eq!(q.take(0), Some(0));
        assert_eq!(q.take(0), None);
        q.give(0, 0);
        assert_eq!(q.take(0), Some(0));
        assert_eq!(q.take(MAX_ORDER + 1), None);
    }
}
