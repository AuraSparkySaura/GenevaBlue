//! The layer's own steps, beside the work ahead of them (geneva, 25 Dec 2026).
//!
//! The records and triangles of a row of the title's lists are made in a list of the layer's ahead of the row
//! (`Host::rows_ahead`): a stop, a few small dispatches, a stop, between the draws of the lists before and the row's.
//! The card runs dry for it twice and starts the draws behind it cold: 57 us for the first of them, 24 for the second
//! (Arc 140T, 193 frames measured), at 44 places of a street's frame.
//!
//! Where the lists of a send are played into one of the card's (`crate::onelist`) such a step is played right behind
//! the last work ahead of it that writes anything but its targets, behind the stop that follows that work: the card has
//! run dry there anyway.
//!
//! What holds:
//! - What a step goes ahead of writes nothing it could read: draws whose programs store nothing ([`LIGHT`]), clears of
//!   targets, stops and states. Any other call, and any not known, keeps it behind itself.
//! - What a step goes ahead of reads nothing it writes. Its results are for the lists behind it, each in memory of its
//!   own, but for the triangles all rows share ([`POOL`]), in one buffer: the rows of a submission take places in it
//!   one behind another (`crate::native::places`), and a step goes ahead of no draw that reads there only where another
//!   row's may lie in its place (it began the buffer anew), or it is the first of its submission.
//! - Steps keep their order among each other, and a step is played whole.
//! - It runs with the view heaps it was recorded with; behind it the list has the pipeline, and the root signature and
//!   arguments of its dispatches, that it had.

use super::aside::{Bound, Item, Kind, length};
use super::{FLAG, LIGHT, POOL, op};

/// What was done, for the report.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Done {
    pub steps: u32,
    pub moved: u32,
}

/// Steps and where they go: ahead of word `at` of tape `tape`.
struct Taken {
    tape: usize,
    at: usize,
    steps: Vec<usize>,
}

/// What stands between the place a step could go to and here.
#[derive(Clone, Copy, Default)]
struct Since {
    /// A stop right behind the work the place is behind: without one it runs beside the draws that follow.
    stopped: bool,
    /// Something other than stops and states.
    any: bool,
    drawn: bool,
    /// A draw of the triangles all rows share.
    pooled: bool,
}

/// `tapes`, one row, with its steps beside the work ahead of them: the words in place of a tape's, for the tapes that
/// have others. `steps`: which tapes are steps, and whether each writes the triangles all rows share.
pub(super) fn early(tapes: &[&[u64]], steps: &[Option<bool>], done: &mut Done) -> Vec<Option<Vec<u64>>> {
    let Some(last) = steps.iter().rposition(Option::is_some) else { return Vec::new() };
    let mut taken: Vec<Taken> = Vec::new();
    // (The start of the list: the end of the one before it stopped the card.)
    let mut place = Some((0, 0));
    let mut since = Since { stopped: true, ..Default::default() };
    for (tape, words) in tapes.iter().enumerate().take(last + 1) {
        if let Some(pool) = steps[tape] {
            done.steps += 1;
            if let Some((to, at)) = place
                && since.stopped
                && since.drawn
                && !(pool && since.pooled)
                && fits(words, tapes[to], at)
            {
                done.moved += 1;
                match taken.last_mut() {
                    Some(t) if (t.tape, t.at) == (to, at) => t.steps.push(tape),
                    _ => taken.push(Taken { tape: to, at, steps: vec![tape] }),
                }
                continue;
            }
        }
        // The marks of the pipeline that is set.
        let mut marks = 0;
        let mut at = 0;
        while at < words.len() {
            let head = words[at];
            at += length(words, at);
            match head as u8 {
                op::PIPELINE => marks = head & (LIGHT | POOL),
                op::DRAW | op::DRAW_INDEXED | op::MESH | op::INDIRECT if marks & LIGHT != 0 => {
                    (since.any, since.drawn) = (true, true);
                    since.pooled |= marks & POOL != 0;
                }
                op::CLEAR_DEPTH | op::CLEAR_COLOUR => since.any = true,
                op::BARRIER | op::LEGACY if !since.any => {
                    place = place.map(|_| (tape, at));
                    since.stopped = true;
                }
                op::BARRIER | op::NOTE | op::TOUCH | op::MARKER | op::BEGIN_EVENT | op::END_EVENT => {}
                op::TOPOLOGY | op::VIEWPORTS | op::SCISSORS | op::BLEND | op::STENCIL | op::HEAPS | op::SIGNATURE | op::TABLE | op::CONSTANT
                | op::CONSTANTS | op::ROOT_CONSTANTS | op::ROOT_READ | op::ROOT_WRITE | op::INDEX_BUFFER | op::VERTEX_BUFFERS | op::TARGETS
                | op::DEPTH_BOUNDS | op::RATE => {}
                op::DISPATCH | op::INDIRECT | op::COPY_BUFFER | op::COPY_TEXTURE | op::COPY_RESOURCE | op::RESOLVE | op::RESOLVE_REGION
                | op::RESOLVE_QUERY | op::IMMEDIATE => {
                    place = Some((tape, at));
                    since = Since::default();
                }
                // A draw that may store: behind it is as good a place as where the step is. A query: what it counts or
                // times stays what it was. A buffer turned from one use to another among draws.
                _ => place = None,
            }
        }
    }
    let mut out = vec![None; if taken.is_empty() { 0 } else { tapes.len() }];
    for of in taken.chunk_by(|a, b| a.tape == b.tape) {
        let tape = of[0].tape;
        let words = tapes[tape];
        let mut made = Vec::with_capacity(words.len() + 512);
        let mut from = 0;
        for t in of {
            made.extend_from_slice(&words[from..t.at]);
            from = t.at;
            let heaps = heaps(words, t.at);
            for &step in &t.steps {
                calls(tapes[step], tapes[step].len()).filter(|c| heaps.is_none() || c[0] as u8 != op::HEAPS).for_each(|c| made.extend_from_slice(c));
                out[step] = Some(Vec::new());
            }
            // Behind the last of them, what the tape goes on with.
            if let Some(&step) = t.steps.last()
                && !over(words, t.at)
            {
                let mut now = bound(tapes, step, tapes[step].len());
                let to = bound(tapes, tape, t.at).or(&now);
                now.go(&to, tapes, &mut made);
            }
        }
        made.extend_from_slice(&words[from..]);
        out[tape] = Some(made);
    }
    out
}

/// The calls of `words` up to word `to`, where one ends.
fn calls(words: &[u64], to: usize) -> impl Iterator<Item = &[u64]> {
    let mut at = 0;
    std::iter::from_fn(move || {
        (at < to).then(|| {
            let from = at;
            at += length(words, at);
            &words[from..at]
        })
    })
}

/// Whether nothing is played of `words` from word `at` on.
fn over(words: &[u64], at: usize) -> bool {
    calls(&words[at..], words.len() - at).all(|c| matches!(c[0] as u8, op::NOTE | op::TOUCH))
}

/// The heaps a tape has set by word `at` for what it goes on with, if any.
fn heaps(words: &[u64], at: usize) -> Option<&[u64]> {
    if over(words, at) { None } else { calls(words, at).filter(|c| c[0] as u8 == op::HEAPS).last() }
}

/// What a dispatch at word `to` of tape `tape` runs with.
fn bound(tapes: &[&[u64]], tape: usize, to: usize) -> Bound {
    let words = tapes[tape];
    let mut bound = Bound::default();
    let mut heaps: &[u64] = &[];
    let mut at = 0;
    while at < to {
        let n = length(words, at);
        let set = match words[at] as u8 {
            op::HEAPS => {
                if heaps != &words[at..at + n] {
                    bound.other_heaps(tapes);
                    heaps = &words[at..at + n];
                }
                false
            }
            op::PIPELINE => true,
            op::SIGNATURE | op::TABLE | op::CONSTANT | op::CONSTANTS | op::ROOT_CONSTANTS | op::ROOT_READ | op::ROOT_WRITE => words[at] & FLAG == 0,
            _ => false,
        };
        if set {
            bound.take(words, &Item { tape, at, n, kind: Kind::Bound, told: (0, 0) });
        }
        at += n;
    }
    bound
}

/// Whether the step `step` can be played ahead of word `at` of `words`: it is made of calls this file puts right again,
/// and has the heaps the tape goes on with.
fn fits(step: &[u64], words: &[u64], at: usize) -> bool {
    let heaps = heaps(words, at);
    calls(step, step.len()).all(|c| match c[0] as u8 {
        op::HEAPS => heaps.is_none_or(|h| h == c),
        op::SIGNATURE | op::TABLE | op::CONSTANT | op::CONSTANTS | op::ROOT_CONSTANTS | op::ROOT_READ | op::ROOT_WRITE => c[0] & FLAG == 0,
        op::PIPELINE | op::DISPATCH | op::INDIRECT | op::BARRIER | op::LEGACY | op::IMMEDIATE | op::COPY_BUFFER | op::MARKER | op::NOTE | op::TOUCH => true,
        _ => false,
    })
}

#[cfg(test)]
#[path = "early_test.rs"]
mod tests;
