//! What the card's stages are given, per frame and per render phase of the title's.
//!
//! `pipe_stats = 1` (`pipe_stats`, off when not set): every graphics host list asks the card for
//! its pipeline statistics (a D3D12 query: vertices, primitives, mesh threads and primitives, the
//! primitives that reach the rasteriser, pixel and compute threads) from its opening to its close,
//! with a new query at each change of the title's render phase ([`phase`], called from
//! `crate::cardzones::mark`). The counts are read when the list's run has finished ([`landed`]) and
//! summed by phase; [`report`] gives them per frame, with the host's frame line.
//!
//! It is a measuring tool: it changes nothing the title sees, and costs a query per phase and list.
//!
//! - Graphics lists take `PIPELINE_STATISTICS1`, which has the mesh stage's counts, where the card
//!   keeps them (`D3D12_OPTIONS9.MeshShaderPipelineStatsSupported`), else `PIPELINE_STATISTICS`.
//! - Compute lists are not counted: D3D12 allows this query on direct lists only, and a compute
//!   list with one begun does not close (seen on an Intel Arc 140T). With the title's asynchronous
//!   compute off all of its work is on graphics lists, and the counts are whole.
//! - The layer's own preludes and lists behind are not counted.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// The counts of `D3D12_QUERY_DATA_PIPELINE_STATISTICS1`, in its order.
const FIELDS: usize = 14;
/// The counts of `D3D12_QUERY_DATA_PIPELINE_STATISTICS`: the first of the above.
const FIELDS_NARROW: usize = 11;
const NAMES: [&str; FIELDS] = [
    "input vertices",
    "input primitives",
    "vertex threads",
    "geometry threads",
    "geometry primitives",
    "primitives to the rasteriser",
    "primitives it keeps",
    "pixel threads",
    "hull threads",
    "domain threads",
    "compute threads",
    "amplification threads",
    "mesh threads",
    "mesh primitives",
];
const IN_PRIMS: usize = 1;
const KEPT: usize = 6;
const PIXELS: usize = 7;
const COMPUTE: usize = 10;
const MESH_PRIMS: usize = 13;

/// Queries a list holds: one per stretch of a phase. Past that the last query takes the rest of the
/// list, under the phase it began in.
const MOST: usize = 96;

/// A phase of the title's by its name; `None`: recorded before the list's first mark.
type Phase = Option<&'static str>;
type Counts = [u64; FIELDS];

/// Counts since the last report, by phase.
static BY_PHASE: Mutex<Option<HashMap<Phase, Counts>>> = Mutex::new(None);
/// Lists read since the last report.
static LISTS: AtomicU64 = AtomicU64::new(0);

fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::config::active().pipe_stats.unwrap_or(false);
        if on {
            tracing::info!(mesh_counts = with_mesh(), "pipeline statistics: counted per host list and phase (pipe_stats=1)");
        }
        on
    })
}

/// Whether graphics lists can take the form with the mesh stage's counts.
fn with_mesh() -> bool {
    static MESH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *MESH.get_or_init(|| {
        let Some(host) = crate::host::host() else { return false };
        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS9::default();
        // SAFETY: a plain query of the device into a struct of ours, of the size given.
        unsafe {
            host.device
                .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS9, (&raw mut o).cast(), size_of_val(&o) as u32)
                .is_ok()
                && o.MeshShaderPipelineStatsSupported.as_bool()
        }
    })
}

/// One list's queries and where they are read.
struct Q {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    at: *const u64,
    /// `PIPELINE_STATISTICS1` ([`FIELDS`] counts) or `PIPELINE_STATISTICS` ([`FIELDS_NARROW`]).
    wide: bool,
    /// The phase of each query begun in the recording now open or last closed.
    phases: Vec<Phase>,
}

// SAFETY: the pointer is into a mapped read-back buffer the struct owns.
unsafe impl Send for Q {}

/// A host list's queries.
#[derive(Default)]
pub(crate) struct OnList {
    q: Mutex<Option<Q>>,
    /// A query is begun in the recording now open, and not ended.
    begun: AtomicBool,
    /// Ended and resolved: the counts land with the list's run.
    closed: AtomicBool,
    /// The phase the open query counts ([`key`]; 0: none).
    now: AtomicU64,
}

/// What stands for a phase in [`OnList::now`]: never 0.
fn key(scope: Phase) -> u64 {
    scope.map_or(1, |s| s.as_ptr() as u64 + 2)
}

fn made(wide: bool) -> Option<Q> {
    let device = &crate::host::host()?.device;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: (MOST * FIELDS * 8) as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let kind = if wide { D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1 } else { D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS };
    let mut at = std::ptr::null_mut();
    // SAFETY: plain object creation; a read-back buffer may stay mapped.
    unsafe {
        device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: kind, Count: MOST as u32, NodeMask: 0 }, &mut heap).ok()?;
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        back.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
    }
    Some(Q { heap: heap?, back: back?, at: at.cast(), wide, phases: Vec::with_capacity(MOST) })
}

fn query_type(wide: bool) -> D3D12_QUERY_TYPE {
    if wide { D3D12_QUERY_TYPE_PIPELINE_STATISTICS1 } else { D3D12_QUERY_TYPE_PIPELINE_STATISTICS }
}

fn stride(wide: bool) -> usize {
    if wide { FIELDS } else { FIELDS_NARROW }
}

/// The list was opened for recording (`kind`: `crate::allocators`): its first query begins.
pub(crate) fn begin(list: &ID3D12GraphicsCommandList, kind: usize, on_list: &OnList) {
    if !on() || kind != crate::allocators::DIRECT {
        return;
    }
    let wide = with_mesh();
    let mut q = on_list.q.lock().unwrap_or_else(|e| e.into_inner());
    if q.as_ref().is_none_or(|q| q.wide != wide) {
        *q = made(wide);
    }
    let Some(q) = q.as_mut() else { return };
    q.phases.clear();
    q.phases.push(None);
    // SAFETY: an open list, the query heap of its own.
    unsafe { list.BeginQuery(&q.heap, query_type(q.wide), 0) };
    on_list.now.store(key(None), Relaxed);
    on_list.begun.store(true, Relaxed);
    on_list.closed.store(false, Relaxed);
}

/// Work of the title's phase `scope` is about to be recorded into the list: a new query where the
/// phase changed.
#[inline(always)]
pub(crate) fn phase(list: &ID3D12GraphicsCommandList, on_list: &OnList, scope: Phase) {
    let key = key(scope);
    if on_list.now.load(Relaxed) == key || !on_list.begun.load(Relaxed) {
        return;
    }
    let mut q = on_list.q.lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = q.as_mut() else { return };
    let at = q.phases.len();
    if at >= MOST {
        return;
    }
    on_list.now.store(key, Relaxed);
    // SAFETY: an open list with query `at - 1` begun in it; its own heap.
    unsafe {
        list.EndQuery(&q.heap, query_type(q.wide), at as u32 - 1);
        list.BeginQuery(&q.heap, query_type(q.wide), at as u32);
    }
    q.phases.push(scope);
}

/// The list is about to close: its last query ends and all are copied to its read-back buffer.
pub(crate) fn end(list: &ID3D12GraphicsCommandList, on_list: &OnList) {
    if !on_list.begun.swap(false, Relaxed) {
        return;
    }
    let q = on_list.q.lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = q.as_ref() else { return };
    let n = q.phases.len() as u32;
    // SAFETY: an open list with query `n - 1` begun in it; its own heap and buffer.
    unsafe {
        list.EndQuery(&q.heap, query_type(q.wide), n - 1);
        list.ResolveQueryData(&q.heap, query_type(q.wide), 0, n, &q.back, 0);
    }
    on_list.closed.store(true, Relaxed);
}

/// The list's run has finished: its counts are added, by phase.
pub(crate) fn landed(on_list: &OnList) {
    if !on_list.closed.swap(false, Relaxed) {
        return;
    }
    let q = on_list.q.lock().unwrap_or_else(|e| e.into_inner());
    let Some(q) = q.as_ref() else { return };
    let step = stride(q.wide);
    // SAFETY: the mapped buffer the finished run resolved one record per phase into.
    let all = unsafe { std::slice::from_raw_parts(q.at, step * q.phases.len()) };
    let mut by = BY_PHASE.lock().unwrap_or_else(|e| e.into_inner());
    add(by.get_or_insert_with(HashMap::new), &q.phases, all, step);
    LISTS.fetch_add(1, Relaxed);
}

/// Adds a list's records (`step` counts each, one per entry of `phases`) to the sums by phase.
fn add(by: &mut HashMap<Phase, Counts>, phases: &[Phase], all: &[u64], step: usize) {
    for (phase, counts) in phases.iter().zip(all.chunks(step)) {
        let sums = by.entry(*phase).or_insert([0; FIELDS]);
        for (s, &c) in sums.iter_mut().zip(counts) {
            *s += c;
        }
    }
}

/// The counts since the last call, per frame over `frames`: the frame's, then the phases by their
/// pixel and compute threads; `None` when off or nothing was read.
pub(crate) fn report(frames: f64) -> Option<String> {
    if !on() {
        return None;
    }
    let lists = LISTS.swap(0, Relaxed);
    let by = BY_PHASE.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
    (lists > 0).then(|| line(lists, by, frames))
}

/// [`report`]'s line for `lists` lists and their sums over `frames` frames.
fn line(lists: u64, by: HashMap<Phase, Counts>, frames: f64) -> String {
    use std::fmt::Write;
    let frames = frames.max(1.0);
    let mut total = [0u64; FIELDS];
    for counts in by.values() {
        for (t, c) in total.iter_mut().zip(counts) {
            *t += c;
        }
    }
    let mut line = format!("pipeline statistics per frame ({:.1} lists):", lists as f64 / frames);
    for (name, &s) in NAMES.iter().zip(&total) {
        let _ = write!(line, " {name} {:.0};", s as f64 / frames);
    }
    let mut phases: Vec<_> = by.into_iter().collect();
    // (by weight, then by name: the same order from the same counts)
    phases.sort_by_key(|(phase, c)| (std::cmp::Reverse(c[PIXELS] + c[COMPUTE]), *phase));
    line.push_str(" | BY PHASE (thousands a frame: pixel threads, compute threads, primitives kept, mesh primitives, input primitives):");
    for (phase, c) in phases.iter().take(24) {
        let k = |i: usize| c[i] as f64 / frames / 1000.0;
        let _ = write!(
            line,
            " [{}: {:.0} px, {:.0} cs, {:.0} kept, {:.0} mesh, {:.0} in]",
            phase.unwrap_or("before a phase"),
            k(PIXELS),
            k(COMPUTE),
            k(KEPT),
            k(MESH_PRIMS),
            k(IN_PRIMS)
        );
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_summed_by_phase_whatever_their_width() {
        let mut by = HashMap::new();
        // Two records of the narrow form: before a phase, then "lighting".
        let mut narrow = vec![0u64; 2 * FIELDS_NARROW];
        narrow[PIXELS] = 5;
        narrow[FIELDS_NARROW + COMPUTE] = 7;
        add(&mut by, &[None, Some("lighting")], &narrow, FIELDS_NARROW);
        // One of the wide form, the same phase again.
        let mut wide = vec![0u64; FIELDS];
        wide[COMPUTE] = 3;
        wide[MESH_PRIMS] = 11;
        add(&mut by, &[Some("lighting")], &wide, FIELDS);
        assert_eq!(by[&None][PIXELS], 5);
        assert_eq!(by[&Some("lighting")][COMPUTE], 10);
        assert_eq!(by[&Some("lighting")][MESH_PRIMS], 11);
        // The narrow form has no mesh counts: nothing of its next record is read as one.
        assert_eq!(by[&None][MESH_PRIMS], 0);
    }

    #[test]
    fn a_short_read_back_adds_only_what_it_holds() {
        let mut by = HashMap::new();
        add(&mut by, &[None, Some("a"), Some("b")], &[1; FIELDS], FIELDS);
        assert_eq!(by.len(), 1, "phases past the records are left out");
    }

    #[test]
    fn the_line_gives_counts_per_frame_and_the_heaviest_phase_first() {
        let mut by: HashMap<Phase, Counts> = HashMap::new();
        let mut light = [0u64; FIELDS];
        light[COMPUTE] = 8_000;
        let mut hud = [0u64; FIELDS];
        hud[PIXELS] = 2_000;
        by.insert(Some("hud"), hud);
        by.insert(Some("lighting"), light);
        let text = line(4, by, 2.0);
        assert!(text.starts_with("pipeline statistics per frame (2.0 lists):"), "{text}");
        assert!(text.contains(" compute threads 4000;"), "{text}");
        assert!(text.contains(" pixel threads 1000;"), "{text}");
        let (lighting, hud) = (text.find("[lighting:").unwrap(), text.find("[hud:").unwrap());
        assert!(lighting < hud, "{text}");
        assert!(text.contains("[lighting: 0 px, 4 cs,"), "{text}");
    }

    #[test]
    fn no_frames_counts_as_one() {
        let text = line(3, HashMap::new(), 0.0);
        assert!(text.starts_with("pipeline statistics per frame (3.0 lists):"), "{text}");
    }

    #[test]
    fn a_phase_key_is_never_the_empty_one() {
        assert_ne!(key(None), 0);
        assert_ne!(key(Some("lighting")), 0);
        assert_ne!(key(None), key(Some("lighting")));
    }
}
