use super::*;
use crate::slotfree::Progress;

#[test]
fn a_partial_page_is_unavailable_until_the_last_writer_and_queue_finish() {
    let mut arena = State::new(0, 1);
    let page = arena.buddy.take(0).unwrap();
    let sent = Progress { prefix: 19, lanes: [3, 5, 7] };
    arena.set_small(page, Small { gpu: true, used: 1, held: !1, stamp: sent });
    arena.partial.insert(page);
    for lane in 0..3 {
        let mut done = sent;
        done.lanes[lane] -= 1;
        arena.settle_with(done, |_, _, _| false, |_, _, _| panic!());
        assert!(arena.runs[1].iter().all(|run| run.is_empty()));
    }
    arena.settle_with(sent, |_, _, _| true, |_, _, _| panic!());
    assert!(arena.runs[1].iter().all(|run| run.is_empty()));
    arena.settle_with(sent, |_, _, _| false, |_, _, _| panic!());
    assert!(arena.runs[1][15].contains(&page));
    assert_eq!(arena.small[&page].used, 1);
    assert!(arena.partial.is_empty());
}

#[test]
fn a_failed_decommit_cannot_be_allocated_or_charged_again() {
    let mut arena = State::new(0, 1);
    let page = arena.buddy.take(0).unwrap();
    let sent = Progress { prefix: 3, lanes: [5, 6, 4] };
    arena.resting.push((page, 0, 1, sent));
    arena.settle_with(Progress::default(), |_, _, _| panic!(), |_, _, _| panic!());
    arena.settle_with(sent, |_, _, _| true, |_, _, _| panic!());
    arena.settle_with(sent, |_, _, _| false, |_, _, _| false);
    assert_eq!(arena.buddy.take(0), None);
    assert_eq!(arena.resting.len(), 1);
    arena.settle_with(sent, |_, _, _| false, |_, p, count| (p, count) == (page, 1));
    assert_eq!(arena.buddy.take(0), Some(page));
    assert_eq!(arena.buddy.take(0), None);
    assert!(arena.resting.is_empty());
}
