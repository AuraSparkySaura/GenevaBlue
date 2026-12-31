//! Diagnostics: the pass recorder. For chosen
//! programs (`record`), everything an execution reads and writes, on
//! the card: its textures copied before and after it, its tables' constants
//! as the title had them at the bind and at the submission and as the card
//! reads them, and where it stands among the run's submissions. The title's
//! clears are lines among them ([`clear`]).
//!
//! Two ways to keep it:
//! - The ring: the copies go into one buffer on the card, the records of the
//!   last [`RING_FRAMES`] frames are kept, and nothing is read back
//!   until a trigger fires (a flash in the presented picture,
//!   `record_flash=1`). Then the ring is read back and saved as
//!   `record-<frame>-<n>/`.
//! - The toggle (F8): every
//!   frame's copies go straight into read-back buffers of a pool, and a
//!   writer thread saves each once the card has run its list, into
//!   `record-toggle-<first frame>/`.
//!
//! A copy goes into a buffer with the texture's placed footprint (the bytes
//! a texture of the same format holds, row by row), as `PRB1` files hold
//! them. The toggle's copies are not files of their own: a read-back chunk
//! is one file and a frame's constants are one, and `packs.txt` says where
//! each name lies in them ([`write_chunks`]). Nothing here changes a texture's layout for the title: a copy takes its
//! texture from the layout the list's last use of it needs to the copy
//! source layout and back (`crate::barriers::read_first`).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::descriptor::View;
use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;

/// Placed footprints start on 512 bytes.
const ALIGN: u64 = 512;
/// The read-back buffer a save of the ring goes through.
const STAGING: u64 = 64 << 20;
/// Frames after which a list's watched executions that were never
/// submitted, and a toggle chunk's copies whose lists were never submitted,
/// are given up.
const GIVE_UP: u64 = 120;

// ----------------------------------------------------------------------------
// Switches

struct Watch {
    /// 8 or 16 lowercase hex digits: the program hash's first digits.
    prefix: String,
    /// Textures too (no `:c` suffix).
    textures: bool,
}

/// Frames the ring keeps, sized to the flash detector's 4 slots (`SLOTS`): a
/// flash in frame b is found once frame b+1's rows are read, up to 3
/// presents later, so at that present the ring must still hold b-1 to b+4.
const RING_FRAMES: usize = 8;
/// The most bytes of one constant range kept.
const CONST_MAX: u32 = 4096;
/// Saves of the ring at most, and the frames between two.
const MOST_SAVES: u32 = 6;
const REARM: u64 = 120;
/// The flash detector: rows and columns of blocks sampled in the presented
/// picture (rows a multiple of 4), the jump from both neighbours that is a
/// flash where the neighbours agree within `AGREE`, and the blocks that must
/// show it.
const FLASH_ROWS: u32 = 36;
const FLASH_COLUMNS: u32 = 32;
const JUMP: f32 = 0.06;
const AGREE: f32 = 0.02;
const FLASH_BLOCKS: u32 = 1;
/// The crop applies to textures of this many texels or more a side.
const CROP_MIN: u32 = 64;

struct Config {
    watch: Vec<Watch>,
    /// Executions of a watched program recorded in full per frame.
    first: u32,
    /// Texture copies and constant ranges a frame.
    copies: u32,
    consts: u32,
    ring: u64,
    flash: bool,
    /// x, y, w, h in fractions of each texture.
    crop: Option<[f32; 4]>,
    /// Depth textures are copied too.
    depth: bool,
    pool: u64,
    chunk: u64,
    backlog: u64,
    session_cap: u64,
}

fn config() -> Option<&'static Config> {
    static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
    CONFIG.get_or_init(read_config).as_ref()
}

fn read_config() -> Option<Config> {
    let list = larp_core::config::active().record.clone()?;
    let mut watch = Vec::new();
    for entry in list.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let (hash, mode) = entry.split_once(':').unwrap_or((entry, ""));
        let hash = hash.trim().trim_start_matches("0x").to_ascii_lowercase();
        let mode = mode.trim();
        if !matches!(hash.len(), 8 | 16) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) || !matches!(mode, "" | "c") {
            tracing::warn!("record: {entry:?} is not 8 or 16 hex digits with an optional :c; left out");
            continue;
        }
        watch.push(Watch { prefix: hash, textures: mode != "c" });
    }
    if watch.is_empty() {
        tracing::warn!("record: names no program, the pass recorder is off");
        return None;
    }
    let crop = larp_core::config::active().record_crop.clone().and_then(|v| {
        let f: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        let ok = f.len() == 4
            && f.iter().all(|x| (0.0..=1.0).contains(x))
            && f[2] > 0.0
            && f[3] > 0.0
            && f[0] + f[2] <= 1.0 + 1e-6
            && f[1] + f[3] <= 1.0 + 1e-6;
        if !ok {
            tracing::warn!("record_crop: {v:?} is not x,y,w,h in fractions of a texture, textures are copied whole");
        }
        ok.then(|| [f[0], f[1], f[2], f[3]])
    });
    let p = larp_core::config::active();
    let c = Config {
        watch,
        first: p.record_first.unwrap_or(4u32).max(1),
        copies: p.record_copies.unwrap_or(64u32),
        consts: p.record_constants.unwrap_or(512u32),
        ring: p.record_ring_mb.unwrap_or(2048) << 20,
        flash: p.record_flash.unwrap_or(false),
        crop,
        depth: p.record_depth.unwrap_or(true),
        pool: p.record_pool_mb.unwrap_or(1024) << 20,
        chunk: p.record_chunk_mb.unwrap_or(128) << 20,
        backlog: p.record_backlog_mb.unwrap_or(1536) << 20,
        session_cap: p.record_toggle_gb.unwrap_or(40u64).max(1) << 30,
    };
    let watched: Vec<String> =
        c.watch.iter().map(|w| format!("{}{}", w.prefix, if w.textures { "" } else { ":c" })).collect();
    tracing::debug!(
        "pass recorder (record): watching {}; the first {} executions of each a frame in full; {} frames kept, \
         ring {} MiB, at most {} texture copies and {} constant ranges ({} bytes each) a frame; flash detector {}; \
         {} saves at most, {} frames apart; toggle pool {} MiB in chunks of {} MiB, backlog {} MiB, {} GiB a session; \
         crop {}, depth textures {}; F8 starts and stops continuous recording",
        watched.join(", "),
        c.first,
        RING_FRAMES,
        c.ring >> 20,
        c.copies,
        c.consts,
        CONST_MAX,
        if c.flash {
            format!(
                "on ({} rows, {} columns, a block jumps by more than {} from both neighbours that agree within {}, {} \
                 block(s))",
                FLASH_ROWS, FLASH_COLUMNS, JUMP, AGREE, FLASH_BLOCKS
            )
        } else {
            "off".to_owned()
        },
        MOST_SAVES,
        REARM,
        c.pool >> 20,
        c.chunk >> 20,
        c.backlog >> 20,
        c.session_cap >> 30,
        c.crop.map_or_else(|| "none".to_owned(), |f| format!("{:?} (textures of {} texels or more a side)", f, CROP_MIN)),
        if c.depth { "copied whole" } else { "left out" },
    );
    Some(c)
}

/// Whether the recorder is on (`record` names a program).
pub fn on() -> bool {
    config().is_some()
}

/// The watched entry a stage of `p` matches first, and whether any entry it
/// matches wants textures.
fn watched(p: &HostPipeline) -> Option<(usize, bool)> {
    let c = config()?;
    let mut found = None;
    let mut textures = false;
    for s in &p.stages {
        let hash = s.shader.hash.as_bytes();
        for (i, w) in c.watch.iter().enumerate() {
            if hash.len() >= w.prefix.len() && hash[..w.prefix.len()].eq_ignore_ascii_case(w.prefix.as_bytes()) {
                found.get_or_insert(i);
                textures |= w.textures;
            }
        }
    }
    found.map(|i| (i, textures))
}

// ----------------------------------------------------------------------------
// Counts

mod at {
    pub(super) const WATCHED: usize = 0;
    pub(super) const FULL: usize = 1;
    pub(super) const COUNTED: usize = 2;
    pub(super) const COPIES: usize = 3;
    pub(super) const COPY_BYTES: usize = 4;
    pub(super) const CAP: usize = 5;
    pub(super) const ROOM: usize = 6;
    pub(super) const FROZEN: usize = 7;
    pub(super) const STATE: usize = 8;
    pub(super) const KIND: usize = 9;
    pub(super) const DROPPED: usize = 10;
    pub(super) const SAME: usize = 11;
    pub(super) const ASSET: usize = 12;
    pub(super) const CONSTS: usize = 13;
    pub(super) const CONSTS_CAP: usize = 14;
    pub(super) const CONSTS_CUT: usize = 15;
    pub(super) const CARD: usize = 16;
    pub(super) const CARD_NONE: usize = 17;
    pub(super) const PENDING_LOST: usize = 18;
    pub(super) const ROWS: usize = 19;
    pub(super) const ROWS_BUSY: usize = 20;
    pub(super) const TOGGLE_FRAMES: usize = 21;
    pub(super) const TOGGLE_DROPPED: usize = 22;
    pub(super) const QUEUED_BYTES: usize = 23;
    pub(super) const WRITTEN_BYTES: usize = 24;
    pub(super) const LOST: usize = 25;
    pub(super) const RING_BYTES: usize = 26;
    pub(super) const N: usize = 27;
}

/// Since the last report.
static COUNTS: [AtomicU64; at::N] = [const { AtomicU64::new(0) }; at::N];
/// Since the start: flashes found, triggers that were not saved (no saves
/// left, not re-armed, the toggle on), saves written.
static TRIGGERS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Bytes handed to the writer and not yet written.
static QUEUED: AtomicU64 = AtomicU64::new(0);
/// The largest flash score since the last report (f32 bits).
static BEST: AtomicU32 = AtomicU32::new(0);

fn add(i: usize, n: u64) {
    COUNTS[i].fetch_add(n, Relaxed);
}

// ----------------------------------------------------------------------------
// Records

/// Where a copy's bytes are on the card.
#[derive(Clone, Copy)]
enum Dest {
    /// At this position of the ring's stream (the byte is `pos % cap`).
    Ring { pos: u64, len: u64 },
    /// In a toggle chunk.
    Pool { chunk: usize, offset: u64 },
}

/// What came of a texture copy.
enum Outcome {
    Copied(Dest),
    /// Copied before (this frame as an input, or this session as an asset
    /// texture): the execution and the place of that copy.
    Same(u64, String),
    Refused(&'static str),
}

struct TexCopy {
    /// `in` (before the execution) or `out` (after it).
    role: &'static str,
    place: String,
    /// The title's resource and the host texture.
    resource: usize,
    host: usize,
    format: u32,
    /// The footprint's format, and the texture's size (w, h, depth or
    /// slices).
    footprint: u32,
    size: [u32; 3],
    /// The box copied, in texels: x, y, w, h.
    boxed: [u32; 4],
    pitch: u32,
    rows: u32,
    state: u32,
    outcome: Outcome,
}

impl TexCopy {
    fn tail(&self, exec: u64) -> String {
        format!("e{exec}-{}-{}.prb", self.role, file_word(&self.place))
    }

    fn header(&self) -> [u32; 5] {
        [self.boxed[2], self.boxed[3], self.footprint, self.pitch, self.rows]
    }
}

struct ConstRange {
    place: String,
    address: u64,
    /// The bytes kept, and the view's size.
    size: u32,
    view: u32,
    bind: Vec<u8>,
    submit: Option<Vec<u8>>,
    card: Result<Dest, &'static str>,
}

struct Exec {
    id: u64,
    program: String,
    what: String,
    list: u64,
    /// Its place among the list's watched executions.
    pos: u32,
    record_frame: u64,
    toggle: bool,
    /// Set at the list's submission: the run's submission ordinal, the
    /// list's place in it, the frame.
    submission: u64,
    in_submission: u32,
    frame: u64,
    full: bool,
    copies: Vec<TexCopy>,
    consts: Vec<ConstRange>,
}

#[derive(Default)]
struct Frame {
    frame: u64,
    /// Submission ordinals at the title's heap flips, at its present, and
    /// after the host's present.
    flips: Vec<u64>,
    present: Option<u64>,
    host_present: Option<u64>,
    execs: Vec<Exec>,
    /// Executions counted only: program, count, first and last submission.
    counted: Vec<(String, u64, u64, u64)>,
}

#[derive(Default)]
struct Frames {
    ring: VecDeque<Frame>,
    toggle: VecDeque<Frame>,
}

fn frame_in(frames: &mut VecDeque<Frame>, frame: u64) -> &mut Frame {
    let at = match frames.iter().rposition(|f| f.frame == frame) {
        Some(at) => at,
        None => {
            let at = frames.iter().rposition(|f| f.frame < frame).map_or(0, |i| i + 1);
            frames.insert(at, Frame { frame, ..Frame::default() });
            at
        }
    };
    &mut frames[at]
}

static FRAMES: Mutex<Frames> = Mutex::new(Frames { ring: VecDeque::new(), toggle: VecDeque::new() });
/// Watched executions of lists not yet submitted, by list id.
static PENDING: Mutex<Option<HashMap<u64, Vec<Exec>>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Per watched entry: the frame and the executions of it so far.
static FIRSTS: Mutex<Vec<(u64, u32)>> = Mutex::new(Vec::new());

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ----------------------------------------------------------------------------
// The card's side: the ring and the pool

struct Ring {
    buffer: ID3D12Resource,
    cap: u64,
    head: u64,
}

struct Entry {
    offset: u64,
    len: u64,
    record_frame: u64,
    tail: String,
    head: Option<[u32; 5]>,
    ordinal: Option<u64>,
    path: Option<PathBuf>,
    dropped: bool,
}

struct Chunk {
    buffer: ID3D12Resource,
    used: u64,
    /// Taken from the free chunks, and not given back yet.
    busy: bool,
    /// The frame it was sealed at (no copy goes in after).
    sealed: Option<u64>,
    writing: bool,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Alloc {
    /// The frame (at recording) the per-frame caps count.
    frame: u64,
    copies: u32,
    consts: u32,
    /// Host textures copied as inputs this frame: the execution and place.
    inputs: HashMap<usize, (u64, String)>,
    ring: Option<Ring>,
    ring_failed: bool,
    frozen: bool,
    chunks: Vec<Chunk>,
    current: Option<usize>,
    /// The current frame's toggle copies are dropped.
    dropped_now: bool,
    /// Frames (at recording) whose toggle copies were dropped.
    dropped: Vec<u64>,
    /// Asset textures copied this session: (resource, host texture).
    assets: HashMap<(usize, usize), (u64, String)>,
}

static ALLOC: Mutex<Option<Alloc>> = Mutex::new(None);

include!("passrec/allocation.rs");
mod record;
pub(crate) use record::*;
include!("passrec/textures.rs");
include!("passrec/frames.rs");
include!("passrec/output.rs");
include!("passrec/toggle.rs");
