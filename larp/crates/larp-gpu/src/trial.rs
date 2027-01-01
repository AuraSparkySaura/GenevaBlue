//! geneva (12 Dec 2026): programs left out while the title runs, and what each costs, measured in one run.
//!
//! - `skip_file=<file>`: every 16-digit hash in the file is skipped as one of `skip_shaders`
//!   is (its pipelines are not made). An environment value holds about 1,900 hashes; a file any number.
//! - `live_skip=<file>`: the same, but their pipelines are made, so that a trial can have them back.
//! - `trials=<file>`: a line a trial, `name<TAB>what<TAB>list`. F8 starts them all, one after the
//!   other, and stops them. Each runs [`PAIRS`] times [`BLOCK`] frames without and with it, in turn, so
//!   that a scene that changes slowly changes both alike; the line and `trials.csv` in the folder of
//!   `compile_journal` give the medians. One picture of each state where `capture` names a folder.
//!   What: `skip` (hashes left out), `half` (left out every second frame), `undo` (those of
//!   `live_skip` run), `phase` (render phases not called), `undo_phase` (those of `skip_phases` called,
//!   [`restores`]), `half_phase` (not called every second
//!   frame), `flag` ([`flag`]), `option` (`key=without>with`, a picture option of the title's that takes
//!   effect at once; several, separated by `;`, change together), `mix` (earlier lines by name, separated by `;`, all
//!   at once), `size` (the part of the output's size the title draws at, a side, e.g. `0.4333`: it stands still for a
//!   moment at each change, `crate::dlss`; one block more without it at the end, and left out where a menu is opened),
//!   `rest` (a number of frames
//!   of the drawn world with no trial, before the next: what was kept shows whether it holds).
//!   `trials_pairs = <n>`, `trials_block = <frames>`: other than [`PAIRS`] and [`BLOCK`]; `<what>:<pairs>x<frames>`: for
//!   that one alone.
//!   `trials_keep = 1`: what is clearly faster ([`clear`]) stays on for the rest of the run; where names begin with
//!   `keep_`, those alone.
//! - `flags_on = <names>`: flags a trial found good, on for the whole run ([`flag`]).
//! - `flags_live = <file>` (24 Dec 2026): names of flags, read again whenever the file changes: those named are on, those
//!   named with a minus off, whatever `flags_on` or a trial kept says. One thing at a time can so be looked at in a
//!   running game for minutes, which no trial of a few frames shows (light that has built up takes that long to go).
//! - `half_shaders = <file>`, `half_phases = <list>`: what a trial found good to do every second frame
//!   only, for the whole run. What such work writes must stay in memory from one frame to the next, and
//!   must not depend on where the camera is.
//!
//! - `pair_shaders = <file>`, kind `pair` (24 Dec 2026): programs run in two frames out of [`ROUND`], one right after the
//!   other, and left out of the rest: light probes and sky tables, which change slowly. Every second frame turned the
//!   shade black there: such work keeps two buffers and swaps them each frame, so one of the two was never written. A
//!   word `at<n>` in the list says which two of them, so that not all of it falls into the same frames. The file has
//!   groups with names, each off unless its flag `pair_<name>` is on (`flags_on`, `flags_live`, a trial).
//!
//! A trial's pictures (two frames without it, two with it, a few frames apart) are compared by the brightness of
//! 64 fields before it may stay on (`trials_keep`): what is quicker because something went dark does not.
//!
//! Every second frame of the title's, not of the presents: a present can come while the next frame is
//! being recorded, and one half of a frame's jobs would then be left out ([`Records`]).
//!
//! Nothing is held back and the ranges stand still while trials run (`crate::steady`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

/// Frames of a state before it changes, those at its start not counted (they were under way when it
/// changed, or wait behind some that were), and how often a trial goes there and back.
const BLOCK: usize = 16;
const UNCOUNTED: usize = 5;
const PAIRS: usize = 3;

#[derive(Debug, PartialEq, Clone, Copy)]
enum What {
    Skip,
    Half,
    Pair,
    Undo,
    Phase,
    UndoPhase,
    HalfPhase,
    Flag,
    Option,
    Mix,
    Size,
    Rest,
}

#[derive(Debug, Clone)]
struct Trial {
    name: String,
    what: What,
    hashes: HashSet<u64>,
    phases: Vec<u32>,
    flags: Vec<String>,
    /// Of each option of the title's: its key, its value without the trial and with it.
    options: Vec<[String; 3]>,
    /// Of a mix: the trials it is made of.
    parts: Vec<Trial>,
    /// Of a rest: its frames.
    rest: u32,
    /// Of a size: the part of the output's.
    scale: Option<f32>,
    /// Of a pair: the first of its two frames in a round.
    at: u64,
    /// Its own number of pairs and frames of a block, if its kind says them (`option:4x40`).
    own: Option<(usize, usize)>,
}

impl Trial {
    fn each(&self) -> impl Iterator<Item = &Trial> {
        std::iter::once(self).chain(&self.parts)
    }

    /// The render size it changes, if it does.
    fn size(&self) -> Option<f32> {
        self.each().find_map(|t| t.scale)
    }

    /// Its blocks of frames, without it and with it in turn (a change of size: without it at the end too, it has one pair).
    fn blocks(&self, pairs: usize) -> usize {
        2 * pairs + usize::from(self.size().is_some())
    }

    /// The one that names the program `hash`.
    fn of(&self, hash: u64) -> Option<&Trial> {
        self.each().find(|t| t.hashes.contains(&hash))
    }

    /// Whether phase `id` is not called, in a frame that is (`turn`) or is not the phase's to miss.
    fn misses(&self, id: u32, turn: bool) -> bool {
        self.each().any(|t| t.phases.contains(&id) && (t.what == What::Phase || t.what == What::HalfPhase && turn))
    }

    /// Whether phase `id` is called although `skip_phases` names it.
    fn brings_back(&self, id: u32) -> bool {
        self.each().any(|t| t.what == What::UndoPhase && t.phases.contains(&id))
    }
}

/// The 16-digit hexadecimal words of `text`.
pub(crate) fn hashes(text: &str) -> HashSet<u64> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() == 16)
        .filter_map(|w| u64::from_str_radix(w, 16).ok())
        .collect()
}

fn read(path: Option<&std::path::Path>) -> Option<String> {
    let path = path?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!(?path, error = %e, "trial input not read");
            None
        }
    }
}

fn parse(text: &str) -> Vec<Trial> {
    let mut out: Vec<Trial> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut c = line.splitn(3, '\t');
        let (Some(name), Some(what), Some(list)) = (c.next(), c.next(), c.next()) else {
            tracing::warn!(line, "trials: not <name> <what> <list>, left out");
            continue;
        };
        // geneva (28 Dec 2026): `<kind>:<pairs>x<frames>`.
        let (what, own) = what.split_once(':').map_or((what, None), |(what, own)| {
            let own = own.split_once('x').and_then(|(p, b)| Some((p.parse().ok()?, b.parse().ok()?)));
            (what, own.filter(|&(p, b): &(usize, usize)| (1..=64).contains(&p) && (12..=600).contains(&b)))
        });
        let what = match what {
            "skip" => What::Skip,
            "half" => What::Half,
            "pair" => What::Pair,
            "undo" => What::Undo,
            "phase" => What::Phase,
            "undo_phase" => What::UndoPhase,
            "half_phase" => What::HalfPhase,
            "flag" => What::Flag,
            "option" => What::Option,
            "mix" => What::Mix,
            "size" => What::Size,
            "rest" => What::Rest,
            _ => {
                tracing::warn!(line, "trials: none of skip, half, pair, undo, phase, undo_phase, half_phase, flag, option, mix, size and rest, left out");
                continue;
            }
        };
        // geneva (28 Dec 2026): one or several, parted by `;`, changed together.
        let option = |one: &str| {
            let (key, values) = one.split_once('=')?;
            let (from, to) = values.split_once('>')?;
            Some([key, from, to].map(|w| w.trim().to_owned()))
        };
        let options: Option<Vec<_>> =
            if what == What::Option { list.split(';').filter(|o| !o.trim().is_empty()).map(option).collect() } else { Some(Vec::new()) };
        let Some(options) = options.filter(|o| what != What::Option || !o.is_empty()) else {
            tracing::warn!(line, "trials: an option not given as key=without>with, left out");
            continue;
        };
        let scale = if what == What::Size { list.trim().parse().ok().filter(|s| (0.25..=1.0).contains(s)) } else { None };
        if what == What::Size && scale.is_none() {
            tracing::warn!(line, "trials: a size that is no part of the output's from 0.25 to 1, left out");
            continue;
        }
        let words = || list.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty());
        let mut parts = Vec::new();
        if what == What::Mix {
            for part in list.split(';').map(str::trim).filter(|w| !w.is_empty()) {
                match out.iter().find(|t| t.name == part && t.what != What::Mix) {
                    Some(t) => parts.push(t.clone()),
                    None => tracing::warn!(name, part, "trials: a mix names a trial that is not before it, that part left out"),
                }
            }
        }
        out.push(Trial {
            name: name.to_owned(),
            what,
            hashes: if matches!(what, What::Skip | What::Half | What::Pair | What::Undo) { hashes(list) } else { HashSet::new() },
            phases: if matches!(what, What::Phase | What::UndoPhase | What::HalfPhase) { words().filter_map(|w| w.parse().ok()).collect() } else { Vec::new() },
            flags: if what == What::Flag { words().map(str::to_owned).collect() } else { Vec::new() },
            options,
            parts,
            rest: if what == What::Rest { list.trim().parse().unwrap_or(0) } else { 0 },
            scale,
            at: words().find_map(at).unwrap_or(0),
            own,
        });
    }
    out
}

/// `skip_file`.
pub(crate) static SKIPPED: LazyLock<HashSet<u64>> = LazyLock::new(|| {
    let all = read(larp_core::config::active().skip_file.as_deref()).map(|t| hashes(&t)).unwrap_or_default();
    if !all.is_empty() {
        tracing::warn!(programs = all.len(), "programs skipped, their pipelines not made (skip_file)");
    }
    all
});

static LIVE: LazyLock<HashSet<u64>> = LazyLock::new(|| {
    let all = read(larp_core::config::active().live_skip.as_deref()).map(|t| hashes(&t)).unwrap_or_default();
    if !all.is_empty() {
        tracing::warn!(programs = all.len(), "programs left out, their pipelines made (live_skip)");
    }
    all
});

static TRIALS: LazyLock<Vec<Trial>> = LazyLock::new(|| {
    let all = read(larp_core::config::active().trials.as_deref()).map(|t| parse(&t)).unwrap_or_default();
    if !all.is_empty() {
        tracing::info!(trials = all.len(), "trials: ready, F8 starts and stops them (trials)");
    }
    all
});

/// `half_shaders`.
static HALF: LazyLock<HashSet<u64>> = LazyLock::new(|| {
    let all = read(larp_core::config::active().half_shaders.as_deref()).map(|t| hashes(&t)).unwrap_or_default();
    if !all.is_empty() {
        tracing::warn!(programs = all.len(), "programs run every second frame only (half_shaders)");
    }
    all
});

/// `at<n>`: the first of a pair's two frames.
fn at(word: &str) -> Option<u64> {
    word.strip_prefix("at")?.parse().ok()
}

/// A `pair_shaders` text: groups, each begun by a line `at<n> <name>` (the first of its two frames in a round), and
/// under it its programs. The programs with their groups' numbers, and the groups.
fn pairs(text: &str) -> (HashMap<u64, usize>, Vec<(u64, String)>) {
    let (mut all, mut groups) = (HashMap::new(), Vec::new());
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some((first, name)) = line.split_once(' ').and_then(|(a, name)| Some((at(a)?, name.trim()))) {
            groups.push((first, name.to_owned()));
        } else if !groups.is_empty() {
            all.extend(hashes(line).into_iter().map(|h| (h, groups.len() - 1)));
        }
    }
    (all, groups)
}

/// `pair_shaders`: the programs, and for each group its first frame and its flag, `pair_<name>`.
static PAIRED: LazyLock<(HashMap<u64, usize>, Vec<(u64, Quick)>)> = LazyLock::new(|| {
    let (all, groups) = read(larp_core::config::active().pair_shaders.as_deref()).map(|t| pairs(&t)).unwrap_or_default();
    if !all.is_empty() {
        tracing::info!(programs = all.len(), ?groups, "programs that can run in {RUNS} frames of {ROUND} only (pair_shaders), each group while its flag pair_<name> is on");
    }
    let flag = |name: String| Quick::new(Box::leak(format!("pair_{name}").into_boxed_str()));
    (all, groups.into_iter().map(|(at, name)| (at, flag(name))).collect())
});

/// Frames of a round, and how many of them, one after the other, do a pair's work.
const ROUND: u64 = 6;
const RUNS: u64 = 2;

/// Whether the work of a pair whose first frame in a round is `at` is left out of frame `frame`.
fn rests(frame: u64, at: u64) -> bool {
    (frame + ROUND - at % ROUND) % ROUND >= RUNS
}

/// The same for the title's frame under way: nothing is left out while its frames are not told apart.
fn paused(at: u64) -> bool {
    STEADY.load(Relaxed) && rests(FRAME.load(Relaxed), at)
}

fn unpaired(hash: u64) -> bool {
    PAIRED.0.get(&hash).is_some_and(|&g| {
        let (at, flag) = &PAIRED.1[g];
        paused(*at) && flag.on()
    })
}

/// `half_phases`.
static HALF_PHASES: LazyLock<[bool; 256]> = LazyLock::new(|| {
    let mut of = [false; 256];
    let text = larp_core::config::active().half_phases.clone().unwrap_or_default();
    // (Checked when it was read: numbers from 0 to 255 and ranges of them.)
    for word in text.split([',', ' ']).map(str::trim).filter(|w| !w.is_empty()) {
        let (first, last) = word.split_once('-').unwrap_or((word, word));
        if let (Ok(first), Ok(last)) = (first.trim().parse::<u8>(), last.trim().parse::<u8>()) {
            (first..=last).for_each(|id| of[usize::from(id)] = true);
        }
    }
    if of.contains(&true) {
        tracing::warn!(phases = text, "render phases called every second frame only (half_phases)");
    }
    of
});

/// Something may be left out every second frame: the title's frames are told apart.
static COUNTED: LazyLock<bool> = LazyLock::new(|| !HALF.is_empty() || !PAIRED.0.is_empty() || HALF_PHASES.contains(&true) || !TRIALS.is_empty());

/// The title's frames, told apart by its render phases: it calls the records of a frame's phases one
/// after another (or side by side), each once, so a record that comes again begins the next frame.
struct Records {
    seen: Vec<usize>,
}

impl Records {
    /// Whether `record` begins a frame.
    fn begins(&mut self, record: usize) -> bool {
        let again = self.seen.contains(&record);
        if again {
            self.seen.clear();
        }
        self.seen.push(record);
        again
    }
}

static RECORDS: Mutex<Records> = Mutex::new(Records { seen: Vec::new() });
/// The title's frame being recorded.
static FRAME: AtomicU64 = AtomicU64::new(0);
/// The last frames came one to a present. While they do not, a record may come twice a frame, and
/// what goes every second frame could be left out of every one: nothing is left out then.
static STEADY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Presents a look at that covers, and how far off the frames may be.
const LOOK: u64 = 32;
const OFF: u64 = 2;

fn one_to_one(frames: u64) -> bool {
    frames.abs_diff(LOOK) <= OFF
}

/// A frame was presented: every [`LOOK`] of them, whether the title's frames were as many.
fn look() {
    static PRESENTS: AtomicU64 = AtomicU64::new(0);
    static BEFORE: AtomicU64 = AtomicU64::new(0);
    if !*COUNTED || !(PRESENTS.fetch_add(1, Relaxed) + 1).is_multiple_of(LOOK) {
        return;
    }
    let now = FRAME.load(Relaxed);
    let frames = now - BEFORE.swap(now, Relaxed);
    let good = one_to_one(frames);
    if STEADY.swap(good, Relaxed) != good {
        tracing::info!(frames, presents = LOOK, "every second frame: {}", if good { "the title's frames are told apart" } else { "not told apart, all of it runs" });
    }
}

/// Whether the title's frame under way is the one that misses the work numbered `of` (even and odd ones
/// take turns, so that not all of it falls into the same frames).
fn turn(of: u64) -> bool {
    STEADY.load(Relaxed) && (FRAME.load(Relaxed) + of) & 1 == 1
}

/// The trial whose state the frames have now, plus one; 0: none.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// The frame whose picture is wanted.
static PICTURE: AtomicU64 = AtomicU64::new(u64::MAX);

fn active() -> Option<&'static Trial> {
    match ACTIVE.load(Relaxed) {
        0 => None,
        i => TRIALS.get(i - 1),
    }
}

/// The trials kept on (`trials_keep`), a bit each.
static KEPT: AtomicU64 = AtomicU64::new(0);
/// How often [`ACTIVE`] or [`KEPT`] was written ([`Quick`]).
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// A flag asked at every draw: [`flag`] is looked up again only once a trial began or ended.
pub(crate) struct Quick {
    name: &'static str,
    /// [`CHANGES`] when it was looked up, plus one, and the answer in the lowest bit.
    seen: AtomicU64,
}

impl Quick {
    pub(crate) const fn new(name: &'static str) -> Self {
        Self { name, seen: AtomicU64::new(0) }
    }

    pub(crate) fn on(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        let now = CHANGES.load(Acquire) + 1;
        let seen = self.seen.load(Relaxed);
        if seen >> 1 == now {
            return seen & 1 == 1;
        }
        let on = flag(self.name);
        self.seen.store(now << 1 | u64::from(on), Relaxed);
        on
    }
}

/// After every write of [`ACTIVE`] or [`KEPT`].
fn changed() {
    CHANGES.fetch_add(1, std::sync::atomic::Ordering::Release);
    crate::sampler::flags_changed();
}

/// The trial under way and those kept.
fn states() -> impl Iterator<Item = &'static Trial> {
    let kept = KEPT.load(Relaxed);
    let kept = (0..64).filter(move |i| kept >> i & 1 == 1).filter_map(|i| TRIALS.get(i));
    active().into_iter().chain(kept)
}

/// How an option of the title's is given a value (key, value): the settings are not this crate's.
static OPTION: std::sync::OnceLock<fn(&str, &str)> = std::sync::OnceLock::new();

/// `apply` gives the title's option (key) a value from now on.
pub fn options_by(apply: fn(&str, &str)) {
    let _ = OPTION.set(apply);
}

/// The frames from now on are of trial `i` (`with`) or of none.
fn enter(i: usize, with: bool) {
    for [key, from, to] in TRIALS[i].each().flat_map(|t| &t.options) {
        if let Some(apply) = OPTION.get() {
            apply(key, if with { to } else { from });
        }
    }
    if let Some(scale) = TRIALS[i].size() {
        crate::dlss::try_scale(with.then_some(scale));
    }
    ACTIVE.store(if with { i + 1 } else { 0 }, Relaxed);
    changed();
}

/// What each block with the trial saved against the blocks without it on both sides of it, the last
/// against the one before it only: a scene that grows heavier at an even pace adds nothing.
fn saved(blocks: &[f32]) -> Vec<f32> {
    (0..blocks.len() / 2)
        .map(|n| {
            let after = blocks.get(2 * n + 2).unwrap_or(&blocks[2 * n]);
            (blocks[2 * n] + after) / 2.0 - blocks[2 * n + 1]
        })
        .collect()
}

#[test]
fn work_in_pairs_runs_two_frames_in_a_row_of_every_six() {
    let runs = |at| (0..30).filter(|&f| !rests(f, at)).collect::<Vec<u64>>();
    assert_eq!(runs(0), [0, 1, 6, 7, 12, 13, 18, 19, 24, 25]);
    assert_eq!(runs(3), [3, 4, 9, 10, 15, 16, 21, 22, 27, 28]);
    assert_eq!(runs(5), [0, 5, 6, 11, 12, 17, 18, 23, 24, 29]);
    // Work that takes its turns by the frame's number (a quarter, a sixteenth of it each) comes to all of them.
    for turns in [2, 4, 8, 16] {
        let all: HashSet<u64> = (0..200).filter(|&f| !rests(f, 0)).map(|f| f % turns).collect();
        assert_eq!(all.len() as u64, turns);
    }
    let (all, groups) = pairs("# at7 none 0000000000000009\nat3 probes\n0000000000000001, 0000000000000002\nat5 sky\n0000000000000003");
    assert_eq!(all, HashMap::from([(1, 0), (2, 0), (3, 1)]));
    assert_eq!(groups, [(3, "probes".to_owned()), (5, "sky".to_owned())]);
    let t = parse("sky\tpair\tat5 0000000000000001,0000000000000002");
    assert_eq!((t[0].what, t[0].at, t[0].hashes.len()), (What::Pair, 5, 2));
}

#[test]
fn a_picture_gone_dark_is_told_from_one_that_moved() {
    let grey = |v: u8| vec![v; 64 * 64 * 4];
    let of = |rows: &[u8]| fields(64, 64, 256, rows);
    let (a, dark) = (of(&grey(100)), of(&grey(80)));
    assert_eq!((a.len(), a[0], a[63]), (64, 100.0, 100.0));
    assert!(differs(&a, &dark).0 < -0.15 && differs(&a, &a) == (0.0, 0.0));
    // A bright thing that crossed a quarter of the picture is no change of the light.
    let mut moved = grey(100);
    moved[..64 * 4 * 16].fill(255);
    assert_eq!(differs(&a, &of(&moved)).0, 0.0);
    let all = [(8, a.clone()), (9, a.clone()), (15, dark.clone()), (16, a.clone())];
    assert!(compared(&all, 8, 15).is_some_and(|[w, o]| w.0 < -0.15 && o.0 == 0.0), "one dark frame of two is seen");
    assert!(compared(&all, 8, 40).is_none());
}

/// Whether that is a gain to keep: a millisecond or more in the middle, and three blocks of four gained.
fn clear(each: &[f32]) -> bool {
    let mut v = each.to_vec();
    v.sort_by(f32::total_cmp);
    v.len() >= 8 && v[v.len() / 2] >= 1.0 && 4 * v.iter().filter(|&&s| s > 0.0).count() >= 3 * v.len()
}

/// Whether trial `t` of `all` may stay on (`trials_keep`): where some are named `keep_...`, those alone; else any but one
/// that leaves safety checks out, which is timed and not kept.
fn may_keep(t: &Trial, all: &[Trial]) -> bool {
    // geneva (26 Dec 2026): flags that make the picture worse are timed and never kept, named keep_ or not ("nearer" stayed
    // on for the whole run of 25 Dec: far small things dropped at 70% of their distance).
    // (Also the other flags that only take something away: the ranges capped (clutter), smoothing, room light, the last
    // smoothing and sharpening.)
    const LOWERS_THE_LOOK: [&str; 17] = [
        "nearer", "plants_old", "far_old", "far_none", "far_sharp", "clutter", "no_smooth", "no_room_light", "gleam_off", "gleam_less", "no_last_smooth",
        "no_last_sharp", "far_tight", "far_short_grass", "far_no_forests", "far_hard", "title_edges",
    ];
    if t.size().is_some() || t.each().any(|t| t.flags.iter().any(|f| LOWERS_THE_LOOK.contains(&f.as_str()))) {
        return false;
    }
    let named = |t: &Trial| t.name.starts_with("keep_");
    if all.iter().any(named) {
        return named(t);
    }
    !t.each().any(|t| t.flags.iter().any(|f| f == "checks_off"))
}

fn out_in(live: &HashSet<u64>, trial: Option<&Trial>, odd: bool, hash: u64) -> bool {
    let base = live.contains(&hash);
    match trial.and_then(|t| t.of(hash)).map(|t| t.what) {
        Some(What::Skip) => true,
        Some(What::Half) => base || odd,
        Some(What::Pair) => base || trial.and_then(|t| t.of(hash)).is_some_and(|t| paused(t.at)),
        Some(What::Undo) => false,
        _ => base,
    }
}

/// Keep the first matching stage and its cause together. Sampling the active
/// trial again after a drop could report the next frame's settings.
#[cfg(feature = "diagnostics")]
fn exclusion(
    live: &HashSet<u64>,
    trial: Option<&Trial>,
    odd: bool,
    mut stages: impl Iterator<Item = u64>,
) -> Option<(u64, &'static str)> {
    let id = stages.find(|&h| out_in(live, trial, odd, h))?;
    let cause = match trial.and_then(|t| t.of(id)).map(|t| t.what) {
        Some(What::Skip) => "trial-skip",
        Some(What::Half) if !live.contains(&id) => "trial-half",
        Some(What::Pair) if !live.contains(&id) => "trial-pair",
        _ => "live",
    };
    Some((id, cause))
}

#[cfg(all(test, feature = "diagnostics"))]
#[test]
fn exclusion_preserves_short_circuit_and_override_order() {
    let live = HashSet::from([1, 3]);
    for kind in [What::Skip, What::Half, What::Undo, What::Phase, What::Flag] {
        let trial = Trial {
            name: String::new(), what: kind, hashes: HashSet::from([1, 2]),
            phases: Vec::new(), flags: Vec::new(), options: Vec::new(), parts: Vec::new(), rest: 0, scale: None, at: 0, own: None,
        };
        for odd in [false, true] {
            for trial in [None, Some(&trial)] {
                for a in 0..4 {
                    for b in 0..4 {
                        let expected = [a,b].into_iter().find(|&h| out_in(&live, trial, odd, h));
                        let actual = exclusion(&live, trial, odd, [a,b].into_iter());
                        assert_eq!(actual.map(|r| r.0), expected);
                    }
                }
            }
        }
    }
    let tests = parse("undo\tundo\t0000000000000001\nhalf\thalf\t0000000000000002\nskip\tskip\t0000000000000002");
    let check = |i: usize, odd, ids: [u64; 2]| exclusion(&live, Some(&tests[i]), odd, ids.into_iter());
    assert_eq!(check(0, false, [1, 3]), Some((3, "live")));
    assert_eq!(check(1, false, [0, 2]), None);
    assert_eq!(check(1, true, [2, 1]), Some((2, "trial-half")));
    assert_eq!(check(2, false, [2, 1]), Some((2, "trial-skip")));
    let first = std::iter::once(3).chain(std::iter::once_with(|| panic!("late stage visited")));
    assert_eq!(exclusion(&live, None, false, first), Some((3, "live")));
}

/// Whether a program with one of these hashes is left out now.
pub(crate) fn out(hashes: impl Iterator<Item = u64>) -> bool {
    // (A program a kept trial leaves out is asked for on its own, below.)
    let trial = active();
    let kept = KEPT.load(Relaxed) != 0;
    if LIVE.is_empty() && HALF.is_empty() && PAIRED.0.is_empty() && trial.is_none() && !kept {
        return false;
    }
    let odd = turn(0);
    #[cfg(feature = "diagnostics")]
    {
        let hashes: Vec<u64> = hashes.collect();
        let halved = || hashes.iter().find(|h| odd && HALF.contains(h) || unpaired(**h)).map(|&h| (h, "half"));
        let kept = || hashes.iter().find(|&&h| kept && states().any(|t| out_in(&LIVE, Some(t), odd, h))).map(|&h| (h, "kept"));
        let Some((id, cause)) = exclusion(&LIVE, trial, odd, hashes.iter().copied()).or_else(halved).or_else(kept) else {
            return false;
        };
        // This is a decision, independent of pipeline readiness. Keep it
        // separate from missing-pipeline counters to avoid double counting.
        tracing::trace!(shader = %format_args!("{id:016x}"), cause, presents = crate::queue::presented(), "shader exclusion");
        crate::capture::keep_last_op(|| crate::capture::op(0, || format!("EXCLUDE {cause} {id:016x}")));
        true
    }
    #[cfg(not(feature = "diagnostics"))]
    {
        let mut hashes = hashes;
        hashes.any(|h| {
            out_in(&LIVE, trial, odd, h) || odd && HALF.contains(&h) || unpaired(h) || kept && states().any(|t| out_in(&LIVE, Some(t), odd, h))
        })
    }
}

/// The title is about to call its `record` of render phase `id`: whether it is left out, by the trial
/// under way or `half_phases`.
pub fn phase(id: u32, record: usize) -> bool {
    if !*COUNTED {
        return false;
    }
    if RECORDS.lock().unwrap_or_else(|e| e.into_inner()).begins(record) {
        FRAME.fetch_add(1, Relaxed);
    }
    let turn = turn(u64::from(id));
    turn && HALF_PHASES.get(id as usize) == Some(&true) || states().any(|t| t.misses(id, turn))
}

/// Whether render phase `id` of `skip_phases` is called after all, by the trial under way or one kept (22 Dec 2026:
/// what once hung the card can so be tried last, after everything else of a run is measured).
pub fn restores(id: u32) -> bool {
    states().any(|t| t.brings_back(id))
}

/// `flags_on`.
static FROM_START: LazyLock<Vec<String>> = LazyLock::new(|| {
    let names = larp_core::config::active().flags_on.as_deref().unwrap_or_default();
    let on: Vec<String> = names.split(',').map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned).collect();
    if !on.is_empty() {
        tracing::info!(?on, "trials: flags on for the whole run (flags_on)");
    }
    on
});

/// What `flags_live` says: flags on, and off.
static LIVE_FLAGS: Mutex<(Vec<String>, Vec<String>)> = Mutex::new((Vec::new(), Vec::new()));
/// There are any (most flags are asked for at every dispatch: no lock while there are none).
static ANY_LIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The names of a `flags_live` text: those on, those (with a minus) off.
fn live_names(text: &str) -> (Vec<String>, Vec<String>) {
    let words = text.lines().filter(|l| !l.trim_start().starts_with('#')).flat_map(|l| l.split([',', ' ', '\t']));
    let (off, on): (Vec<_>, Vec<_>) = words.map(str::trim).filter(|w| !w.is_empty()).partition(|w| w.starts_with('-'));
    (on.into_iter().map(str::to_owned).collect(), off.into_iter().map(|w| w[1..].to_owned()).collect())
}

/// `flags_live` looked at, every 32nd present: read again once it has changed.
fn look_live() {
    static PRESENTS: AtomicU64 = AtomicU64::new(0);
    static BEFORE: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);
    let Some(path) = larp_core::config::active().flags_live.as_deref() else { return };
    if !PRESENTS.fetch_add(1, Relaxed).is_multiple_of(LOOK) {
        return;
    }
    let Ok(at) = std::fs::metadata(path).and_then(|m| m.modified()) else { return };
    let mut before = BEFORE.lock().unwrap_or_else(|e| e.into_inner());
    if before.replace(at) == Some(at) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        // (Being written just now: the next look has it.)
        *before = None;
        return;
    };
    let names = live_names(&text);
    let mut now = LIVE_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
    if *now != names {
        tracing::info!(on = ?names.0, off = ?names.1, "trials: flags set while the title runs (flags_live)");
        ANY_LIVE.store(!names.0.is_empty() || !names.1.is_empty(), Relaxed);
        *now = names;
        drop(now);
        changed();
    }
}

#[test]
fn live_flags_read_their_names() {
    let of = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(live_names("# note, -not\nfarther, -tryfog\n no_pairs\n"), (of(&["farther", "no_pairs"]), of(&["tryfog"])));
    assert_eq!(live_names(""), (Vec::new(), Vec::new()));
}

/// Whether the flag `name` is on: by the trial under way, one kept, or for the whole run; `flags_live` goes over
/// all of it.
pub fn flag(name: &str) -> bool {
    if ANY_LIVE.load(Relaxed) {
        let live = LIVE_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        if live.1.iter().any(|f| f == name) {
            return false;
        }
        if live.0.iter().any(|f| f == name) {
            return true;
        }
    }
    FROM_START.iter().any(|f| f == name) || states().any(|t| t.each().any(|t| t.flags.iter().any(|f| f == name)))
}

/// Trials run (no frame is held back and no range moves meanwhile).
pub(crate) fn running() -> bool {
    RUNNING.load(Relaxed)
}

static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the picture of frame `n` is wanted: two in a row, so that what flickers from one frame to the
/// next is seen.
pub(crate) fn picture(n: u64) -> bool {
    let first = PICTURE.load(Relaxed);
    first != u64::MAX && (first..=first + 1).contains(&n)
}

/// Fields across and down a picture whose brightness is compared.
const FIELDS: usize = 8;

/// The mean brightness (0 to 255) of each field of a picture of four bytes a pixel, every eighth pixel looked at.
pub(crate) fn fields(width: usize, height: usize, pitch: usize, rows: &[u8]) -> Vec<f32> {
    let mut sums = vec![(0u64, 0u64); FIELDS * FIELDS];
    for y in (0..height).step_by(8) {
        let Some(row) = rows.get(y * pitch..y * pitch + width * 4) else { break };
        for x in (0..width).step_by(8) {
            let p = &row[x * 4..x * 4 + 3];
            let s = &mut sums[y * FIELDS / height * FIELDS + x * FIELDS / width];
            *s = (s.0 + u64::from(p[0]) + 2 * u64::from(p[1]) + u64::from(p[2]), s.1 + 4);
        }
    }
    sums.into_iter().map(|(s, n)| s as f32 / n.max(1) as f32).collect()
}

/// How much brighter (or, under nothing, darker) picture `b` is than `a`, by the middle one of its fields, and how far
/// the middle field is off either way.
fn differs(a: &[f32], b: &[f32]) -> (f32, f32) {
    let mut by: Vec<f32> = a.iter().zip(b).map(|(a, b)| (b - a) / (a + 4.0)).collect();
    if by.is_empty() {
        return (0.0, 0.0);
    }
    by.sort_by(f32::total_cmp);
    let middle = by[by.len() / 2];
    by.iter_mut().for_each(|v| *v = v.abs());
    by.sort_by(f32::total_cmp);
    (middle, by[by.len() / 2])
}

/// The most a trial's pictures may be brighter or darker than those without it for it to stay on.
const SAME: f32 = 0.05;

/// The brightness of the pictures of the trial under way, by their frames.
static LOOKS_LIKE: Mutex<Vec<(u64, Vec<f32>)>> = Mutex::new(Vec::new());

/// Picture `n` was read back while a trial runs.
pub(crate) fn seen(n: u64, of: impl FnOnce() -> Vec<f32>) {
    if running() {
        let mut all = LOOKS_LIKE.lock().unwrap_or_else(|e| e.into_inner());
        if all.len() < 64 {
            all.push((n, of()));
        }
    }
}

/// The pictures of a trial against those without it, as [`differs`] has it: the middle of all pairs; and the same of
/// the two without it, which says what moves by itself. None: not enough pictures.
fn compared(all: &[(u64, Vec<f32>)], without: u64, with: u64) -> Option<[(f32, f32); 2]> {
    let of = |first: u64| all.iter().filter(move |p| (first..first + 2).contains(&p.0)).map(|p| &p.1).collect::<Vec<_>>();
    let (a, b) = (of(without), of(with));
    let mut each: Vec<_> = a.iter().flat_map(|a| b.iter().map(|b| differs(a, b))).collect();
    each.sort_by(|x, y| x.1.total_cmp(&y.1));
    let middle = *each.get(each.len() / 2)?;
    Some([middle, if a.len() == 2 { differs(a[0], a[1]) } else { (0.0, 0.0) }])
}

#[derive(Default)]
struct Sweep {
    trial: usize,
    /// Frames of this trial so far.
    frames: usize,
    /// Microseconds of the counted frames, without it and with it.
    took: [Vec<u32>; 2],
    /// The medians of each block, in turn.
    blocks: Vec<f32>,
    block: Vec<u32>,
    /// The first of the two frames pictured without it, and with it.
    pictured: [u64; 2],
    menu: Menu,
    /// Frames of a menu or a loading picture in a row, of a change of size.
    away: u32,
}

/// Whether the title's pause menu is open: it shows a new picture every 33 ms there whatever is drawn, twenty a second
/// at most (`fps_cap`) everywhere else. A trial would find nothing to save: two of one run ran while the player had
/// it open, and none stood in the way of a third. (Without such a cap the two look alike: [`frame`] goes by the draws,
/// `crate::frame::flat`.)
/// geneva (29 Dec 2026): with a cap of thirty the drawn world shows that many too where it is light enough, and there is as
/// little to save: both trials of the light under water in one run said nothing, at 33.6 and 34.3 ms. The trial
/// goes on later ([`AGAIN`]).
#[derive(Default)]
struct Menu {
    quick: u32,
    open: bool,
}

impl Menu {
    fn frame(&mut self, us: u32) -> bool {
        const SURE: u32 = 12;
        self.quick = if us < 36_500 { SURE.min(self.quick + 1) } else { self.quick.saturating_sub(1) };
        self.open = if self.open { self.quick > 0 } else { self.quick == SURE };
        self.open
    }
}

#[test]
fn a_trial_waits_while_the_pause_menu_is_open() {
    let mut menu = Menu::default();
    let mut run = |us: u32, n: usize| (0..n).filter(|_| menu.frame(us)).count();
    // the drawn world, a few quick frames after a slow one among them
    assert_eq!(run(50_000, 100) + run(30_000, 5) + run(58_000, 100), 0);
    // open from the twelfth frame on, a slow one in between changes nothing
    assert_eq!(run(33_300, 40), 29);
    assert_eq!(run(70_000, 1) + run(33_300, 9), 10);
    // back in the world: twelve frames later it is told
    assert_eq!(run(52_000, 40), 11);
}

static SWEEP: Mutex<Option<Sweep>> = Mutex::new(None);

fn median(v: &mut [u32]) -> f32 {
    v.sort_unstable();
    v.get(v.len() / 2).map_or(0.0, |&us| us as f32 / 1e3)
}

/// F8.
pub fn key() {
    if TRIALS.is_empty() {
        tracing::warn!("trials: none (trials)");
        return;
    }
    let mut sweep = SWEEP.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(s) = sweep.take() {
        enter(s.trial, false);
        stop("stopped by the key");
    } else if REST.swap(0, Relaxed) > 0 {
        tracing::info!("trials: stopped by the key");
    } else {
        tracing::info!(trials = TRIALS.len(), "trials: begun");
        *sweep = Some(Sweep::default());
        RUNNING.store(true, Relaxed);
    }
}

/// The frames of a [`What::Rest`] still to go (0: none under way), and the trial that follows it.
static REST: AtomicU64 = AtomicU64::new(0);
static AFTER_REST: AtomicUsize = AtomicUsize::new(0);

/// The frames of the drawn world until a trial that met the cap is tried again: the player has the usual pace meanwhile.
const AGAIN: u64 = 300;

/// So often a trial is tried whose own change (`with`) has the pictures come as often as the cap lets them.
const TRIES: u32 = 3;

/// Trial `trial` met frames at the cap ([`Menu`]): it begins again after a while; the next one does where that was in the
/// frames with its change, [`TRIES`] times.
fn again(trial: usize, with: bool) {
    static MET: Mutex<(usize, u32)> = Mutex::new((usize::MAX, 0));
    let next = trial + usize::from(tried(&mut MET.lock().unwrap_or_else(|e| e.into_inner()), trial, with));
    AFTER_REST.store(next, Relaxed);
    REST.store(AGAIN, Relaxed);
    let name = &TRIALS[trial].name;
    stop(&if next == trial {
        format!("the pictures come as often as the cap lets them, {name} begins again in {AGAIN} frames")
    } else {
        format!("the pictures come as often as the cap lets them with {name}, which is left out")
    });
}

/// Whether trial `trial` is left out now, `met` being the one that met the cap last and how often it did with its change.
fn tried(met: &mut (usize, u32), trial: usize, with: bool) -> bool {
    if met.0 != trial {
        *met = (trial, 0);
    }
    met.1 += u32::from(with);
    met.1 >= TRIES
}

#[test]
fn a_trial_that_brings_the_frames_to_the_cap_is_left_out_after_a_few_tries() {
    let mut met = (usize::MAX, 0);
    // A light place by itself says nothing of the trial: it is tried on until the view is heavier.
    assert!((0..50).all(|_| !tried(&mut met, 4, false)));
    assert_eq!([true, false, true, true].map(|with| tried(&mut met, 4, with)), [false, false, false, true]);
    // The next one has its own tries.
    assert!(!tried(&mut met, 5, true));
}

/// Trial `trial` is a rest: none runs for its frames ([`begin_by_itself`] goes on with the next, or ends them).
fn rest(trial: usize) {
    let frames = TRIALS[trial].rest.max(1);
    AFTER_REST.store(trial + 1, Relaxed);
    REST.store(u64::from(frames), Relaxed);
    stop(&format!("rest for {frames} frames, then {}", TRIALS.get(trial + 1).map_or("the end", |t| t.name.as_str())));
}

fn stop(why: &str) {
    ACTIVE.store(0, Relaxed);
    changed();
    RUNNING.store(false, Relaxed);
    crate::host::trial_caption(None);
    tracing::info!("trials: {why}");
}

/// geneva (20 Dec 2026): `trials_after = <frames>`: the trials begin by themselves at that frame of the
/// drawn world, once. F8, which begins them by hand, is a key of the diagnostics build only, and a run
/// nobody sits at has no hand; without this a play build could not run a trial at all (found when two
/// scripted presses of F8 did nothing).
fn begin_by_itself() {
    static WORLD: AtomicU64 = AtomicU64::new(0);
    if crate::frame::flat() {
        return;
    }
    if let Some(after) = larp_core::config::active().trials_after
        && WORLD.fetch_add(1, Relaxed) + 1 == u64::from(after)
    {
        tracing::info!(after, "trials: begun by themselves (trials_after)");
        key();
    } else if REST.load(Relaxed) > 0 && REST.fetch_sub(1, Relaxed) == 1 {
        let trial = AFTER_REST.load(Relaxed);
        let Some(next) = TRIALS.get(trial) else {
            tracing::info!("trials: all done");
            return;
        };
        tracing::info!(trial = next.name, "trials: go on after a rest");
        *SWEEP.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sweep { trial, ..Default::default() });
        RUNNING.store(true, Relaxed);
    }
}

/// geneva (24 Dec 2026): `slow_look = <ms>`: once the frames take longer than that on average, for about two seconds and
/// outside of a trial, the card's programs are timed for a moment (as by the flag `timers`), so that the log says what a
/// slow stretch was made of. A run of 24 December had two of a minute or two, 30 ms a frame above what their draws take, and
/// nothing told why. At the most every 900 frames, twenty times a run, eight frames each (25 Dec 2026; two dozen before: a
/// slow stretch is short, and the timers make its frames longer still).
#[derive(Default)]
struct SlowLook {
    /// The frames' time, each new one a thirty-second of it.
    average: f32,
    /// Frames still to be timed, those since the last were, and how often it was done.
    left: u32,
    since: u32,
    looks: u32,
}

const TIMED: u32 = 8;
const BETWEEN: u32 = 900;
const LOOKS: u32 = 20;

impl SlowLook {
    /// A frame of `us` was presented. Whether the next is timed, and whether that begins now.
    fn frame(&mut self, us: u32, most_ms: u32, free: bool) -> (bool, bool) {
        self.since = self.since.saturating_add(1);
        // (A frame that stood for a second is another matter: a stop, not a slow scene.)
        self.average += (us.min(300_000) as f32 - self.average) / 32.0;
        if self.left > 0 {
            self.left -= 1;
            return (self.left > 0, false);
        }
        let ready = free && self.looks < LOOKS && (self.looks == 0 || self.since > BETWEEN);
        if !ready || self.average < most_ms as f32 * 1000.0 {
            return (false, false);
        }
        (self.left, self.since) = (TIMED, 0);
        self.looks += 1;
        (true, true)
    }
}

static LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The card's programs are timed because the frames are slow.
#[inline(always)]
pub(crate) fn looking() -> bool {
    LOOKING.load(Relaxed)
}

fn slow_look(us: u32) {
    static STATE: Mutex<Option<SlowLook>> = Mutex::new(None);
    let Some(most) = larp_core::config::active().slow_look else { return };
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = state.get_or_insert_default();
    // (Menus and loads are not a scene.)
    let (timed, begins) = state.frame(us, most, !running() && !crate::frame::flat());
    LOOKING.store(timed, Relaxed);
    if begins {
        tracing::info!(
            ms = state.average / 1000.0,
            "slow look: these frames take long, the card's programs are timed for {TIMED} of them (look {})",
            state.looks
        );
    }
}

#[test]
fn a_slow_stretch_is_timed_once_and_not_a_stop() {
    let mut s = SlowLook::default();
    let run = |s: &mut SlowLook, us, n: u32| (0..n).filter(|_| s.frame(us, 95, true).0).count();
    assert_eq!(run(&mut s, 70_000, 400), 0);
    // One stop of two seconds is not a slow scene.
    assert_eq!(run(&mut s, 2_000_000, 1) + run(&mut s, 70_000, 60), 0);
    assert_eq!(run(&mut s, 120_000, 400), TIMED as usize, "timed once, not again before {BETWEEN} frames");
    assert_eq!(run(&mut s, 120_000, BETWEEN), TIMED as usize);
    assert_eq!(run(&mut s, 120_000, 40 * BETWEEN), (LOOKS as usize - 2) * TIMED as usize);
    let mut in_a_trial = SlowLook::default();
    assert_eq!((0..500).filter(|_| in_a_trial.frame(150_000, 95, false).0).count(), 0);
}

/// A frame was presented `us` after the one before; `next` is the number of the next one.
pub(crate) fn frame(us: u32, next: u64) {
    look();
    look_live();
    // geneva (27 Dec 2026): after the flags are read, so that a change takes effect with this frame.
    crate::prio::power_frame();
    slow_look(us);
    if !running() {
        begin_by_itself();
        return;
    }
    let mut lock = SWEEP.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = lock.as_mut() else { return };
    if TRIALS[s.trial].what == What::Rest {
        let trial = s.trial;
        *lock = None;
        return rest(trial);
    }
    static CAPPED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| larp_core::config::active().fps_cap.is_some_and(|cap| cap <= 30));
    // (With a higher cap the time says nothing: then by its few draws alone.)
    let sized = TRIALS[s.trial].size().is_some();
    if sized {
        // geneva (30 Dec 2026): each change stands still for a moment and shows a few pictures with little in them: only a
        // menu that stays open ends it, and it does not begin again, nor for meeting the cap (it would stand still each time).
        const OPEN: u32 = 60;
        s.away = if crate::frame::flat() { s.away + 1 } else { 0 };
        if s.away == OPEN && s.frames > 0 {
            enter(s.trial, false);
            tracing::info!(trial = TRIALS[s.trial].name, "trials: a menu is open, this change of size is left out");
            return go_on(&mut lock);
        }
        if s.away > 0 {
            return;
        }
    }
    let capped = !sized && *CAPPED && s.menu.frame(us);
    let own = TRIALS[s.trial].own;
    let pairs = own.map_or_else(|| larp_core::config::active().trials_pairs.unwrap_or(PAIRS), |o| o.0);
    let block = own.map_or_else(|| larp_core::config::active().trials_block.unwrap_or(BLOCK), |o| o.1);
    if capped || crate::frame::flat() {
        // It begins again once the world is back.
        let (trial, frames) = (s.trial, s.frames);
        if frames > 0 {
            LOOKS_LIKE.lock().unwrap_or_else(|e| e.into_inner()).clear();
            enter(trial, false);
            *s = Sweep { trial, menu: std::mem::take(&mut s.menu), ..Default::default() };
        }
        if !crate::frame::flat() {
            *lock = None;
            again(trial, frames / block % 2 == 1);
        } else if frames > 0 {
            tracing::info!(trial = TRIALS[trial].name, "trials: the pause menu is open, this one begins again after it");
        }
        return;
    }
    let within = s.frames % block;
    let with = s.frames / block % 2;
    // (A long block is one that needs time to settle.)
    if within >= if own.is_some() { UNCOUNTED.max(block / 3) } else { UNCOUNTED } {
        s.took[with].push(us);
        s.block.push(us);
    }
    // Two frames of the first block's end and two soon after the change are kept as pictures (23 Dec 2026: the
    // second two came a whole block later, and a walk in between made the two states hard to compare).
    // (Those of work left out for some frames come at that block's end too: light goes out over several.)
    let t = &TRIALS[s.trial];
    let slow = sized || matches!(t.what, What::Pair | What::Option) || t.flags.iter().any(|f| f.starts_with("pair_"));
    let soon = if slow { block - 4 } else { 2.min(block - 4) };
    if within == [block - 4, soon][with] && s.frames < 2 * block {
        PICTURE.store(next + 1, Relaxed);
        s.pictured[with] = next + 1;
        tracing::info!(frame = next + 1, trial = TRIALS[s.trial].name, with = with == 1, "trials: a picture");
    }
    s.frames += 1;
    if !s.frames.is_multiple_of(block) {
        if s.frames == 1 {
            let t = &TRIALS[s.trial];
            crate::host::trial_caption(Some(format!("test {} of {}: {}", s.trial + 1, TRIALS.len(), t.name)));
            tracing::info!(trial = t.name, what = ?t.what, programs = t.hashes.len(), phases = ?t.phases, "trials: next");
        }
        return;
    }
    let m = median(&mut s.block);
    s.blocks.push(m);
    s.block.clear();
    if s.frames < TRIALS[s.trial].blocks(pairs) * block {
        enter(s.trial, with == 0);
        return;
    }
    let t = &TRIALS[s.trial];
    let [mut a, mut b] = std::mem::take(&mut s.took);
    let (without, with) = (median(&mut a), median(&mut b));
    let mut each = saved(&s.blocks);
    let looks = compared(&std::mem::take(&mut *LOOKS_LIKE.lock().unwrap_or_else(|e| e.into_inner())), s.pictured[0], s.pictured[1]);
    let same = looks.is_none_or(|[with, by_itself]| with.0.abs() <= SAME + by_itself.0.abs());
    if let Some([with, by_itself]) = looks {
        tracing::info!(
            "trial {}: its pictures are {:+.1}% as bright in the middle of 64 fields ({:.1}% off either way; {:.1}% from one frame to the next without it){}",
            t.name,
            with.0 * 100.0,
            with.1 * 100.0,
            by_itself.1 * 100.0,
            if same { "" } else { ": NOT the same, it does not stay on" }
        );
    }
    let keep = larp_core::config::active().trials_keep == Some(true) && s.trial < 64 && may_keep(t, &TRIALS) && clear(&each) && same;
    enter(s.trial, keep);
    if keep {
        ACTIVE.store(0, Relaxed);
        KEPT.fetch_or(1 << s.trial, Relaxed);
        changed();
        tracing::info!(trial = t.name, "trials: clearly faster, stays on for the rest of the run (trials_keep)");
    }
    tracing::info!(
        "trial {}: {without:.1} ms without it, {with:.1} with it: {:+.1} ms a frame saved; each block against its neighbours {:.1?}",
        t.name,
        without - with,
        each
    );
    each.sort_by(f32::total_cmp);
    let gained = each.iter().filter(|&&v| v > 0.0).count();
    tracing::info!("trial {}: middle saving {:+.1} ms, {gained} of {} blocks faster", t.name, each[each.len() / 2], each.len());
    if let Err(e) = write(&t.name, t.what, without, with, &each) {
        tracing::warn!(error = %e, "trials: the table was not written");
    }
    go_on(&mut lock);
}

/// The next trial, or the end of them.
fn go_on(sweep: &mut Option<Sweep>) {
    let Some(s) = sweep.as_mut() else { return };
    let next = s.trial + 1;
    *s = Sweep { trial: next, menu: std::mem::take(&mut s.menu), ..Default::default() };
    if next == TRIALS.len() {
        *sweep = None;
        stop("all done");
    }
}

fn write(name: &str, what: What, without: f32, with: f32, each: &[f32]) -> std::io::Result<()> {
    use std::io::Write;
    let Some(path) = larp_core::config::active().compile_journal.clone().map(std::path::PathBuf::into_os_string)
        .and_then(|p| std::path::PathBuf::from(p).parent().map(|d| d.join("trials.csv")))
    else {
        return Ok(());
    };
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    if new {
        writeln!(f, "name,what,without_ms,with_ms,saved_ms,pairs_lowest_first")?;
    }
    let each: Vec<String> = each.iter().map(|v| format!("{v:.1}")).collect();
    writeln!(f, "{name},{what:?},{without:.2},{with:.2},{:.2},{}", without - with, each.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_reads_and_each_kind_does_its_own() {
        let all = parse(
            "# a comment\nhits\tundo\t00000000000000aa 00000000000000ab\nbloom\tskip\t00000000000000b0\n\
             cache\thalf\t00000000000000c0,00000000000000aa\ntrees\tphase\t76, 77\nsmall\tflag\tclutter\nbad line\n",
        );
        assert_eq!(all.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["hits", "bloom", "cache", "trees", "small"]);
        assert_eq!(all[3].phases, [76, 77]);
        // A change of size has a third block, without it again; one with another thing changed in the same frames too.
        let sizes = parse("soft\tsize:1x300\t0.4333\nnone\tsize\t0.1\nnear\tflag\tfar_tight\nboth\tmix:1x300\tsoft;near\n");
        assert_eq!(sizes.iter().map(|t| (t.name.as_str(), t.size(), t.blocks(1))).collect::<Vec<_>>(), [("soft", Some(0.4333), 3), ("near", None, 2), ("both", Some(0.4333), 3)]);
        assert!(sizes.iter().all(|t| !may_keep(t, &sizes)));
        assert_eq!(all[4].flags, ["clutter"]);
        let live = hashes("00000000000000AA, 00000000000000ab and 123");
        assert_eq!(live.len(), 2);
        let out = |t: Option<usize>, odd, h| out_in(&live, t.map(|i| &all[i]), odd, h);
        assert!(out(None, false, 0xaa) && !out(None, false, 0xb0));
        assert!(!out(Some(0), false, 0xaa) && out(Some(1), false, 0xb0) && out(Some(1), false, 0xaa));
        assert!(out(Some(2), true, 0xc0) && !out(Some(2), false, 0xc0) && out(Some(2), false, 0xaa));
        assert!(out(Some(3), false, 0xaa) && !out(Some(3), false, 0xb0));
    }

    #[test]
    fn a_mix_does_what_its_parts_do_and_every_second_phase_takes_turns() {
        let all = parse(
            "lamps\tphase\t84\nsun\thalf_phase\t24 25\nbins\tskip\t00000000000000b0\nsky\thalf\t00000000000000c0\n\
             all\tmix\tlamps; sun;bins ;sky;never\nnested\tmix\tall\n",
        );
        let mix = all.iter().find(|t| t.name == "all").unwrap();
        assert_eq!(mix.parts.len(), 4);
        assert!(all.last().unwrap().parts.is_empty());
        let none = HashSet::new();
        for odd in [false, true] {
            assert!(out_in(&none, Some(mix), odd, 0xb0) && !out_in(&none, Some(mix), odd, 0xaa));
            assert_eq!(out_in(&none, Some(mix), odd, 0xc0), odd);
            assert!(mix.misses(84, odd) && !mix.misses(21, odd));
            assert_eq!((mix.misses(24, odd), all[1].misses(25, odd)), (odd, odd));
        }
    }

    #[test]
    fn a_skipped_phase_comes_back_only_by_its_own_trial() {
        let all = parse("decals\tundo_phase\t74\nlamps\tphase\t21\nboth\tmix\tdecals;lamps\n");
        assert_eq!(all.iter().map(|t| t.brings_back(74)).collect::<Vec<_>>(), [true, false, true]);
        assert!(!all[0].brings_back(21) && !all[1].brings_back(21));
        // (And it leaves out nothing.)
        assert!(!all[0].misses(74, false) && !all[0].misses(74, true) && all[2].misses(21, false));
    }

    #[test]
    fn an_option_reads_and_one_written_badly_is_left_out() {
        let all = parse(
            "queue\toption\tasync_compute_enabled = off > on\nbad\toption\tasync\nboth\tmix\tqueue\n\
             two\toption\twater_quality=default>low; decal_quality=high>low;\nhalf bad\toption\ta=1>2;b\nnone\toption\t;\n",
        );
        let named: Vec<_> = all.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(named, ["queue", "both", "two"]);
        assert_eq!(all[0].options, [["async_compute_enabled", "off", "on"].map(str::to_owned)]);
        assert_eq!(all[1].each().map(|t| t.options.len()).sum::<usize>(), 1);
        let two = [["water_quality", "default", "low"], ["decal_quality", "high", "low"]].map(|o| o.map(str::to_owned));
        assert_eq!(all[2].options, two);
        // Its own pairs and frames, or none where they make no sense.
        let all = parse("a\toption:4x40\tw=1>2\nb\tflag:0x40\tf\nc\tflag:4\tf\nd\tflag:8x9\tf\n");
        assert_eq!(all.iter().map(|t| t.own).collect::<Vec<_>>(), [Some((4, 40)), None, None, None]);
        assert_eq!((all[0].what, all[1].what), (What::Option, What::Flag));
    }

    #[test]
    fn a_scene_that_grows_heavier_saves_nothing_and_a_gain_must_be_clear() {
        // 1 ms more each block: nothing saved but by the last, which has no block behind it.
        let even: Vec<f32> = (0..20).map(|n| 80.0 + n as f32).collect();
        assert_eq!(saved(&even), [vec![0.0; 9], vec![-1.0]].concat());
        assert!(!clear(&saved(&even)));
        // The same with 3 ms saved in each block of the trial.
        let gain: Vec<f32> = even.iter().enumerate().map(|(n, v)| v - 3.0 * (n % 2) as f32).collect();
        assert!(clear(&saved(&gain)));
        assert!(!clear(&[3.0; 7]) && !clear(&[0.9; 20]));
        assert!(!clear(&[[2.0; 7], [-2.0; 7]].concat()) && clear(&[&[2.0; 12][..], &[-2.0; 4]].concat()));
    }

    #[test]
    fn a_trial_without_the_checks_is_never_kept() {
        let all = parse("fast\tflag\tchecks_off\nsafe\tflag\tchecks_on\nboth\tmix\tfast;safe\n");
        assert_eq!(all.iter().map(|t| may_keep(t, &all)).collect::<Vec<_>>(), [false, true, false]);
        let all = parse("keep_fast\tflag\tchecks_off\nsafe\tflag\tchecks_on\nkeep_short\tflag\tjoin\n");
        assert_eq!(all.iter().map(|t| may_keep(t, &all)).collect::<Vec<_>>(), [true, false, true], "those named so alone");
    }

    #[test]
    fn a_trial_that_lowers_the_look_is_never_kept() {
        let all = parse("nearer\tflag\tnearer\nsafe\tflag\tchecks_on\nmore\tmix\tsafe;nearer\nthin\tflag\tclutter\n");
        assert_eq!(all.iter().map(|t| may_keep(t, &all)).collect::<Vec<_>>(), [false, true, false, false]);
        let all = parse("keep_near\tflag\tnearer\nkeep_join\tflag\tjoin\n");
        assert_eq!(all.iter().map(|t| may_keep(t, &all)).collect::<Vec<_>>(), [false, true], "not even when named so");
    }

    #[test]
    fn a_rest_reads_its_frames_and_does_nothing() {
        let all = parse("quiet\trest\t7000\nkeep_long\tflag\tlong_lists\nodd\trest\tsoon\n");
        assert_eq!(all.iter().map(|t| t.rest).collect::<Vec<_>>(), [7000, 0, 0]);
        assert!(all[0].flags.is_empty() && all[0].phases.is_empty() && !may_keep(&all[0], &all) && may_keep(&all[1], &all));
        assert!(!out_in(&HashSet::new(), Some(&all[0]), true, 0xaa) && !all[0].misses(0, true));
    }

    #[test]
    fn a_record_that_comes_again_begins_a_frame() {
        let mut r = Records { seen: Vec::new() };
        let mut frames = 0;
        // Three frames; the second has one phase more (a mirror), the third lacks another.
        for record in [1, 2, 3, 1, 2, 9, 3, 1, 3] {
            frames += u64::from(r.begins(record));
        }
        assert_eq!(frames, 2);
        assert!(one_to_one(LOOK) && one_to_one(LOOK - OFF) && !one_to_one(LOOK * 2) && !one_to_one(0));
    }
}
