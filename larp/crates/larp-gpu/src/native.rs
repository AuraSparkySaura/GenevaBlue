//! geneva (24 Dec 2026): the title's models drawn by programs of our own (`arc_native_models = <file>`; off when not
//! set).
//!
//! `crate::plain` draws a mesh pipeline without the card's mesh stage: a vertex program, and its triangles made ahead
//! of the list. There every model program has a triangle program of its own, translated from the title's, run once a
//! draw; and a draw whose groups only the card knows (the title's culled ones, most of them) stays with the mesh stage.
//! A stretch of one kind of draw costs half as much behind another of its kind as behind the other kind (45 programs
//! of a run of 24 December: the same model 1.62 times as long behind the mesh stage), so all of them have to go the same way.
//!
//! What the title's model programs do for a triangle is one recipe in five forms, whatever the model: read in all 441
//! programs seen, and checked against each of them lane by lane. `native/native.hlsl` has it as it is. So a row of
//! lists (`crate::plain::rows`) has these jobs made ahead of it:
//!
//! - `places`, a group a draw: the groups of the draw, from the title's record where only the card knows them, where
//!   its triangles go, and the five numbers of an indexed draw;
//! - `corners`, a group for each group of all the draws: its triangles, as indices, into one buffer in which the rows
//!   of a submission take places one behind another ([`places`]; each row's start waits for all that ran before it,
//!   `crate::barriers::buffers_on`).
//! - `trees`, only where the trial flag `near_first` is on (1 Jan 2027), a group for each draw of the title's far trees
//!   ([`TREES`]): the same triangles into the same places again, the nearest tree's first. The title's culling lists them
//!   in the order its lanes end, and the card leaves a hidden pixel out only behind what is drawn already.
//!
//! The draw itself is an indexed one with the numbers `places` wrote, by the stand-in's vertex and pixel programs. The
//! file has what is particular to a program ([`Numbers`]); a program it does not name, and a draw whose record or
//! memory may have changed since the row began, go the ways they went before. The trial flag `no_native` gives all of
//! them back for its turns.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use crate::pipeline::Translated;
use crate::pipeline::host::Stage;

/// The groups of a row there is room for: as many as a dispatch may have.
const MOST: u32 = 65_535;
/// The groups the title gives itself that a list takes.
const LIST_KNOWN: u32 = 30_000;
/// The groups the lists of a row may ask for by [`Natives::room_asked`]; beyond, a new row. The rest of [`MOST`] is
/// for records of more than their share.
pub(crate) const ROW_ROOM: u32 = 48_000;
/// The share of a draw whose groups only the card knows (five on average, some have 2,061). Doubled whenever the
/// card says it had no room for one ([`counts_back`]).
static SHARE: AtomicU32 = AtomicU32::new(16);
const SHARE_MOST: u32 = 512;
/// The groups of a record at the most (`native.hlsl`, `LARGEST`): one of more is drawn as none, and counted.
#[cfg(test)]
const LARGEST: u32 = 4_096;
/// The bytes of a draw's numbers, and the draws a list takes room for at a time.
const ARGS: u32 = 20;
const SLICE: u32 = 64;
const SLICES: u32 = 1600;
/// Where things lie in the buffer: the draws' numbers, what each group the card places is for, the counts, the indices.
const AT_GROUPS: u32 = (SLICES * SLICE * ARGS).next_multiple_of(256);
const AT_COUNTS: u32 = AT_GROUPS + (MOST + 1) * 8;
const AT_INDICES: u32 = AT_COUNTS + 256;
const GROUP: u32 = crate::plain::GROUP as u32;
const SIZE: u64 = AT_INDICES as u64 + MOST as u64 * GROUP as u64;
/// The words of an entry.
const ENTRY: usize = 8;
/// The record buffers a dispatch of `places` reads.
const RECORDS: usize = 4;
/// The bit of an entry's first word that asks for its triangles near to far (`native.hlsl`, `trees`).
const NEAR_FIRST: u32 = 1 << 6;
/// The model programs of the title's far trees: flat cards, sixteen a copy of their model, each a tree of a list. `trees`
/// finds their other tables by where the two in the file are, as read in the text of each of these. (The fourth there is,
/// c89489afd89ee7f0, has the same numbers in the file; its text was not read, so it stays as it is.)
const TREES: [&str; 3] = ["45f081396c2c59ba", "0bd4d80ad23b106b", "63083c777948927a"];
const TREES_NUMBERS: Numbers = Numbers { family: 3, flags: Some(13), places: [24, 688, 0] };

/// geneva (27 Dec 2026): the groups a row has room for beyond those it asked for ([`Natives::room_asked`]) at the least: twice the
/// largest record there is, so that records of more than their share still find room.
const HEADROOM: u32 = 8_192;

/// Where the indices of one row's groups lie in the buffer all rows share: from group `base` up to group `end`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    base: u32,
    end: u32,
    /// An earlier row's may lie there too: the row's step goes ahead of no draw of them (`crate::onelist::step`).
    shared: bool,
}

impl Span {
    /// All of it, as every row had it before there were places.
    pub(crate) const WHOLE: Span = Span { base: 0, end: MOST, shared: true };
}

/// The places of the rows of one submission, in the order they are sent in: for each of its lists the groups the row
/// that begins there asked for, if one with models does. A step of the layer's may be played ahead of the draws of rows
/// before it, which have yet to read their indices; so no two rows share a place unless the later one is marked as
/// shared, or a row between them is, which no step behind it passes its draws. Nothing is kept from one submission to
/// the next: a submission's steps are never played ahead of an earlier one's draws, and each row's jobs wait for all
/// draws sent before them, however far behind the card is.
///
/// As many rows as fit into the memory together, each with [`HEADROOM`], share what is left over: records of more than
/// their share find the room they found when every row had all of it (a street's submission has three rows or so).
/// `whole`: every row all of it (the trial flag `one_index_place`).
pub(crate) fn places(asked: &[Option<u32>], whole: bool) -> Vec<Span> {
    let mut out = vec![Span::WHOLE; asked.len()];
    let rows: Vec<(usize, u32)> = asked.iter().enumerate().filter_map(|(i, a)| Some((i, (*a)?.saturating_add(HEADROOM)))).collect();
    let mut from = 0;
    while !whole && from < rows.len() {
        let (mut to, mut sum) = (from, 0u32);
        while let Some((_, need)) = rows.get(to)
            && *need <= MOST - sum
        {
            sum += need;
            to += 1;
        }
        // (One that asks for more than there is: all of it, marked as it is, and the next begins anew.)
        if to == from {
            from += 1;
            continue;
        }
        let spare = (MOST - sum) / (to - from) as u32;
        let mut base = 0;
        for (i, need) in &rows[from..to] {
            let end = base + need + spare;
            out[*i] = Span { base, end, shared: base == 0 };
            base = end;
        }
        ANEW.fetch_add(u64::from(from != 0), Relaxed);
        from = to;
    }
    out
}

/// Rows that began the index memory anew within a submission.
static ANEW: AtomicU64 = AtomicU64::new(0);

/// What is particular to a model program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Numbers {
    /// Which of the five forms: 0 to 4 (`native/native.hlsl`).
    family: u32,
    /// The word of its user data with the title's flags of the draw.
    flags: Option<u32>,
    /// The bytes, in its tables' lists, of the model's data, of the numbers of its copies and of the scene's lists.
    places: [u32; 3],
}

/// The programs of the file: a line each, `<hash> <form> <word of the flags, or -> <three places>`.
fn programs() -> &'static HashMap<String, Numbers> {
    static ALL: OnceLock<HashMap<String, Numbers>> = OnceLock::new();
    ALL.get_or_init(|| {
        let Some(path) = &larp_core::config::active().arc_native_models else {
            return HashMap::new();
        };
        let all = match std::fs::read_to_string(path) {
            Ok(text) => text.lines().filter_map(read).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "native models: the file of their numbers cannot be read, none are drawn so");
                HashMap::new()
            }
        };
        tracing::info!(programs = all.len(), "native models: drawn by the layer's own programs (arc_native_models)");
        all
    })
}

fn read(line: &str) -> Option<(String, Numbers)> {
    let mut words = line.split_whitespace();
    let hash = words.next().filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let family = words.next()?.parse().ok().filter(|f| *f < 5)?;
    let flags = match words.next()? {
        "-" => None,
        w => Some(w.parse().ok()?),
    };
    let mut place = || words.next()?.parse().ok();
    Some((hash.to_owned(), Numbers { family, flags, places: [place()?, place()?, place()?] }))
}

/// Whether models are drawn so where they can be: asked for, and the row's jobs are there.
pub(crate) fn on() -> bool {
    static OFF: crate::trial::Quick = crate::trial::Quick::new("no_native");
    static THERE: OnceLock<bool> = OnceLock::new();
    *THERE.get_or_init(|| !programs().is_empty() && pool().is_some()) && !OFF.on()
}

/// Whether they are asked for at all, before anything is made for them.
pub(crate) fn asked() -> bool {
    larp_core::config::active().arc_native_models.is_some()
}

/// What a draw's entry is made of, for one stand-in.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Model {
    numbers: Numbers,
    /// The draw's root parameters of its tables' lists and of its words.
    pub(crate) lists: u32,
    pub(crate) words: u32,
    /// Which of its words name the model's table and the draw's, and are the flags.
    picks: [Option<u32>; 3],
    /// It draws the title's far trees: their triangles may go near to far ([`TREES`]).
    trees: bool,
}

/// The words of the title's user data that every model program has its tables in: the draw's, the model's.
const DRAWS: u32 = 8;
const MODELS: u32 = 9;

impl Model {
    /// For the model program `hash`, its stand-in's vertex stage `draw`, and its own `triangles`, whose words the
    /// file's numbers are said in.
    pub(crate) fn of(hash: &str, draw: &Stage, triangles: &Translated) -> Option<Model> {
        let numbers = *programs().get(hash)?;
        let (words, _) = draw.user_data?;
        let lists = draw.root_srvs.iter().find(|v| v.0 == larp_shader::emit::SLOT_LISTS)?.1;
        let theirs = &draw.translated().host.user_data;
        let pick = |word: u32| {
            let u = triangles.host.user_data.iter().find(|u| u.index == word)?;
            let same = theirs.iter().find(|v| (v.slot, v.root, v.dword) == (u.slot, u.root, u.dword))?;
            Some(same.index)
        };
        let picks = [pick(MODELS), pick(DRAWS), numbers.flags.and_then(pick)];
        // (Each it needs must be there: the draw's table only for the copies.)
        let there = picks[0].is_some() && (picks[1].is_some() || numbers.family < 3) && picks[2].is_some() == numbers.flags.is_some();
        let trees = TREES.contains(&hash) && numbers == TREES_NUMBERS;
        there.then_some(Model { numbers, lists, words, picks, trees })
    }

    /// The entry of a draw with the words `had`, whose tables' lists are the view at heap slot `lists`.
    fn entry(&self, had: &[u32], lists: u32, groups: Groups, args: u32) -> Option<[u32; ENTRY]> {
        let word = |i: usize| self.picks[i].map(|at| had.get(at as usize).copied());
        let table = |i: usize| match word(i) {
            Some(w) => w.map(|w| w >> 2),
            None => Some(0),
        };
        let (models, draws) = (table(0)?, table(1)?);
        let flags = word(2).unwrap_or(Some(0))?;
        let (known, of) = match groups {
            Groups::Known(n) => (1, n),
            Groups::Record { at, .. } => (0, at),
        };
        let [model, copies, scene] = self.numbers.places;
        (lists < 1 << 24).then_some([
            self.numbers.family | known << 3 | lists << 8,
            flags,
            models.wrapping_add(model),
            draws.wrapping_add(copies),
            draws.wrapping_add(scene),
            of,
            args,
            0,
        ])
    }
}

/// How many groups a draw has: told by the title, or by its record on the card, in the buffer at this host address.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Groups {
    Known(u32),
    Record { buffer: u64, at: u32 },
}

/// One draw: its entry, and the buffer of its record (0: its groups are known).
#[derive(Clone, Copy, Debug)]
struct Drawn {
    entry: [u32; ENTRY],
    record: u64,
}

type Heaps = ([Option<ID3D12DescriptorHeap>; 2], usize);

/// The draws of a list that are made ready ahead of it.
#[derive(Default)]
pub(crate) struct Natives {
    drawn: Vec<Drawn>,
    /// The title's names of the heaps they had, and the host's.
    heaps: Option<([usize; 2], Heaps)>,
    /// The groups the title gave, and the draws with a record.
    known: u32,
    records: u32,
    /// The title's memory their records are in.
    reads: Vec<(u64, u64)>,
    /// Room for their numbers, and how much of the last slice is taken.
    slices: Vec<u32>,
    used: u32,
}

/// Slices of the draws' numbers no list has.
static SPARE: Mutex<Option<Vec<u32>>> = Mutex::new(None);

impl Natives {
    pub(crate) fn is_empty(&self) -> bool {
        self.drawn.is_empty()
    }

    /// The groups to keep room for: those the title gave, and a share for each draw with a record.
    pub(crate) fn room_asked(&self) -> u32 {
        self.known + self.records * SHARE.load(Relaxed)
    }

    /// The title's name of the view heap they had.
    pub(crate) fn heap(&self) -> usize {
        self.heaps.as_ref().map_or(0, |(names, _)| names[0])
    }

    /// The title's memory their records are in.
    pub(crate) fn reads(&self) -> &[(u64, u64)] {
        &self.reads
    }

    /// Room for a draw's numbers: its byte in the buffer.
    fn room(&mut self) -> Option<u32> {
        if self.slices.is_empty() || self.used == SLICE {
            let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
            self.slices.push(spare.get_or_insert_with(|| (0..SLICES).rev().collect()).pop()?);
            self.used = 0;
        }
        let at = (self.slices.last()? * SLICE + self.used) * ARGS;
        self.used += 1;
        Some(at)
    }

    /// A draw of `model` with `groups`, the words `had` and its tables' lists at heap slot `lists`; `heaps` gives the
    /// host's for the title's `names` where the list has none yet; `read`: the title's memory of its record. The byte
    /// its numbers will be at; none, and nothing is made ready, where it cannot be drawn so.
    pub(crate) fn add(
        &mut self,
        model: &Model,
        groups: Groups,
        (had, lists): (&[u32], u32),
        names: [usize; 2],
        heaps: impl FnOnce() -> Heaps,
        read: Option<(u64, u64)>,
    ) -> Result<u32, Left> {
        // (The jobs read views alone: the sampler heap does not matter.)
        if self.heaps.as_ref().is_some_and(|(of, _)| of[0] != names[0]) {
            return Err(Left::Heap);
        }
        let of = if let Groups::Known(n) = groups { n } else { 0 };
        if self.known + of > LIST_KNOWN {
            return Err(Left::Room);
        }
        let at = self.room().ok_or(Left::Room)?;
        let mut entry = model.entry(had, lists, groups, at).ok_or(Left::Words)?;
        static NEAR: crate::trial::Quick = crate::trial::Quick::new("near_first");
        if model.trees && NEAR.on() {
            entry[0] |= NEAR_FIRST;
            SORTED[0].fetch_add(1, Relaxed);
        }
        let record = if let Groups::Record { buffer, .. } = groups { buffer } else { 0 };
        if self.heaps.is_none() {
            self.heaps = Some((names, heaps()));
        }
        self.known += of;
        self.records += u32::from(record != 0);
        self.reads.extend(read);
        self.drawn.push(Drawn { entry, record });
        COUNTS[usize::from(record != 0)].fetch_add(1, Relaxed);
        COUNTS[2].fetch_add(u64::from(of), Relaxed);
        Ok(at)
    }

    /// The list is done with them.
    pub(crate) fn clear(&mut self) {
        self.drawn.clear();
        self.heaps = None;
        self.known = 0;
        self.records = 0;
        self.reads.clear();
        self.used = 0;
        if !self.slices.is_empty() {
            let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
            spare.get_or_insert_with(Vec::new).append(&mut self.slices);
        }
    }
}

/// A list may be let go of without a reset: the places in the buffer are not its own to take along. (A list is let go
/// of or cleared only once its last submission has finished, so another list's numbers never lie over numbers a draw
/// has yet to read, also where that list's row is played ahead of draws.)
impl Drop for Natives {
    fn drop(&mut self) {
        self.clear();
    }
}

/// The jobs' programs, the buffer they write and the draws read, and how those are drawn.
pub(crate) struct Pool {
    pub(crate) buffer: ID3D12Resource,
    gpu: u64,
    root: ID3D12RootSignature,
    places: ID3D12PipelineState,
    corners: ID3D12PipelineState,
    /// None where the device did not take it: the far trees then stay in the order `corners` made them.
    trees: Option<ID3D12PipelineState>,
    pub(crate) draw: ID3D12CommandSignature,
    dispatch: ID3D12CommandSignature,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pool {}
// SAFETY: as above; nothing in it changes.
unsafe impl Sync for Pool {}

/// Made at the first ask; none where the device does not take them (said once).
pub(crate) fn pool() -> Option<&'static Pool> {
    static POOL: OnceLock<Option<Pool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let host = crate::host::host()?;
        let buffer = host.uav_buffer(crate::hostmem::Pool::Bind, SIZE)?;
        crate::host::name(&buffer, || "native models".to_owned());
        match Pool::new(&host.device, buffer) {
            Ok(pool) => Some(pool),
            Err(e) => {
                tracing::warn!(error = %e, "native models: their programs could not be made, none are drawn so");
                None
            }
        }
    })
    .as_ref()
}

impl Pool {
    pub(crate) fn new(device: &ID3D12Device, buffer: ID3D12Resource) -> windows::core::Result<Pool> {
        static PLACES: &[u8] = include_bytes!("native/places.compute.dxil");
        static CORNERS: &[u8] = include_bytes!("native/corners.compute.dxil");
        static NEARER: &[u8] = include_bytes!("native/trees.compute.dxil");
        let root = root(device)?;
        // SAFETY: plain object creation from descriptions that live over their calls.
        unsafe {
            let job = |code: &'static [u8]| {
                device.CreateComputePipelineState::<ID3D12PipelineState>(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            };
            let signature = |kind: D3D12_INDIRECT_ARGUMENT_TYPE, stride: u32| {
                let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
                let desc = D3D12_COMMAND_SIGNATURE_DESC {
                    ByteStride: stride,
                    NumArgumentDescs: 1,
                    pArgumentDescs: &argument,
                    NodeMask: 0,
                };
                let mut made: Option<ID3D12CommandSignature> = None;
                device.CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut made)?;
                let made = made.ok_or_else(windows::core::Error::empty)?;
                #[cfg(feature = "diagnostics")]
                crate::passes::signature(&made, kind.0 as u32);
                Ok::<_, windows::core::Error>(made)
            };
            let trees = job(NEARER).inspect_err(|e| {
                tracing::warn!(error = %e, "native models: the program that puts far trees near to far could not be made, near_first does nothing");
            });
            Ok(Pool {
                gpu: buffer.GetGPUVirtualAddress(),
                places: job(PLACES)?,
                corners: job(CORNERS)?,
                trees: trees.ok(),
                draw: signature(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED, ARGS)?,
                dispatch: signature(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, 12)?,
                buffer,
                root,
            })
        }
    }

    /// The indices of all the draws, as an indexed draw is given them.
    pub(crate) fn indices(&self) -> D3D12_INDEX_BUFFER_VIEW {
        D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: self.gpu + u64::from(AT_INDICES),
            SizeInBytes: MOST * GROUP,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
        }
    }
}

/// The root parameters of the jobs: six words, the entries, what each group is for, the buffer, the records' buffers.
fn root(device: &ID3D12Device) -> windows::core::Result<ID3D12RootSignature> {
    use crate::host::{root_param_constants, root_param_descriptor};
    let mut params = vec![
        root_param_constants(0, 6),
        root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
        root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
        root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
    ];
    params.extend((0..RECORDS as u32).map(|k| root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 2 + k)));
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED,
        ..Default::default()
    };
    let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
    // SAFETY: `desc` points at the live `params`; the blob is read before it is dropped.
    unsafe {
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
        let blob = blob.ok_or_else(windows::core::Error::empty)?;
        device.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()))
    }
}

/// The draws of a row's lists as the jobs read them.
#[derive(Default, Debug, PartialEq, Eq)]
struct Laid {
    /// The entries, then for each group the title gave its entry and its number in the draw.
    words: Vec<u32>,
    entries: u32,
    known: u32,
    /// Dispatches of `places`: the first entry of each, and the buffers its records are in.
    batches: Vec<(u32, Vec<u64>)>,
    /// Some draw's groups are in a record.
    records: bool,
    /// The draws whose triangles go near to far: their entries' numbers stand behind the groups'.
    trees: u32,
}

impl Laid {
    /// The byte in the words of the numbers of the entries that go near to far.
    fn trees_at(&self) -> u32 {
        (self.entries * ENTRY as u32 + self.known * 2) * 4
    }
}

fn lay<'a>(drawn: impl Iterator<Item = &'a Drawn>, base: u32) -> Laid {
    let mut laid = Laid::default();
    let (mut groups, mut trees) = (Vec::new(), Vec::new());
    for d in drawn {
        let (mut entry, i) = (d.entry, laid.entries);
        if entry[0] & NEAR_FIRST != 0 {
            trees.push(i);
        }
        if laid.batches.is_empty() {
            laid.batches.push((i, Vec::new()));
        }
        if d.record == 0 {
            // (The group its indices begin at, in the whole buffer: the row's place is in it.)
            entry[7] = base + laid.known;
            groups.extend((0..entry[5]).flat_map(|g| [i, g]));
            laid.known += entry[5];
        } else {
            laid.records = true;
            let full = |b: &Vec<u64>| b.len() == RECORDS && !b.contains(&d.record);
            if laid.batches.last().is_some_and(|(_, b)| full(b)) {
                laid.batches.push((i, Vec::new()));
            }
            if let Some((_, b)) = laid.batches.last_mut() {
                let k = b.iter().position(|r| *r == d.record).unwrap_or_else(|| {
                    b.push(d.record);
                    b.len() - 1
                });
                entry[0] |= (k as u32) << 4;
            }
        }
        laid.words.extend(entry);
        laid.entries += 1;
    }
    laid.words.append(&mut groups);
    laid.trees = trees.len() as u32;
    laid.words.append(&mut trees);
    laid
}

/// The processor's memory the jobs of a row read, until its submission has finished.
struct Feed {
    buffer: ID3D12Resource,
    data: *mut u8,
    size: u64,
}

// SAFETY: a mapped upload buffer, written by the one that took it.
unsafe impl Send for Feed {}

static FEEDS: Mutex<Vec<(u64, Feed)>> = Mutex::new(Vec::new());

/// Memory with `words` in it for submission `number`; `finished`: the last that has. Its host address.
fn feed(number: u64, finished: u64, words: &[u32]) -> Option<u64> {
    let size = size_of_val(words) as u64;
    let mut feeds = FEEDS.lock().unwrap_or_else(|e| e.into_inner());
    let at = match feeds.iter().position(|(n, f)| *n <= finished && f.size >= size) {
        Some(i) => i,
        None => {
            let size = size.next_power_of_two().max(64 << 10);
            let (buffer, data) = crate::host::host()?.upload_buffer(crate::hostmem::Pool::Bind, size)?;
            feeds.push((0, Feed { buffer, data, size }));
            feeds.len() - 1
        }
    };
    let (of, feed) = &mut feeds[at];
    *of = number;
    // SAFETY: mapped for its whole life, of at least `size` bytes, and the card is done with it; a live buffer.
    unsafe {
        std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), feed.data, size as usize);
        Some(feed.buffer.GetGPUVirtualAddress())
    }
}

/// The jobs of one row.
pub(crate) struct Row {
    heaps: Heaps,
    laid: Laid,
    feed: u64,
    span: Span,
}

impl Row {
    /// Of `lists`, for submission `number` (`finished`: the last that has); none: they have no such draws. An error
    /// where there is no memory for them: their draws cannot run.
    pub(crate) fn of<'a>(
        lists: impl Iterator<Item = &'a Natives> + Clone,
        (number, finished): (u64, u64),
        span: Span,
    ) -> windows::core::Result<Option<Row>> {
        let Some((_, heaps)) = lists.clone().find_map(|l| l.heaps.clone()) else {
            return Ok(None);
        };
        let laid = lay(lists.flat_map(|l| &l.drawn), span.base);
        let feed = feed(number, finished, &laid.words).ok_or_else(windows::core::Error::empty)?;
        Ok(Some(Row { heaps, laid, feed, span }))
    }

    /// Whether another row's indices may lie where this one writes its own.
    pub(crate) fn shared(&self) -> bool {
        self.span.shared
    }

    /// Recorded ahead of the jobs: the counts begin at nothing.
    /// (Behind the wait for the row before, which counted in the same words and dispatched by them; what waits for the
    /// writes is recorded here, for the words alone. The trial flag `wide_words` waits for everything, as before.)
    pub(crate) fn begin(&self, list: &ID3D12GraphicsCommandList, pool: &Pool) -> windows::core::Result<()> {
        if !self.laid.records {
            return Ok(());
        }
        // (The groups asked for; the dispatch of `corners`: as many as are placed, 1, 1.)
        let words = [(0, 0), (12, 0), (16, 1), (20, 1)].map(|(at, value)| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER {
            Dest: pool.gpu + u64::from(AT_COUNTS) + at,
            Value: value,
        });
        // SAFETY: an open list; words of a live buffer of the layer's.
        unsafe { list.cast::<ID3D12GraphicsCommandList2>()?.WriteBufferImmediate(words.len() as u32, words.as_ptr(), None) };
        static WIDE: crate::trial::Quick = crate::trial::Quick::new("wide_words");
        if WIDE.on() { crate::barriers::sync_on(list) } else { crate::barriers::written_ahead(list) }
    }

    /// The jobs, behind the wait; what waits for them is the caller's (`crate::barriers::made_ahead`).
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList, pool: &Pool) -> windows::core::Result<()> {
        let laid = &self.laid;
        // (The groups before those the card places, and the last there is room for, are the row's place's. What it
        // counts, and what it keeps of each group, is from nothing as before.)
        let Span { base, end: most, .. } = self.span;
        let words = |first: u32, groups: u32, from: u32| [first, groups, AT_COUNTS, AT_INDICES, from, most];
        // SAFETY: an open list; the heaps and the memory live until the submission has finished, and every root
        // parameter is set (one its job does not read as the entries).
        unsafe {
            let set = |w: [u32; 6]| list.SetComputeRoot32BitConstants(0, 6, w.as_ptr().cast(), 0);
            let (heaps, n) = &self.heaps;
            if *n > 0 {
                list.SetDescriptorHeaps(&heaps[..*n]);
            }
            list.SetComputeRootSignature(&pool.root);
            list.SetComputeRootShaderResourceView(1, self.feed);
            list.SetComputeRootShaderResourceView(2, self.feed);
            list.SetComputeRootUnorderedAccessView(3, pool.gpu);
            list.SetPipelineState(&pool.places);
            for (i, (first, records)) in laid.batches.iter().enumerate() {
                let end = laid.batches.get(i + 1).map_or(laid.entries, |b| b.0);
                for k in 0..RECORDS {
                    list.SetComputeRootShaderResourceView(4 + k as u32, records.get(k).copied().unwrap_or(self.feed));
                }
                set(words(*first, AT_GROUPS, base + laid.known));
                list.Dispatch(end - first, 1, 1);
            }
            if laid.known != 0 {
                list.SetPipelineState(&pool.corners);
                set(words(0, laid.entries * ENTRY as u32 * 4, base));
                list.Dispatch(laid.known, 1, 1);
            }
            if laid.records {
                crate::barriers::placed_ahead(list)?;
                list.SetPipelineState(&pool.corners);
                list.SetComputeRootShaderResourceView(2, pool.gpu);
                set(words(0, AT_GROUPS, base + laid.known));
                list.ExecuteIndirect(&pool.dispatch, 1, &pool.buffer, u64::from(AT_COUNTS) + 12, None, 0);
            }
            // (Behind both, which are not to write there any more.)
            if let Some(trees) = pool.trees.as_ref().filter(|_| laid.trees != 0) {
                crate::barriers::placed_ahead(list)?;
                list.SetPipelineState(trees);
                list.SetComputeRootShaderResourceView(2, self.feed);
                set(words(0, laid.trees_at(), base));
                list.Dispatch(laid.trees, 1, 1);
            }
        }
        COUNTS[3].fetch_add(1, Relaxed);
        Ok(())
    }

    /// Whether the card placed some of them: the counts are worth a look.
    pub(crate) fn records(&self) -> bool {
        self.laid.records
    }
}

/// The counts as the card had them, now and then: the submission the copy is in, and where it is read.
struct Back {
    number: u64,
    buffer: ID3D12Resource,
    data: *const u32,
    last: [u32; 2],
    trees: [u32; 6],
}

// SAFETY: a mapped readback buffer, read once its submission has finished.
unsafe impl Send for Back {}

static BACK: Mutex<Option<Back>> = Mutex::new(None);

/// Records a copy of the counts into `list`, of submission `number`, where the last one's has been read; behind the
/// jobs' own wait.
pub(crate) fn counts_back(list: &ID3D12GraphicsCommandList, pool: &Pool, (number, finished): (u64, u64)) -> windows::core::Result<()> {
    let mut back = BACK.lock().unwrap_or_else(|e| e.into_inner());
    if back.is_none() {
        let Some(buffer) = crate::host::host().and_then(|h| h.read_back_buffer(crate::hostmem::Pool::Bind, 64)) else {
            return Ok(());
        };
        let mut data = std::ptr::null_mut();
        // SAFETY: a live readback buffer, mapped for its whole life.
        unsafe { buffer.Map(0, None, Some(&mut data))? };
        *back = Some(Back { number: 0, buffer, data: data.cast(), last: [0; 2], trees: [0; 6] });
    }
    let Some(b) = back.as_mut().filter(|b| b.number <= finished) else {
        return Ok(());
    };
    if b.number != 0 {
        // SAFETY: the copy has run: twelve words.
        let now: [u32; 12] = std::array::from_fn(|i| unsafe { b.data.add(i).read_volatile() });
        for (i, k) in [1, 2].into_iter().enumerate() {
            let more = now[k].wrapping_sub(b.last[i]);
            COUNTS[4 + i].fetch_add(u64::from(more), Relaxed);
            b.last[i] = now[k];
            if k == 2 && more != 0 && SHARE.load(Relaxed) < SHARE_MOST {
                let share = SHARE.fetch_add(SHARE.load(Relaxed), Relaxed) * 2;
                tracing::warn!("native models: {more} draws found no room in a row; {share} groups are kept for each from now on");
            }
        }
        COUNTS[6].fetch_max(u64::from(now[3]), Relaxed);
        COUNTS[7].fetch_add(u64::from(now[3]), Relaxed);
        COUNTS[8].fetch_add(1, Relaxed);
        for (i, last) in b.trees.iter_mut().enumerate() {
            SORTED[1 + i].fetch_add(u64::from(now[6 + i].wrapping_sub(*last)), Relaxed);
            *last = now[6 + i];
        }
    }
    b.number = number;
    crate::barriers::copied_ahead(list)?;
    // SAFETY: an open list; 48 bytes of live buffers.
    unsafe { list.CopyBufferRegion(&b.buffer, 0, &pool.buffer, u64::from(AT_COUNTS), 48) };
    Ok(())
}

/// Draws with groups the title gave, with a record; groups of the first; rows. Then, from the looks at the card's own
/// counts: records of too many groups, draws without room, the most groups a row placed, those of all rows looked at,
/// and how many these were. Then the draws left to the ways before ([`Left`]).
static COUNTS: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];

/// Draws of the title's far trees asked for near to far (the trial flag `near_first`); then, from the same looks at the
/// card's counts (`native.hlsl`, `trees`), those it put so, the trees in them, those with trees that it left as they were
/// (another model), and what tells whether that can pay: how deep the boxes of the first ones are along the view, all added
/// up; those that follow another of their view; and those of them that stand wholly in front of it.
static SORTED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Why a draw is not made so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Left {
    /// No stand-in; the file does not name its program.
    None = 9,
    Program = 10,
    /// What it reads may have changed in its list: its record, or anything behind a wait for the list's own writes.
    Changed = 11,
    /// Behind constants copied on the card in its list.
    Copied = 12,
    /// Another view heap than the list's draws before; no room; a word it needs is not there.
    Heap = 13,
    Room = 14,
    Words = 15,
}

pub(crate) fn left(why: Left) {
    COUNTS[why as usize].fetch_add(1, Relaxed);
}

/// The log's line, for `frames` frames since the last.
pub(crate) fn report(frames: f64) {
    if !asked() {
        return;
    }
    static LAST: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
    let now: [u64; 16] = std::array::from_fn(|i| COUNTS[i].load(Relaxed));
    let since: [f64; 16] = std::array::from_fn(|i| (now[i] - LAST[i].swap(now[i], Relaxed)) as f64);
    let a = |i: usize| since[i] / frames;
    tracing::info!(
        "native models a frame: {:.0} draws of {:.0} groups the title gives, {:.0} draws of records, {:.1} rows; the card placed {:.0} \
         groups a row looked at, at most {}; {} records of too many groups, {} draws without room",
        a(0),
        a(2),
        a(1),
        a(3),
        if since[8] > 0.0 { since[7] / since[8] } else { 0.0 },
        now[6],
        now[4],
        now[5]
    );
    static LAST_ANEW: AtomicU64 = AtomicU64::new(0);
    let anew = ANEW.load(Relaxed);
    let anew = (anew - LAST_ANEW.swap(anew, Relaxed)) as f64 / frames;
    tracing::info!("native models: {anew:.1} rows a frame began the index memory anew within their submission");
    static LAST_SORTED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
    let sorted: [f64; 7] = std::array::from_fn(|i| {
        let now = SORTED[i].load(Relaxed);
        (now - LAST_SORTED[i].swap(now, Relaxed)) as f64 / frames
    });
    if sorted[0] > 0.0 {
        tracing::info!(
            "native models near to far a frame (near_first): {:.1} draws of far trees asked for; the card put {:.1} in order, with {:.0} \
             trees in boxes {:.0} deep along the view, and left {:.1} with trees as they were; of {:.1} that follow another of their \
             view {:.1} stand wholly in front of it",
            sorted[0],
            sorted[1],
            sorted[2],
            if sorted[1] > 0.0 { sorted[4] / sorted[1] } else { 0.0 },
            sorted[3],
            sorted[5],
            sorted[6]
        );
    }
    tracing::info!(
        "native models left a frame: {:.0} without a stand-in, {:.0} of programs not in the file, {:.0} may have changed, {:.0} behind \
         copied constants, {:.0} of another heap, {:.0} no room, {:.0} without a word",
        a(9),
        a(10),
        a(11),
        a(12),
        a(13),
        a(14),
        a(15)
    );
}

#[cfg(test)]
mod card;
#[cfg(test)]
mod trees;

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(groups: u32) -> Drawn {
        Drawn { entry: [8, 0, 0, 0, 0, groups, 0, 0], record: 0 }
    }

    fn asked(record: u64, at: u32) -> Drawn {
        Drawn { entry: [0, 0, 0, 0, 0, at, 0, 0], record }
    }

    #[test]
    fn a_line_of_the_file_is_a_program() {
        let (hash, n) = read("02df3d73364d5969 4 12 40 688 400").unwrap();
        assert_eq!((hash.as_str(), n), ("02df3d73364d5969", Numbers { family: 4, flags: Some(12), places: [40, 688, 400] }));
        assert_eq!(read("02df3d73364d5969 1 - 40 0 0").unwrap().1.flags, None);
        for wrong in ["", "# 441 programs", "02df3d73364d5969 5 12 0 0 0", "02df3d73364d5969 4 12 40 688", "02df 4 12 40 688 400"] {
            assert_eq!(read(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn an_entry_has_the_draw_s_words_where_the_job_reads_them() {
        let model = Model {
            numbers: Numbers { family: 4, flags: Some(12), places: [40, 688, 400] },
            lists: 3,
            words: 0,
            picks: [Some(1), Some(0), Some(4)],
            trees: false,
        };
        let had = [0x100, 0x200, 7, 7, 0xF800_0001];
        let known = model.entry(&had, 0x1_2345, Groups::Known(9), 640).unwrap();
        assert_eq!(known, [4 | 8 | 0x1_2345 << 8, 0xF800_0001, 0x80 + 40, 0x40 + 688, 0x40 + 400, 9, 640, 0]);
        let record = model.entry(&had, 1, Groups::Record { buffer: 5 << 16, at: 96 }, 0).unwrap();
        assert_eq!((record[0], record[5]), (4 | 1 << 8, 96));
        // (a word that is not there; a slot no entry has bits for)
        assert_eq!(model.entry(&had[..4], 1, Groups::Known(1), 0), None);
        assert_eq!(model.entry(&had, 1 << 24, Groups::Known(1), 0), None);
        // (a program without flags, and one that asks nothing of the draw's table)
        let plain = Model { numbers: Numbers { family: 1, flags: None, places: [8, 0, 0] }, picks: [Some(0), None, None], ..model };
        assert_eq!(plain.entry(&had, 2, Groups::Known(1), 20).unwrap(), [1 | 8 | 2 << 8, 0, 0x40 + 8, 0, 0, 1, 20, 0]);
    }

    #[test]
    fn a_row_s_groups_follow_one_another_and_name_their_draw() {
        let laid = lay([drawn(2), asked(7, 48), drawn(3)].iter(), 0);
        assert_eq!((laid.entries, laid.known, laid.records), (3, 5, true));
        assert_eq!(laid.words.len(), 3 * ENTRY + 5 * 2);
        // (the first group of each draw the title gave the groups of)
        assert_eq!([laid.words[7], laid.words[2 * ENTRY + 7]], [0, 2]);
        assert_eq!(laid.words[3 * ENTRY..], [0, 0, 0, 1, 2, 0, 2, 1, 2, 2]);
        assert_eq!(laid.batches, [(0, vec![7])]);
        assert_eq!(lay([].iter(), 0), Laid::default());
        assert!(!lay([drawn(1)].iter(), 0).records);
        // (A row further on in the memory: its draws begin there, what names their groups does not move.)
        let further = lay([drawn(2), asked(7, 48), drawn(3)].iter(), 100);
        assert_eq!([further.words[7], further.words[2 * ENTRY + 7], further.known], [100, 102, 5]);
        assert_eq!(further.words[3 * ENTRY..], laid.words[3 * ENTRY..]);
    }

    #[test]
    fn a_row_names_its_far_trees_behind_its_groups() {
        let near = |mut d: Drawn| {
            d.entry[0] |= NEAR_FIRST;
            d
        };
        let laid = lay([drawn(2), near(asked(7, 48)), drawn(1), near(drawn(3)), asked(8, 0)].iter(), 50);
        assert_eq!((laid.entries, laid.known, laid.trees), (5, 6, 2));
        assert_eq!(laid.words[laid.trees_at() as usize / 4..], [1, 3]);
        // (What the other jobs read is as without them, but for the bit.)
        let plain = lay([drawn(2), asked(7, 48), drawn(1), drawn(3), asked(8, 0)].iter(), 50);
        let mut without = laid.words[..laid.words.len() - 2].to_vec();
        without[ENTRY] &= !NEAR_FIRST;
        without[3 * ENTRY] &= !NEAR_FIRST;
        assert_eq!((&without, &laid.batches), (&plain.words, &plain.batches));
        assert_eq!((plain.trees, plain.trees_at()), (0, laid.trees_at()));
    }

    #[test]
    fn records_of_more_buffers_than_a_dispatch_reads_go_into_another() {
        let all = [asked(1, 0), asked(2, 0), asked(1, 4), drawn(1), asked(3, 0), asked(4, 0), asked(5, 0), asked(1, 8)];
        let laid = lay(all.iter(), 0);
        assert_eq!(laid.batches, [(0, vec![1, 2, 3, 4]), (6, vec![5, 1])]);
        let buffer = |i: usize| laid.words[i * ENTRY] >> 4 & 3;
        assert_eq!([0, 1, 2, 4, 5, 6, 7].map(buffer), [0, 1, 0, 2, 3, 0, 1]);
    }

    #[test]
    fn rows_share_a_place_only_behind_one_that_is_marked() {
        let h = HEADROOM;
        let all = |asked: &[Option<u32>], whole| -> Vec<(u32, u32, bool)> {
            let spans = places(asked, whole);
            assert_eq!(spans.len(), asked.len());
            // (No place reaches over that of a row before it, but where one from there to it is marked.)
            for (i, s) in spans.iter().enumerate() {
                assert!(s.base < s.end && s.end <= MOST && s.end - s.base >= asked[i].unwrap_or(0).min(MOST));
                for (j, t) in spans[..i].iter().enumerate() {
                    let apart = t.end <= s.base || s.end <= t.base;
                    assert!(asked[i].is_none() || asked[j].is_none() || apart || spans[j + 1..=i].iter().any(|s| s.shared), "{j} and {i}");
                }
            }
            spans.iter().map(|s| (s.base, s.end, s.shared)).collect()
        };
        // (Two rows share what is left over; a list no row with models begins at has no part in it.)
        let spare = (MOST - 3_000 - 2 * h) / 2;
        assert_eq!(all(&[Some(1_000), None, Some(2_000)], false), [
            (0, 1_000 + h + spare, true),
            (0, MOST, true),
            (1_000 + h + spare, 3_000 + 2 * h + 2 * spare, false),
        ]);
        // (One alone has all of it.)
        assert_eq!(all(&[Some(100)], false), [(0, MOST, true)]);
        // (More than fit together: from the start again, and marked.)
        let many = all(&vec![Some(6_000); 9], false);
        assert_eq!(many.iter().filter(|s| s.2).map(|s| s.0).collect::<Vec<_>>(), [0, 0, 0]);
        assert!(many.iter().all(|s| s.1 - s.0 >= 6_000 + h));
        // (More than there is: all of it, and the next begins anew. And the trial.)
        assert_eq!(all(&[Some(10), Some(60_000), Some(10)], false), [(0, MOST, true), (0, MOST, true), (0, MOST, true)]);
        assert_eq!(all(&[Some(10), Some(20)], true), [(0, MOST, true), (0, MOST, true)]);
        assert!(all(&[], false).is_empty());
    }

    #[test]
    fn numbers_never_share_a_place_and_come_back() {
        let model =
            Model { numbers: Numbers { family: 0, flags: None, places: [0; 3] }, lists: 0, words: 0, picks: [Some(0), None, None], trees: false };
        let heaps = || ([None, None], 0);
        let (mut a, mut b) = (Natives::default(), Natives::default());
        let mut seen = std::collections::HashSet::new();
        for i in 0..200 {
            let l = if i % 3 == 0 { &mut b } else { &mut a };
            let at = l.add(&model, Groups::Known(1), (&[0], 1), [1, 0], heaps, None).unwrap();
            assert!(at.is_multiple_of(ARGS) && at + ARGS <= AT_GROUPS && seen.insert(at));
        }
        // (one heap a list; as many groups as a row takes)
        assert_eq!(a.add(&model, Groups::Known(1), (&[0], 1), [2, 0], heaps, None), Err(Left::Heap));
        assert_eq!(a.add(&model, Groups::Known(LIST_KNOWN), (&[0], 1), [1, 0], heaps, None), Err(Left::Room));
        assert_eq!((a.heap(), a.room_asked() + b.room_asked()), (1, 200));
        // (a draw whose groups the card knows keeps its share)
        let before = b.room_asked();
        b.add(&model, Groups::Record { buffer: 4096, at: 0 }, (&[0], 1), [1, 0], heaps, None).unwrap();
        assert_eq!(b.room_asked(), before + SHARE.load(Relaxed));
        // (its places come back from a list cleared, and from one let go of; other tests take some meanwhile)
        let (of_a, of_b) = (a.slices.clone(), b.slices.clone());
        a.clear();
        assert!(a.is_empty() && a.room_asked() == 0 && of_a.len() > 1 && !of_b.is_empty());
        let back = |of: &[u32]| of.iter().all(|s| SPARE.lock().unwrap().as_ref().is_some_and(|all| all.contains(s)));
        assert!(back(&of_a));
        drop(b);
        assert!(back(&of_b));
    }
}
