//! geneva (22 Dec 2026): smoothing of stair-stepped edges in the title's small picture, before the
//! upscaler reads it (`edge_smooth = <strength>`, above 0 to 1; off when not set).
//!
//! # Why there
//!
//! The upscaler smooths an edge by the frames it has seen of it. At 10 frames a second what moves, or
//! was hidden a moment ago, has none: there it enlarges the last small picture alone, and every step
//! of an edge in 640x352 is three pixels high on a 1920x1080 screen. Smoothed before it is enlarged,
//! the step is a slope. The small picture has a ninth of the screen's pixels, so it costs a ninth of
//! what the same pass costs behind the upscaler; and the title's text and map are drawn later, so
//! they are not touched.
//!
//! # How
//!
//! One compute pass in the manner of FXAA (Timothy Lottes, NVIDIA, 2009 to 2011; written anew here):
//! a texel whose light differs from its four neighbours' by an eighth of the brightest is on an edge;
//! the edge is followed up to [`STEPS`] texels both ways to where it steps, and the texel takes from
//! the one across the edge what a straight line between the two steps would cover of it. A thing
//! thinner than a texel takes a part of its surroundings. All of it on the colours' square roots: near
//! what the eye sees, and the same at every exposure. A texel on no edge is passed on as it was.
//!
//! The title's picture (or the fog's, [`crate::fog`]) is read and a texture of ours written, as the fog
//! does. The trial flag `no_smooth` (`crate::trial`) leaves the pass out; with `edge_smooth_when =
//! trial` it runs only under the flag `smooth`. (Ahead of XeSS, which finds the slope of an edge by
//! itself, it only blurs: `crate::xess`, 23 Dec 2026.)

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

const SOURCE: &str = r#"
cbuffer C : register(b0) { uint2 size; float strength; float unused; };
Texture2D<float4> picture : register(t0);
RWTexture2D<float4> smoothed : register(u0);

static const int STEPS = 10;

float3 root(int2 p) { return sqrt(max(picture.Load(int3(clamp(p, 0, int2(size) - 1), 0)).rgb, 0)); }
float light(int2 p) { return dot(root(p), float3(0.299, 0.587, 0.114)); }

// How far along the edge it steps, half a texel before the first pair of another light; the sign of
// that pair's difference in `turn`.
float ends(int2 p, int2 along, int2 across, float mean, float enough, out float turn) {
    turn = 0;
    [loop] for (int i = 1; i <= STEPS; i++) {
        float d = (light(p + along * i) + light(p + across + along * i)) * 0.5 - mean;
        if (abs(d) >= enough) { turn = d; return i - 0.5; }
    }
    return STEPS + 0.5;
}

[numthreads(8, 8, 1)]
void main(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size)) return;
    int2 p = int2(at);
    float4 c = picture.Load(int3(p, 0));
    float3 mine = sqrt(max(c.rgb, 0));
    float m = dot(mine, float3(0.299, 0.587, 0.114));
    float n = light(p + int2(0, -1)), s = light(p + int2(0, 1)), w = light(p + int2(-1, 0)), e = light(p + int2(1, 0));
    float high = max(m, max(max(n, s), max(w, e))), low = min(m, min(min(n, s), min(w, e)));
    float range = high - low;
    if (!(range > high * 0.125)) { smoothed[at] = c; return; }
    float nw = light(p + int2(-1, -1)), ne = light(p + int2(1, -1)), sw = light(p + int2(-1, 1)), se = light(p + int2(1, 1));
    // What is thinner than a texel: how far it stands out of all eight around it.
    float around = (2 * (n + s + w + e) + nw + ne + sw + se) / 12;
    float alone = saturate(abs(around - m) / range);
    alone = alone * alone * (3 - 2 * alone);
    alone = alone * alone * 0.6;
    bool level = abs(nw + sw - 2 * w) + 2 * abs(n + s - 2 * m) + abs(ne + se - 2 * e)
              >= abs(nw + ne - 2 * n) + 2 * abs(w + e - 2 * m) + abs(sw + se - 2 * s);
    float a = level ? n : w, b = level ? s : e;
    bool first = abs(a - m) >= abs(b - m);
    int2 across = (level ? int2(0, 1) : int2(1, 0)) * (first ? -1 : 1);
    int2 along = level ? int2(1, 0) : int2(0, 1);
    float mean = ((first ? a : b) + m) * 0.5, enough = max(abs(a - m), abs(b - m)) * 0.25;
    float turn_a, turn_b;
    float to_a = ends(p, -along, across, mean, enough, turn_a), to_b = ends(p, along, across, mean, enough, turn_b);
    // Of the side the edge steps to at its nearer end, only the texels on this one are covered by it.
    float turn = to_a < to_b ? turn_a : turn_b;
    float covered = (turn < 0) != (m - mean < 0) && turn != 0 ? 0.5 - min(to_a, to_b) / (to_a + to_b) : 0;
    float part = max(covered, alone) * strength;
    // (Under a hundredth it is no step but the surface's own grain: left exactly as it was.)
    if (part < 0.01) { smoothed[at] = c; return; }
    float3 mixed = lerp(mine, root(p + across), part);
    smoothed[at] = float4(mixed * mixed, c.a);
}
"#;

const CONSTANTS: u32 = 4;
/// Views in our heap, two a pass, used in turn: a pass a frame, and no list is 32 frames old.
const SETS: u32 = 32;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

static GIVEN_UP: OnceLock<()> = OnceLock::new();
static DONE: AtomicU64 = AtomicU64::new(0);

fn give_up(why: String) {
    if GIVEN_UP.set(()).is_ok() {
        tracing::warn!("edge smoothing: given up for the run, the upscaler reads the picture as it is: {why}");
    }
}

/// The strength asked for (`edge_smooth`); `None`: off.
fn asked() -> Option<f32> {
    static ASKED: OnceLock<Option<f32>> = OnceLock::new();
    *ASKED.get_or_init(|| larp_core::config::active().edge_smooth.filter(|&s| s > 0.0))
}

struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
    /// The smoothed picture; between lists in the state shaders read in.
    ours: Mutex<Option<ID3D12Resource>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let range = |kind, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
        let params = [
            crate::host::root_param_constants(0, CONSTANTS),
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
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            ..Default::default()
        };
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: the descriptions point at live parameters, ranges and code through each call; the
        // rest is plain object creation.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let code = crate::host::compile(SOURCE, s!("main"), s!("cs_5_1"))?;
            let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: SETS * 2,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                pipeline,
                ours: Mutex::new(None),
            })
        }
    }

    /// Our picture for one of `desc` viewed in `format`: the one there is if it is of its size and
    /// format, else a new one.
    fn ours(&self, device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, format: DXGI_FORMAT) -> Option<ID3D12Resource> {
        let mut ours = self.ours.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = ours.as_ref() {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            if (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, format) {
                return Some(t.clone());
            }
        }
        if !crate::sharpen::usable(device, format) {
            give_up(format!("shaders cannot store the picture's format {} on this host", format.0));
            return None;
        }
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a texture.
        let result = unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: desc.Width,
                    Height: desc.Height,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                },
                READ,
                None,
                &mut made,
            )
        };
        let (Ok(()), Some(made)) = (result, made) else {
            give_up(format!("no texture of {}x{} in format {}", desc.Width, desc.Height, format.0));
            return None;
        };
        *ours = Some(made.clone());
        Some(made)
    }

    /// The pass into `l`: `size` texels of `picture`, viewed in `format`, where compute shaders read
    /// it; `ours` in the state they read in, before and after.
    fn commands(
        &self,
        device: &ID3D12Device,
        l: &ID3D12GraphicsCommandList,
        (picture, format): (&ID3D12Resource, DXGI_FORMAT),
        ours: &ID3D12Resource,
        size: [u32; 2],
        strength: f32,
    ) {
        let set = self.next.fetch_add(1, Relaxed) % SETS * 2;
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((set + at) * self.step) as usize };
        let read = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
            },
        };
        let write = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: format,
            ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_UAV { MipSlice: 0, PlaneSlice: 0 } },
        };
        let constants: [u32; CONSTANTS as usize] = [size[0], size[1], strength.to_bits(), 0];
        let unordered = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        // SAFETY: an open list; slots of our heap no list in flight reads ([`SETS`]); live resources,
        // ours kept by the list and by the pass; constants of the root signature's count.
        unsafe {
            device.CreateShaderResourceView(picture, Some(&read), cpu(0));
            device.CreateUnorderedAccessView(ours, None::<&ID3D12Resource>, Some(&write), cpu(1));
            l.ResourceBarrier(&[crate::host::transition(ours, READ, unordered)]);
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(set * self.step) });
            l.SetPipelineState(&self.pipeline);
            l.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
            l.ResourceBarrier(&[crate::host::transition(ours, unordered, READ)]);
        }
    }
}

/// Records the smoothing of `size` texels of `picture` into `list`, where compute shaders read it: the
/// smoothed picture, in the state they read in, for the upscaler in its place. `None`: not asked for,
/// left out by a trial, or not possible; nothing was recorded. The list is left with a heap, root
/// signature and pipeline of ours (`crate::draw::State::after_foreign`).
pub(crate) fn record(list: &HostList, picture: &ID3D12Resource, size: [u32; 2]) -> Option<ID3D12Resource> {
    let strength = asked()?;
    static ALWAYS: LazyLock<bool> = LazyLock::new(|| larp_core::config::active().edge_smooth_when.as_deref() != Some("trial"));
    if GIVEN_UP.get().is_some() || size.contains(&0) || crate::trial::flag("no_smooth") || !(*ALWAYS || crate::trial::flag("smooth")) {
        return None;
    }
    let host = crate::host::host()?;
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    let pass = PASS
        .get_or_init(|| Pass::new(&host.device).map_err(|e| give_up(format!("its program or its root ({e})"))).ok())
        .as_ref()?;
    // SAFETY: a live resource.
    let desc = unsafe { picture.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.SampleDesc.Count != 1
        || u64::from(size[0]) > desc.Width
        || size[1] > desc.Height
    {
        give_up(format!("the picture ({}x{} format {}) is none it can read for {size:?}", desc.Width, desc.Height, desc.Format.0));
        return None;
    }
    let format = crate::fog::picture_view(desc.Format);
    let ours = pass.ours(&host.device, &desc, format)?;
    crate::cardzones::own(list, "layer: edge smoothing");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "edge smoothing (ours): the upscaler's picture into a texture of ours".to_owned());
    pass.commands(&host.device, list.list(), (picture, format), &ours, size, strength);
    list.keep(&ours);
    if DONE.fetch_add(1, Relaxed) == 0 {
        tracing::info!(?size, strength, format = format.0, "edge smoothing: the first frame with it (edge_smooth)");
    }
    Some(ours)
}

#[cfg(test)]
#[path = "smooth_test.rs"]
mod tests;
