//! geneva (1 Jan 2027): what shines, without ray tracing.
//!
//! A surface that mirrors sends out a ray for a pixel. What the ray meets on the screen the title finds by itself; the rest
//! is for ray tracing, and where none is traced every such ray "misses" and brings back the open sky
//! (`06bb6e728c7c99bf`): the back of a car shines blue over a dark road, and at night nothing beside the screen shines in
//! anything. Here such a ray brings back what the last picture showed on that side, softly, and the sky where that is open:
//!
//! - Behind the title's step that keeps the picture's light for the next frame (`e6d8226a6870f577`): that light as
//!   [`CELLS`] cells.
//! - Behind its step for the rays that missed: every cell at its place in the world; at [`POINTS`] points of the picture the
//!   light of all cells before its surface as a mean and a slope (to which side it is brighter), nearer ones counting more;
//!   and for each ray the value of the points round it on a like surface, in its direction. The title's own hits on the
//!   screen are laid over it afterwards.
//!
//! The idea and the sums of the gathering are larp-battlemage's `ambient.rs` (GPL-3.0-or-later), there without the rays'
//! own directions. These stand in the title's picture of its rays, twelve bits for each of two numbers, with the
//! distance of each pixel beside it; how a pixel looks into the world stands in a table of the same step.
//!
//! Water keeps the sky: almost all it mirrors is that.
//!
//! `gleam = 1`: how much of the light found a ray brings; off when not set. Test flags: `gleam_off`, `gleam_less` (half).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

/// The title's step that keeps the picture's light, and where its picture stands (root parameter, byte).
const KEEPS: &str = "e6d8226a6870f577";
pub(crate) const KEPT_LIGHT: (usize, u64) = (1, 64);
/// Its step for the rays that hit nothing: where the light it writes stands, its rays, how far off each pixel is, the scene's
/// depth; and, as a place in a buffer, how a pixel looks into the world: two numbers that make a distance of a depth, then
/// for each axis of the world what to multiply (right, up, 1) with. The card reads them there, as the title's step does.
const MISSES: &str = "06bb6e728c7c99bf";
pub(crate) const LIGHT: (usize, u64) = (1, 416);
pub(crate) const RAYS: (usize, u64) = (1, 352);
pub(crate) const AWAY: (usize, u64) = (1, 384);
pub(crate) const DEPTH: (usize, u64) = (0, 4000);
pub(crate) const LOOK: (usize, u64, u64) = (1, 256, 8);
pub(crate) const LOOK_WORDS: usize = 11;
/// The root parameter whose first number says which rays: 0 those of the scene, others glass and water.
pub(crate) const WHICH: usize = 2;

/// Cells across and down, and points.
const CELLS: [u32; 2] = [48, 27];
const POINTS: [u32; 2] = [120, 68];

const SOURCE: &str = r#"
cbuffer Set : register(b0) {
    float level;
    uint unused;
    uint2 wide;                 // pixels of the depth
    uint2 size;                 // pixels of the picture of the rays
};
Texture2D<float> depth : register(t0);
Texture2D<uint> rays : register(t1);
Texture2D<float> away : register(t2);
ByteAddressBuffer look : register(t3);
RWTexture2D<float4> light : register(u0);
RWStructuredBuffer<float4> cells : register(u1);        // the light of each; their mean; the place of each
RWStructuredBuffer<float4> spots : register(u2);        // five for each point: red, green, blue, how much is solid (slope, mean); how far off, its surface

#define ALL (CX * CY)
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);

float3 way(float2 at) {
    float3 n = float3(at.x * 2 - 1, 1 - at.y * 2, 1);
    return float3(dot(asfloat(look.Load3(8)), n), dot(asfloat(look.Load3(20)), n), dot(asfloat(look.Load3(32)), n));
}

float off(float2 at) {
    float d = depth.Load(int3(min(uint2(at * wide), wide - 1), 0));
    float2 plane = asfloat(look.Load2(0));
    return clamp(plane.x / (plane.y + 1 - d), 0.01, 1000);
}

// Which way the surface at a point faces, by the places [STEP] pixels beside it: on each axis the side that is nearer in depth.
float3 facing(float2 p, float3 here, float far) {
    float2 s = STEP / float2(wide);
    float4 o = float4(off(saturate(p - float2(s.x, 0))), off(saturate(p + float2(s.x, 0))), off(saturate(p - float2(0, s.y))), off(saturate(p + float2(0, s.y))));
    float4 d = abs(o - far);
    float3 across = d.x < d.y ? here - way(p - float2(s.x, 0)) * o.x : way(p + float2(s.x, 0)) * o.y - here;
    float3 down = d.z < d.w ? here - way(p - float2(0, s.y)) * o.z : way(p + float2(0, s.y)) * o.w - here;
    float3 n = cross(across, down);
    n *= rsqrt(max(dot(n, n), 1e-20));
    return dot(n, here) > 0 ? -n : n;
}

[numthreads(8, 9, 1)]
void keep(uint2 at : SV_DispatchThreadID) {
    uint2 all;
    light.GetDimensions(all.x, all.y);
    float4 mean = cells[ALL];
    float most = mean.a > 0 ? 10 * dot(mean.rgb, LUMA) + 1e-4 : 1e5;
    float3 sum = 0;
    for (uint j = 0; j < 5; j++)
        for (uint i = 0; i < 5; i++) {
            float2 p = (at + (float2(i, j) + 0.5) / 5) / float2(CX, CY);
            float3 c = light[uint2(p * all)].rgb;
            c = any(isnan(c)) || any(isinf(c)) ? 0 : max(c, 0);
            sum += c / max(1, dot(c, LUMA) / most);
        }
    uint n = at.y * CX + at.x;
    float4 was = cells[n];
    cells[n] = float4(was.a > 0 && mean.a > 0 ? lerp(was.rgb, sum / 25, 0.6) : sum / 25, 1);
}

[numthreads(1, 1, 1)]
void mean() {
    float3 sum = 0;
    for (uint i = 0; i < ALL; i++) sum += cells[i].rgb;
    float4 was = cells[ALL];
    cells[ALL] = float4(was.a > 0 ? lerp(was.rgb, sum / ALL, 0.2) : sum / ALL, 1);
}

[numthreads(8, 9, 1)]
void place(uint2 at : SV_DispatchThreadID) {
    float2 p = (at + 0.5) / float2(CX, CY);
    float far = off(p);
    cells[ALL + 1 + at.y * CX + at.x] = float4(way(p) * far, far * far);
}

[numthreads(8, 4, 1)]
void gather(uint2 at : SV_DispatchThreadID) {
    float2 p = (at + 0.5) / float2(PX, PY);
    float far = off(p);
    float3 here = way(p) * far;
    float near = 0.25 + 0.0025 * far * far;
    float3 n0 = facing(p, here, far);
    float every = 0, whole = 0;
    float3 each = 0, toward = 0, sum = 0, red = 0, green = 0, blue = 0;
    for (uint i = 0; i < ALL; i++) {
        float4 c = cells[ALL + 1 + i];
        float3 l = cells[i].rgb;
        float3 d = c.xyz - here;
        float dd = dot(d, d);
        float3 dir = d * rsqrt(dd + 0.25 * near);
        // (Only what stands before the surface: a bright wall does not shine in itself.)
        float w = c.w / (dd + near) * (saturate(3 * dot(dir, n0) - 0.3) + 0.004);
        every += w;
        each += w * dir;
        // (Where the sky is, the title's own answer holds.)
        if (c.w >= 8.1e5) continue;
        whole += w;
        toward += w * dir;
        sum += w * l;
        red += w * l.r * dir;
        green += w * l.g * dir;
        blue += w * l.b * dir;
    }
    every = 1 / max(every, 1e-6);
    uint n = (at.y * PX + at.x) * 5;
    spots[n + 3] = float4((toward - whole * every * each) * every, whole * every);
    whole = 1 / max(whole, 1e-6);
    sum *= whole;
    toward *= whole;
    spots[n] = float4(red * whole - sum.r * toward, sum.r);
    spots[n + 1] = float4(green * whole - sum.g * toward, sum.g);
    spots[n + 2] = float4(blue * whole - sum.b * toward, sum.b);
    spots[n + 4] = float4(far, n0);
}

[numthreads(8, 8, 1)]
void answer(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size) || cells[ALL].a == 0) return;
    uint ray = rays.Load(int3(at, 0));
    float far = away.Load(int3(at, 0));
    if (ray >> 30 == 1 || !(far > 0) || far > 900) return;
    float2 o = float2(ray & 0xfff, ray >> 12 & 0xfff) * (2.0 / 4095) - 1;
    float3 n = float3(o, 1 - abs(o.x) - abs(o.y));
    float t = saturate(-n.z);
    n.x += n.x >= 0 ? -t : t;
    n.y += n.y >= 0 ? -t : t;
    float2 p = (at + 0.5) / float2(size);
    // (Straight ahead is one long, or the record is none.)
    if (!(abs(length(way(0.5)) - 1) < 0.1)) return;
    n = normalize(n);
    float3 to = reflect(normalize(way(p)), n);
    float2 g = p * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - g0;
    float4 r = 0, e = 0, b = 0, s0 = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), 0, int2(PX, PY) - 1);
        uint s = (q.y * PX + q.x) * 5;
        float4 at0 = spots[s + 4];
        float same = saturate(dot(n, at0.yzw));
        float w = ((k & 1 ? f.x : 1 - f.x) * (k >> 1 ? f.y : 1 - f.y) + 1e-3) / (0.02 + abs(at0.x - far) / far) * (0.005 + same * same * same * same);
        r += w * spots[s];
        e += w * spots[s + 1];
        b += w * spots[s + 2];
        s0 += w * spots[s + 3];
        sum += w;
    }
    float3 all = float3(r.w, e.w, b.w) / sum;
    float3 found = all + 1.8 * float3(dot(r.xyz, to), dot(e.xyz, to), dot(b.xyz, to)) / sum;
    found = clamp(found, 0.35 * all, 2.8 * all) * level;
    float4 was = light[at];
    if (any(isnan(found)) || any(isinf(found)) || any(isnan(was)) || any(isinf(was))) return;
    // How much of that direction is solid: of the picture's own, less high above it, and below always.
    float solid = saturate((s0.w + 2.5 * dot(s0.xyz, to)) / sum) * (1 - smoothstep(0.3, 0.8, to.z));
    solid += (1 - solid) * (1 - smoothstep(-0.18, 0.02, to.z));
    light[at] = float4(lerp(max(was.rgb, 0), found, solid), was.a);
}
"#;

/// How much of the light found a ray brings; 0: off.
fn level() -> f32 {
    static ASKED: std::sync::LazyLock<f32> = std::sync::LazyLock::new(|| larp_core::config::active().gleam.unwrap_or(0.0) as f32);
    static OFF: crate::trial::Quick = crate::trial::Quick::new("gleam_off");
    static LESS: crate::trial::Quick = crate::trial::Quick::new("gleam_less");
    if *ASKED <= 0.0 || OFF.on() || GIVEN_UP.get().is_some() {
        0.0
    } else if LESS.on() {
        0.5 * *ASKED
    } else {
        *ASKED
    }
}

static GIVEN_UP: OnceLock<()> = OnceLock::new();

fn give_up(why: String) {
    if GIVEN_UP.set(()).is_ok() {
        tracing::warn!("what shines: as the title has it in this run: {why}");
    }
}

/// Which step of ours goes behind the title's program of this name, if any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Behind {
    Kept,
    Missed,
}

pub(crate) fn behind(program: &str) -> Option<Behind> {
    let which = match program {
        KEEPS => Behind::Kept,
        MISSES => Behind::Missed,
        _ => return None,
    };
    (level() > 0.0).then_some(which)
}

/// Views in our heap, in sets of four, used in turn: no list is as old as all of them.
const SETS: u32 = 64;
const SET: u32 = 4;
const WORDS: usize = 8;

struct Pass {
    root: ID3D12RootSignature,
    steps: [ID3D12PipelineState; 5],
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    cells: ID3D12Resource,
    spots: ID3D12Resource,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

const KEEP: usize = 0;
const MEAN: usize = 1;
const PLACE: usize = 2;
const GATHER: usize = 3;
const ANSWER: usize = 4;

fn source() -> String {
    let ([cx, cy], [px, py]) = (CELLS, POINTS);
    format!("#define CX {cx}\n#define CY {cy}\n#define PX {px}\n#define PY {py}\n#define STEP 4.0\n{SOURCE}")
}

/// A view of a picture to read, in `format`.
fn read(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    }
}

/// The pictures of a step: the scene's depth, the rays, how far off each is, and the light; and where the card has [`LOOK`].
pub(crate) struct Pictures<'a> {
    pub(crate) depth: &'a ID3D12Resource,
    pub(crate) rays: &'a ID3D12Resource,
    pub(crate) away: &'a ID3D12Resource,
    pub(crate) light: &'a ID3D12Resource,
    pub(crate) look: u64,
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::{PCSTR, s};
        let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 3)];
        let buffer = |kind, register| D3D12_ROOT_PARAMETER {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            crate::host::root_param_constants(0, WORDS as u32),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: ranges.len() as u32,
                        pDescriptorRanges: ranges.as_ptr(),
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            buffer(D3D12_ROOT_PARAMETER_TYPE_UAV, 1),
            buffer(D3D12_ROOT_PARAMETER_TYPE_UAV, 2),
            buffer(D3D12_ROOT_PARAMETER_TYPE_SRV, 3),
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            ..Default::default()
        };
        let text = source();
        // SAFETY: the descriptions point at live parameters, ranges and code through each call; the rest is plain object
        // creation.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let made = |entry: PCSTR| -> windows::core::Result<ID3D12PipelineState> {
                let code = crate::host::compile(&text, entry, s!("cs_5_1"))?;
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            };
            let steps = [made(s!("keep"))?, made(s!("mean"))?, made(s!("place"))?, made(s!("gather"))?, made(s!("answer"))?];
            let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: SETS * SET,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            let memory = |rows: u32| -> windows::core::Result<ID3D12Resource> {
                let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(rows) * 16,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                };
                let mut made: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut made)?;
                made.ok_or_else(windows::core::Error::empty)
            };
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                steps,
                cells: memory(2 * CELLS[0] * CELLS[1] + 1)?,
                spots: memory(5 * POINTS[0] * POINTS[1])?,
            })
        }
    }

    /// Sets everything for steps of ours on these pictures: each with the format it is viewed in, or none.
    fn bind(&self, device: &ID3D12Device, l: &ID3D12GraphicsCommandList, read_from: [Option<(&ID3D12Resource, DXGI_FORMAT)>; 3], light: (&ID3D12Resource, DXGI_FORMAT), look: u64, words: &[u32; WORDS]) {
        let first = self.next.fetch_add(1, Relaxed) % SETS * SET;
        let at = |n: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((first + n) * self.step) as usize };
        // SAFETY: an open list; a set of our heap no list in flight reads ([`SETS`]); live textures; buffers of ours that live
        // as long as the process; constants of the root signature's count.
        unsafe {
            for (n, picture) in read_from.iter().enumerate() {
                let (resource, format) = picture.map_or((None, DXGI_FORMAT_R32_FLOAT), |(r, f)| (Some(r), f));
                device.CreateShaderResourceView(resource, Some(&read(format)), at(n as u32));
            }
            let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: light.1,
                ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
            };
            device.CreateUnorderedAccessView(light.0, None, Some(&write), at(3));
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetComputeRoot32BitConstants(0, WORDS as u32, words.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(first * self.step) });
            l.SetComputeRootUnorderedAccessView(2, self.cells.GetGPUVirtualAddress());
            l.SetComputeRootUnorderedAccessView(3, self.spots.GetGPUVirtualAddress());
            l.SetComputeRootShaderResourceView(4, look);
        }
    }

    /// One of the steps; `wait` is recorded behind it.
    fn run(&self, l: &ID3D12GraphicsCommandList, step: usize, groups: [u32; 2], wait: &impl Fn()) {
        // SAFETY: an open list with everything set by `bind`.
        unsafe {
            l.SetPipelineState(&self.steps[step]);
            l.Dispatch(groups[0], groups[1], 1);
        }
        wait();
    }

    fn kept(&self, device: &ID3D12Device, l: &ID3D12GraphicsCommandList, light: (&ID3D12Resource, DXGI_FORMAT), wait: &impl Fn()) {
        // SAFETY: a live buffer (neither step reads through this view).
        let unused = unsafe { self.cells.GetGPUVirtualAddress() };
        self.bind(device, l, [None; 3], light, unused, &[0; WORDS]);
        self.run(l, KEEP, [CELLS[0].div_ceil(8), CELLS[1].div_ceil(9)], wait);
        self.run(l, MEAN, [1, 1], wait);
    }

    fn missed(&self, device: &ID3D12Device, l: &ID3D12GraphicsCommandList, pictures: [(&ID3D12Resource, DXGI_FORMAT); 4], look: u64, words: &[u32; WORDS], wait: &impl Fn()) {
        let [depth, rays, away, light] = pictures;
        self.bind(device, l, [Some(depth), Some(rays), Some(away)], light, look, words);
        self.run(l, PLACE, [CELLS[0].div_ceil(8), CELLS[1].div_ceil(9)], wait);
        self.run(l, GATHER, [POINTS[0].div_ceil(8), POINTS[1].div_ceil(4)], wait);
        self.run(l, ANSWER, [words[4].div_ceil(8), words[5].div_ceil(8)], wait);
    }
}

fn pass() -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| {
        let made = Pass::new(&crate::host::host()?.device);
        made.map_err(|e| give_up(format!("its programs, their root or their memory ({e})"))).ok()
    })
    .as_ref()
}

/// The numbers of a step for a depth of `wide` and rays of `size` pixels.
fn words(level: f32, wide: [u32; 2], size: [u32; 2]) -> [u32; WORDS] {
    [level.to_bits(), 0, wide[0], wide[1], size[0], size[1], 0, 0]
}

/// The format a picture of light is read and written in, if it is one the card can read where it writes.
fn of_light(device: &ID3D12Device, format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    let format = crate::fog::picture_view(format);
    if !matches!(format, DXGI_FORMAT_R11G11B10_FLOAT | DXGI_FORMAT_R16G16B16A16_FLOAT) {
        return None;
    }
    let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
    // SAFETY: a plain question about a format.
    unsafe {
        device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32).ok()?;
    }
    (support.Support2.contains(D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD | D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE)).then_some(format)
}

fn shape(picture: &ID3D12Resource) -> ([u32; 2], DXGI_FORMAT, bool) {
    // SAFETY: a live resource.
    let d = unsafe { picture.GetDesc() };
    let flat = d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.SampleDesc.Count == 1;
    ([d.Width as u32, d.Height], d.Format, flat)
}

/// Waits for what compute programs wrote before what follows reads or writes it.
fn settled(list: &HostList) {
    crate::barriers::wait(list, crate::barriers::Wait::Steps);
}

/// Behind the title's step that keeps the picture's light, `light`: its cells. Whether anything was recorded: then the list
/// has a heap, a root signature and a program of ours (`crate::draw::State::after_foreign`).
pub(crate) fn kept(list: &HostList, light: &ID3D12Resource) -> bool {
    let (Some(host), Some(pass)) = (crate::host::host(), pass()) else { return false };
    let (size, format, flat) = shape(light);
    let Some(view) = of_light(&host.device, format).filter(|_| flat) else {
        not_known(&format!("the light it keeps (a picture of format {} and {size:?} pixels)", format.0));
        return false;
    };
    crate::cardzones::own(list, "layer: what shines, kept");
    settled(list);
    pass.kept(&host.device, list.list(), (light, view), &|| settled(list));
    list.keep(light);
    KEPT.fetch_add(1, Relaxed);
    true
}

/// Behind the title's step for the rays that missed: what they bring back. As [`kept`].
pub(crate) fn missed(list: &HostList, p: &Pictures) -> bool {
    // (Nothing kept yet: the cells are empty memory.)
    if KEPT.load(Relaxed) == 0 {
        return false;
    }
    let level = level();
    let (Some(host), Some(pass)) = (crate::host::host(), pass()) else { return false };
    let ((wide, deep, a), (size, rays, b)) = (shape(p.depth), shape(p.rays));
    let ((same, away, c), (also, light, d)) = (shape(p.away), shape(p.light));
    let views = (crate::fog::depth_view(deep), of_light(&host.device, light));
    let is_ray = matches!(rays, DXGI_FORMAT_R32_UINT | DXGI_FORMAT_R32_TYPELESS);
    let away_as = match away {
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_FLOAT => Some(DXGI_FORMAT_R16_FLOAT),
        _ => None,
    };
    let ((Some(deep_as), Some(light_as)), Some(away_as), true, true) = (views, away_as, is_ray && size == same && size == also, a && b && c && d)
    else {
        not_known(&format!(
            "its rays (depth {wide:?} of format {}, rays {size:?} of {}, distance {same:?} of {}, light {also:?} of {})",
            deep.0, rays.0, away.0, light.0
        ));
        return false;
    };
    crate::cardzones::own(list, "layer: what shines");
    settled(list);
    let pictures = [(p.depth, deep_as), (p.rays, DXGI_FORMAT_R32_UINT), (p.away, away_as), (p.light, light_as)];
    pass.missed(&host.device, list.list(), pictures, p.look, &words(level, wide, size), &|| settled(list));
    for picture in [p.depth, p.rays, p.away, p.light] {
        list.keep(picture);
    }
    let answered = ANSWERED.fetch_add(1, Relaxed) + 1;
    if answered == 1 || answered.is_multiple_of(20_000) {
        tracing::info!(answered, kept = KEPT.load(Relaxed), ?wide, ?size, distance = away.0, light = light.0, level, "what shines: rays that missed bring back the last picture's light (gleam)");
    }
    true
}

/// Pictures of light kept, and of rays answered.
static KEPT: AtomicU64 = AtomicU64::new(0);
static ANSWERED: AtomicU64 = AtomicU64::new(0);

/// Something a step goes by was not there as known. (While a place loads, some of it is not there yet.)
pub(crate) fn not_known(what: &str) {
    static TIMES: AtomicU32 = AtomicU32::new(0);
    match TIMES.fetch_add(1, Relaxed) {
        0 => tracing::info!("what shines: not yet as known: {what}"),
        2000 if ANSWERED.load(Relaxed) == 0 => give_up(format!("not as known: {what}")),
        _ => {}
    }
}

#[cfg(test)]
#[path = "gleam_test.rs"]
mod tests;
