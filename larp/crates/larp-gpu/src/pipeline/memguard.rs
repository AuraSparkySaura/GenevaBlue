//! geneva: the compile memory guard. A driver compile of a pipeline waits
//! while the PC is short of memory. Off unless `compile_guard=1`.
//!
//! From Darner (`darner-gpu`: `memguard.rs`, `compilemem.rs`, and the commit
//! count of `residency.rs`; GPL-3.0-or-later), cut down. Darner's reason: the
//! card's shader compiler runs inside our process and takes gigabytes for a
//! big program; where it finds no memory it ends the process, and an
//! allocation that fails inside a driver library cannot be caught. So a
//! compile should not *start* unless the memory is there.
//!
//! The rule ([`decide`], [`admit`]), Darner's: before a compile, take what
//! the compiles already running are expected to take ([`EXPECTED_MB`] each,
//! `compile_cost_mb`) off what the system says is free, and look at
//! two floors:
//!
//! - commit that must remain (`compile_commit_floor_mb`, default 4096;
//!   `0` turns the check off): the hard limit, past which allocations fail
//!   for the whole process. The commit left counts what a system-managed or
//!   growable pagefile may still grow by, as Darner's does
//!   (`commit_growth=0` for the limit of the moment alone): counted
//!   from the limit of the moment alone, Darner's guard stayed at its floor
//!   through a whole world load and put off 1,325 to 1,354 compiles a run.
//!   A pagefile that Windows manages is the usual case;
//! - free physical memory (`compile_memory_floor_mb`, default 1024;
//!   `0` off): soft. Under it compiles go one at a time; none waits for that
//!   alone when none is running.
//!
//! What differs from Darner, and why:
//!
//! - **A compile waits; it is never put off.** Darner turns a compile down
//!   after its wait and its pipeline maker makes it again a second later.
//!   larp's maker has no such path: a pipeline that is not made is kept as
//!   "cannot be made", and a title thread waiting for a worker's pipeline
//!   waits until it is made (`make::wait_for`), so a put-off pipeline put
//!   back as not queued would hold that thread for ever. Here a compile
//!   waits, re-checking every 200 ms and whenever a compile ends, up to
//!   [`WAIT_WORKER`] on a pipeline worker and [`WAIT_OTHER`] on any other
//!   thread (one the title may be waiting on, with its watchdog), and then
//!   goes ahead and says so: the same risk as with no guard, said in the
//!   log.
//! - **The expected cost is fixed**, Darner's first guess (1 GiB), not
//!   learned from the process's private bytes.
//!
//! shortcut: the figures are the system's, read when asked, with no
//! reservation beyond the running count; two threads may look together.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// The floors' defaults (Darner's).
const PHYSICAL_FLOOR_MB: u64 = 1024;
const COMMIT_FLOOR_MB: u64 = 4096;
/// What one compile is expected to take (Darner's first guess).
const EXPECTED_MB: u64 = 1024;
/// How long a compile waits for room before it goes ahead anyway: on a
/// pipeline worker, and on any other thread.
const WAIT_WORKER: Duration = Duration::from_secs(20);
const WAIT_OTHER: Duration = Duration::from_secs(1);

/// What the system says is free.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Figures {
    /// Physical memory available now.
    free_physical: u64,
    /// Commit that can still be promised: the commit limit less the commit,
    /// plus what the pagefiles may still grow by.
    free_commit: u64,
}

/// What must remain free after a compile starts (0: not checked).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Floors {
    physical: u64,
    commit: u64,
}

/// The answer for one compile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Allow,
    /// Free physical memory would fall under its (soft) floor.
    Throttle,
    /// The commit left would fall under its floor.
    Commit,
}

/// The floors the switches name; a value that is not a number is the default.
#[cfg(test)]
fn floors_of(physical_mb: Option<&str>, commit_mb: Option<&str>) -> Floors {
    let mb = |v: Option<&str>| v.and_then(|v| v.trim().parse::<u64>().ok());
    floors_in_bytes(mb(physical_mb), mb(commit_mb))
}

fn floors_in_bytes(physical: Option<u64>, commit: Option<u64>) -> Floors {
    Floors {
        physical: physical.unwrap_or(PHYSICAL_FLOOR_MB).saturating_mul(MB),
        commit: commit.unwrap_or(COMMIT_FLOOR_MB).saturating_mul(MB),
    }
}

/// Whether `size` more bytes may be taken. Unknown figures (the call failed)
/// let it through: nothing is known to be wrong.
fn decide(size: u64, figures: Option<Figures>, floors: Floors) -> Verdict {
    let Some(f) = figures else {
        return Verdict::Allow;
    };
    if floors.commit > 0 && f.free_commit.saturating_sub(size) < floors.commit {
        return Verdict::Commit;
    }
    if floors.physical > 0 && f.free_physical.saturating_sub(size) < floors.physical {
        return Verdict::Throttle;
    }
    Verdict::Allow
}

/// Whether one more compile may start while `running` run, each expected to
/// take `expected` bytes the free figures may not show yet. Short of free
/// physical memory alone, one compile always may: with none running, the
/// soft floor holds nothing back.
fn admit(figures: Option<Figures>, floors: Floors, running: u64, expected: u64) -> Verdict {
    match decide(running.saturating_mul(expected), figures, floors) {
        Verdict::Throttle if running == 0 => Verdict::Allow,
        verdict => verdict,
    }
}

/// Whether the guard is on (`compile_guard=1`), said once.
fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::config::active().compile_guard.unwrap_or(false);
        if on {
            let f = floors();
            tracing::info!(
                commit_floor_mb = f.commit >> 20,
                memory_floor_mb = f.physical >> 20,
                expected_mb = expected() >> 20,
                worker_wait_s = WAIT_WORKER.as_secs(),
                "compile memory guard: on (compile_guard); a driver compile waits while the commit left, less what the compiles running are expected to take, is under the first floor, and goes one at a time under the second"
            );
        }
        on
    })
}

/// The floors of this run.
fn floors() -> Floors {
    static FLOORS: OnceLock<Floors> = OnceLock::new();
    *FLOORS.get_or_init(|| {
        let p = larp_core::config::active();
        floors_in_bytes(p.compile_memory_floor_mb, p.compile_commit_floor_mb)
    })
}

/// What one compile is expected to take (`compile_cost_mb`).
fn expected() -> u64 {
    static EXPECTED: OnceLock<u64> = OnceLock::new();
    *EXPECTED.get_or_init(|| {
        larp_core::config::active().compile_cost_mb.unwrap_or(EXPECTED_MB).saturating_mul(MB)
    })
}

/// The system's figures now.
fn figures_now() -> Option<Figures> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: the API fills a structure whose size it is told.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure of ours.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    let growth = commit_growth(m.ullTotalPageFile, m.ullTotalPhys);
    // (What the cushion holds is the next memory's: `crate::cushion`.)
    let held = crate::cushion::held();
    Some(Figures { free_physical: m.ullAvailPhys + held, free_commit: m.ullAvailPageFile.saturating_add(growth) + held })
}

/// Free physical memory and the commit left, in MB, for reports.
pub(crate) fn free_mb() -> Option<(u64, u64)> {
    figures_now().map(|f| (f.free_physical >> 20, f.free_commit >> 20))
}

/// How much more the commit limit can grow (Darner's `commit_growth`):
/// Windows grows a system-managed pagefile when commit reaches the limit,
/// up to three times the RAM (at least 4 GB) and an eighth of its volume,
/// and a custom one up to its maximum; held to the volume's free space less
/// 8 GB. Read from the registry's `PagingFiles` once; the free space every
/// 5 s. `commit_growth=0`: none counted.
pub(crate) fn commit_growth(commit_limit: u64, ram: u64) -> u64 {
    static OFF: OnceLock<bool> = OnceLock::new();
    if *OFF.get_or_init(|| larp_core::config::active().commit_growth == Some(false)) {
        return 0;
    }
    static FILES: OnceLock<Vec<Pagefile>> = OnceLock::new();
    let files = FILES.get_or_init(|| {
        let files = pagefiles();
        let said: Vec<String> = files
            .iter()
            .map(|f| match f.max_mb {
                Some(mb) => format!("{} up to {mb} MB", f.root),
                None => format!("{} system-managed", f.root),
            })
            .collect();
        tracing::info!(pagefiles = ?said, commit_limit_mb = commit_limit >> 20, "compile memory guard: commit can grow past the limit of the moment (commit_growth=0: not counted)");
        files
    });
    if files.is_empty() {
        return 0;
    }
    static LAST: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, growth)) = *last
        && at.elapsed() < Duration::from_secs(5)
    {
        return growth;
    }
    // The pagefiles' size now: the commit limit less the RAM (near enough).
    let size_now = commit_limit.saturating_sub(ram);
    let (mut most, mut room) = (0u64, 0u64);
    let mut roots: Vec<&str> = Vec::new();
    for file in files {
        let Some((total, free)) = volume_space(&file.root) else { continue };
        most += match file.max_mb {
            Some(mb) => mb.saturating_mul(MB),
            None => (3 * ram).max(4 * GB).min(total / 8),
        };
        if !roots.contains(&file.root.as_str()) {
            roots.push(&file.root);
            room += free.saturating_sub(8 * GB);
        }
    }
    let growth = most.saturating_sub(size_now).min(room);
    *last = Some((Instant::now(), growth));
    growth
}

/// A pagefile of the system's: its volume (`C:\`) and its largest size in MB
/// (`None`: system-managed).
struct Pagefile {
    root: String,
    max_mb: Option<u64>,
}

/// The system's pagefiles, from the registry (empty if it cannot be read).
fn pagefiles() -> Vec<Pagefile> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management");
    let value = wide("PagingFiles");
    let mut bytes = 0u32;
    // SAFETY: a size query, then the read into a buffer of that size.
    let sized = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_MULTI_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut bytes)
    };
    if sized != 0 || bytes == 0 {
        return Vec::new();
    }
    let mut buffer = vec![0u16; (bytes as usize).div_ceil(2)];
    // SAFETY: as above; the buffer holds `bytes` bytes.
    let read = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_MULTI_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut bytes)
    };
    if read != 0 {
        return Vec::new();
    }
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let len = (bytes as usize / 2).min(buffer.len());
    String::from_utf16_lossy(&buffer[..len]).split('\0').filter_map(|entry| parse_pagefile(entry, &system_drive)).collect()
}

/// One `PagingFiles` entry: `<path> [<initial MB> <max MB>]`. No sizes, or a
/// maximum of 0: system-managed; `?:\pagefile.sys`: managed automatically,
/// on the system drive.
fn parse_pagefile(entry: &str, system_drive: &str) -> Option<Pagefile> {
    let mut parts = entry.split_whitespace();
    let path = parts.next()?;
    let drive = path.get(..2).filter(|d| d.ends_with(':'))?;
    let drive = if drive.starts_with('?') { system_drive.get(..2)? } else { drive };
    let sizes: Vec<u64> = parts.filter_map(|p| p.parse().ok()).collect();
    let max_mb = match sizes.as_slice() {
        [_, max] if *max > 0 => Some(*max),
        _ => None,
    };
    Some(Pagefile { root: format!(r"{}\", drive.to_ascii_uppercase()), max_mb })
}

/// A volume's size and its free space, in bytes.
fn volume_space(root: &str) -> Option<(u64, u64)> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
    let (mut free, mut total, mut total_free) = (0u64, 0u64, 0u64);
    // SAFETY: a path and three out-values of ours.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) } != 0;
    ok.then_some((total, free))
}

/// Compiles running under the guard, and its wake-up when one ends.
static RUNNING: Mutex<u64> = Mutex::new(0);
static ENDED: Condvar = Condvar::new();
/// Compiles that waited, and those let go after the whole wait.
static WAITED: AtomicU64 = AtomicU64::new(0);
static WENT_AHEAD: AtomicU64 = AtomicU64::new(0);

/// A compile that may run; dropping it (the compile is over, made or not)
/// lets a waiting one look again.
pub(crate) struct Permit {
    counted: bool,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.counted {
            let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
            *running = running.saturating_sub(1);
            ENDED.notify_all();
        }
    }
}

/// Before the driver compiles the pipeline named `name`: waits while the PC
/// is short of memory (the guard on), then lets it go. Hold the permit for
/// the compile's length.
pub(crate) fn begin(name: &str) -> Permit {
    if !on() {
        return Permit { counted: false };
    }
    let (floors, expected) = (floors(), expected());
    let worker = std::thread::current().name().is_some_and(|n| n.starts_with("larp-pipelines-"));
    let patience = if worker { WAIT_WORKER } else { WAIT_OTHER };
    let began = Instant::now();
    let mut waited = false;
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let figures = figures_now();
        let verdict = admit(figures, floors, *running, expected);
        let out_of_patience = began.elapsed() >= patience;
        if verdict == Verdict::Allow || out_of_patience {
            *running += 1;
            if verdict != Verdict::Allow {
                let n = WENT_AHEAD.fetch_add(1, Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    tracing::warn!(
                        pipeline = name,
                        so_far = n,
                        waited_ms = began.elapsed().as_millis() as u64,
                        free_physical_mb = figures.map_or(0, |f| f.free_physical >> 20),
                        free_commit_mb = figures.map_or(0, |f| f.free_commit >> 20),
                        why = ?verdict,
                        "compile memory guard: a compile goes ahead after its whole wait, short of memory"
                    );
                }
            }
            return Permit { counted: true };
        }
        if !waited {
            waited = true;
            let n = WAITED.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_power_of_two() {
                tracing::info!(
                    pipeline = name,
                    so_far = n,
                    running = *running,
                    free_physical_mb = figures.map_or(0, |f| f.free_physical >> 20),
                    free_commit_mb = figures.map_or(0, |f| f.free_commit >> 20),
                    why = ?verdict,
                    "compile memory guard: a compile waits for memory"
                );
            }
        }
        running = ENDED.wait_timeout(running, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

#[cfg(test)]
mod tests {
    use super::{Figures, Floors, GB, MB, Verdict, admit, decide, floors_of, parse_pagefile};

    fn figures(free_physical: u64, free_commit: u64) -> Option<Figures> {
        Some(Figures { free_physical, free_commit })
    }

    fn floors() -> Floors {
        floors_of(None, None)
    }

    #[test]
    fn the_defaults_are_one_gb_of_memory_and_four_of_commit() {
        assert_eq!(floors(), Floors { physical: GB, commit: 4 * GB });
        assert_eq!(floors_of(Some(" 1024 "), Some("0")), Floors { physical: GB, commit: 0 });
        assert_eq!(floors_of(Some("many"), Some("")), floors(), "what is not a number is the default");
    }

    #[test]
    fn plenty_of_room_lets_a_compile_through() {
        assert_eq!(decide(GB, figures(20 * GB, 40 * GB), floors()), Verdict::Allow);
        // Just on the floors: what remains is the floor, which is allowed.
        assert_eq!(decide(GB, figures(2 * GB, 5 * GB), floors()), Verdict::Allow);
    }

    #[test]
    fn free_memory_under_its_floor_throttles() {
        assert_eq!(decide(0, figures(GB - 1, 40 * GB), floors()), Verdict::Throttle);
        assert_eq!(decide(64 * MB, figures(GB + 63 * MB, 40 * GB), floors()), Verdict::Throttle);
        assert_eq!(decide(64 * MB, figures(GB + 64 * MB, 40 * GB), floors()), Verdict::Allow);
        // More than is free: throttled, not wrapped around.
        assert_eq!(decide(40 * GB, figures(2 * GB, 400 * GB), floors()), Verdict::Throttle);
        // Commit comes first: with both short the answer is the hard one.
        assert_eq!(decide(0, figures(0, 0), floors()), Verdict::Commit);
    }

    #[test]
    fn commit_under_its_floor_holds_even_with_free_memory() {
        assert_eq!(decide(0, figures(20 * GB, 4 * GB - 1), floors()), Verdict::Commit);
        assert_eq!(decide(GB, figures(20 * GB, 5 * GB - 1), floors()), Verdict::Commit);
        assert_eq!(decide(GB, figures(20 * GB, 5 * GB), floors()), Verdict::Allow);
    }

    #[test]
    fn a_floor_of_zero_is_not_checked_and_unknown_figures_let_it_through() {
        let off = floors_of(Some("0"), Some("0"));
        assert_eq!(decide(40 * GB, figures(0, 0), off), Verdict::Allow);
        assert_eq!(decide(40 * GB, None, floors()), Verdict::Allow);
        let commit_only = floors_of(Some("0"), None);
        assert_eq!(decide(0, figures(0, 40 * GB), commit_only), Verdict::Allow);
        assert_eq!(decide(0, figures(40 * GB, 0), commit_only), Verdict::Commit);
    }

    #[test]
    fn running_compiles_count_against_the_room() {
        // 6 GB of commit left: room for two more expected compiles of 1 GB
        // over the 4 GB floor, not for three.
        let six = figures(20 * GB, 6 * GB);
        assert_eq!(admit(six, floors(), 0, GB), Verdict::Allow);
        assert_eq!(admit(six, floors(), 2, GB), Verdict::Allow);
        assert_eq!(admit(six, floors(), 3, GB), Verdict::Commit);
        // Short of free memory alone: one at a time, never none.
        let low = figures(GB / 2, 40 * GB);
        assert_eq!(admit(low, floors(), 0, GB), Verdict::Allow);
        assert_eq!(admit(low, floors(), 1, GB), Verdict::Throttle);
        // Short of commit with none running: it still waits.
        assert_eq!(admit(figures(20 * GB, GB), floors(), 0, GB), Verdict::Commit);
    }

    #[test]
    fn pagefile_entries() {
        let p = parse_pagefile(r"?:\pagefile.sys", "C:").unwrap();
        assert_eq!((p.root.as_str(), p.max_mb), (r"C:\", None));
        let p = parse_pagefile(r"d:\pagefile.sys 1024 8192", "C:").unwrap();
        assert_eq!((p.root.as_str(), p.max_mb), (r"D:\", Some(8192)));
        let p = parse_pagefile(r"C:\pagefile.sys 0 0", "C:").unwrap();
        assert_eq!(p.max_mb, None, "a maximum of 0 is system-managed");
        assert!(parse_pagefile("", "C:").is_none());
    }
}
