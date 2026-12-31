use super::{Arc, OnceLock, Shader, This, pipeline};
#[cfg(feature = "diagnostics")]
use super::{HashMap, Mutex, make};

/// Draws and dispatches dropped since the last [`take_drops`], by reason
/// (diagnostics).
#[cfg(feature = "diagnostics")]
static DROPS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);

/// Shader hashes as printed in the pipeline diagnostics.
///
/// geneva: read from `skip_shaders`, a comma list of 16-digit shader
/// hashes. It was `skip_pipelines`, the variable the skip file reads
/// too (`blobs::skipped`, a path): with a path in it this reader warned and
/// did nothing, and with hashes in it the file reader found no file.
fn parse_skip_hashes(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|hash| !hash.is_empty())
        .filter_map(|hash| {
            if hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                Some(hash.to_ascii_lowercase())
            } else {
                tracing::warn!(
                    hash,
                    "skip_shaders: expects 16-digit shader hashes, this one is ignored"
                );
                None
            }
        })
        .collect()
}

pub(super) fn skipped_shader(shaders: &[Arc<Shader>]) -> Option<&str> {
    static HASHES: OnceLock<std::collections::HashSet<String>> = OnceLock::new();
    let hashes = HASHES.get_or_init(|| {
        let value = larp_core::config::active().skip_shaders.as_deref().unwrap_or_default();
        let mut hashes: std::collections::HashSet<String> = parse_skip_hashes(&value).into_iter().collect();
        if !hashes.is_empty() {
            tracing::warn!(
                ?hashes,
                "pipelines with these shaders are not queued, and their draws and dispatches are dropped (skip_shaders; a draw path that asks for its pipeline first can still have a graphics one made)"
            );
        }
        // geneva (12 Dec 2026): and those of a file. (A set: a list of 1,300 was looked through at every
        // draw and dispatch.)
        hashes.extend(crate::trial::SKIPPED.iter().map(|h| format!("{h:016x}")));
        hashes
    });
    if hashes.is_empty() {
        return None;
    }
    shaders
        .iter()
        .find(|shader| hashes.contains(&shader.hash))
        .map(|shader| shader.hash.as_str())
}

pub(crate) fn is_skipped(this: This) -> bool {
    !this.is_null() && {
        let shaders = &pipeline(this).shaders;
        skipped_shader(shaders).is_some()
            || crate::trial::out(shaders.iter().filter_map(|s| u64::from_str_radix(&s.hash, 16).ok()))
    }
}

/// Counts a draw or dispatch of `this` intentionally skipped or dropped
/// for want of a host pipeline (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn note_drop(this: This) {
    let why = if this.is_null() {
        Some("no pipeline set".to_owned())
    } else {
        let p = pipeline(this);
        skipped_shader(&p.shaders)
            .map(|hash| format!("skipped shader {hash}"))
            .or_else(|| {
                let why = make::missing(&p.host);
                if why.as_deref() == Some("being made") {
                    make::note_dropped(&p.host);
                }
                why
            })
    };
    if let Some(why) = why {
        note_why_of(this, why);
    }
}

/// Counts a draw or dispatch dropped for `why` (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn note_why(why: String) {
    note_why_of(std::ptr::null_mut(), why);
}

/// [`note_why`] for a draw or dispatch of `this`: its listing line names
/// the pipeline's programs (and whether they are the structure builder's).
#[cfg(feature = "diagnostics")]
pub(crate) fn note_why_of(this: This, why: String) {
    crate::capture::op(0, || {
        let mut line = format!("DROPPED {why}");
        if !this.is_null() {
            let p = pipeline(this);
            for shader in &p.shaders {
                line.push_str(" | ");
                line.push_str(&shader.hash);
                if p.builder {
                    line.push_str(" (the structure builder's)");
                }
            }
        }
        line
    });
    let mut drops = DROPS.lock().unwrap_or_else(|e| e.into_inner());
    *drops.get_or_insert_with(HashMap::new).entry(why).or_default() += 1;
}

/// The drops counted since the last call, most first (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn take_drops() -> Vec<(String, u64)> {
    let drops = DROPS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let mut drops: Vec<(String, u64)> = drops.into_iter().flatten().collect();
    // Frame reports only show the first 40 reasons. Keep ties ordered so
    // a HashMap iteration order change cannot change which reasons appear.
    drops.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    drops
}

/// Why draws and dispatches of the title's do not reach the card, counted in every build: nothing is
/// dropped without a count and a reason. Indirect executions ([`note_indirect_drop`], the host line's
/// "N indirect executions") and direct ones ([`note_direct_drop`], its "N without a host pipeline") are
/// counted by reason and by program; [`take_drops_line`] reports them per frame.
///
/// The reasons, by index.
pub(crate) const DROP_WHY: [&str; 12] = [
    "signature, arguments or count not resolved",
    "skipped shader",
    "structure builder",
    "pipeline being made",
    "a shader does not translate",
    "host refused the pipeline",
    "pipeline kind mismatch",
    "arguments outside title buffers",
    "count outside title buffers",
    "no host signature",
    "not bounded",
    "prepare or bind failed",
];
/// The index of "no host pipeline": [`note_indirect_drop`] and [`note_direct_drop`] split it into a
/// pipeline being made, a shader that does not translate, and a pipeline the host refused.
pub(crate) const DROP_NO_HOST: usize = 3;
const DROP_KINDS: [&str; 2] = ["indirect", "direct"];
/// The programs a report names for each kind.
const DROP_NAMED: usize = 12;
/// Every program dropped since the start is listed with each report of this number.
const DROP_ALL_EVERY: u64 = 60;

/// (kind, reason, the pipeline's programs) and how often.
type Drops = std::collections::HashMap<(usize, usize, String), u64>;

/// The drops since the last report and since the start.
#[derive(Default)]
struct DropCounts {
    now: Drops,
    all: Drops,
    all_frames: f64,
    reports: u64,
}

impl DropCounts {
    fn note(&mut self, kind: usize, reason: usize, name: String) {
        *self.now.entry((kind, reason.min(DROP_WHY.len() - 1), name)).or_insert(0) += 1;
    }

    /// The line for the drops since the last call, per frame over `frames`; `None` when there were none.
    fn line(&mut self, frames: f64) -> Option<String> {
        use std::fmt::Write;
        if self.now.is_empty() {
            return None;
        }
        let frames = frames.max(1.0);
        self.all_frames += frames;
        self.reports += 1;
        let mut line = String::new();
        for (kind, kind_name) in DROP_KINDS.iter().enumerate() {
            let mut reasons = [0u64; DROP_WHY.len()];
            let mut by: Vec<(&(usize, usize, String), &u64)> = self.now.iter().filter(|(k, _)| k.0 == kind).collect();
            for ((_, reason, _), n) in &by {
                reasons[*reason] += **n;
            }
            // (most first, then by name: the same line from the same counts)
            by.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            let _ = write!(line, "{kind_name} executions dropped per frame, by reason:");
            for (i, &c) in reasons.iter().enumerate().filter(|(_, c)| **c > 0) {
                let _ = write!(line, " {}={:.1};", DROP_WHY[i], c as f64 / frames);
            }
            let _ = write!(line, " programs dropped most ({} in all):", by.len());
            for ((_, reason, name), c) in by.iter().take(DROP_NAMED) {
                let _ = write!(line, " [{:.1} a frame, {}: {}]", **c as f64 / frames, DROP_WHY[*reason], name);
            }
            line.push_str(" | ");
        }
        for (k, c) in self.now.drain() {
            *self.all.entry(k).or_insert(0) += c;
        }
        if self.reports % DROP_ALL_EVERY == 0 {
            let mut by: Vec<(&(usize, usize, String), &u64)> = self.all.iter().collect();
            by.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
            let _ = write!(line, "ALL DROPS SINCE THE START ({:.0} frames, per frame):", self.all_frames);
            for ((kind, reason, name), c) in by {
                let _ = write!(line, " [{} {:.2}, {}: {}]", DROP_KINDS[*kind], *c as f64 / self.all_frames, DROP_WHY[*reason], name);
            }
        }
        Some(line)
    }
}

static DROPS_COUNTED: std::sync::Mutex<Option<DropCounts>> = std::sync::Mutex::new(None);

/// The reason for a drop of `this`: `reason`, with "no host pipeline" told apart by what is missing.
fn drop_reason(reason: usize, this: This) -> usize {
    if reason != DROP_NO_HOST || this.is_null() {
        return reason;
    }
    match super::make::missing(&pipeline(this).host).as_deref() {
        Some("being made") => 3,
        Some(s) if s.starts_with("refused") => 5,
        Some(_) => 4,
        // It has a host pipeline after all (made meanwhile): what failed was its use.
        None => 11,
    }
}

fn note_dropped(kind: usize, reason: usize, this: This) {
    let reason = drop_reason(reason, this);
    let name = if this.is_null() {
        "no pipeline set".to_owned()
    } else {
        pipeline(this).shaders.iter().map(|s| format!("{} {}", s.stage, s.hash)).collect::<Vec<_>>().join(" + ")
    };
    DROPS_COUNTED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).note(kind, reason, name);
}

/// Counts one dropped indirect execution of the title's pipeline `this` (null: none known), for the
/// reason of index `reason` ([`DROP_WHY`]).
pub(crate) fn note_indirect_drop(reason: usize, this: This) {
    note_dropped(0, reason, this);
}

/// Counts one dropped direct draw, mesh dispatch or dispatch of `this`; its reason is found here.
pub(crate) fn note_direct_drop(this: This) {
    let reason = if is_skipped(this) {
        1
    } else if super::is_builder(this) {
        2
    } else if super::host_pipeline(this).is_none() {
        DROP_NO_HOST
    } else {
        11
    };
    note_dropped(1, reason, this);
}

/// The drops since the last call, per frame over `frames`: per kind the reasons and the programs
/// dropped most, and at every sixtieth report every program dropped since the start. `None` when
/// nothing was dropped.
pub(crate) fn take_drops_line(frames: f64) -> Option<String> {
    DROPS_COUNTED.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.line(frames)
}

#[cfg(test)]
mod drop_tests {
    use super::*;

    #[test]
    fn nothing_dropped_says_nothing() {
        assert_eq!(DropCounts::default().line(10.0), None);
    }

    #[test]
    fn drops_are_given_per_frame_by_kind_reason_and_program() {
        let mut c = DropCounts::default();
        for _ in 0..20 {
            c.note(0, 1, "compute aaaa".to_owned());
        }
        for _ in 0..10 {
            c.note(0, 7, "compute bbbb".to_owned());
        }
        c.note(1, 4, "mesh cccc + pixel dddd".to_owned());
        let line = c.line(10.0).unwrap();
        assert!(line.starts_with("indirect executions dropped per frame, by reason: skipped shader=2.0; arguments outside title buffers=1.0;"), "{line}");
        assert!(line.contains("programs dropped most (2 in all): [2.0 a frame, skipped shader: compute aaaa] [1.0 a frame, arguments outside title buffers: compute bbbb]"), "{line}");
        assert!(line.contains("| direct executions dropped per frame, by reason: a shader does not translate=0.1; programs dropped most (1 in all): [0.1 a frame, a shader does not translate: mesh cccc + pixel dddd]"), "{line}");
        // Reported once: the next report starts from nothing.
        assert_eq!(c.line(10.0), None);
    }

    #[test]
    fn a_reason_out_of_range_is_counted_as_the_last() {
        let mut c = DropCounts::default();
        c.note(0, 99, "x".to_owned());
        assert!(c.line(1.0).unwrap().contains("prepare or bind failed=1.0;"));
    }

    #[test]
    fn every_sixtieth_report_lists_all_since_the_start() {
        let mut c = DropCounts::default();
        for i in 1..=DROP_ALL_EVERY {
            c.note(1, 1, "mesh eeee".to_owned());
            let line = c.line(2.0).unwrap();
            assert_eq!(line.contains("ALL DROPS SINCE THE START"), i == DROP_ALL_EVERY, "report {i}");
            if i == DROP_ALL_EVERY {
                assert!(line.contains("ALL DROPS SINCE THE START (120 frames, per frame): [direct 0.50, skipped shader: mesh eeee]"), "{line}");
            }
        }
    }

    #[test]
    fn no_frames_counts_as_one() {
        let mut c = DropCounts::default();
        c.note(0, 0, "x".to_owned());
        assert!(c.line(0.0).unwrap().contains("signature, arguments or count not resolved=1.0;"));
    }

    #[test]
    fn a_reason_stands_unless_it_is_a_missing_host_pipeline_of_a_known_pipeline() {
        assert_eq!(drop_reason(7, std::ptr::null()), 7);
        assert_eq!(drop_reason(DROP_NO_HOST, std::ptr::null()), DROP_NO_HOST);
    }
}
