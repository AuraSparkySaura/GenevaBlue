//! geneva (27 Dec 2026), `hide_covered = true`: what stands wholly behind other things is left out of the scene.
//!
//! # Why
//!
//! The title gives its scene passes every thing in the camera's angle of view that its own few hiding shapes do not cover.
//! Counted in the frames of a heavy place, two draws in three light no pixel: of 99 cars in the view of a street some ten
//! are to be seen, the others stand behind hedges and houses. Each such draw still costs its 1.6 millionths of a second.
//!
//! # How
//!
//! As Crysis 2 did it (Tiago Sousa and others, "Secrets of CryENGINE 3 Graphics Technology", 2011: the last picture's
//! depth, made small, read back by the processor, and the box of every thing held against it):
//!
//! 1. Behind the title's scene passes and ahead of its water ([`reduce`], where its own small pictures of the depth are
//!    made): of each 8 by 8 pixels the farthest depth, into a buffer of ours. (The upscaler's depth will not do: water and
//!    car windows are in it by then, and what is behind those is seen.)
//! 2. At the upscaler's dispatch of the same frame ([`send`]) the card copies it to the processor. The dispatch names the
//!    frame's shift, and by that the camera is found that the depth was made with ([`scan`] keeps the last ones). The card
//!    runs its lists in one order, so it does not matter in which they were recorded.
//! 3. The title's scan for a later frame, about two on, asks of each thing's box ([`Map::hides`]) whether everything
//!    around where it stood in that older picture was nearer.
//!
//! # What keeps it from leaving out something that is seen
//!
//! - The FARTHEST depth of a cell counts: a gap of one pixel between two houses, and nothing behind it is hidden there.
//! - Between that picture and this one the camera has moved. A place at pixel x and distance d, `right` and `ahead` the
//!   way of the camera, has moved by (x * ahead - focal * right) / (d - ahead) pixels since. So what covers a place now
//!   stood, in the older picture, up to that much beside it: all of that must be covered too. That is asked of each cell
//!   of the new picture by itself ([`Map::covered`]), as far as what covers this cell may have moved.
//! - Two things that cover it together may have moved apart: where the depth steps between neighbouring cells so that a gap
//!   wider than [`GAP`] may have opened, it is not hidden.
//! - A box that reaches out of the older picture where the new one shows more is not hidden.
//! - Cars, people and loose things hide nothing: they may have moved off. Their boxes at that frame are cut out of it:
//!   every cell whose farthest place lies within such a box, turned as the thing stands ([`Past::open`]).
//! - A thing is left out when it was hidden in four scans running, and back at the first that is not sure.
//! - Only the view of the scene leaves it out: shadows, reflections and light keep it.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;
use crate::mail::Mail;

/// Pixels of the picture a cell is wide and high.
const CELL: u32 = 8;
/// Cells there is room for: a picture of 1920 by 1088.
const MOST: usize = 240 * 136;
/// Copies under way at once; a frame's is read some two frames on.
const COPIES: u32 = 8;
/// Views in our heap, one a frame, used in turn: no list is 32 frames old.
const VIEWS: u32 = 32;

const SOURCE: &str = r#"
cbuffer C : register(b0) { uint2 size; uint2 cells; uint number; uint3 unused; };
Texture2D<float> depth : register(t0);          // nearer is greater
RWByteAddressBuffer farthest : register(u0);

[numthreads(8, 8, 1)]
void main(uint2 at : SV_DispatchThreadID) {
    if (any(at >= cells)) return;
    float least = 1;
    [unroll] for (uint y = 0; y < 8; y++)
        [unroll] for (uint x = 0; x < 8; x++)
            least = min(least, depth.Load(int3(min(at * 8 + uint2(x, y), size - 1), 0)));
    farthest.Store(4 * (at.y * cells.x + at.x), asuint(least));
    if (all(at == 0)) farthest.Store(4 * cells.x * cells.y, number);
}
"#;

/// The program of the title's that begins its own small pictures of the scene's depth, and where in its table that depth
/// stands (root parameter, byte). It runs twice a frame: behind the depth of a few things drawn first (phase 66), which is
/// not the scene's yet, and behind all of the scene (82), where no water is in it.
const PYRAMID: &str = "422b8982321f5205";
pub(crate) const PYRAMID_DEPTH: (usize, u64) = (1, 32);
const TOO_EARLY: u8 = 66;

static GIVEN_UP: OnceLock<()> = OnceLock::new();

fn give_up(why: String) {
    if GIVEN_UP.set(()).is_ok() {
        tracing::warn!("hidden things: drawn in this run, as before: {why}");
    }
}

/// `hide_covered = true`. The test flag `cover_off`: as before.
pub fn on() -> bool {
    static ASKED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| larp_core::config::active().hide_covered == Some(true));
    static OFF: crate::trial::Quick = crate::trial::Quick::new("cover_off");
    *ASKED && !OFF.on() && GIVEN_UP.get().is_none()
}

/// Whether behind the title's program of this name, recorded now, the scene's depth is taken.
pub(crate) fn from_here(program: &str) -> bool {
    program == PYRAMID && on() && crate::cardzones::recorded_phase() != Some(TOO_EARLY)
}

/// The card's side: the program, the cells it writes, and the memory they are copied to.
struct Pass {
    root: ID3D12RootSignature,
    program: ID3D12PipelineState,
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    /// The cells, and the number of the picture they are of.
    cells: ID3D12Resource,
    mail: Mail,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let params = [
            crate::host::root_param_constants(0, 8),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            ..Default::default()
        };
        let buffer = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: (MOST as u64 + 1) * 4,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        // SAFETY: the descriptions point at live parameters, ranges and code through each call; the rest is plain object
        // creation.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
            let program = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut cells: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &buffer, D3D12_RESOURCE_STATE_COMMON, None, &mut cells)?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                program,
                cells: cells.ok_or_else(windows::core::Error::empty)?,
                mail: Mail::new(device, MOST + 1, COPIES)?,
            })
        }
    }

    /// The farthest depth of every cell of `depth`, of `size` pixels, viewed in `format`, into our cells, and `number`
    /// behind them.
    fn commands(&self, device: &ID3D12Device, l: &ID3D12GraphicsCommandList, depth: &ID3D12Resource, format: DXGI_FORMAT, size: [u32; 2], number: u32) {
        let slot = self.next.fetch_add(1, Relaxed) % VIEWS * self.step;
        let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
            },
        };
        let [w, h] = size.map(|n| n.div_ceil(CELL));
        let constants: [u32; 8] = [size[0], size[1], w, h, number, 0, 0, 0];
        // SAFETY: an open list; a slot of our heap no list in flight reads ([`VIEWS`]); a live texture; a buffer of ours that
        // lives as long as the process, with room for the cells ([`MOST`]); constants of the root signature's count.
        unsafe {
            device.CreateShaderResourceView(depth, Some(&view), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + slot as usize });
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetPipelineState(&self.program);
            l.SetComputeRoot32BitConstants(0, 8, constants.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(slot) });
            l.SetComputeRootUnorderedAccessView(2, self.cells.GetGPUVirtualAddress());
            l.Dispatch(w.div_ceil(8), h.div_ceil(8), 1);
        }
    }

    /// Records the copy of the first `cells` cells and of the number behind them; the number of the copy.
    fn copy(&self, l: &ID3D12GraphicsCommandList, cells: usize) -> Option<u32> {
        self.mail.send(l, &self.cells, 0, cells + 1)
    }

    /// Copy `number` of a picture of `cells` cells: the cells and the number of the picture; `None`: not there yet, or
    /// another is by now.
    fn arrived(&self, number: u32, cells: usize) -> Option<(Vec<f32>, u32)> {
        let mut words = self.mail.read(number, cells + 1)?;
        let picture = words.pop()?;
        Some((words.into_iter().map(f32::from_bits).collect(), picture))
    }
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let made = Pass::new(&crate::host::host()?.device);
        made.map_err(|e| give_up(format!("its program, its root or its memory ({e})"))).ok()
    })
    .as_ref()
}

/// A copy asked of the card: its number, the shift of its frame's camera in pixels, and the picture's size in pixels.
#[derive(Clone, Copy, Debug)]
struct Sent {
    number: u32,
    shift: [f32; 2],
    size: [u32; 2],
}

impl Sent {
    fn cells(&self) -> usize {
        self.size.map(|n| n.div_ceil(CELL) as usize).iter().product()
    }
}

/// The last copies.
static SENT: Mutex<[Option<Sent>; COPIES as usize]> = Mutex::new([None; COPIES as usize]);
/// Pictures made small so far.
static MADE: AtomicU32 = AtomicU32::new(0);
/// The size of the picture made small last (width << 32 | height).
static SIZE: AtomicU64 = AtomicU64::new(0);

/// Behind the title's dispatch that reads the whole scene's depth: `depth` made small, in the state compute programs read
/// it in. Whether anything was recorded: then the list has a heap, a root signature and a program of ours
/// (`crate::draw::State::after_foreign`).
pub(crate) fn reduce(list: &HostList, depth: &ID3D12Resource) -> bool {
    let (Some(host), Some(pass)) = (crate::host::host(), pass()) else { return false };
    // SAFETY: a live resource.
    let d = unsafe { depth.GetDesc() };
    let size = [d.Width as u32, d.Height];
    let cells = size.map(|n| n.div_ceil(CELL) as usize);
    let Some(format) = crate::fog::depth_view(d.Format) else {
        give_up(format!("a depth of format {}", d.Format.0));
        return false;
    };
    if d.SampleDesc.Count != 1 || size.contains(&0) || cells[0] * cells[1] > MOST {
        give_up(format!("a depth of {}x{} pixels, {} samples", size[0], size[1], d.SampleDesc.Count));
        return false;
    }
    crate::cardzones::own(list, "layer: what hides, made small");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "what hides (ours): the farthest depth of every 8 by 8 pixels".to_owned());
    // (The copy of the frame before reads the cells.)
    crate::barriers::wait(list, crate::barriers::Wait::CopyAfter);
    pass.commands(&host.device, list.list(), depth, format, size, MADE.fetch_add(1, Relaxed).wrapping_add(1));
    SIZE.store(u64::from(size[0]) << 32 | u64::from(size[1]), Relaxed);
    list.keep(depth);
    static SAID: OnceLock<()> = OnceLock::new();
    if SAID.set(()).is_ok() {
        tracing::info!(?size, format = d.Format.0, "hidden things: the first scene's depth is made small");
    }
    true
}

/// At the upscaler's dispatch of the same frame, whose camera is shifted by `shift` pixels: the small depth to the
/// processor.
pub(crate) fn send(list: &HostList, shift: [f32; 2]) {
    let size = SIZE.load(Relaxed);
    if size == 0 || !on() {
        return;
    }
    let Some(pass) = pass() else { return };
    // (No picture made since the last copy: the cells are another frame's than this shift.)
    static SENT_OF: AtomicU32 = AtomicU32::new(0);
    let made = MADE.load(Relaxed);
    if SENT_OF.swap(made, Relaxed) == made {
        return;
    }
    let mut copy = Sent { number: 0, shift, size: [(size >> 32) as u32, size as u32] };
    crate::cardzones::own(list, "layer: what hides, sent");
    crate::barriers::wait(list, crate::barriers::Wait::CopyBefore);
    let Some(number) = pass.copy(list.list(), copy.cells()) else {
        give_up("no list that writes a word behind a copy".to_owned());
        return;
    };
    copy.number = number;
    SENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)[(number % COPIES) as usize] = Some(copy);
}

/// A camera of the title's, as its scan reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// To the right, up, and back from where it looks.
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub back: [f32; 3],
    pub place: [f32; 3],
    /// What the projection multiplies by, and the shift of the frame it takes off, both of half a picture.
    pub scale: [f32; 2],
    pub shift: [f32; 2],
    /// The nearest and farthest distance it shows, and the picture's size in pixels.
    pub planes: [f32; 2],
    pub size: [f32; 2],
}

/// A box in the world: its least corner and its greatest.
pub type Cuboid = [[f32; 3]; 2];

/// geneva (27 Dec 2026): a box turned as the thing in it stands: its middle, the ways its sides run (each of length 1),
/// and half its size along each.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Turned {
    middle: [f32; 3],
    ways: [[f32; 3]; 3],
    half: [f32; 3],
}

impl Turned {
    /// The box `b` as it is, along the axes of the world.
    fn straight(b: &Cuboid) -> Turned {
        Turned {
            middle: [0, 1, 2].map(|j| (b[0][j] + b[1][j]) * 0.5),
            ways: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            half: [0, 1, 2].map(|j| (b[1][j] - b[0][j]) * 0.5),
        }
    }

    /// The box of a thing that `around` is around: `own`, its box in its own measure, turned by the `rows` of its matrix.
    /// `None`: turned so it does not reach just as far along the axes of the world as `around` does, so the numbers are
    /// not the same thing's, or not of one moment.
    fn of(around: &Cuboid, own: &Cuboid, rows: [[f32; 3]; 3]) -> Option<Turned> {
        let straight = Turned::straight(around);
        let long = rows.map(|r| dot(r, r).sqrt());
        if !long.iter().all(|l| (0.01..100.0).contains(l)) {
            return None;
        }
        let ways = [0, 1, 2].map(|i| rows[i].map(|v| v / long[i]));
        let half = [0, 1, 2].map(|i| (own[1][i] - own[0][i]) * 0.5 * long[i]);
        let same = (0..3).all(|j| {
            let reach: f32 = (0..3).map(|i| ways[i][j].abs() * half[i]).sum();
            half[j] >= 0.0
                && dot(ways[j], ways[(j + 1) % 3]).abs() < 0.01
                && (reach - straight.half[j]).abs() <= 0.02 + 0.01 * straight.half[j]
        });
        same.then_some(Turned { middle: straight.middle, ways, half })
    }
}

/// geneva (27 Dec 2026): a thing that may move, where it stands in a scan.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mover {
    /// Its box along the axes of the world, the same box turned as it stands, and whether the title's numbers told how it
    /// stands (if not, the second is the first).
    around: Cuboid,
    turned: Turned,
    known: bool,
}

impl Mover {
    /// The thing that `around` is around, whose doors or limbs may reach `margin` out of it. `own`: its box in its own
    /// measure, and the rows of its matrix.
    pub fn new(around: &Cuboid, margin: f32, own: Option<(Cuboid, [[f32; 3]; 3])>) -> Mover {
        let told = own.and_then(|(own, rows)| Turned::of(around, &own, rows));
        let turned = told.unwrap_or_else(|| Turned::straight(around));
        Mover {
            around: [around[0].map(|v| v - margin), around[1].map(|v| v + margin)],
            turned: Turned { half: turned.half.map(|v| v + margin), ..turned },
            known: told.is_some(),
        }
    }
}

/// Where a box is in a picture, in pixels, and its nearest and farthest distance.
#[derive(Clone, Copy, Debug)]
struct Framed {
    least: [f32; 2],
    most: [f32; 2],
    near: f32,
    far: f32,
}

#[inline]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

// (Not `f32::min` and `max`, which look for numbers that are none: these become one instruction for many cells at once.)
#[inline]
fn low(a: f32, b: f32) -> f32 {
    if b < a { b } else { a }
}

#[inline]
fn high(a: f32, b: f32) -> f32 {
    if b > a { b } else { a }
}

impl Camera {
    /// Bytes of the title's record that are read.
    pub const RECORD: usize = 0x730;

    /// From the title's record of it: `None`: no camera (yet).
    pub fn of(record: &[u8; Camera::RECORD]) -> Option<Camera> {
        let f = |at: usize| f32::from_le_bytes([record[at], record[at + 1], record[at + 2], record[at + 3]]);
        let three = |at: usize| [f(at), f(at + 4), f(at + 8)];
        let c = Camera {
            right: three(0xC0),
            up: three(0xD0),
            back: three(0xE0),
            place: three(0xF0),
            scale: [f(0x80), f(0x94)],
            shift: [f(0xA0), f(0xA4)],
            planes: [f(0x6D0), f(0x6D4)],
            size: [f(0x720), f(0x724)],
        };
        let one = |v: [f32; 3]| (dot(v, v) - 1.0).abs() < 0.01;
        let good = one(c.right)
            && one(c.up)
            && one(c.back)
            && c.place.iter().all(|v| v.is_finite())
            && c.scale.iter().all(|v| (0.05..100.0).contains(v))
            && c.shift.iter().all(|v| v.abs() < 0.1)
            && c.planes[0] > 0.0
            && c.planes[1] > c.planes[0] * 2.0
            && c.planes[1].is_finite()
            && c.size.iter().all(|v| (64.0..8192.0).contains(v));
        good.then_some(c)
    }

    /// How near a depth of its picture (nearer is greater) is: 1 over the distance along the way it looks; nothing (the
    /// sky): 0.
    #[cfg(test)]
    fn nearness(&self, depth: f32) -> f32 {
        let [scale, least] = self.nearness_of();
        if depth > SKY { depth * scale + least } else { 0.0 }
    }

    /// What a depth is multiplied by for its nearness, and what is added then.
    fn nearness_of(&self) -> [f32; 2] {
        let [n, f] = self.planes;
        [(f - n) / (n * f), 1.0 / f]
    }

    /// A place seen from here: to the right, up, and ahead.
    #[inline]
    fn view(&self, at: [f32; 3]) -> [f32; 3] {
        let p = [at[0] - self.place[0], at[1] - self.place[1], at[2] - self.place[2]];
        [dot(p, self.right), dot(p, self.up), -dot(p, self.back)]
    }

    /// The pixel of what is so far to the right, up, and ahead.
    #[inline]
    fn pixel(&self, [x, y, d]: [f32; 3]) -> [f32; 2] {
        let across = x * self.scale[0] / d - self.shift[0];
        let up = y * self.scale[1] / d - self.shift[1];
        [(across * 0.5 + 0.5) * self.size[0], (0.5 - up * 0.5) * self.size[1]]
    }

    /// The way to what is at pixel `p`, as long as it goes 1 ahead.
    fn ray(&self, p: [f32; 2]) -> [f32; 3] {
        let x = (p[0] / self.size[0] * 2.0 - 1.0 + self.shift[0]) / self.scale[0];
        let y = (1.0 - p[1] / self.size[1] * 2.0 + self.shift[1]) / self.scale[1];
        [0, 1, 2].map(|i| self.right[i] * x + self.up[i] * y - self.back[i])
    }

    /// The place `d` ahead that is at pixel `p`.
    fn place_at(&self, p: [f32; 2], d: f32) -> [f32; 3] {
        let ray = self.ray(p);
        [0, 1, 2].map(|i| self.place[i] + ray[i] * d)
    }

    /// Where a box is in its picture; `None`: not wholly ahead of it.
    fn frame(&self, b: &Cuboid) -> Option<Framed> {
        // What each side of the box adds to a corner, to the right, up and ahead.
        let side = |i: usize, end: usize| {
            let v = b[end][i] - self.place[i];
            [v * self.right[i], v * self.up[i], -v * self.back[i]]
        };
        let sides = [0, 1, 2].map(|i| [side(i, 0), side(i, 1)]);
        let mut r = Framed { least: [f32::MAX; 2], most: [f32::MIN; 2], near: f32::MAX, far: 0.0 };
        for k in 0..8 {
            let v = [0, 1, 2].map(|j| sides[0][k & 1][j] + sides[1][k >> 1 & 1][j] + sides[2][k >> 2][j]);
            if v[2] < 0.3 {
                return None;
            }
            let p = self.pixel(v);
            for i in 0..2 {
                r.least[i] = low(r.least[i], p[i]);
                r.most[i] = high(r.most[i], p[i]);
            }
            r.near = low(r.near, v[2]);
            r.far = high(r.far, v[2]);
        }
        Some(r)
    }

    /// Where a turned box is in its picture. With `near` under 0.3 it is not wholly ahead of it, and where it is says
    /// nothing.
    fn frame_turned(&self, b: &Turned) -> Framed {
        let middle = self.view(b.middle);
        // What half of each side adds to that, to the right, up and ahead.
        let sides = [0, 1, 2].map(|i| {
            let side = b.ways[i].map(|v| v * b.half[i]);
            [dot(side, self.right), dot(side, self.up), -dot(side, self.back)]
        });
        let mut r = Framed { least: [f32::MAX; 2], most: [f32::MIN; 2], near: f32::MAX, far: f32::MIN };
        for k in 0..8 {
            let v = [0, 1, 2].map(|j| (0..3).fold(middle[j], |v, i| v + [-1.0, 1.0][k >> i & 1] * sides[i][j]));
            r.near = low(r.near, v[2]);
            r.far = high(r.far, v[2]);
            if v[2] >= 0.3 {
                let p = self.pixel(v);
                for i in 0..2 {
                    r.least[i] = low(r.least[i], p[i]);
                    r.most[i] = high(r.most[i], p[i]);
                }
            }
        }
        r
    }

    /// How far ahead the farthest corner of a box is.
    fn farthest(&self, b: &Cuboid) -> f32 {
        (0..8).map(|k| self.view([0, 1, 2].map(|i| b[k >> i & 1][i]))[2]).fold(f32::MIN, high)
    }
}

/// A depth of so much and less: nothing was drawn there.
const SKY: f32 = 1e-9;

/// A picture of the past: for every cell how near its farthest pixel was (1 over the distance; 0: hides nothing).
struct Past {
    camera: Camera,
    /// The scan its camera was the camera of.
    scan: u64,
    wide: usize,
    high: usize,
    cells: Vec<f32>,
}

/// What covers a stretch of cells: how near the nearest and the farthest cell are, and by how much a cell is nearer at
/// most than the one before it and the one behind it, across and down.
#[derive(Clone, Copy, Debug)]
struct Cover {
    near: f32,
    far: f32,
    steps: [[f32; 2]; 2],
}

impl Past {
    /// Of the depths of a copy, without what may have `moving` in it.
    fn new(camera: Camera, scan: u64, size: [u32; 2], mut cells: Vec<f32>, moving: &[Mover]) -> Past {
        let [wide, high] = size.map(|n| n.div_ceil(CELL) as usize);
        let [scale, least] = camera.nearness_of();
        for z in &mut cells {
            *z = if *z > SKY { *z * scale + least } else { 0.0 };
        }
        let mut past = Past { camera, scan, wide, high, cells };
        // (The test flag `wide_holes`: as before, by their boxes along the axes of the world.)
        let as_before = crate::trial::flag("wide_holes");
        let mut opened = 0;
        for m in moving {
            opened += if as_before { past.open_around(&m.around) } else { past.open(&m.turned) };
        }
        let known = moving.iter().filter(|m| m.known).count();
        for (count, n) in COUNTS[6..].iter().zip([moving.len() as u64, known as u64, opened, (wide * high) as u64]) {
            count.fetch_add(n, Relaxed);
        }
        past
    }

    /// The cells within `[least, most]` pixels, at least one: columns and rows, the last one not in it.
    fn cells_of(&self, least: [f32; 2], most: [f32; 2]) -> [[usize; 2]; 2] {
        let one = |least: f32, most: f32, n: usize| {
            let c = CELL as f32;
            let from = ((least / c).floor().max(0.0) as usize).min(n - 1);
            let to = ((most / c).floor() + 1.0).max(0.0) as usize;
            [from, to.clamp(from + 1, n)]
        };
        [one(least[0], most[0], self.wide), one(least[1], most[1], self.high)]
    }

    /// What stood in this box hides nothing from now on: every cell whose farthest pixel may show it is opened, and none
    /// that shows what is beside it. How many were.
    ///
    /// geneva (27 Dec 2026): at first all cells around its box along the axes of the world went that were as far off as
    /// that ([`Past::open_around`]). A car or a sign over the road that stands askew to those axes has a box that takes in
    /// the road around it, and a near one opened half the picture (reckoned for a street of the game): what stood hidden behind
    /// that was drawn.
    fn open(&mut self, b: &Turned) -> u64 {
        let c = self.camera;
        let far = c.frame_turned(b).far;
        if far <= 0.0 {
            return 0;
        }
        // (A cell is asked for at its middle, and a pixel of it is up to 0.71 cells beside that. A hand more for the steps
        // of the depth.)
        let focal = low(c.scale[0] * c.size[0], c.scale[1] * c.size[1]) * 0.5;
        let more = 0.1 + 0.75 * CELL as f32 * far / focal;
        let b = Turned { half: b.half.map(|v| v + more), ..*b };
        let f = c.frame_turned(&b);
        let [[x0, x1], [y0, y1]] = if f.near < 0.3 {
            // (Around the camera or beside it: anywhere in the picture.)
            [[0, self.wide], [0, self.high]]
        } else if (0..2).any(|i| f.most[i] < 0.0 || f.least[i] > c.size[i]) {
            return 0;
        } else {
            self.cells_of(f.least, f.most)
        };
        let (least, most) = (1.0 / f.far, 1.0 / high(f.near, 1e-3));
        let mut opened = 0;
        for y in y0..y1 {
            for x in x0..x1 {
                let w = &mut self.cells[y * self.wide + x];
                // (Nearer or farther than all of the box: most of them, and done with at once.)
                if *w < least || *w > most {
                    continue;
                }
                let at = c.place_at([x, y].map(|n| (n as f32 + 0.5) * CELL as f32), 1.0 / *w);
                let off = [0, 1, 2].map(|j| at[j] - b.middle[j]);
                if (0..3).all(|i| dot(off, b.ways[i]).abs() <= b.half[i]) {
                    *w = 0.0;
                    opened += 1;
                }
            }
        }
        opened
    }

    /// The same as it was done at first, by its box along the axes of the world: all cells around that which are as far
    /// off as it is.
    fn open_around(&mut self, b: &Cuboid) -> u64 {
        let margin = CELL as f32;
        let ([[x0, x1], [y0, y1]], near, far) = match self.camera.frame(b) {
            Some(f) => {
                let out = |i: usize| f.most[i] < -margin || f.least[i] > self.camera.size[i] + margin;
                if out(0) || out(1) {
                    return 0;
                }
                (self.cells_of(f.least.map(|v| v - margin), f.most.map(|v| v + margin)), f.near, f.far)
            }
            // (Around the camera: anywhere in the picture, as far as its farthest corner.)
            None => ([[0, self.wide], [0, self.high]], 0.0, self.camera.farthest(b)),
        };
        if far <= 0.0 {
            return 0;
        }
        let (least, most) = (1.0 / (far + 0.5), 1.0 / high(near - 0.5, 1e-3));
        let mut opened = 0;
        for y in y0..y1 {
            for w in &mut self.cells[y * self.wide + x0..y * self.wide + x1] {
                if *w >= least && *w <= most {
                    *w = 0.0;
                    opened += 1;
                }
            }
        }
        opened
    }

    /// What covers these cells; `None`: one of them is not as near as `least`.
    fn look(&self, [[x0, x1], [y0, y1]]: [[usize; 2]; 2], least: f32) -> Option<Cover> {
        let mut c = Cover { near: 0.0, far: f32::MAX, steps: [[0.0; 2]; 2] };
        let mut above: Option<&[f32]> = None;
        let step = |s: &mut [f32; 2], one: &[f32], next: &[f32]| {
            let [mut more, mut less] = *s;
            for (&a, &b) in one.iter().zip(next) {
                more = high(more, b - a);
                less = high(less, a - b);
            }
            *s = [more, less];
        };
        for y in y0..y1 {
            let row = &self.cells[y * self.wide + x0..y * self.wide + x1];
            let (mut far, mut near) = (f32::MAX, c.near);
            for &w in row {
                far = low(far, w);
                near = high(near, w);
            }
            if far < least {
                return None;
            }
            c.near = near;
            c.far = low(c.far, far);
            step(&mut c.steps[0], row, &row[1..]);
            if let Some(above) = above {
                step(&mut c.steps[1], above, row);
            }
            above = Some(row);
        }
        Some(c)
    }
}

/// What became of the question whether a thing is hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Hidden,
    /// Around the camera, too near it, or outside the older picture.
    Unknown,
    /// Somewhere around it the older picture reaches as far as the thing: it is seen, most often.
    Open,
    /// The camera moved too far for what covers it.
    Moved,
    /// Two things that cover it may have moved apart.
    Gap,
    /// It reaches over a border of the older picture beyond which the new one shows more.
    Border,
}

/// The number of answers there are.
pub const ANSWERS: usize = 6;

/// The past as the scan of a frame may use it.
pub struct Map {
    past: Arc<Past>,
    now: Camera,
    /// How far the camera has moved since, to the older one's right, up and ahead.
    way: [f32; 3],
    /// geneva (27 Dec 2026): the ray of the new picture's first corner, and what a pixel to the right and one down add to
    /// it: to the older camera's right, up and ahead.
    rays: [[f32; 3]; 3],
    /// For each cell of the new picture what [`Map::covered`] says of it, once it was asked ([`UNASKED`]).
    cells: Vec<AtomicU32>,
    /// The number of this scan.
    pub scan: u64,
}

/// How far beside a thing is looked at most, in pixels.
const FARTHEST: f32 = 96.0;
/// The widest gap, in pixels, that may have opened between two things without what is behind them being shown at once.
const GAP: f32 = 6.0;
/// The pixels a border of the older picture may lie inside the new one.
const BORDER: f32 = 2.0;
/// Pixels at each side of a cell of the new picture that are not followed: the frames' shifts put it up to one pixel
/// beside the older picture's cells, and what looks out by less than that and a half is no loss.
const INSET: f32 = 1.5;
/// A cell not asked yet (no number has these bits here).
const UNASKED: u32 = u32::MAX;
/// Why a cell covers nothing, beside that it is open (0): what covers it may have moved too far, a gap may have opened, it
/// was not in the older picture. (Under 0, so that nothing is ever behind it.)
const FAR_MOVED: f32 = -1.0;
const GAP_OPENED: f32 = -2.0;
const NOT_THERE: f32 = -3.0;

impl Map {
    fn new(past: Arc<Past>, now: Camera, scan: u64) -> Map {
        let old = &past.camera;
        let way = [0, 1, 2].map(|i| now.place[i] - old.place[i]);
        let to_old = |v: [f32; 3]| [dot(v, old.right), dot(v, old.up), -dot(v, old.back)];
        let way = to_old(way);
        let ray = |p| to_old(now.ray(p));
        let (first, right, down) = (ray([0.0; 2]), ray([now.size[0], 0.0]), ray([0.0, now.size[1]]));
        let each = |end: [f32; 3], n: f32| [0, 1, 2].map(|j| (end[j] - first[j]) / n);
        let rays = [first, each(right, now.size[0]), each(down, now.size[1])];
        let cells = (0..past.cells.len()).map(|_| AtomicU32::new(UNASKED)).collect();
        Map { past, now, way, rays, cells, scan }
    }

    /// geneva (27 Dec 2026): how near (in the older picture's measure) the farthest of what covers this cell of the new
    /// picture is: what is farther off is not seen there. 0: it is open; under 0: see [`FAR_MOVED`].
    ///
    /// What the ray of a pixel meets `d` ahead stood in the older picture at one place, and the nearer it is the farther
    /// from where the ray's far end was: along a line. So all cells on that line are looked at, from the far end to
    /// where the nearest of them would have been met. Where all of them cover, and no gap has opened between them, the ray
    /// meets one of them.
    fn covered(&self, x: usize, y: usize) -> f32 {
        let past = &*self.past;
        let old = &past.camera;
        let cell = CELL as f32;
        let ray = |corner: usize| {
            let at = [x, y].map(|n| n as f32 * cell);
            let at = [0, 1].map(|i| at[i] + if corner >> i & 1 == 0 { INSET } else { cell - INSET });
            [0, 1, 2].map(|j| self.rays[0][j] + at[0] * self.rays[1][j] + at[1] * self.rays[2][j])
        };
        let rays = [ray(0), ray(1), ray(2), ray(3)];
        if rays.iter().any(|r| r[2] < 0.1) {
            return NOT_THERE;
        }
        // How near the nearest thing on the line is, as far as is known.
        let mut near = 0.0;
        for _ in 0..6 {
            // (The share of its distance the nearest still is away.)
            let left = 1.0 - near * self.way[2];
            if left < 0.4 {
                return FAR_MOVED;
            }
            let (mut least, mut most, mut moved) = ([f32::MAX; 2], [f32::MIN; 2], 0.0f32);
            for r in &rays {
                let end = near * r[2] / left;
                let ends = [old.pixel(*r), old.pixel([0, 1, 2].map(|j| r[j] + self.way[j] * end))];
                for i in 0..2 {
                    least[i] = low(least[i], low(ends[0][i], ends[1][i]));
                    most[i] = high(most[i], high(ends[0][i], ends[1][i]));
                    moved = high(moved, (ends[0][i] - ends[1][i]).abs());
                }
            }
            if (0..2).any(|i| least[i] < 0.0 || most[i] > old.size[i]) {
                return NOT_THERE;
            }
            if moved > FARTHEST {
                return FAR_MOVED;
            }
            // (The least number over 0: a cell that hides nothing ends the look.)
            let Some(cover) = past.look(past.cells_of(least, most), f32::MIN_POSITIVE) else { return 0.0 };
            if cover.near > near {
                near = cover.near;
                continue;
            }
            // Where a cell is nearer than the one before it and both drift forth, it leaves that one behind.
            let gap = (0..2).fold(0.0, |gap, i| {
                let ends = [self.drift(i, least[i]), self.drift(i, most[i])];
                let (back, forth) = (high(0.0, -low(ends[0], ends[1])), high(0.0, high(ends[0], ends[1])));
                high(gap, high(cover.steps[i][0] * forth, cover.steps[i][1] * back) / (left * left))
            });
            return if gap > GAP { GAP_OPENED } else { cover.far };
        }
        FAR_MOVED
    }

    /// The same, worked out the first time only.
    #[inline]
    fn cover_at(&self, x: usize, y: usize) -> f32 {
        let slot = &self.cells[y * self.past.wide + x];
        let known = slot.load(Relaxed);
        if known != UNASKED {
            return f32::from_bits(known);
        }
        let covered = self.covered(x, y);
        slot.store(covered.to_bits(), Relaxed);
        covered
    }

    /// Whether nothing of what is in this box can be seen. Asked in two ways, of which neither calls hidden what is seen:
    /// cell by cell, which finds more while the camera walks or drives; and all of it at once, which finds a little more
    /// while it only turns.
    pub fn hides(&self, b: &Cuboid) -> Answer {
        // (The test flag `whole_looks`: as before, all of it at once only.)
        static WHOLE: crate::trial::Quick = crate::trial::Quick::new("whole_looks");
        let answer = if WHOLE.on() { Answer::Open } else { self.hides_by_cells(b) };
        match answer {
            Answer::Hidden | Answer::Unknown => answer,
            _ if WHOLE.on() => self.hides_whole(b),
            _ => if self.hides_whole(b) == Answer::Hidden { Answer::Hidden } else { answer },
        }
    }

    /// Whether every cell of the new picture this box reaches into is covered by what is nearer than all of it.
    fn hides_by_cells(&self, b: &Cuboid) -> Answer {
        let past = &*self.past;
        let (Some(then), Some(f)) = (past.camera.frame(b), self.now.frame(b)) else { return Answer::Unknown };
        // (A hundredth and a foot for the depth's steps and boxes that are a little small.)
        let enough = (then.near - 0.3) / 1.01;
        if enough < 1.0 || (0..2).any(|i| f.most[i] <= 0.0 || f.least[i] >= self.now.size[i]) {
            return Answer::Unknown;
        }
        let least = 1.0 / enough;
        let why = |covered: f32| match covered {
            FAR_MOVED => Answer::Moved,
            GAP_OPENED => Answer::Gap,
            NOT_THERE => Answer::Border,
            _ => Answer::Open,
        };
        // The middle first: most things that are seen are seen there.
        let middle = [0, 1].map(|i| ((f.least[i] + f.most[i]) * 0.5).clamp(0.0, self.now.size[i] - 1.0));
        let [[x, _], [y, _]] = past.cells_of(middle, middle);
        let covered = self.cover_at(x, y);
        if covered < least {
            return why(covered);
        }
        let [[x0, x1], [y0, y1]] = past.cells_of(f.least, f.most);
        for y in y0..y1 {
            for x in x0..x1 {
                let covered = self.cover_at(x, y);
                if covered < least {
                    return why(covered);
                }
            }
        }
        Answer::Hidden
    }

    /// One of a picture made up: of `old`, two scans ago, whose cells (of 8 by 8 pixels, line by line) are as deep as `depths`.
    /// For the tests of what goes by one.
    pub fn made(old: Camera, now: Camera, depths: Vec<f32>, scan: u64) -> Map {
        let past = Past::new(old, scan.saturating_sub(2), old.size.map(|n| n as u32), depths, &[]);
        Map::new(Arc::new(past), now, scan)
    }

    /// How many scans ago the past was the present, and how far the camera has moved since, in metres.
    pub fn age(&self) -> (u64, f32) {
        (self.scan - self.past.scan, dot(self.way, self.way).sqrt())
    }

    /// How far, along this axis of the picture, what stands still at pixel `v` of the older one has moved since, for each
    /// unit of its nearness (as it is from the new place).
    fn drift(&self, axis: usize, v: f32) -> f32 {
        let old = &self.past.camera;
        let half = old.size[axis] * 0.5;
        let focal = old.scale[axis] * half;
        if axis == 0 {
            (v - half + old.shift[0] * half) * self.way[2] - focal * self.way[0]
        } else {
            (v - half - old.shift[1] * half) * self.way[2] + focal * self.way[1]
        }
    }

    /// Whether the new picture shows nothing beyond this border of the older one that is between `near` and `far` ahead of
    /// it: `end` 0, where the pixels of `axis` begin, 1, where they end; `along`: the stretch of the border that is meant.
    fn closed(&self, axis: usize, end: usize, along: [f32; 2], near: f32, far: f32) -> bool {
        let old = &self.past.camera;
        [near, far].into_iter().all(|d| {
            along.into_iter().all(|along| {
                let mut p = [along; 2];
                p[axis] = [0.0, old.size[axis]][end];
                let v = self.now.view(old.place_at(p, d));
                if v[2] < 0.1 {
                    return false;
                }
                let at = self.now.pixel(v)[axis];
                if end == 0 { at <= BORDER } else { at >= self.now.size[axis] - BORDER }
            })
        })
    }

    /// The same as it was asked at first: everything around where it was in the older picture, as far as what covers it
    /// may have moved since, was nearer.
    fn hides_whole(&self, b: &Cuboid) -> Answer {
        let past = &*self.past;
        let old = &past.camera;
        let Some(f) = old.frame(b) else { return Answer::Unknown };
        // (A hundredth and a foot for the depth's steps and boxes that are a little small.)
        let enough = (f.near - 0.3) / 1.01;
        if enough < 1.0 || (0..2).any(|i| f.most[i] <= 0.0 || f.least[i] >= old.size[i]) {
            return Answer::Unknown;
        }
        let least = 1.0 / enough;
        // The middle first: most things that are seen are seen there.
        let middle = [0, 1].map(|i| ((f.least[i] + f.most[i]) * 0.5).clamp(0.0, old.size[i] - 1.0));
        let [[x, _], [y, _]] = past.cells_of(middle, middle);
        if past.cells[y * past.wide + x] < least {
            return Answer::Open;
        }
        let mut around = [[1.0f32; 2]; 2];
        for _ in 0..4 {
            let from = [0, 1].map(|i| f.least[i] - around[i][0]);
            let to = [0, 1].map(|i| f.most[i] + around[i][1]);
            let Some(cover) = past.look(past.cells_of(from, to), least) else { return Answer::Open };
            // (The share of its distance the nearest still is away.)
            let left = 1.0 - cover.near * high(self.way[2], 0.0);
            if left < 0.4 {
                return Answer::Moved;
            }
            let near = cover.near / left;
            let (mut all, mut gap) = (true, 0.0);
            for i in 0..2 {
                let ends = [self.drift(i, from[i]), self.drift(i, to[i])];
                let (back, forth) = (high(0.0, -low(ends[0], ends[1])), high(0.0, high(ends[0], ends[1])));
                // What covers a place now came from where it drifts away from.
                for (around, need) in around[i].iter_mut().zip([1.0 + near * forth, 1.0 + near * back]) {
                    if need > FARTHEST {
                        return Answer::Moved;
                    }
                    if need > *around {
                        *around = need * 1.2;
                        all = false;
                    }
                }
                // Where a cell is nearer than the one before it and both drift forth, it leaves that one behind.
                gap = high(gap, high(cover.steps[i][0] * forth, cover.steps[i][1] * back) / (left * left));
            }
            if !all {
                continue;
            }
            if gap > GAP {
                return Answer::Gap;
            }
            let far = low(f.far, 20_000.0);
            for i in 0..2 {
                let along = [high(from[1 - i], 0.0), low(to[1 - i], old.size[1 - i])];
                let over = [from[i] < 0.5, to[i] > old.size[i] - 0.5];
                if (0..2).any(|end| over[end] && !self.closed(i, end, along, 1.0 / cover.near, far)) {
                    return Answer::Border;
                }
            }
            return Answer::Hidden;
        }
        Answer::Moved
    }
}

/// A scan of the title's: its number, the frame it began in, its camera, what in its view may move, and what it goes by.
struct Scan {
    number: u64,
    frame: u64,
    camera: Camera,
    moving: Vec<Mover>,
    map: Option<Arc<Map>>,
}

/// The last scans (the oldest first), the past the last one goes by, the number of the copy looked at last, and that of the
/// picture that was in it.
struct Scans {
    scans: std::collections::VecDeque<Scan>,
    past: Option<Arc<Past>>,
    looked: u32,
    picture: u32,
}

/// Scans kept: a copy comes some two frames later.
const KEPT: usize = 10;
/// A past older than so many scans is none.
const TOO_OLD: u64 = 6;

/// Scans with a past and without one, the sum of the pasts' ages, of the ways moved since (in millimetres), copies whose
/// camera was not found, and copies of a picture that was sent before. From the seventh on: things that may move cut out
/// of the pictures, those of them turned as they stand, the cells opened for them, and all cells of those pictures.
static COUNTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

impl Scans {
    const fn new() -> Scans {
        Scans { scans: std::collections::VecDeque::new(), past: None, looked: 0, picture: 0 }
    }

    /// Takes the newest copy that has come, where it is newer than the one looked at last.
    fn take(&mut self, sent: &[Option<Sent>], arrived: impl Fn(&Sent) -> Option<(Vec<f32>, u32)>) {
        let mut sent: Vec<Sent> = sent.iter().flatten().filter(|s| s.number > self.looked).copied().collect();
        sent.sort_by_key(|s| std::cmp::Reverse(s.number));
        let Some((s, (cells, picture))) = sent.iter().find_map(|s| Some((s, arrived(s)?))) else { return };
        self.looked = s.number;
        if self.picture == picture {
            // (No scene was drawn since: the cells are the ones sent before.)
            COUNTS[5].fetch_add(1, Relaxed);
            return;
        }
        self.picture = picture;
        let Some(scan) = self.found(s) else {
            COUNTS[4].fetch_add(1, Relaxed);
            return;
        };
        self.past = Some(Arc::new(Past::new(scan.camera, scan.number, s.size, cells, &scan.moving)));
    }

    /// The one scan whose camera has the shift of a copy: the size of it alone, whichever way each side counts. `None`: none,
    /// or several (a title that shifts nothing tells no frame from another).
    fn found(&self, s: &Sent) -> Option<&Scan> {
        let size = s.size.map(|n| n as f32);
        let mut all = self.scans.iter().filter(|k| {
            k.camera.size == size && (0..2).all(|i| ((k.camera.shift[i] * size[i] * 0.5).abs() - s.shift[i].abs()).abs() < 2e-3)
        });
        all.next().filter(|_| all.next().is_none())
    }

    fn begin(&mut self, camera: Camera, frame: u64, sent: &[Option<Sent>], arrived: impl Fn(&Sent) -> Option<(Vec<f32>, u32)>) {
        let number = self.scans.back().map_or(1, |s| s.number + 1);
        self.take(sent, arrived);
        if self.scans.len() == KEPT {
            self.scans.pop_front();
        }
        let past = self.past.as_ref().filter(|p| number - p.scan <= TOO_OLD && p.camera.size == camera.size);
        let map = past.map(|past| Arc::new(Map::new(past.clone(), camera, number)));
        match &map {
            Some(map) => {
                let (age, moved) = map.age();
                COUNTS[0].fetch_add(1, Relaxed);
                COUNTS[2].fetch_add(age, Relaxed);
                COUNTS[3].fetch_add((moved * 1000.0) as u64, Relaxed);
            }
            None => {
                COUNTS[1].fetch_add(1, Relaxed);
            }
        }
        self.scans.push_back(Scan { number, frame, camera, moving: Vec::with_capacity(256), map });
    }

    /// The scan of this camera begun in this frame or the one before it.
    fn under_way(&mut self, camera: &Camera, frame: u64) -> Option<&mut Scan> {
        self.scans.iter_mut().rev().find(|s| s.camera == *camera && frame.wrapping_sub(s.frame) <= 1)
    }
}

static SCANS: Mutex<Scans> = Mutex::new(Scans::new());

/// A batch of the title's scan with `camera` is about to be looked through: what hides things from it, once something does.
/// The first batch of a scan takes the newest picture that has come.
pub fn scan(camera: &Camera) -> Option<Arc<Map>> {
    let pass = pass()?;
    let frame = crate::frame::current();
    let mut s = SCANS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(scan) = s.under_way(camera, frame) {
        return scan.map.clone();
    }
    let sent = *SENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    s.begin(*camera, frame, &sent, |s| pass.arrived(s.number, s.cells()));
    s.scans.back().and_then(|s| s.map.clone())
}

/// Things in the view of `camera` that may move: what they cover in its picture hides nothing. (Behind [`scan`].)
pub fn moving(camera: &Camera, things: &[Mover]) {
    if things.is_empty() {
        return;
    }
    let mut s = SCANS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(scan) = s.under_way(camera, crate::frame::current()) {
        scan.moving.extend_from_slice(things);
    }
}

/// For each thing (by its address) the last scan it was not hidden in: address << 16 | the scan's lowest 15 bits | left out.
static SHOWN: [AtomicU64; 1 << 16] = [const { AtomicU64::new(0) }; 1 << 16];
/// A thing is left out from the so many-th scan on that it is hidden in, one after the other. (The test flag `hide_sooner`:
/// from the second.)
const SURE: u64 = 4;

/// What is done with a thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Shown,
    /// Shown, and it was left out in the scan before.
    Back,
    LeftOut,
}

/// Whether to leave out the thing at `object`, `hidden` or not in scan `scan`.
pub fn verdict(object: usize, hidden: bool, scan: u64) -> Verdict {
    let index = ((object as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 48) as usize;
    let slot = &SHOWN[index];
    // (The scan each place was last asked in: a thing not asked in the scan before begins its four again.)
    static LAST: [AtomicU32; 1 << 16] = [const { AtomicU32::new(0) }; 1 << 16];
    let asked = LAST[index].swap((scan & 0x7FFF) as u32, Relaxed);
    let key = (object as u64) << 16;
    let scan = scan & 0x7FFF;
    let was = slot.load(Relaxed);
    let ours = was >> 16 == key >> 16;
    let left_out = ours && was & 1 == 1;
    let missed = (scan.wrapping_sub(u64::from(asked)) & 0x7FFF) > 1;
    if !hidden || !ours || missed {
        // (A thing not known, or whose place another has: seen now.)
        slot.store(key | scan << 1, Relaxed);
        return if left_out { Verdict::Back } else { Verdict::Shown };
    }
    static SOONER: crate::trial::Quick = crate::trial::Quick::new("hide_sooner");
    let since = scan.wrapping_sub(was >> 1) & 0x7FFF;
    if since < if SOONER.on() { 2 } else { SURE } {
        return Verdict::Shown;
    }
    if !left_out {
        slot.store(was | 1, Relaxed);
    }
    Verdict::LeftOut
}

/// The counts since the last line, for it.
pub fn report() -> String {
    let [with, without, ages, moved, lost, same, movers, known, opened, cells] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let per = |n: u64| n as f64 / with.max(1) as f64;
    format!(
        "{with} scans with a picture {:.1} frames old, the camera {:.2} m further, {without} without; {lost} pictures whose camera was not found, {same} \
         that were not new; {movers} things that may move cut out of the pictures ({known} of them turned as they stand), {:.1}% of the cells opened",
        per(ages),
        per(moved) / 1000.0,
        100.0 * opened as f64 / cells.max(1) as f64
    )
}

#[cfg(test)]
#[path = "cover_test.rs"]
mod tests;
