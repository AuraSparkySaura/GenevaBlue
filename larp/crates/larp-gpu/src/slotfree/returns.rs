//! One owner for outstanding slot returns. Never consult the device or the
//! descriptor registry under this lock. A submission still being recorded
//! has no signal yet, so the prefix and the queue fences are both required.
use super::FRAMES;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Progress {
    pub prefix: u64,
    pub lanes: [u64; 3],
}

impl Progress {
    pub(crate) fn covers(self, stamp: Self) -> bool {
        self.prefix >= stamp.prefix
            && self.lanes.into_iter().zip(stamp.lanes).all(|(done, sent)| done != u64::MAX && done >= sent)
    }
}

struct Waiting {
    slot: u64,
    frame: u64,
    stamp: Option<Progress>,
}

pub(super) struct Returns<const LIMIT: usize> {
    entries: VecDeque<Waiting>,
    stamped: usize,
}

impl<const LIMIT: usize> Returns<LIMIT> {
    pub const fn new() -> Self {
        Self { entries: VecDeque::new(), stamped: 0 }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn offer(&mut self, slot: u64, frame: u64) -> Result<bool, std::collections::TryReserveError> {
        if self.len() >= LIMIT {
            return Ok(false);
        }
        self.entries.try_reserve(1)?;
        self.entries.push_back(Waiting { slot, frame, stamp: None });
        Ok(true)
    }

    pub fn drain(&mut self, frame: u64, sent: Progress, done: Progress, out: &mut [u64]) -> (usize, u64) {
        for entry in self.entries.range_mut(self.stamped..) {
            if frame.saturating_sub(entry.frame) < FRAMES {
                break;
            }
            entry.stamp = Some(sent);
            self.stamped += 1;
        }
        let mut frames = 0u64;
        let mut count = 0;
        for to in out {
            let Some(first) = self.entries.front() else { break };
            if !first.stamp.is_some_and(|stamp| done.covers(stamp)) {
                break;
            }
            *to = first.slot;
            frames = frames.saturating_add(frame.saturating_sub(first.frame));
            self.entries.pop_front();
            self.stamped -= 1;
            count += 1;
        }
        (count, frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_preserves_oldest_and_each_queue_can_block() {
        let mut q = Returns::<1>::new();
        let s = Progress { prefix: 8, lanes: [4, 2, 7] };
        let mut out = [0];
        assert!(q.offer(7, 0).unwrap());
        assert!(!q.offer(8, 1).unwrap());
        assert_eq!(q.drain(2, s, s, &mut out).0, 0);
        for i in 0..3 {
            let mut done = s;
            done.lanes[i] -= 1;
            assert_eq!(q.drain(3, s, done, &mut out).0, 0);
            done.lanes[i] = u64::MAX;
            assert_eq!(q.drain(4, s, done, &mut out).0, 0);
        }
        assert_eq!(q.drain(5, s, Progress { prefix: 7, ..s }, &mut out).0, 0);
        assert_eq!(q.drain(6, s, s, &mut out), (1, 6));
        assert_eq!(out, [7]);
    }

    #[test]
    fn random_returns_match_full_scan() {
        let mut seed = 987654321u64;
        let mut next = || {
            seed ^= seed << 7;
            seed ^= seed >> 9;
            seed
        };
        let mut q = Returns::<23>::new();
        let mut reference: VecDeque<(u64, u64, Option<[u64; 4]>)> = VecDeque::new();
        let mut frame = 0;
        let mut sent = [0; 4];
        let mut done = [0; 4];
        let progress = |[prefix, a, b, c]: [u64; 4]| Progress { prefix, lanes: [a, b, c] };
        for id in 1..=100_000 {
            frame += next() % 5 / 4;
            let lane = next() as usize % 4;
            sent[lane] += 1;
            if next() % 3 == 0 { done[lane] = sent[lane]; }
            let accepted = reference.len() < 23;
            assert_eq!(q.offer(id, frame).unwrap(), accepted);
            if accepted { reference.push_back((id, frame, None)); }
            for (_, at, stamp) in &mut reference {
                if frame >= *at + 3 && stamp.is_none() { *stamp = Some(sent); }
            }
            let mut out = [0; 5];
            let (count, waited) = q.drain(frame, progress(sent), progress(done), &mut out);
            let mut expected = Vec::new();
            let mut total = 0;
            while let Some(&(slot, at, Some(goal))) = reference.front() {
                if expected.len() == out.len() || (0..4).any(|i| done[i] < goal[i]) { break; }
                expected.push(slot);
                total += frame - at;
                reference.pop_front();
            }
            assert_eq!(&out[..count], expected);
            assert_eq!(waited, total);
            assert_eq!(q.len(), reference.len());
        }
    }
}
