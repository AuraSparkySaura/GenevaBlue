//! geneva (22 Dec 2026): one compute program of the title's built by itself, with no title running
//! (`larp build <hash>`).
//!
//! A new graphics driver refuses every saved pipeline (`super::blobs`), and the title waits at its menu
//! for its compute programs. The first start after the change to 32.0.101.9261 had made 1,400 of them in
//! five and a half minutes; the last six were compiled side by side for minutes more and took the
//! 32 GB of the laptop with them. Built here each has the machine, and what it takes is seen.
//!
//! The way is the title's own: the listed creation and its stored program (`super::created`), the same
//! translation and the same entry on disk. So the settings must be those of the runs it is for.

use std::time::Instant;

/// Builds the listed compute program `hash` and waits until its entry is on disk: the seconds it took and
/// how many entries were written (none: the driver took the one there was).
pub fn build(hash: &str) -> Result<(f64, u64), String> {
    let listed = super::created::list();
    if listed.is_empty() {
        return Err("no list of the title's programs in the cache folder".into());
    }
    let one = |l: &&super::created::Listed| matches!(l.shaders.as_slice(), [(stage, h)] if *stage == "compute" && h == hash);
    let Some(found) = listed.iter().find(one) else {
        return Err(format!("none of the {} listed creations is of the compute program {hash}", listed.len()));
    };
    let containers = super::created::containers();
    let (stage, hash) = &found.shaders[0];
    let container = containers.get(hash).ok_or("the program itself is not stored")?;
    // (Before the translation, which goes by what the device can do.)
    crate::host::host().ok_or("no graphics device")?;
    let shader = super::shader(stage, container);
    super::twins::BUILDING.store(true, std::sync::atomic::Ordering::Relaxed);
    let began = Instant::now();
    let made = super::host::HostPipeline::new(&[shader], None, false);
    let took = began.elapsed().as_secs_f64();
    super::blobs::end();
    made.map(|_| (took, super::blobs::written())).ok_or_else(|| format!("not made, after {took:.1} s (see the log)"))
}

/// geneva (26 Dec 2026): puts every translation a run can ask for into the shader cache, with no title running: each of
/// the title's stored programs whole, a pixel program's quad mask variant, and a mesh program's vertices and triangles.
///
/// A translation is made once for each build of the translator, by whatever asks first. A run's start asks for those
/// of the programs earlier runs drew with; the first draw of any other had it made on the title's thread, 0.05 to 0.4 s
/// each: 241 in the 3.5 hours of 26 December, 138 of them in 22 stops of the game, among these its seven longest (up
/// to 1.9 s).
pub(super) fn translations(workers: usize, say: impl Fn(String) + Sync) -> Result<String, String> {
    use larp_shader::emit::MeshPart;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use super::Form;

    crate::host::host().ok_or("no graphics device")?;
    let mut stages: std::collections::HashMap<String, &'static str> = std::collections::HashMap::new();
    for l in super::created::list() {
        stages.extend(l.shaders.into_iter().map(|(stage, hash)| (hash, stage)));
    }
    let containers = super::created::containers();
    // (Those left out of every draw and dispatch are never asked for.)
    let left_out = |hash: &str| u64::from_str_radix(hash, 16).is_ok_and(|h| crate::trial::SKIPPED.contains(&h));
    let mut all: Vec<(&str, &str, &[u8])> = containers
        .iter()
        .filter(|(hash, _)| !left_out(hash))
        .filter_map(|(hash, container)| Some((*stages.get(hash)?, hash.as_str(), container.as_slice())))
        .collect();
    if all.is_empty() {
        return Err("no stored programs in the cache folder".into());
    }
    // The longest first, so that the threads end together.
    all.sort_by_key(|p| std::cmp::Reverse(p.2.len()));
    let before = crate::shader_cache::counts();
    let (next, failed, began) = (AtomicUsize::new(0), AtomicUsize::new(0), Instant::now());
    let slowest = std::sync::Mutex::new((0.0f64, String::new()));
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, 24) {
            s.spawn(|| {
                while let Some(&(stage, hash, container)) = all.get(next.fetch_add(1, Relaxed)) {
                    let replaced = crate::shader_replace::replaces(hash);
                    let forms: &[Form] = match stage {
                        "pixel" if !replaced || crate::shader_replace::patched(hash, stage) => &[Form::Whole, Form::QuadMasked],
                        "mesh" if !replaced => &[Form::Whole, Form::Part(MeshPart::Vertices), Form::Part(MeshPart::Triangles)],
                        _ => &[Form::Whole],
                    };
                    if stage == "compute"
                        && let Ok(Some(false)) | Err(_) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| super::twins::ahead(hash, container)))
                    {
                        failed.fetch_add(1, Relaxed);
                    }
                    for form in forms {
                        let one = Instant::now();
                        let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| form.host(container).is_ok()));
                        failed.fetch_add(usize::from(!made.unwrap_or(false)), Relaxed);
                        let took = one.elapsed().as_secs_f64();
                        let mut slowest = slowest.lock().unwrap_or_else(|e| e.into_inner());
                        if took > slowest.0 {
                            *slowest = (took, format!("{stage} {hash}"));
                        }
                    }
                }
            });
        }
        s.spawn(|| {
            let mut told = Instant::now();
            while next.load(Relaxed) < all.len() {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if told.elapsed().as_secs() >= 20 {
                    told = Instant::now();
                    let made = crate::shader_cache::counts().1 - before.1;
                    say(format!("{:.0} s: {} of {} programs looked at, {made} translated", began.elapsed().as_secs_f64(), next.load(Relaxed), all.len()));
                }
            }
        });
    });
    let (hits, made) = crate::shader_cache::counts();
    let slowest = slowest.into_inner().unwrap_or_else(|e| e.into_inner());
    Ok(format!(
        "{} programs: {} translations there, {} made now, {} not to be had, in {:.0} s (the longest {:.1} s, {})",
        all.len(),
        hits - before.0,
        made - before.1,
        failed.load(Relaxed),
        began.elapsed().as_secs_f64(),
        slowest.0,
        slowest.1
    ))
}

/// Builds the draw pipelines `names` lists, a line each: the entry's name, then its programs as a run's
/// compile journal has them (`<name> [vertex <hash>, pixel <hash>]`). A draw whose pipeline is not there
/// makes it on the thread that asks: at a world's loading that is one after another, a second each, two
/// thousand of them. Here `workers` threads share them.
///
/// With `drawn` those that are there are noted as drawn with (`super::created::note_drawn`): the next starts of the title
/// make them and keep them.
pub(super) fn draws(names: &str, workers: usize, drawn: bool, say: impl Fn(String) + Sync) -> Result<String, String> {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    let (wanted, programs): (HashSet<String>, HashSet<&str>) =
        names.lines().filter_map(|l| l.split_once(' ')).map(|(name, programs)| (name.to_owned(), programs.trim())).unzip();
    if wanted.is_empty() {
        return Err("no names in the file".into());
    }
    let asked = wanted.len();
    super::blobs::WANTED.set(wanted).map_err(|_| "asked twice")?;
    let containers = super::created::containers();
    let listed: Vec<_> = super::created::list()
        .into_iter()
        .filter(|l| {
            let label: Vec<String> = l.shaders.iter().map(|(stage, hash)| format!("{stage} {hash}")).collect();
            programs.contains(format!("[{}]", label.join(", ")).as_str())
        })
        .collect();
    crate::host::host().ok_or("no graphics device")?;
    let (next, built, began) = (AtomicUsize::new(0), AtomicUsize::new(0), Instant::now());
    std::thread::scope(|s| {
        for _ in 0..workers.clamp(1, 24) {
            s.spawn(|| {
                while let Some(l) = listed.get(next.fetch_add(1, Relaxed)) {
                    let shaders: Option<Vec<_>> =
                        l.shaders.iter().map(|(stage, hash)| Some(super::shader(stage, containers.get(hash)?))).collect();
                    let (Some(shaders), Some(graphics)) = (shaders, l.graphics()) else { continue };
                    // And the variant a fading draw takes (`make::Pending::quad_of`).
                    for quad in [false, true] {
                        let make = || super::host::HostPipeline::new(&shaders, Some(&*graphics), quad);
                        let there = super::blobs::unless_on_disk(false, make).0.is_some();
                        built.fetch_add(usize::from(there), Relaxed);
                        if there && drawn {
                            let key = l.key();
                            super::created::note_drawn(&if quad { super::make::quad_key(&key) } else { key });
                        }
                    }
                }
            });
        }
        s.spawn(|| {
            let mut told = Instant::now();
            while next.load(Relaxed) < listed.len() {
                std::thread::sleep(std::time::Duration::from_millis(200));
                if told.elapsed().as_secs() >= 20 {
                    told = Instant::now();
                    let (at, made) = (next.load(Relaxed).min(listed.len()), built.load(Relaxed));
                    say(format!("{:.0} s: {at} of {} creations looked at, {made} pipelines there", began.elapsed().as_secs_f64(), listed.len()));
                }
            }
        });
    });
    super::blobs::end();
    if drawn {
        say(format!("{} noted as drawn with", super::created::save_drawn_now()));
    }
    Ok(format!(
        "{asked} asked for, {} creations of their programs, {} pipelines there, {} newly written, in {:.0} s",
        listed.len(),
        built.load(Relaxed),
        super::blobs::written(),
        began.elapsed().as_secs_f64()
    ))
}
