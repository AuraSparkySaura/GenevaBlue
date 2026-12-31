//! Which streamed-texture heap to empty, and the sizes the heaps are made at: the pure parts of the rule that keeps the
//! free space inside the streamed textures' heaps small (`crate::texheap`, `crate::mips` `Store::empty_heaps`).
//!
//! **Why.** 25 Dec 2026 run: 1,968 MB of the layer's heaps were free at one look, 1,559 MB of that in the streamed
//! textures' heaps with 744 MB in use there; on average 622 MB (every 30 s line of the run). A heap goes back to the
//! system only when every piece of it is free, and a few textures that stay (shown for a long time) sit in each of
//! the 64 MB heaps. Two measures, both of which touch nothing the card may still read:
//! - heaps of 32 MB (16 for the textures placed on 4 KiB) instead of 64: a heap that holds only textures that come and
//!   go is empty far more often;
//! - a heap whose pieces are all *kept* textures (the cache of textures nobody shows, `crate::mips` "Kept textures")
//!   is emptied by dropping them, while the free space is over `heap_free_mb`: the same drop as the least recently
//!   kept texture's, whose safety is the existing one (the store lets go of its reference; the texture goes when
//!   no list, slot or queued copy holds it and the submissions that may read it have finished,
//!   `crate::host::retire`).
//!
//! No texture is moved and no texture that is shown is touched, so the look cannot change; what is given up is
//! cache (a kept texture asked for again after that is read and placed anew, counted as before by `Store::find`).

use std::collections::HashMap;

/// The most a texture takes at the default alignment for the small alignment to be asked for it: what
/// `d3d12ma/shim.cpp` calls `SMALL_MOST`. Must be the same number.
pub(crate) const SMALL_MOST: u64 = 128 << 10;

/// The default sizes of the heaps (MB): the pools of textures at the default alignment, and the pool of those placed on
/// 4 KiB (settings `texture_heap_mb`, `texture_heap_small_mb`). 64 and 64 before 26 Dec 2026.
pub(crate) const BLOCK_MB: u64 = 32;
pub(crate) const BLOCK_SMALL_MB: u64 = 16;
/// The default of `heap_free_mb`: the free bytes of the streamed textures' heaps above which a heap that holds only
/// kept textures is emptied (0: never).
pub(crate) const FREE_MB: u64 = 250;

/// The setting `heap_free_mb` in bytes (0: the rule is off).
pub(crate) fn limit() -> u64 {
    larp_core::config::active().heap_free_mb.unwrap_or(FREE_MB) << 20
}

/// What a heap may have to be made for a texture of `bytes` that found no room: a texture that is placed on 4 KiB (at
/// most [`SMALL_MOST`] at the default alignment) is cut from the small pool's heap, the others from the large one's;
/// one larger than a heap has a heap of its own. For the budget's question (`crate::cardmem::may_grow`).
pub(crate) fn need(bytes: u64, large: u64, small: u64) -> u64 {
    bytes.max(if bytes <= SMALL_MOST { small } else { large })
}

/// The bytes of the host textures alive in each heap, by the heap's address (a number only: never dereferenced).
/// A texture is added when it is made and taken away when its owner lets it go, which is before the card is done with
/// it ([`crate::host::retire`]): a heap that reads as empty here may still hold a piece for a few frames.
#[derive(Default)]
pub(crate) struct Tally(HashMap<u64, u64>);

impl Tally {
    /// Whether the heap held no texture before.
    pub(crate) fn add(&mut self, heap: u64, bytes: u64) -> bool {
        if heap == 0 {
            return false;
        }
        let held = self.0.entry(heap).or_default();
        let first = *held == 0;
        *held += bytes;
        first
    }

    pub(crate) fn sub(&mut self, heap: u64, bytes: u64) {
        if let Some(n) = self.0.get_mut(&heap) {
            *n = n.saturating_sub(bytes);
            if *n == 0 {
                self.0.remove(&heap);
            }
        }
    }

    pub(crate) fn snapshot(&self) -> HashMap<u64, u64> {
        self.0.clone()
    }
}

/// The heap to empty: of the heaps whose every texture is kept (`kept` has as many bytes of it as `held` has alive:
/// equal, so that a texture counted twice or one that is shown makes it no candidate), the one with the fewest bytes
/// (the least cache given up for the most space back); the lowest address on a tie, so the choice is the same twice.
pub(crate) fn heap_to_empty(held: &HashMap<u64, u64>, kept: &HashMap<u64, u64>) -> Option<u64> {
    held.iter()
        .filter(|&(heap, &bytes)| bytes > 0 && kept.get(heap) == Some(&bytes))
        .min_by_key(|&(&heap, &bytes)| (bytes, heap))
        .map(|(&heap, _)| heap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(u64, u64)]) -> HashMap<u64, u64> {
        pairs.iter().copied().collect()
    }

    #[test]
    fn a_heap_with_a_shown_texture_is_never_chosen() {
        // heap 1 holds 10 bytes, 6 of them kept: a shown texture is in it.
        let held = map(&[(1, 10), (2, 40)]);
        let kept = map(&[(1, 6), (2, 40)]);
        assert_eq!(heap_to_empty(&held, &kept), Some(2));
        let kept = map(&[(1, 6), (2, 39)]);
        assert_eq!(heap_to_empty(&held, &kept), None);
    }

    #[test]
    fn the_least_cache_goes_first_and_a_tie_is_settled_by_the_address() {
        let held = map(&[(7, 30), (3, 20), (9, 20), (5, 90)]);
        let kept = held.clone();
        assert_eq!(heap_to_empty(&held, &kept), Some(3));
        let held = map(&[(9, 20), (5, 20)]);
        assert_eq!(heap_to_empty(&held, &held.clone()), Some(5));
    }

    #[test]
    fn more_kept_than_held_is_not_trusted() {
        // A texture counted under two names would make `kept` larger than the heap holds.
        let held = map(&[(1, 10)]);
        let kept = map(&[(1, 20)]);
        assert_eq!(heap_to_empty(&held, &kept), None);
    }

    #[test]
    fn no_kept_textures_no_heap() {
        let held = map(&[(1, 10)]);
        assert_eq!(heap_to_empty(&held, &HashMap::new()), None);
        assert_eq!(heap_to_empty(&HashMap::new(), &map(&[(1, 10)])), None);
    }

    #[test]
    fn the_tally_drops_a_heap_at_zero_and_ignores_no_heap() {
        let mut t = Tally::default();
        t.add(0, 100);
        assert!(t.snapshot().is_empty());
        t.add(4, 64 << 10);
        t.add(4, 4 << 10);
        t.add(8, 1);
        t.sub(4, 64 << 10);
        assert_eq!(t.snapshot(), map(&[(4, 4 << 10), (8, 1)]));
        t.sub(4, 4 << 10);
        t.sub(4, 5); // a heap not there: nothing
        t.sub(8, 99); // more than it holds: gone, not wrapped round
        assert!(t.snapshot().is_empty());
    }

    #[test]
    fn the_heap_asked_for_follows_the_texture() {
        let (large, small) = (32 << 20, 16 << 20);
        assert_eq!(need(4 << 10, large, small), small);
        assert_eq!(need(SMALL_MOST, large, small), small);
        assert_eq!(need(SMALL_MOST + 1, large, small), large);
        assert_eq!(need(21 << 20, large, small), large);
        // larger than a heap: a heap of its own, of its size
        assert_eq!(need(48 << 20, large, small), 48 << 20);
    }
}
