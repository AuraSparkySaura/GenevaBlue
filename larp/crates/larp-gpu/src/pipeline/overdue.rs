//! geneva: a pipeline creation the host's compiler does not finish.
//!
//! The card's compiler runs inside our process and a call into it cannot be
//! taken back. One compute program was seen never to come out of it: the
//! layer grew past 20 GB, the system ran out of memory, every other compile
//! fell to a twenty-fifth of its speed, and three hours later the log still
//! did not name the pipeline. Draws wait for every pipeline
//! (`make::wait_for`), so a creation that never ends is a run that never
//! starts.
//!
//! So every creation in [`super::blobs`]'s list of running calls is watched:
//!
//! - past [`FIRST_WORD_S`] it is named in the log, and again each time its
//!   age has doubled;
//! - past the limit (`compile_limit_s`, default [`LIMIT_S`]; `0`: no limit)
//!   it is written to the stuck list ([`LIST`], beside the compiled
//!   pipelines), the log says so, what was compiled is saved (given
//!   [`SAVE_WAIT`]), and the process ends with [`EXIT`]. The next start reads the list and leaves
//!   the pipeline out, as it does those of `skip_pipelines`: its draws are
//!   dropped and counted. Deleting its line (or the file) tries it again.
//!
//! Age is counted in the watcher's own ticks, each worth [`MOST_PER_TICK_MS`]
//! at most: a laptop that slept, or a process held in a debugger, does not
//! age a creation.
//!
//! The default limit: in six past runs of 19,000 to 30,000 creations each,
//! the longest gap between two creations of one worker (which holds its idle
//! time too) was 226 s.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How often the running creations are looked at.
const TICK: Duration = Duration::from_secs(5);
/// The most one tick ages a creation (see the module's text).
const MOST_PER_TICK_MS: u64 = 10_000;
/// The age at which a creation is first named in the log.
const FIRST_WORD_S: u64 = 60;
/// The default limit.
const LIMIT_S: u64 = 900;
/// The process's exit code when a creation passed the limit.
pub(crate) const EXIT: u32 = 40;
/// How long the end waits for the compiled pipelines to be saved.
const SAVE_WAIT: Duration = Duration::from_secs(30);
/// The stuck list's file, in the pipelines' cache folder.
const LIST: &str = "stuck-pipelines.txt";

/// What a tick does about one creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Quiet,
    /// Name it in the log.
    Say,
    /// List it and end the run.
    End,
}

/// The limit in seconds a setting asks for: none set is the default, `0` is
/// no limit.
fn limit_of(setting: Option<u64>) -> Option<u64> {
    match setting {
        None => Some(LIMIT_S),
        Some(0) => None,
        Some(s) => Some(s),
    }
}

/// The step for a creation `age` seconds old, last named at `said` seconds
/// (0: not yet).
fn step(age: u64, said: u64, limit: Option<u64>) -> Step {
    if limit.is_some_and(|limit| age >= limit) {
        return Step::End;
    }
    let next = if said == 0 { FIRST_WORD_S } else { said.saturating_mul(2) };
    if age >= next { Step::Say } else { Step::Quiet }
}

/// A running creation: its thread and when it began (`blobs::CALLS`' key).
type Id = (u32, u64);

/// The watched creations: each one's age in milliseconds and the age in
/// seconds at which it was last named.
#[derive(Default)]
struct Ages(HashMap<Id, (u64, u64)>);

impl Ages {
    /// One tick, `passed_ms` after the one before: forgets the creations
    /// that ended, ages those still `running` (a new one starts at 0), and
    /// gives the age in seconds and the step of each that is not quiet.
    fn tick(&mut self, running: &[Id], passed_ms: u64, limit: Option<u64>) -> Vec<(Id, u64, Step)> {
        let passed_ms = passed_ms.min(MOST_PER_TICK_MS);
        self.0.retain(|id, _| running.contains(id));
        let mut steps = Vec::new();
        for id in running {
            let Some((age_ms, said)) = self.0.get_mut(id) else {
                self.0.insert(*id, (0, 0));
                continue;
            };
            *age_ms = age_ms.saturating_add(passed_ms);
            let age = *age_ms / 1000;
            let step = step(age, *said, limit);
            if step == Step::Say {
                *said = age;
            }
            if step != Step::Quiet {
                steps.push((*id, age, step));
            }
        }
        steps
    }
}

/// The pipelines a stuck list names: the first word of each line; empty
/// lines and those that begin with `#` name none.
fn names(text: &str) -> HashSet<String> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect()
}

/// The stuck list's line for a creation: `named` is the pipeline's name on
/// disk and its shaders, as `blobs::CALLS` holds them.
fn entry(named: &str, what: &str, seconds: u64) -> String {
    let named: String = named.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    format!("{} # {what} not finished after {seconds} s", named.trim())
}

/// The stuck list's file, where pipelines are kept on disk.
fn path() -> Option<PathBuf> {
    super::blobs::dir().map(|dir| dir.join(LIST))
}

/// The pipelines on the stuck list: left out by this run.
pub(crate) fn listed() -> HashSet<String> {
    let Some(path) = path() else { return HashSet::new() };
    let Ok(text) = std::fs::read_to_string(&path) else { return HashSet::new() };
    let set = names(&text);
    if !set.is_empty() {
        let mut said: Vec<&str> = set.iter().map(String::as_str).collect();
        said.sort_unstable();
        tracing::warn!(
            count = set.len(),
            file = %path.display(),
            pipelines = ?said,
            "pipelines left out: an earlier run's creation of them did not come back from the host's compiler (compile_limit_s); their draws are dropped and counted. Deleting a line of the file tries that one again"
        );
    }
    set
}

/// Appends `line` to the stuck list and has it on disk before returning.
fn list(line: &str) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let path = path().ok_or_else(|| std::io::Error::other("pipelines are not kept on disk (no cache folder)"))?;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(file, "{line}")?;
    file.sync_all()?;
    Ok(path)
}

/// Starts the watcher, once: called as a creation begins.
pub(crate) fn watch() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let limit = limit_of(larp_core::config::active().compile_limit_s);
        if let Err(error) = std::thread::Builder::new().name("larp-overdue".into()).spawn(move || run(limit)) {
            tracing::warn!(%error, "pipelines: the watcher of creations that do not end could not start; none is named or limited in this run");
        }
    });
}

fn run(limit: Option<u64>) {
    let mut ages = Ages::default();
    let mut last = Instant::now();
    loop {
        std::thread::sleep(TICK);
        let passed_ms = last.elapsed().as_millis() as u64;
        last = Instant::now();
        let calls = super::blobs::running();
        let ids: Vec<Id> = calls.iter().map(|c| (c.0, c.3)).collect();
        for (id, age, step) in ages.tick(&ids, passed_ms, limit) {
            let Some((thread, what, named, _)) = calls.iter().find(|c| (c.0, c.3) == id) else { continue };
            let (free_memory_mb, free_commit_mb) = super::memguard::free_mb().unwrap_or((0, 0));
            if step == Step::End {
                end(what, named, age, free_memory_mb, free_commit_mb);
            }
            tracing::warn!(
                what,
                pipeline = %named,
                seconds = age,
                thread,
                limit_s = limit.unwrap_or(0),
                free_memory_mb,
                free_commit_mb,
                running = calls.len(),
                "pipelines: a creation has not come back from the host's compiler yet (compile_limit_s: the limit in seconds, 0 none)"
            );
        }
    }
}

/// A creation passed the limit: lists it, says so, keeps what was compiled
/// and ends the process. The stuck thread is inside the driver, so the
/// process is ended as the lifecycle ends it, without unloading libraries.
fn end(what: &str, named: &str, seconds: u64, free_memory_mb: u64, free_commit_mb: u64) -> ! {
    let listed = match list(&entry(named, what, seconds)) {
        Ok(path) => format!("listed in {}: the next start leaves it out and drops its draws", path.display()),
        Err(error) => format!("NOT listed ({error}): the next start will meet it again"),
    };
    let text = format!(
        "pipelines: the {what} of {named} did not come back from the host's compiler in {seconds} s (compile_limit_s); {listed}. Free memory {free_memory_mb} MB, commit left {free_commit_mb} MB. The run ends here (exit {EXIT})"
    );
    if tracing::enabled!(tracing::Level::ERROR) {
        tracing::error!("{text}");
    } else {
        larp_core::errln!("{text}");
    }
    // What was compiled so far is kept for the next start, but an end that waits on a lock the
    // stuck creation holds would be no end: the save gets half a minute.
    let (done, saved) = std::sync::mpsc::channel();
    let saver = std::thread::Builder::new().name("larp-overdue-save".into()).spawn(move || {
        super::save_pipeline_cache();
        let _ = done.send(());
    });
    if saver.is_err() || saved.recv_timeout(SAVE_WAIT).is_err() {
        larp_core::errln!("pipelines: what was compiled in this run was not all saved before the end");
    }
    // SAFETY: ends this process; nothing of ours runs after it.
    unsafe {
        let _ = windows::Win32::System::Threading::TerminateProcess(windows::Win32::System::Threading::GetCurrentProcess(), EXIT);
    }
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::{Ages, FIRST_WORD_S, LIMIT_S, Step, entry, limit_of, names, step};

    #[test]
    fn the_limit_is_the_default_unless_set_and_zero_is_none() {
        assert_eq!(limit_of(None), Some(LIMIT_S));
        assert_eq!(limit_of(Some(0)), None);
        assert_eq!(limit_of(Some(120)), Some(120));
    }

    #[test]
    fn a_creation_is_named_at_a_minute_and_each_time_its_age_doubles() {
        let limit = Some(900);
        assert_eq!(step(FIRST_WORD_S - 1, 0, limit), Step::Quiet);
        assert_eq!(step(FIRST_WORD_S, 0, limit), Step::Say);
        assert_eq!(step(119, 60, limit), Step::Quiet);
        assert_eq!(step(120, 60, limit), Step::Say);
        assert_eq!(step(480, 240, limit), Step::Say);
        assert_eq!(step(899, 480, limit), Step::Quiet);
    }

    #[test]
    fn past_the_limit_the_run_ends_and_without_one_it_never_does() {
        assert_eq!(step(900, 480, Some(900)), Step::End);
        assert_eq!(step(30, 0, Some(30)), Step::End, "a limit under a minute ends without a word before");
        assert_eq!(step(1_000_000, 600_000, None), Step::Quiet, "no limit: never an end");
        assert_eq!(step(100_000, 0, None), Step::Say);
    }

    #[test]
    fn ages_count_ticks_and_forget_what_ended() {
        let mut ages = Ages::default();
        let (a, b) = ((1, 10), (2, 20));
        assert!(ages.tick(&[a], 5_000, Some(900)).is_empty(), "first seen: age 0");
        for _ in 0..11 {
            assert!(ages.tick(&[a, b], 5_000, Some(900)).is_empty());
        }
        // a is 60 s old now, b 55 s.
        assert_eq!(ages.tick(&[a, b], 5_000, Some(900)), vec![(a, 60, Step::Say)]);
        assert_eq!(ages.tick(&[a, b], 5_000, Some(900)), vec![(b, 60, Step::Say)]);
        // b ended; a goes on and is not named again before 120 s.
        assert!(ages.tick(&[a], 5_000, Some(900)).is_empty());
        assert_eq!(ages.0.len(), 1);
        // The same thread and time again after an end is a new creation.
        assert!(ages.tick(&[], 5_000, Some(900)).is_empty());
        assert!(ages.tick(&[a], 5_000, Some(900)).is_empty());
        assert_eq!(ages.0[&a], (0, 0));
    }

    #[test]
    fn a_long_gap_between_ticks_ages_a_creation_by_ten_seconds_at_most() {
        let mut ages = Ages::default();
        let a = (1, 10);
        ages.tick(&[a], 5_000, Some(900));
        // The laptop slept for eight hours.
        assert!(ages.tick(&[a], 8 * 3_600_000, Some(900)).is_empty());
        assert_eq!(ages.0[&a].0, 10_000);
    }

    #[test]
    fn a_creation_reaches_its_limit_in_ticks() {
        let mut ages = Ages::default();
        let a = (7, 70);
        ages.tick(&[a], 5_000, Some(20));
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.extend(ages.tick(&[a], 5_000, Some(20)));
        }
        assert_eq!(seen, vec![(a, 20, Step::End)]);
    }

    #[test]
    fn the_stuck_list_is_read_by_first_words() {
        let text = "# stuck pipelines\r\n\r\n0123abcd compute cs deadbeef # make not finished after 900 s\n  ffff0000\n# 9999 not this\n";
        let set = names(text);
        assert_eq!(set.len(), 2);
        assert!(set.contains("0123abcd") && set.contains("ffff0000"));
        assert!(names("").is_empty());
    }

    #[test]
    fn an_entry_is_one_line_that_reads_back_as_its_name() {
        let line = entry("0123abcd compute\r\ncs deadbeef ", "make", 900);
        assert!(!line.contains('\n') && !line.contains('\r'));
        assert!(line.ends_with("# make not finished after 900 s"));
        assert_eq!(names(&line).into_iter().collect::<Vec<_>>(), ["0123abcd"]);
    }
}
