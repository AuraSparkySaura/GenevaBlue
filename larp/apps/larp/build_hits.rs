//! geneva: whether a compiled program reads the object a ray hit where the ray may have hit nothing.
//!
//! The committed instance, geometry and primitive of a ray query, its object ray and its transforms are
//! defined only after a hit. After a miss the Arc 140T follows the instance pointer of no hit: the device is
//! lost within two milliseconds (0x887A0006, no page fault told). Ten replacements read them before asking,
//! and that was the "first ray query that never ended" of 6 December 2026 (found on 23 December with made-up
//! data: the read alone does it, the same read behind the question does not). So the build refuses such a
//! program. A miss gets zeros, as the replacements give a walk that stops at its cap.

use std::collections::{HashMap, HashSet};

/// DXIL's `RayQuery_StateScalar` and `RayQuery_StateVector` opcodes that need a committed hit: the committed
/// object-to-world and world-to-object, instance index and ID, geometry and primitive index, object ray
/// origin and direction, and the instance's contribution to the hit group index. The committed T, front face
/// and barycentrics lie in the query itself.
const NEED_A_HIT: [u32; 9] = [188, 189, 207, 208, 209, 210, 211, 212, 215];
const COMMITTED_STATUS: u32 = 184;

#[derive(Default)]
struct Block<'a> {
    /// (query, the line) of each read that needs a hit.
    reads: Vec<(&'a str, &'a str)>,
    /// Where it goes on: the block, and the condition and its value on that way.
    ways: Vec<(&'a str, Option<(&'a str, bool)>)>,
}

/// The opcode and the query of a `rayQuery_State...` call.
fn state(line: &str) -> Option<(u32, &str)> {
    let call = line.split_once("@dx.op.rayQuery_State")?.1.split_once("(i32 ")?.1;
    let (op, rest) = call.split_once(", i32 ")?;
    Some((op.parse().ok()?, rest.split([',', ')']).next()?))
}

fn labels(text: &str) -> impl Iterator<Item = &str> {
    text.split("label %").skip(1).map(|l| l.split([',', ' ', ']']).next().unwrap_or(""))
}

/// Whether `value` being `is` means that `query` has a committed hit.
fn means_a_hit(defs: &HashMap<&str, &str>, value: &str, is: bool, query: &str, depth: u32) -> bool {
    let Some(of) = defs.get(value).filter(|_| depth < 12) else { return false };
    let words: Vec<&str> = of.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    match words[..] {
        ["and", "i1", a, b, ..] => is && [a, b].iter().any(|v| means_a_hit(defs, v, true, query, depth + 1)),
        ["or", "i1", a, b, ..] => !is && [a, b].iter().any(|v| means_a_hit(defs, v, false, query, depth + 1)),
        ["xor", "i1", a, "true", ..] => means_a_hit(defs, a, !is, query, depth + 1),
        ["icmp", how @ ("eq" | "ne"), "i32", a, b, ..] => {
            let status = defs.get(a).and_then(|d| state(d)) == Some((COMMITTED_STATUS, query));
            // 0 is nothing, 1 a triangle, 2 a procedural primitive.
            status && b.parse::<u32>().is_ok_and(|b| (how == "eq") == if b == 0 { !is } else { is })
        }
        _ => false,
    }
}

/// The reads in `text` (a program as `dxc -dumpbin` writes it) that can be reached without a hit of their query.
pub fn reads_without_a_hit(text: &str) -> Vec<&str> {
    let body = text.split_once("\ndefine void @").map_or("", |(_, b)| b);
    let mut blocks: HashMap<&str, Block> = HashMap::new();
    let mut defs: HashMap<&str, &str> = HashMap::new();
    let (mut now, mut in_switch) = ("", false);
    for line in body.lines().skip(1).take_while(|l| !l.starts_with('}')) {
        let label = line.strip_prefix("; <label>:").and_then(|l| l.split_whitespace().next());
        let named = || line.split_once(':').map(|(l, _)| l).filter(|l| !l.is_empty() && !l.contains([' ', '"', '%', ';']));
        if let Some(name) = label.or_else(named) {
            now = name;
            continue;
        }
        let step = line.trim_start();
        let block = blocks.entry(now).or_default();
        if in_switch || step.starts_with("switch ") {
            block.ways.extend(labels(step).map(|l| (l, None)));
            in_switch = !step.starts_with(']') && !step.ends_with(']');
        } else if let Some(rest) = step.strip_prefix("br i1 ") {
            let on = rest.split(',').next().unwrap_or("");
            block.ways.extend(labels(rest).zip([true, false]).map(|(l, is)| (l, Some((on, is)))));
        } else if step.starts_with("br ") {
            block.ways.extend(labels(step).map(|l| (l, None)));
        } else if let Some((name, of)) = step.split_once(" = ") {
            defs.insert(name, of);
            if let Some((_, query)) = state(of).filter(|(op, _)| NEED_A_HIT.contains(op)) {
                block.reads.push((query, step));
            }
        }
    }
    let queries: HashSet<&str> = blocks.values().flat_map(|b| b.reads.iter().map(|r| r.0)).collect();
    let mut open = Vec::new();
    for query in queries {
        // What is reached from the start without taking a way that only a hit takes.
        let (mut seen, mut next) = (HashSet::from([""]), vec![""]);
        while let Some(name) = next.pop() {
            let Some(block) = blocks.get(name) else { continue };
            open.extend(block.reads.iter().filter(|r| r.0 == query).map(|r| r.1));
            for (to, on) in &block.ways {
                let hit = on.is_some_and(|(value, is)| means_a_hit(&defs, value, is, query, 0));
                if !hit && seen.insert(to) {
                    next.push(to);
                }
            }
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::reads_without_a_hit;

    /// A program that asks for the status and goes on at `test` and `ways`.
    fn program(test: &str, ways: &str) -> String {
        format!(
            "; a comment: with a colon\n\ndefine void @main() {{\n  %1 = call i32 @dx.op.allocateRayQuery(i32 178, i32 2)\n  \
             %2 = call i32 @dx.op.rayQuery_StateScalar.i32(i32 184, i32 %1)\n{test}\n{ways}\n}}\n\ndeclare void @x()\n"
        )
    }

    const READ: &str = "  %8 = call i32 @dx.op.rayQuery_StateScalar.i32(i32 215, i32 %1)  ; RayQuery_StateScalar(rayQueryHandle)";

    #[test]
    fn a_read_behind_the_question_is_let_through() {
        for (test, first) in [
            ("  %3 = icmp eq i32 %2, 1", true),
            ("  %3 = icmp ne i32 %2, 0", true),
            ("  %3 = icmp eq i32 %2, 0", false),
            ("  %4 = icmp eq i32 %2, 1\n  %3 = and i1 %4, %9", true),
            ("  %4 = icmp eq i32 %2, 1\n  %3 = xor i1 %4, true", false),
        ] {
            let (a, b) = if first { (5, 6) } else { (6, 5) };
            let ways = format!("  br i1 %3, label %{a}, label %{b}\n\n; <label>:5     ; preds = %0\n{READ}\n  br label %6\n\n; <label>:6     ; preds = %5, %0\n  ret void");
            assert!(reads_without_a_hit(&program(test, &ways)).is_empty(), "{test}");
        }
    }

    #[test]
    fn a_read_a_miss_can_reach_is_found() {
        assert_eq!(reads_without_a_hit(&program(READ, "  ret void")).len(), 1);
        // On the way of no hit, behind another question, or reached both ways.
        for (test, ways) in [
            ("  %3 = icmp eq i32 %2, 0", "  br i1 %3, label %5, label %6"),
            ("  %3 = icmp eq i32 %9, 1", "  br i1 %3, label %5, label %6"),
            ("  %4 = icmp eq i32 %2, 1\n  %3 = or i1 %4, %9", "  br i1 %3, label %5, label %6"),
            ("", "  switch i32 %2, label %6 [\n    i32 1, label %5\n    i32 2, label %5\n  ]"),
        ] {
            let ways = format!("{ways}\n\n; <label>:5     ; preds = %0\n{READ}\n  br label %6\n\n; <label>:6     ; preds = %5, %0\n  ret void");
            assert_eq!(reads_without_a_hit(&program(test, &ways)).len(), 1, "{test}");
        }
    }
}
