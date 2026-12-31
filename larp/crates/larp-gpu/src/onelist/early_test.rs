//! The layer's steps beside the work ahead of them: what is played is what was recorded, each call with what it was
//! recorded with, and a step goes ahead of nothing it has to do with. Thousands of made-up rows are played by the
//! machine of `aside`'s tests.
use super::super::aside::tests::{Dice, Event, Machine, With, global, head, machine};
use super::*;

/// Pipelines, by what their draws do.
const LIT: u64 = 0x900;
const SHARED: u64 = 0xA00;
const STORES: u64 = 0xB00;
const DISPATCHES: u64 = 0xC00;

fn pipeline(out: &mut Vec<u64>, which: u64) {
    let marks = match which & 0xF00 {
        LIT => LIGHT,
        SHARED => LIGHT | POOL,
        _ => 0,
    };
    out.extend([head(op::PIPELINE, false, 0) | marks, which]);
}

fn draw(out: &mut Vec<u64>, id: u64) {
    out.extend([head(op::DRAW, false, id), 1, 0]);
}

fn work(out: &mut Vec<u64>, id: u64) {
    out.extend([head(op::DISPATCH, false, id), 1 | 1 << 32]);
}

fn stop(out: &mut Vec<u64>) {
    global(out, [0x80, 0x1], [0x10, 0x90]);
}

fn start(heaps: u64) -> Vec<u64> {
    vec![head(op::HEAPS, false, 2), heaps, 0xC]
}

/// A step: `id` stands in its first call, a write, and in its dispatches.
fn a_step(id: u64, heaps: u64, works: u64, copied: bool) -> Vec<u64> {
    // (Its name, which every one of them has, first.)
    let mut t = vec![head(op::MARKER, true, 1), 8, 0x65_6D61_6E, head(op::IMMEDIATE, false, 1), id, 0];
    stop(&mut t);
    t.extend(start(heaps));
    t.extend([head(op::SIGNATURE, false, 0), 0x50 + id % 3, head(op::ROOT_WRITE, false, 1), id, head(op::TABLE, false, 0), id]);
    for i in 0..works {
        pipeline(&mut t, DISPATCHES + 8 + i);
        t.extend([head(op::CONSTANTS, false, 2), 3 | (i % 2) << 32, id, i]);
        work(&mut t, id * 8 + i);
        stop(&mut t);
    }
    if copied {
        t.extend([head(op::COPY_BUFFER, false, 0), id, 0, 1, 0, 32]);
    }
    t
}

fn made_up(dice: &mut Dice) -> (Vec<Vec<u64>>, Vec<Option<bool>>) {
    let mut id = 0;
    let mut steps = Vec::new();
    let tapes = (0..2 + dice.below(7))
        .map(|_| {
            id += 1;
            if dice.chance(45) {
                let shared = dice.chance(50);
                // (One is made of a call that is not put right again.)
                steps.push(Some(shared));
                let mut t = a_step(id, if dice.chance(5) { 0xB } else { 0xA }, 1 + dice.below(3), dice.chance(20));
                if dice.chance(5) {
                    t.extend([head(op::SIGNATURE, true, 0), 0x77]);
                }
                return t;
            }
            steps.push(None);
            // (What a draw or a dispatch needs is set in its own tape, now and then only just ahead of it.)
            let (mut heaps, mut signed, mut drawing) = (dice.chance(80), dice.chance(60), false);
            let mut t = if heaps { start(if dice.chance(5) { 0xB } else { 0xA }) } else { Vec::new() };
            if signed {
                t.extend([head(op::SIGNATURE, false, 0), 0x50 + dice.below(3)]);
            }
            for _ in 0..dice.below(9) {
                id += 1;
                let which = dice.below(100);
                if which < 50 && !std::mem::replace(&mut heaps, true) {
                    t.extend(start(0xA));
                }
                match which {
                    0..=34 => {
                        if !drawing {
                            t.extend([head(op::SIGNATURE, true, 0), 0x60]);
                        }
                        if dice.chance(60) || !std::mem::replace(&mut drawing, true) {
                            let kind = [LIT, LIT, LIT, SHARED, SHARED, STORES][dice.below(6) as usize];
                            pipeline(&mut t, kind + dice.below(3));
                            t.extend([head(op::TABLE, true, dice.below(3)), dice.below(9)]);
                            t.push(head(op::STENCIL, false, dice.below(9)));
                        }
                        if dice.chance(80) { draw(&mut t, id) } else { t.extend([head(op::INDIRECT, false, id), 1, 2, 3, 4, 5]) }
                    }
                    35..=49 => {
                        if !std::mem::replace(&mut signed, true) {
                            t.extend([head(op::SIGNATURE, false, 0), 0x50 + dice.below(3)]);
                        }
                        drawing = false;
                        pipeline(&mut t, DISPATCHES + dice.below(3));
                        match dice.below(4) {
                            0 => t.extend([head(op::TABLE, false, dice.below(3)), dice.below(9)]),
                            1 => t.extend([head(op::CONSTANT, false, 2), dice.below(4) << 32 | dice.below(9)]),
                            2 => t.extend([head(op::CONSTANTS, false, 2), 2 | dice.below(3) << 32, dice.next()]),
                            _ => t.extend([head(op::ROOT_WRITE, false, 1), dice.below(9)]),
                        }
                        if dice.chance(80) { work(&mut t, id * 8) } else { t.extend([head(op::INDIRECT, false, id), 1, 2, 3, 4, 5]) }
                        if dice.chance(70) {
                            stop(&mut t);
                        }
                    }
                    50..=69 => stop(&mut t),
                    70..=76 => t.extend([head(op::CLEAR_COLOUR, false, 0), id, 0, 0]),
                    77..=80 => t.extend([head(op::COPY_RESOURCE, false, id), 1, 2]),
                    81 | 82 => t.extend([head(op::LEGACY, false, 1), id, 0, 0, 0]),
                    83 | 84 => t.extend([head(op::END_QUERY, false, 2), id, 0]),
                    85..=87 => t.extend([head(op::IMMEDIATE, false, 1), id, 0]),
                    88 | 89 => {
                        // (Tables are set anew behind other heaps; what is no table stays.)
                        t.extend(start(0xA + dice.below(2)));
                        heaps = true;
                        if signed {
                            (0..3).for_each(|i| t.extend([head(op::TABLE, false, i), dice.below(9)]));
                        }
                    }
                    90..=93 => {
                        t.extend([head(op::SIGNATURE, false, 0), 0x50 + dice.below(3)]);
                        signed = true;
                    }
                    94..=96 => t.push(head(op::NOTE, false, 7)),
                    _ => t.extend([head(op::VIEWPORTS, false, 1), dice.below(9), 0, 0]),
                }
            }
            t
        })
        .collect();
    (tapes, steps)
}

/// The events of `tapes` one after another, and where those of each begin.
fn events(tapes: &[&[u64]]) -> (Vec<Event>, Vec<usize>) {
    let mut m: Machine = machine();
    let mut begin = Vec::new();
    for t in tapes {
        begin.push(m.events.len());
        m.begin();
        m.play(t);
    }
    begin.push(m.events.len());
    (m.events, begin)
}

/// Whether `new` is `old`, run with what it ran with; `step`: of a step, which sees nothing of what is set for draws.
fn same(old: &Event, new: &Event, step: bool) -> bool {
    let runs = |a: &With, b: &With| {
        (&a.heaps, a.pipeline, a.signature) == (&b.heaps, b.pipeline, b.signature) && a.args.iter().all(|(place, value)| b.args.get(place) == Some(value))
    };
    match (old, new) {
        (Event::Work(a, x), Event::Work(b, y)) => a == b && runs(x, y),
        (Event::Stop(a, s), Event::Stop(b, t)) => a == b && s == t,
        // (Every other call by its words; a draw also by the state it has, one by a record, which may be a dispatch, by all.)
        (Event::Other(a, x), Event::Other(b, y)) => {
            let drawn = matches!(a[0] as u8, op::DRAW | op::INDIRECT);
            let state = !drawn || (&x.heaps, x.pipeline) == (&y.heaps, y.pipeline) && (step || x.drawing == y.drawing);
            a == b && state && (a[0] as u8 != op::INDIRECT || x.pipeline & 0xF00 != DISPATCHES || runs(x, y))
        }
        _ => false,
    }
}

/// Everything that must hold; how many steps were moved.
fn check(tapes: &[&[u64]], steps: &[Option<bool>], made: &[Option<Vec<u64>>]) -> usize {
    let now: Vec<&[u64]> = tapes.iter().enumerate().map(|(i, &t)| made.get(i).and_then(|m| m.as_deref()).unwrap_or(t)).collect();
    let ((old, begins), (mut new, _)) = (events(tapes), events(&now));
    let moved: Vec<usize> = (0..tapes.len()).filter(|&i| steps[i].is_some() && now[i].is_empty()).collect();
    // The steps moved: whole, one behind another in their order.
    let mut from = 0;
    let mut places = Vec::new();
    for &step in &moved {
        let own = &old[begins[step]..begins[step + 1]];
        let Event::Other(first, _) = &own[1] else { panic!("behind its name a step begins with a write") };
        let at = new.iter().position(|e| matches!(e, Event::Other(w, _) if w == first)).expect("a step is played") - 1;
        assert!(at >= from, "steps keep their order");
        assert!(at + own.len() <= new.len() && own.iter().zip(&new[at..]).all(|(a, b)| same(a, b, true)), "step {step} is played whole, as it was recorded");
        new.drain(at..at + own.len());
        (from, _) = (at, places.push(at));
    }
    // Everything else as it was.
    let rest: Vec<&Event> = (0..tapes.len()).filter(|i| !moved.contains(i)).flat_map(|i| &old[begins[i]..begins[i + 1]]).collect();
    assert_eq!(rest.len(), new.len());
    for (i, (a, b)) in rest.iter().zip(&new).enumerate() {
        assert!(same(a, b, false), "call {i} as it was recorded: {a:?}, now {b:?}");
    }
    // What each went ahead of.
    for (&step, &at) in moved.iter().zip(&places) {
        let was: usize = (0..step).filter(|i| !moved.contains(i)).map(|i| begins[i + 1] - begins[i]).sum();
        assert!(at <= was);
        let mut drawn = false;
        for e in &rest[at..was] {
            let fine = match e {
                Event::Stop(..) => true,
                Event::Work(..) => false,
                Event::Other(w, with) => match w[0] as u8 {
                    op::DRAW | op::INDIRECT => {
                        drawn = true;
                        with.pipeline & 0xF00 == LIT || with.pipeline & 0xF00 == SHARED && steps[step] == Some(false)
                    }
                    op::CLEAR_COLOUR => true,
                    _ => false,
                },
            };
            assert!(fine, "step {step} went ahead of {e:?}");
        }
        assert!(drawn, "step {step} was moved for nothing");
        let stopped = at == 0 || matches!(rest[at - 1], Event::Stop(..)) || matches!(rest[at - 1], Event::Other(w, _) if w[0] as u8 == op::LEGACY);
        assert!(stopped, "step {step} stands behind a stop");
    }
    moved.len()
}

fn played(tapes: &[Vec<u64>], steps: &[Option<bool>]) -> (Done, Vec<Option<Vec<u64>>>) {
    let slices: Vec<&[u64]> = tapes.iter().map(|t| &t[..]).collect();
    let mut done = Done::default();
    let made = early(&slices, steps, &mut done);
    assert_eq!(check(&slices, steps, &made), done.moved as usize);
    assert_eq!(done.steps as usize, steps.iter().flatten().count());
    (done, made)
}

/// The draws and dispatches in the order they are played, a step by its number (from 100 on).
fn order(tapes: &[Vec<u64>], steps: &[Option<bool>]) -> Vec<u64> {
    let (_, made) = played(tapes, steps);
    let now: Vec<&[u64]> = tapes.iter().enumerate().map(|(i, t)| made.get(i).and_then(|m| m.as_deref()).unwrap_or(t)).collect();
    let (events, _) = events(&now);
    events
        .iter()
        .filter_map(|e| match e {
            Event::Work(id, _) if *id >= 800 => id.is_multiple_of(8).then_some(id / 8),
            Event::Work(id, _) => Some(*id),
            Event::Other(w, _) if w[0] as u8 == op::DRAW => Some(w[0] >> 32),
            _ => None,
        })
        .collect()
}

#[test]
fn a_step_goes_beside_the_work_ahead_of_it() {
    // A dispatch (1), a stop, a draw (2); the step; the draw it is for (3).
    let list = |first: u64, stopped: bool, kind: u64| {
        let mut t = start(0xA);
        t.extend([head(op::SIGNATURE, false, 0), 0x51]);
        pipeline(&mut t, DISPATCHES);
        work(&mut t, first);
        if stopped {
            stop(&mut t);
        }
        pipeline(&mut t, kind);
        draw(&mut t, first + 1);
        t
    };
    let draws = |id: u64, kind: u64| {
        let mut t = start(0xA);
        pipeline(&mut t, kind);
        draw(&mut t, id);
        t
    };
    let step = |id: u64| a_step(id, 0xA, 2, false);
    let two = [Some(false), Some(true)];
    for shared in two {
        assert_eq!(order(&[list(1, true, LIT), step(100), draws(3, SHARED)], &[None, shared, None]), [1, 100, 2, 3]);
        // With no stop behind the dispatch the draw runs beside it; a draw that stores; nothing between.
        assert_eq!(order(&[list(1, false, LIT), step(100), draws(3, SHARED)], &[None, shared, None]), [1, 2, 100, 3]);
        assert_eq!(order(&[list(1, true, STORES), step(100), draws(3, SHARED)], &[None, shared, None]), [1, 2, 100, 3]);
        assert_eq!(order(&[draws(1, LIT), draws(2, STORES), draws(3, LIT), step(100)], &[None, None, None, shared]), [1, 2, 3, 100]);
        assert_eq!(order(&[step(100), step(101), draws(3, LIT)], &[shared, shared, None]), [100, 101, 3]);
        // To the start of the list, over other lists, and two at one place.
        assert_eq!(order(&[draws(1, LIT), draws(2, LIT), step(100), step(101), draws(3, SHARED)], &[None, None, shared, shared, None]), [100, 101, 1, 2, 3]);
        // Other heaps than those the list goes on with.
        assert_eq!(order(&[list(1, true, LIT), a_step(100, 0xB, 1, false)], &[None, shared]), [1, 2, 100]);
    }
    // Over draws of the triangles all share goes only a step that does not write them.
    assert_eq!(order(&[list(1, true, SHARED), step(100)], &[None, Some(true)]), [1, 2, 100]);
    assert_eq!(order(&[list(1, true, SHARED), step(100)], &[None, Some(false)]), [1, 100, 2]);
    // The second row's triangles stay behind the draws of the first's, its records go beside them.
    let (a, b, c) = (step(100), step(101), step(102));
    let row = [list(1, true, LIT), a, draws(3, SHARED), b, c, draws(4, SHARED)];
    assert_eq!(order(&row, &[None, Some(true), None, Some(false), Some(true), None]), [1, 100, 101, 2, 3, 102, 4]);
    // Not told to be a step: it stays.
    assert_eq!(order(&[list(1, true, LIT), step(100)], &[None, None]), [1, 2, 100]);
}

#[test]
fn made_up_rows_run_with_what_they_were_recorded_with() {
    let mut all = Done::default();
    let rounds = std::env::var("ROUNDS").ok().and_then(|r| r.parse().ok()).unwrap_or(4000);
    for seed in 1..=rounds {
        let mut dice = Dice(u64::wrapping_mul(seed, 0x9E37_79B9_7F4A_7C15));
        let (tapes, steps) = made_up(&mut dice);
        match std::panic::catch_unwind(|| played(&tapes, &steps).0) {
            Ok(done) => (all.steps, all.moved) = (all.steps + done.steps, all.moved + done.moved),
            Err(e) => {
                larp_core::outln!("round {seed}");
                std::panic::resume_unwind(e);
            }
        }
    }
    larp_core::outln!("{all:?}");
    assert!(all.moved * 12 > all.steps && all.moved * 2 < all.steps);
}
