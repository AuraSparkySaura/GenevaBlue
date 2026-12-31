//! Where a loop's iteration limit ([`super::lower::LOOP_LIMIT`]) stands. A loop whose way back is a
//! branch has it there: the lane that is at the limit takes the branch's other side. A loop whose way back
//! is a plain jump has no other side, and a lane at the limit used to end the program. To the host's compiler
//! that is a way past everything behind the loop: a barrier there no longer meets every thread (Intel's then
//! makes a state machine of the program that keeps its registers in memory), and what one wave computes once
//! behind it is no longer the wave's. So the limit is taken to the loop's own test: the last block every round
//! passes that has a way out, and the lane at the limit goes that way.

use std::collections::HashMap;

/// Per block with such a test: the loop's header and the way out. `succ`: each block's successors, the
/// entry block 0. Only loops whose header every way in passes, and whose jumps back the test all sees.
pub(super) fn tests(succ: &[Vec<usize>]) -> HashMap<usize, (usize, usize)> {
    let n = succ.len();
    let mut found = HashMap::new();
    // reverse postorder
    let mut order = Vec::new();
    let mut seen = vec![false; n];
    let mut stack = vec![(0usize, 0usize)];
    if n == 0 {
        return found;
    }
    seen[0] = true;
    while let Some((b, k)) = stack.pop() {
        match succ[b].get(k) {
            Some(&s) => {
                stack.push((b, k + 1));
                if s < n && !std::mem::replace(&mut seen[s], true) {
                    stack.push((s, 0));
                }
            }
            None => order.push(b),
        }
    }
    order.reverse();
    let mut at = vec![usize::MAX; n];
    for (i, &b) in order.iter().enumerate() {
        at[b] = i;
    }
    let mut preds = vec![Vec::new(); n];
    for &b in &order {
        for &s in &succ[b] {
            if s < n {
                preds[s].push(b);
            }
        }
    }
    // immediate dominators, as places in `order`
    let mut idom = vec![usize::MAX; order.len()];
    idom[0] = 0;
    let meet = |idom: &[usize], mut a: usize, mut b: usize| {
        while a != b {
            while a > b {
                a = idom[a];
            }
            while b > a {
                b = idom[b];
            }
        }
        a
    };
    loop {
        let mut changed = false;
        for i in 1..order.len() {
            let mut new = usize::MAX;
            for &p in &preds[order[i]] {
                let p = at[p];
                if idom[p] != usize::MAX {
                    new = if new == usize::MAX { p } else { meet(&idom, p, new) };
                }
            }
            if new != idom[i] {
                idom[i] = new;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let dominates = |a: usize, b: usize| {
        let (a, mut b) = (at[a], at[b]);
        while b > a {
            b = idom[b];
        }
        a == b
    };
    for &h in &order {
        let back: Vec<usize> = preds[h].iter().copied().filter(|&l| at[l] >= at[h]).collect();
        let jumps: Vec<usize> = back.iter().copied().filter(|&l| succ[l].len() == 1).collect();
        if jumps.is_empty() || back.iter().any(|&l| !dominates(h, l)) {
            continue;
        }
        let mut body = vec![false; n];
        body[h] = true;
        let mut stack = back;
        while let Some(b) = stack.pop() {
            if !std::mem::replace(&mut body[b], true) {
                stack.extend(&preds[b]);
            }
        }
        let test = order.iter().rev().copied().find(|&t| {
            body[t]
                && !found.contains_key(&t)
                && matches!(succ[t][..], [a, b] if a < n && b < n && body[a] != body[b])
                && jumps.iter().all(|&l| dominates(t, l))
        });
        if let Some(t) = test {
            let out = succ[t].iter().copied().find(|&s| !body[s]).expect("one side is out");
            found.insert(t, (h, out));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_with_a_jump_back_is_left_at_its_own_test() {
        // 0 -> 1; 1 -> 2|3 ; 2 -> 3; 3 tests -> 5 out | 4; 4 -> 1
        let s = vec![vec![1], vec![2, 3], vec![3], vec![5, 4], vec![1], vec![]];
        assert_eq!(tests(&s), HashMap::from([(3, (1, 5))]));
        // the later of two tests every round passes
        let s = vec![vec![1], vec![2, 5], vec![3, 5], vec![4], vec![1], vec![]];
        assert_eq!(tests(&s), HashMap::from([(2, (1, 5))]));
    }

    #[test]
    fn a_way_back_that_is_a_branch_keeps_its_own() {
        let s = vec![vec![1], vec![1, 2], vec![]];
        assert!(tests(&s).is_empty());
    }

    #[test]
    fn no_test_that_some_round_goes_around() {
        // 1 -> 2|3 ; 2 -> out|4 ; 3 -> 4 ; 4 -> 1: rounds by 3 pass no test
        let s = vec![vec![1], vec![2, 3], vec![5, 4], vec![4], vec![1], vec![]];
        assert!(tests(&s).is_empty());
        // a loop entered in its middle has none either
        let s = vec![vec![1, 2], vec![2], vec![3, 4], vec![1], vec![]];
        assert!(tests(&s).is_empty());
    }

    #[test]
    fn loops_in_loops_have_one_each() {
        // outer 1..6 (test 5), inner 2..4 (test 3)
        let s = vec![vec![1], vec![2], vec![3], vec![5, 4], vec![2], vec![7, 6], vec![1], vec![]];
        assert_eq!(tests(&s), HashMap::from([(3, (2, 5)), (5, (1, 7))]));
    }
}
