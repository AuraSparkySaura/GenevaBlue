//! No code that runs with the title prints with `println!`, `print!`,
//! `eprintln!`, `eprint!` or `dbg!`: a failed write to a closed pipe panics,
//! and a panic on a title thread aborts the process (`larp_core::out`).
//! `larp_core::outln!` and its kin are used instead.
//!
//! Left alone, with the reason:
//! - `larp-shader`: its sources are the translated shaders' cache key, so a
//!   change there translates every program again. One `eprintln!` (a report
//!   of a ray-tracing program) is in it; it goes with the next change to the
//!   translator.
//! - `larp-core/src/out.rs`: the replacement itself.
//! - build scripts: `println!` is how they speak to cargo.
//! - test code: a test's panic is its failure.

use std::path::{Path, PathBuf};

const MACROS: [&str; 5] = ["println!(", "print!(", "eprintln!(", "eprint!(", "dbg!("];

/// Whether `line` calls one of the standard macros (not as part of a longer
/// name, such as `outln!` or `larp_core::errln!`).
fn prints(line: &str) -> bool {
    let code = line.split("//").next().unwrap_or_default();
    MACROS.iter().any(|m| {
        code.match_indices(m).any(|(at, _)| {
            !code[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    })
}

/// The lines of a source file before its unit tests (`#[cfg(test)]` at the
/// start of a line), numbered from 1.
fn shipped(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines().enumerate().map(|(i, l)| (i + 1, l)).take_while(|(_, l)| !l.starts_with("#[cfg(test)]"))
}

fn sources(dir: &Path, into: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, into);
        } else if path.extension().is_some_and(|e| e == "rs") {
            into.push(path);
        }
    }
}

#[test]
fn the_rule_reads_lines_as_meant() {
    assert!(prints(r#"    println!("x");"#));
    assert!(prints(r#"if a { eprint!("{b}") }"#));
    assert!(prints("dbg!(x);"));
    assert!(!prints(r#"larp_core::outln!("x");"#));
    assert!(!prints(r#"    crate::errln!("x");"#));
    assert!(!prints(r#"// println!("in a comment")"#));
    assert!(!prints(r#"let footprint!(x) = 1;"#), "part of a longer name");
    let text = "fn a() {}\n#[cfg(test)]\nmod tests { fn b() { println!(\"t\"); } }\n";
    assert_eq!(shipped(text).count(), 1);
}

#[test]
fn nothing_that_runs_with_the_title_prints_with_the_standard_macros() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for root in ["crates", "apps"] {
        let Ok(crates) = std::fs::read_dir(workspace.join(root)) else { continue };
        for member in crates.flatten() {
            if member.file_name() == "larp-shader" {
                continue;
            }
            sources(&member.path().join("src"), &mut files);
        }
    }
    assert!(files.len() > 100, "the sources were not found from {}", workspace.display());
    // Whole files of test code that their crate includes under `#[cfg(test)]`.
    let test_files = ["cardcost.rs", "texheap_cost.rs"];
    let mut found = Vec::new();
    for file in &files {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if file.ends_with("larp-core/src/out.rs") || test_files.contains(&name.as_ref()) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        for (number, line) in shipped(&text) {
            if prints(line) {
                found.push(format!("{}:{number}: {}", file.display(), line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "use larp_core::outln!, out!, errln! or err! here:\n{}", found.join("\n"));
}
