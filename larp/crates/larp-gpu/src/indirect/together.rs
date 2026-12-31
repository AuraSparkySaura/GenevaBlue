//! geneva (24 Dec 2026): the records of a row of lists clamped at once, ahead of the first of them.
//!
//! Clamped list by list ([`super::record_ahead`]) they took about 90 lists of ours a frame in the street, some 60 of
//! them behind a list of the same step of the title's (23 December). Each stops the card's drawing, changes it over
//! to a few small dispatches and back, and is a list more. A row of lists has its records clamped by one list of
//! ours, made as they are submitted; each list keeps its own budget, so what comes out is the same. A list goes into
//! the row as long as nothing may have changed its records since the row began ([`rows`]).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::*;

/// Whether they are: while the flag `join` is on (as the triangles of `crate::plain`). Asked as a list closes.
pub(crate) fn together() -> bool {
    ahead_on() && crate::plain::joined()
}

/// What a list says of itself as it is submitted ([`rows`]).
#[derive(Clone, Default, Debug)]
pub(crate) struct Asks {
    /// The title memory its records are read from; none: it has none to be clamped with others'.
    pub(crate) reads: Vec<(u64, u64)>,
    /// A list of ours runs just ahead of it (copies made on the card, a wait recorded again).
    pub(crate) led: bool,
    /// It may write memory, and it is not known which; and where it is known.
    pub(crate) stores: bool,
    pub(crate) stored: Vec<(u64, u64)>,
    /// It waits; it waits behind what it may have written, where that is not known.
    pub(crate) waits: bool,
    pub(crate) waits_behind: bool,
}

/// For each of a submission's `lists` the one ahead of which its records are clamped.
///
/// A list's records are what they were at the start of the row unless something wrote them since: one of ours that
/// runs just ahead of a list (it ends the row: what it copies is not looked at), a list of the row that wrote where
/// they are, or one that wrote memory not known, with a wait of the title's behind it. (Without a wait the title
/// cannot count on such a write either: on the console the card may read the record before it.)
pub(crate) fn rows(lists: &[Asks]) -> Vec<Option<usize>> {
    #[derive(Default)]
    struct Row<'a> {
        first: Option<usize>,
        stored: bool,
        behind: bool,
        known: Vec<&'a [(u64, u64)]>,
    }
    let mut row = Row::default();
    lists
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if l.led {
                row = Row::default();
            }
            let asks = !l.reads.is_empty();
            if asks {
                let over = || {
                    let mut known = row.known.iter().flat_map(|k| k.iter());
                    known.any(|w| l.reads.iter().any(|r| r.0 < w.1 && w.0 < r.1))
                };
                let why = if row.first.is_none() {
                    Some(0)
                } else if row.behind || (row.stored && l.waits) {
                    Some(1)
                } else if over() {
                    Some(2)
                } else {
                    None
                };
                ROWS[why.unwrap_or(3)].fetch_add(1, Relaxed);
                if why.is_some() {
                    row = Row { first: Some(i), ..Default::default() };
                }
            }
            row.behind |= l.waits_behind || (row.stored && l.waits);
            row.stored |= l.stores;
            row.known.push(&l.stored);
            row.first.filter(|_| asks)
        })
        .collect()
}

/// Rows begun, as the first of a submission or behind a list of ours, behind a write not known, behind one over the
/// records; and lists that joined one; since the last report.
static ROWS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// The rows of a frame, for the log; none where there were none.
pub(crate) fn rows_said(frames: f64) -> Option<String> {
    let r = ROWS.each_ref().map(|c| c.swap(0, Relaxed) as f64 / frames);
    (r.iter().sum::<f64>() > 0.0).then(|| {
        format!(
            "arc.ahead rows a frame: {:.1} begun by the first list, {:.1} behind a write not known, {:.1} behind one \
             over the records; {:.1} lists joined one",
            r[0], r[1], r[2], r[3]
        )
    })
}

/// Records the clamps of a row of `lists` into `list`, a list of the layer's that runs just before the first of
/// them: for each the 64 bytes of card memory of its budget, zeroed here, and its passes. As
/// [`super::record_ahead`], with one wait ahead of all and one behind.
pub(crate) fn record_rows(list: &ID3D12GraphicsCommandList, lists: &[(u64, Vec<Pass>)]) -> windows::core::Result<()> {
    use windows::core::Interface;
    let Some(c) = batch_clamp() else {
        return Err(windows::core::Error::empty());
    };
    let zeros: Vec<D3D12_WRITEBUFFERIMMEDIATE_PARAMETER> = lists
        .iter()
        .flat_map(|&(budget, _)| (0..16).map(move |k| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: budget + 4 * k, Value: 0 }))
        .collect();
    // SAFETY: an open list; for each list 64 bytes of a live buffer of the layer's.
    unsafe { list.cast::<ID3D12GraphicsCommandList2>()?.WriteBufferImmediate(zeros.len() as u32, zeros.as_ptr(), None) };
    // Behind everything sent before (what wrote the records), and the zeros.
    crate::barriers::buffers_on(list)?;
    for (budget, passes) in lists {
        record_passes(c, list, *budget, passes);
    }
    crate::barriers::made_ahead(list, true, false)
}

#[test]
fn a_row_ends_where_its_records_may_have_changed() {
    let at = |a: u64| Asks { reads: vec![(a, a + 100)], ..Default::default() };
    let none = |a: &Asks| Asks { reads: Vec::new(), ..a.clone() };
    let waits = |a: Asks| Asks { waits: true, ..a };
    // Draws, waits with nothing written before them, and lists with no records: one row.
    assert_eq!(rows(&[at(0), waits(at(100)), none(&at(0)), at(0)]), [Some(0), Some(0), None, Some(0)]);
    // Memory not known, written: no matter while nothing waits; behind a wait (its own, a later list's, the list's
    // that asks) a new row.
    let stores = Asks { stores: true, ..at(0) };
    let both = Asks { waits: true, waits_behind: true, ..stores.clone() };
    assert_eq!(rows(&[stores.clone(), at(0), stores.clone()]), [Some(0), Some(0), Some(0)]);
    assert_eq!(rows(&[both.clone(), at(0), at(0)]), [Some(0), Some(1), Some(1)]);
    assert_eq!(rows(&[stores.clone(), waits(none(&at(0))), at(0)]), [Some(0), None, Some(2)]);
    assert_eq!(rows(&[stores.clone(), at(0), waits(at(0)), at(0)]), [Some(0), Some(0), Some(2), Some(2)]);
    // Known memory: only where it meets the records, waited for or not; and one byte is enough.
    let wrote = |a: u64, b: u64| Asks { stored: vec![(a, b)], waits: true, ..none(&at(0)) };
    assert_eq!(rows(&[at(0), wrote(300, 400), at(0), wrote(99, 100), at(100), at(0)]), [Some(0), None, Some(0), None, Some(0), Some(5)]);
    // What a list of ours copies just ahead of one ends the row, also of the lists behind it.
    let led = |a: Asks| Asks { led: true, ..a };
    assert_eq!(rows(&[at(0), led(at(0)), at(0)]), [Some(0), Some(1), Some(1)]);
    assert_eq!(rows(&[at(0), led(none(&at(0))), at(0)]), [Some(0), None, Some(2)]);
    // What was written before a row began does not count against it.
    assert_eq!(rows(&[both, at(0), waits(at(0))]), [Some(0), Some(1), Some(1)]);
    assert_eq!(rows(&[]), []);
}
