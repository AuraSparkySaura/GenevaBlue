//! geneva (23 Dec 2026): mesh pipelines drawn without the card's mesh stage (`arc_plain_mesh = 1`; off when
//! not set).
//!
//! The Arc 140T empties its mesh stage whenever the mesh program changes (`crate::mesh_rest`), and the title
//! changes it some 550 times a frame. Its mesh programs need no such stage: lane n of a group of 128 puts out
//! vertex n and triangle n alone, and none of them shares memory within the group. Here a draw of one is
//!
//! - a dispatch of its groups that writes their triangles as indices (`larp_shader::emit::MeshPart::Triangles`),
//!   ahead of the list the draw is in: those of all the list's draws side by side, one wait behind them;
//! - an indexed draw whose vertex program is the rest of the mesh program (`MeshPart::Vertices`), with the
//!   same pixel program and state. The order of the triangles is the mesh pipeline's: by group, then by lane.
//!
//! 64 draws whose programs alternate, on the card alone (microseconds; driver 32.0.101.9261):
//!
//! | program | groups a draw | mesh stage | the vertices computed ahead too | this |
//! |---|---|---|---|---|
//! | light | 4, 16, 48 | 174, 271, 438 | 40, 238, 790 | 22, 135, 390 |
//! | middle | 4, 16, 48 | 271, 351, 676 | 108, 746, 2178 | 37, 135, 420 |
//! | heavy | 4, 16, 48 | 492, 953, 1760 | 288, 1406, 3930 | 117, 300, 837 |
//!
//! With `arc_native_models` the triangles of all of them come from one program of ours, and the draws of indirect
//! records go the same way (`crate::native`); what follows is for the draws that do not.
//!
//! What stays with the mesh stage: a draw in a list that may have written memory before it (the dispatch would
//! come too early), one of more than [`MOST`] groups, one the title gives as an indirect record, and a pipeline
//! whose stand-in has no saved build (a run compiles none: `larp load-listed --refresh` does). The trial flag
//! `no_plain` gives all of them back to it for its turns.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::pipeline::Shader;
use crate::pipeline::host::{GraphicsState, HostPipeline};

/// The groups a draw may have here: beyond, the mesh stage is as fast.
pub(crate) const MOST: u32 = 2048;
/// The bytes of a group's indices.
pub(crate) const GROUP: u64 = larp_shader::emit::MESH_LANES as u64 * 12;
/// The indices of a group.
pub(crate) const INDICES: u32 = larp_shader::emit::MESH_LANES * 3;

/// Whether mesh pipelines get their stand-ins: asked for, and a list knows what was written in it.
pub(crate) fn asked() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = larp_core::config::active().arc_plain_mesh.unwrap_or(false) && crate::indirect::ahead_on();
        tracing::info!(on, "mesh pipelines drawn by vertex programs, their triangles made ahead of the list (arc_plain_mesh)");
        on
    })
}

/// Whether draws take them now.
pub(crate) fn on() -> bool {
    static OFF: crate::trial::Quick = crate::trial::Quick::new("no_plain");
    asked() && !OFF.on()
}

/// The pipelines whose stand-ins are compiled where they have no saved build, by the names of their programs
/// (`[mesh <hash>, pixel <hash>]`); a title's run never sets it.
static WANTED: OnceLock<HashSet<String>> = OnceLock::new();

/// From `names`, lines with such a name in each, as a run's compile journal has them.
pub(crate) fn want(names: &str) -> usize {
    WANTED.get_or_init(|| names.lines().filter_map(named).map(str::to_owned).collect()).len()
}

fn named(line: &str) -> Option<&str> {
    let line = &line[line.find("[mesh ")?..];
    Some(&line[..=line.find(']')?])
}

/// Whether the triangles of a submission's lists are made together ([`rows`]), and not each list's just ahead
/// of it: while the flag `join` is on (24 Dec 2026: not by itself before it has run on its own in the title).
pub(crate) fn joined() -> bool {
    static ON: crate::trial::Quick = crate::trial::Quick::new("join");
    ON.on()
}

/// What a list says of itself as it is submitted ([`rows`]).
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Says {
    /// It has triangles to be made, some by programs that read textures.
    pub(crate) has: bool,
    pub(crate) textures: bool,
    /// Something is copied on the card just ahead of it, which its triangles may read.
    pub(crate) led: bool,
    /// It may write memory; it waits; it waits behind what it may have written.
    pub(crate) stores: bool,
    pub(crate) waits: bool,
    pub(crate) waits_behind: bool,
    /// It has models drawn by programs of our own (`crate::native`).
    pub(crate) models: bool,
    /// The title's view heap of its models (0: it has none), and the groups to keep room for (`crate::native`).
    pub(crate) heap: usize,
    pub(crate) room: u32,
}

/// geneva (24 Dec 2026): for each of a submission's `lists` the one ahead of which its triangles are made.
///
/// Made list by list they took 57 lists of ours a frame, about 100 us each: the card runs dry at the wait before
/// them and again at the one behind, for five small dispatches. A row of lists has them made at once ahead of its
/// first. A list goes into the row as long as nothing its triangles read may have changed since the row began: no
/// list of the row wrote memory the title then waited for (what it did not wait for it cannot read either:
/// `HostList::reads_its_own`), none waited where they read textures (whose layouts a wait may change), and
/// nothing is copied for it, or for one between, just before it runs. Nor may a list since the row began have written known memory its
/// records are in (`over(first, this)`); and the models of a row share a view heap, and room.
pub(crate) fn rows(lists: &[Says], over: impl Fn(usize, usize) -> bool) -> Vec<Option<usize>> {
    #[derive(Default)]
    struct Row {
        first: Option<usize>,
        stored: bool,
        waited: bool,
        behind: bool,
        led: bool,
        heap: usize,
        room: u32,
    }
    let mut row = Row::default();
    lists
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let behind = row.behind || (row.stored && l.waits);
            if l.has {
                let other = l.heap != 0 && row.heap != 0 && l.heap != row.heap;
                let full = l.room != 0 && row.room + l.room > crate::native::ROW_ROOM;
                let why = [row.first.is_none(), behind, l.led || row.led, l.textures && row.waited, other || full]
                    .iter()
                    .position(|w| *w)
                    .or_else(|| row.first.filter(|&first| over(first, i)).map(|_| 5));
                if let Some(why) = why {
                    ROWS[why].fetch_add(1, Relaxed);
                    row = Row { first: Some(i), ..Default::default() };
                } else {
                    ROWS[6].fetch_add(1, Relaxed);
                }
                row.room += l.room;
                if l.heap != 0 {
                    row.heap = l.heap;
                }
            } else {
                row.led |= l.led;
            }
            row.behind |= l.waits_behind || (row.stored && l.waits);
            row.stored |= l.stores;
            row.waited |= l.waits;
            row.first.filter(|_| l.has)
        })
        .collect()
}

/// A list was put at place `at` of a submission's, ahead of run `run`: where the later runs start (`firsts`) and
/// the groups end (`ends`) moves with it.
pub(crate) fn moved_by_one(at: usize, run: usize, firsts: &mut [usize], ends: &mut [usize]) {
    for first in firsts.iter_mut().skip(run + 1) {
        *first += 1;
    }
    for end in ends.iter_mut().filter(|end| **end > at) {
        *end += 1;
    }
}

/// Rows begun: the first of a submission, behind a store, behind a copy, for textures, for another heap or room, over
/// known memory written; lists that joined one.
static ROWS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// What stands for a mesh pipeline.
pub(crate) struct Plain {
    /// Its vertices and pixels.
    pub(crate) draw: HostPipeline,
    /// What the layer's own programs need to make its triangles (`crate::native`).
    pub(crate) model: Option<crate::native::Model>,
    /// The title's program for them.
    made: Option<Made>,
}

/// A mesh program's own triangles.
struct Made {
    /// Its triangles; one for all pipelines of a mesh program.
    triangles: Arc<HostPipeline>,
    /// The root parameters of the triangles' views, each with the draw's that holds the same.
    views: Vec<(u32, u32)>,
    /// The parameter of the triangles' words, the draw's, and which of the draw's each is.
    words: Option<(u32, u32, Vec<Option<u32>>)>,
    /// The parameter of the indices.
    out: u32,
    /// Its triangles' program reads textures.
    textures: bool,
}

/// The stand-in of the pipeline of `mesh`, `pixel` and `g`; none where its program has no such parts or no
/// build of them is saved.
pub(crate) fn make(mesh: &Arc<Shader>, pixel: Option<&Arc<Shader>>, g: &GraphicsState, quad: bool) -> Option<Box<Plain>> {
    if !asked() {
        return None;
    }
    let all: Vec<&Arc<Shader>> = std::iter::once(mesh).chain(pixel).collect();
    let wanted = WANTED.get().is_some_and(|w| w.contains(&format!("{all:?}")));
    let missing = |why: &str| {
        if wanted {
            tracing::warn!(pipeline = ?all, quad, "plain mesh: a stand-in asked for is not to be had, {why}");
        }
    };
    let Some([vertices, triangles]) = mesh.parts() else {
        missing("its program has no such parts");
        return None;
    };
    let both = || {
        // (Both asked for, also where a run at its menu only sees to their builds.)
        let own = triangles_of(triangles);
        let mut shaders = vec![vertices.clone()];
        shaders.extend(pixel.cloned());
        let Some(draw) = HostPipeline::new(&shaders, Some(&g.for_triangles()), quad) else {
            // (At the menu one that has its build on disk is passed over: nothing is missing then.)
            if !crate::pipeline::passed_over() {
                missing("its vertices make no pipeline with the pixel program");
            }
            return None;
        };
        let model = draw.stages.first().and_then(|d| crate::native::Model::of(&mesh.hash, d, triangles.translated()?));
        if own.is_none() && model.is_none() {
            missing("its triangles make no pipeline, and it is no model of the file");
            return None;
        }
        let made = own.and_then(|own| Made::join(&draw, own));
        if made.is_none() && model.is_none() {
            tracing::warn!(mesh = %mesh.hash, "plain mesh: its triangles read what its vertices do not, no stand-in");
            return None;
        }
        Some(Plain { draw, model, made })
    };
    let plain = if wanted {
        both()
    } else {
        crate::pipeline::saved_alone(both)
    };
    COUNTS[usize::from(plain.is_none())].fetch_add(1, Relaxed);
    plain.map(Box::new)
}

fn triangles_of(shader: &Arc<Shader>) -> Option<Arc<HostPipeline>> {
    static MADE: Mutex<Option<HashMap<String, Weak<HostPipeline>>>> = Mutex::new(None);
    let there = |m: &Option<HashMap<String, Weak<HostPipeline>>>| m.as_ref()?.get(&shader.hash)?.upgrade();
    if let Some(p) = there(&MADE.lock().unwrap_or_else(|e| e.into_inner())) {
        return Some(p);
    }
    let made = Arc::new(HostPipeline::new(std::slice::from_ref(shader), None, false)?);
    let mut all = MADE.lock().unwrap_or_else(|e| e.into_inner());
    // (another thread's, made meanwhile)
    if let Some(p) = there(&all) {
        return Some(p);
    }
    all.get_or_insert_with(HashMap::new).insert(shader.hash.clone(), Arc::downgrade(&made));
    Some(made)
}

impl Plain {
    /// Its triangles can be made by the title's own program, and that reads textures.
    pub(crate) fn has_own(&self) -> bool {
        self.made.is_some()
    }

    pub(crate) fn textures(&self) -> bool {
        self.made.as_ref().is_some_and(|m| m.textures)
    }
}

impl Made {
    fn join(draw: &HostPipeline, triangles: Arc<HostPipeline>) -> Option<Made> {
        let (d, t) = (draw.stages.first()?, triangles.stages.first()?);
        let (views, out) = views_of(
            [&t.root_cbvs, &t.root_srvs, &t.root_uavs],
            [&d.root_cbvs, &d.root_srvs, &d.root_uavs],
        )?;
        let words = match t.user_data {
            None => None,
            Some((param, count)) => {
                let (from, _) = d.user_data?;
                let theirs = &d.translated().host.user_data;
                let mut picks = vec![None; count as usize];
                for u in &t.translated().host.user_data {
                    let same = theirs.iter().find(|v| (v.slot, v.root, v.dword) == (u.slot, u.root, u.dword))?;
                    *picks.get_mut(u.index as usize)? = Some(same.index);
                }
                Some((param, from, picks))
            }
        };
        let textures = t.translated().host.textures;
        Some(Made { triangles, views, words, out, textures })
    }
}

/// Root views as a stage has them: the title's parameter (or the layer's slot), the host's.
type Views<'a> = [&'a Vec<(u8, u32)>; 3];

/// Per root view (constants, shader resources, unordered access) of the triangles' program the draw's of the
/// same slot, and the parameter of the indices; none where the draw lacks one.
fn views_of(triangles: Views, draw: Views) -> Option<(Vec<(u32, u32)>, u32)> {
    let (mut views, mut out) = (Vec::new(), None);
    for (kind, (ours, theirs)) in triangles.into_iter().zip(draw).enumerate() {
        for &(slot, param) in ours {
            if kind == 2 && slot == larp_shader::emit::SLOT_TRIANGLES {
                out = Some(param);
                continue;
            }
            views.push((param, theirs.iter().find(|v| v.0 == slot)?.1));
        }
    }
    Some((views, out?))
}

/// A root argument other than words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum View {
    Srv(u64),
    Cbv(u64),
    Uav(u64),
    Table(u64),
}

/// A root argument of the draw as the list has it.
pub(crate) enum Has<'a> {
    Nothing,
    View(View),
    Words(&'a [u32]),
}

/// One draw's dispatch.
struct Pass {
    heaps: usize,
    triangles: Arc<HostPipeline>,
    views: Range<usize>,
    words: Option<(u32, Range<usize>)>,
    out: (u32, u64),
    groups: u32,
}

type Heaps = ([Option<ID3D12DescriptorHeap>; 2], usize);

/// The dispatches ahead of a list, and the memory of their indices: until the list is done with.
#[derive(Default)]
pub(crate) struct Passes {
    /// The draws whose triangles the layer's own programs make.
    pub(crate) natives: crate::native::Natives,
    /// The view heaps the draws had, and the title's names of the last.
    heaps: Vec<Heaps>,
    heaps_of: [usize; 2],
    passes: Vec<Pass>,
    views: Vec<(u32, View)>,
    words: Vec<u32>,
    rooms: Vec<Room>,
    used: u64,
    textures: bool,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Passes {}

/// Where a draw's indices lie: the host address and size of the buffer, and the bytes before them.
#[derive(Clone, Copy)]
pub(crate) struct Place {
    pub(crate) room: u64,
    pub(crate) size: u32,
    pub(crate) at: u64,
}

impl Passes {
    pub(crate) fn is_empty(&self) -> bool {
        self.passes.is_empty()
    }

    /// One of them reads textures.
    pub(crate) fn textures(&self) -> bool {
        self.textures
    }

    /// Room for the triangles of `groups` groups.
    fn place(&mut self, groups: u32) -> Option<Place> {
        let bytes = u64::from(groups) * GROUP;
        if self.rooms.last().is_none_or(|r| self.used + bytes > r.size) {
            self.rooms.push(Room::take(bytes)?);
            self.used = 0;
        }
        let room = self.rooms.last()?;
        let at = self.used;
        self.used += bytes;
        Some(Place { room: room.gpu, size: room.size as u32, at })
    }

    /// The dispatch of a draw of `groups` groups with `plain`, whose arguments the list `has`; the view heaps of
    /// the title `names`, given by `heaps` where they are others than the draw's before. Where the indices will
    /// be; none, and no dispatch, without an argument it needs or without memory.
    pub(crate) fn add<'a>(
        &mut self,
        plain: &Plain,
        groups: u32,
        names: [usize; 2],
        heaps: impl FnOnce() -> Heaps,
        has: impl Fn(u32) -> Has<'a>,
    ) -> Option<Place> {
        let plain = plain.made.as_ref()?;
        if !plain.views.iter().all(|&(_, draws)| matches!(has(draws), Has::View(_))) {
            return None;
        }
        let had = match &plain.words {
            Some((_, draws, _)) => match has(*draws) {
                Has::Words(w) => w,
                _ => return None,
            },
            None => &[],
        };
        let place = self.place(groups)?;
        if self.heaps.is_empty() || self.heaps_of != names {
            self.heaps.push(heaps());
            self.heaps_of = names;
        }
        let from = self.views.len();
        self.views.extend(plain.views.iter().filter_map(|&(ours, draws)| match has(draws) {
            Has::View(v) => Some((ours, v)),
            _ => None,
        }));
        let words = plain.words.as_ref().map(|(ours, _, picks)| {
            let start = self.words.len();
            self.words.extend(picks.iter().map(|p| p.and_then(|i| had.get(i as usize)).copied().unwrap_or(0)));
            (*ours, start..self.words.len())
        });
        self.passes.push(Pass {
            heaps: self.heaps.len() - 1,
            triangles: plain.triangles.clone(),
            views: from..self.views.len(),
            words,
            out: (plain.out, place.room + place.at),
            groups,
        });
        self.textures |= plain.textures;
        COUNTS[2].fetch_add(1, Relaxed);
        COUNTS[3].fetch_add(u64::from(groups), Relaxed);
        Some(place)
    }

    /// Records the dispatches into `list`, one of the layer's own that runs just before theirs.
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList) {
        let (mut heaps, mut root, mut pso) = (usize::MAX, 0, 0);
        for p in &self.passes {
            let t = &*p.triangles;
            // SAFETY: an open list; the heaps, pipelines and memory live until the list whose draws they are for
            // has run (its arguments' memory too: the draws have the same).
            unsafe {
                if p.heaps != heaps {
                    let (h, n) = &self.heaps[p.heaps];
                    if *n > 0 {
                        list.SetDescriptorHeaps(&h[..*n]);
                    }
                    (heaps, root) = (p.heaps, 0);
                }
                if t.root.as_raw() as usize != root {
                    list.SetComputeRootSignature(&t.root);
                    root = t.root.as_raw() as usize;
                }
                if t.pso.as_raw() as usize != pso {
                    list.SetPipelineState(&t.pso);
                    pso = t.pso.as_raw() as usize;
                }
                for &(param, view) in &self.views[p.views.clone()] {
                    match view {
                        View::Srv(at) => list.SetComputeRootShaderResourceView(param, at),
                        View::Cbv(at) => list.SetComputeRootConstantBufferView(param, at),
                        View::Uav(at) => list.SetComputeRootUnorderedAccessView(param, at),
                        View::Table(ptr) => list.SetComputeRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr }),
                    }
                }
                if let Some((param, words)) = &p.words {
                    let words = &self.words[words.clone()];
                    list.SetComputeRoot32BitConstants(*param, words.len() as u32, words.as_ptr().cast(), 0);
                }
                list.SetComputeRootUnorderedAccessView(p.out.0, p.out.1);
                list.Dispatch(p.groups, 1, 1);
            }
        }
    }

    /// The list is done with them.
    pub(crate) fn clear(&mut self) {
        self.natives.clear();
        self.heaps.clear();
        self.passes.clear();
        self.views.clear();
        self.words.clear();
        self.used = 0;
        self.textures = false;
        if !self.rooms.is_empty() {
            let gone = SPARE.lock().unwrap_or_else(|e| e.into_inner()).append(&mut self.rooms);
            COUNTS[4].fetch_sub(gone.iter().map(|r| r.size).sum(), Relaxed);
        }
    }
}

/// Card memory for the indices of a list's draws; kept for the next list.
struct Room {
    /// (none in a test)
    _buffer: Option<ID3D12Resource>,
    gpu: u64,
    size: u64,
}

/// The size of one, unless a draw needs more.
const ROOM: u64 = 256 << 10;

struct Spare(Vec<Room>);
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Spare {}
impl Spare {
    /// `rooms` of a list the card is done with join them. Those over [`IDLE`], longest unused first: to be let go.
    /// (Until 24 Dec 2026 none ever went, and only one of the very size was taken again: 96 MB became 333 in 80 minutes.)
    #[must_use]
    fn append(&mut self, rooms: &mut Vec<Room>) -> Vec<Room> {
        self.0.append(rooms);
        let mut over = self.0.iter().map(|r| r.size).sum::<u64>().saturating_sub(IDLE);
        let mut n = 0;
        while over > 0 {
            over = over.saturating_sub(self.0[n].size);
            n += 1;
        }
        self.0.drain(..n).collect()
    }

    /// The smallest of at least `size` bytes, the last used of those.
    fn take(&mut self, size: u64) -> Option<Room> {
        let (i, _) = self.0.iter().enumerate().rev().filter(|(_, r)| r.size >= size).min_by_key(|(_, r)| r.size)?;
        Some(self.0.remove(i))
    }
}

/// The most bytes of rooms no list has.
const IDLE: u64 = 96 << 20;

static SPARE: Mutex<Spare> = Mutex::new(Spare(Vec::new()));

impl Room {
    fn take(bytes: u64) -> Option<Room> {
        let size = bytes.max(ROOM).next_power_of_two();
        if let Some(room) = SPARE.lock().unwrap_or_else(|e| e.into_inner()).take(size) {
            return Some(room);
        }
        let buffer = crate::heaps::buffer(
            &crate::host::host()?.device,
            crate::heaps::Kind::Card,
            crate::hostmem::Pool::Bind,
            size,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )?;
        crate::host::name(&buffer, || format!("triangles {size:#x}"));
        COUNTS[4].fetch_add(size, Relaxed);
        // SAFETY: a live buffer.
        let gpu = unsafe { buffer.GetGPUVirtualAddress() };
        Some(Room { _buffer: Some(buffer), gpu, size })
    }
}

/// Stand-ins made, and not; draws and groups drawn so; bytes of index memory; mesh draws left to the mesh
/// stage: their list may have written what they read, no stand-in, too many groups or no memory.
static COUNTS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

/// Why a mesh draw is left to the mesh stage.
#[derive(Clone, Copy)]
pub(crate) enum Left {
    Stored = 5,
    None = 6,
    Room = 7,
    /// Behind constants copied on the card in the same list.
    Copied = 8,
}

pub(crate) fn left(why: Left) {
    COUNTS[why as usize].fetch_add(1, Relaxed);
}

/// Lists cut for their triangles ([`crate::list`] `cut_for_triangles`); the title's direct mesh draws by their
/// groups: 1, 2, to 4, to 8, to 16, to 32, to 64, more; and the groups of each kind.
static CUTS: AtomicU64 = AtomicU64::new(0);
static SIZES: [[AtomicU64; 2]; 8] = [const { [const { AtomicU64::new(0) }; 2] }; 8];

pub(crate) fn cut() {
    CUTS.fetch_add(1, Relaxed);
}

/// The title draws a mesh of `groups` groups.
pub(crate) fn of_size(groups: u32) {
    let at = (groups.max(1).next_power_of_two().trailing_zeros() as usize).min(7);
    SIZES[at][0].fetch_add(1, Relaxed);
    SIZES[at][1].fetch_add(u64::from(groups), Relaxed);
}

/// The log's line, for `frames` frames since the last.
pub(crate) fn report(frames: f64) {
    if !asked() {
        return;
    }
    static LAST: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];
    let now: [u64; 9] = std::array::from_fn(|i| COUNTS[i].load(Relaxed));
    let a = |i: usize| (now[i] - LAST[i].swap(now[i], Relaxed)) as f64 / frames;
    tracing::info!(
        "plain mesh draws a frame: {:.0} of {:.0} groups; left to the mesh stage {:.0} behind a store, {:.0} \
         behind copied constants, {:.0} without a stand-in, {:.0} too large; {} stand-ins made, {} refused, {} MB for triangles",
        a(2),
        a(3),
        a(5),
        a(8),
        a(6),
        a(7),
        now[0],
        now[1],
        now[4] >> 20
    );
    static SIZES_LAST: [[AtomicU64; 2]; 8] = [const { [const { AtomicU64::new(0) }; 2] }; 8];
    static CUTS_LAST: AtomicU64 = AtomicU64::new(0);
    let sizes: Vec<String> = ["1", "2", "to 4", "to 8", "to 16", "to 32", "to 64", "more"]
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let [draws, groups] = [0, 1].map(|k| {
                let now = SIZES[i][k].load(Relaxed);
                (now - SIZES_LAST[i][k].swap(now, Relaxed)) as f64 / frames
            });
            format!("{name}: {draws:.0} ({groups:.0})")
        })
        .collect();
    let cuts = CUTS.load(Relaxed);
    let cuts = (cuts - CUTS_LAST.swap(cuts, Relaxed)) as f64 / frames;
    tracing::info!("plain mesh: the title's direct mesh draws a frame by their groups, and the groups of each kind: {}; {cuts:.1} lists cut for their triangles", sizes.join(", "));
    static ROWS_LAST: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
    let r: [f64; 7] = std::array::from_fn(|i| {
        let now = ROWS[i].load(Relaxed);
        (now - ROWS_LAST[i].swap(now, Relaxed)) as f64 / frames
    });
    tracing::info!(
        "plain mesh rows a frame: {:.1} begun by the first of a submission, {:.1} behind a store, {:.1} behind a copy, \
         {:.1} for textures, {:.1} for another heap or room, {:.1} over known memory written; {:.1} lists joined one",
        r[0],
        r[1],
        r[2],
        r[3],
        r[4],
        r[5],
        r[6]
    );
}

#[test]
fn rooms_are_taken_by_what_fits_and_the_longest_unused_go() {
    let room = |mb: u64, gpu| Room { _buffer: None, gpu, size: mb << 20 };
    let mut spare = Spare(Vec::new());
    let gone = spare.append(&mut vec![room(1, 1), room(8, 2), room(2, 3), room(2, 4)]);
    assert!(gone.is_empty());
    assert_eq!(spare.take(2 << 20).map(|r| r.gpu), Some(4), "the last used of the size");
    assert_eq!(spare.take(3 << 20).map(|r| r.gpu), Some(2), "a larger one before a new one");
    assert!(spare.take(3 << 20).is_none());
    // 1 and 2 MB are left; 94 more are over by one: the longest unused goes, and no other.
    assert_eq!(spare.append(&mut vec![room(94, 5)]).iter().map(|r| r.gpu).collect::<Vec<_>>(), [1]);
    assert_eq!(spare.append(&mut vec![room(64, 6)]).iter().map(|r| r.gpu).collect::<Vec<_>>(), [3, 5]);
    assert_eq!(spare.0.len(), 1);
}

#[test]
fn a_list_put_among_a_submission_s_moves_what_comes_behind_it() {
    // Runs 0 to 3 of one list each, run 2 with a prelude; a group ends behind run 0 and one behind run 2.
    let (mut lists, mut firsts, mut ends) = (vec!["0", "1", "p2", "2", "3"], [0, 1, 2, 4], [1, 4]);
    // (rows ahead of runs 2 and 1, from the last on)
    for (at, run, name) in [(3, 2, "row 2"), (1, 1, "row 1")] {
        lists.insert(at, name);
        moved_by_one(at, run, &mut firsts, &mut ends);
    }
    assert_eq!(lists, ["0", "row 1", "1", "p2", "row 2", "2", "3"]);
    assert_eq!((firsts, ends), ([0, 1, 3, 6], [1, 6]));
}

#[test]
fn a_row_of_lists_ends_where_what_they_read_may_have_changed() {
    let clear = |_: usize, _: usize| false;
    let draws = Says { has: true, ..Default::default() };
    let waits = Says { waits: true, ..draws };
    let stores = Says { stores: true, ..draws };
    let both = Says { stores: true, waits: true, waits_behind: true, ..draws };
    let none = |s: Says| Says { has: false, ..s };
    // (draws alone, and waits with nothing stored: one row)
    assert_eq!(rows(&[draws, waits, draws, none(waits), draws], clear), [Some(0), Some(0), Some(0), None, Some(0)]);
    // (it begins at the first that has any)
    assert_eq!(rows(&[none(both), draws, draws], clear), [None, Some(1), Some(1)]);
    // (a store the title waited for in the same list, or later, or in the list itself)
    assert_eq!(rows(&[draws, both, draws, draws], clear), [Some(0), Some(0), Some(2), Some(2)]);
    assert_eq!(rows(&[stores, draws, waits, draws], clear), [Some(0), Some(0), Some(2), Some(2)]);
    assert_eq!(rows(&[draws, none(stores), none(waits), draws], clear), [Some(0), None, None, Some(3)]);
    // (a store nobody waited for)
    assert_eq!(rows(&[stores, draws, stores, draws], clear), [Some(0), Some(0), Some(0), Some(0)]);
    // (a wait in the row's own first list, behind its own store, counts for the next)
    assert_eq!(rows(&[both, draws], clear), [Some(0), Some(1)]);
    // (copied just ahead of it; textures behind a wait)
    assert_eq!(rows(&[draws, Says { led: true, ..draws }, draws], clear), [Some(0), Some(1), Some(1)]);
    let textures = Says { textures: true, ..draws };
    assert_eq!(rows(&[draws, textures, waits, textures, draws], clear), [Some(0), Some(0), Some(0), Some(3), Some(3)]);
    assert_eq!(rows(&[], clear), []);
    // (another heap's models, and more groups than a row has room for)
    // (a copy ahead of a list that draws nothing so)
    assert_eq!(rows(&[draws, Says { led: true, ..Says::default() }, draws, draws], clear), [Some(0), None, Some(2), Some(2)]);
    let of = |heap, room| Says { heap, room, ..draws };
    assert_eq!(rows(&[of(1, 5), draws, of(1, 5), of(2, 5), of(2, 5)], clear), [Some(0), Some(0), Some(0), Some(3), Some(3)]);
    let much = crate::native::ROW_ROOM / 2;
    assert_eq!(rows(&[of(1, much), of(1, much), of(1, 1), of(1, 1)], clear), [Some(0), Some(0), Some(2), Some(2)]);
    // (memory a list of the row is known to have written, where a later one's records are)
    let over = |first: usize, this: usize| first < 2 && this >= 2;
    assert_eq!(rows(&[draws, draws, draws, draws], over), [Some(0), Some(0), Some(2), Some(2)]);
}

#[test]
fn the_triangles_program_takes_the_views_of_the_draw() {
    let v = |l: &[(u8, u32)]| l.to_vec();
    let (tc, ts, tu) = (v(&[(3, 1)]), v(&[(246, 2), (7, 3)]), v(&[(253, 4), (larp_shader::emit::SLOT_TRIANGLES, 5)]));
    let (dc, ds, du) = (v(&[(9, 1), (3, 2)]), v(&[(7, 3), (246, 4)]), v(&[(253, 5)]));
    let joined = views_of([&tc, &ts, &tu], [&dc, &ds, &du]);
    assert_eq!(joined, Some((vec![(1, 2), (2, 4), (3, 3), (4, 5)], 5)));
    // (one the draw lacks: no stand-in)
    assert_eq!(views_of([&tc, &ts, &tu], [&dc, &v(&[(7, 3)]), &du]), None);
    // (the draw's own slot of that number among the shader resources is another thing)
    let odd = v(&[(larp_shader::emit::SLOT_TRIANGLES, 2)]);
    assert_eq!(views_of([&tc, &odd, &tu], [&dc, &ds, &du]), None);
}

#[test]
fn indices_go_one_behind_another_and_never_past_a_room() {
    let room = |gpu| Room { _buffer: None, gpu, size: ROOM };
    let mut p = Passes { rooms: vec![room(1 << 20)], ..Default::default() };
    let fit = (ROOM / GROUP) as u32;
    let first = p.place(fit - 1).unwrap();
    let last = p.place(1).unwrap();
    assert_eq!((first.room, first.at, last.room, last.at), (1 << 20, 0, 1 << 20, u64::from(fit - 1) * GROUP));
    assert!(last.at + GROUP <= u64::from(last.size));
    // (full: another room, here one that was given back)
    let gone = SPARE.lock().unwrap_or_else(|e| e.into_inner()).append(&mut vec![room(2 << 20)]);
    assert!(gone.is_empty());
    let next = p.place(3).unwrap();
    assert_eq!((next.room, next.at, p.rooms.len()), (2 << 20, 0, 2));
    p.clear();
    assert!(p.rooms.is_empty() && p.used == 0);
    // (nothing left behind for another test: these rooms have no memory)
    SPARE.lock().unwrap_or_else(|e| e.into_inner()).0.clear();
}

#[test]
fn names_come_from_a_journal_s_lines() {
    let line = "B 9100:46126023 load 08bff8507e4721f4a1fd6d75f9b43c2a [mesh 7cf19b4fb4254927, pixel 0f875cb82084eaae]";
    assert_eq!(named(line), Some("[mesh 7cf19b4fb4254927, pixel 0f875cb82084eaae]"));
    assert_eq!(named("[mesh 7cf19b4fb4254927]"), Some("[mesh 7cf19b4fb4254927]"));
    assert_eq!(named("B 1:2 load 08bf [compute cedbff472d562f54]"), None);
    assert_eq!(named("E 9100:46126023"), None);
}
