//! geneva (12 Dec 2026), the potato mode's distance fog: `fog=<start>,<end>` in metres (off when
//! not set). What lies past `start` fades into the colour of the sky at the horizon behind it and is
//! gone in it at `end`, so that the world may stop there (`far_drop`, `apps/larp` `hooks.rs`)
//! with nothing seen to appear. The owner asked for the fog of the older games of this kind: what is
//! near stays as it is.
//!
//! # Where
//!
//! In front of the upscaler's dispatch ([`crate::fsr`]): there the layer has the title's picture at
//! its small size, the depth of it and, through the frame generation's camera source, the camera.
//! The picture is read, the fogged one is written into a texture of ours, and the upscaler is given
//! that one: nothing of the title's is written.
//!
//! # The colour
//!
//! Of the picture itself, so it holds at any hour and weather: sixteen directions around the
//! horizon, each the mean of the sky's texels 1 to 7 degrees above it that show no thing (their
//! depth is the far plane's) and are no brighter than three times the darkest, so the sun does not
//! colour it. They are kept
//! by direction in the world, not on the screen: turning the camera finds them as they were. They
//! are kept without the pre-exposure the title names in its dispatch, and follow the picture's by a
//! sixth a frame; at a cut (the dispatch's reset) they start anew. With no sky seen since, nothing
//! is fogged. The title's world has its third axis up.
//!
//! The sky's own texels are left as they are, above the horizon and below it.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use crate::host::HostList;

/// Directions around the horizon.
const DIRECTIONS: u32 = 16;

const SOURCE: &str = r#"
cbuffer C : register(b0) {
    float3 right; float tan_x;
    float3 up; float tan_y;
    float3 forward; float depth_a;
    float depth_b; float start; float per_metre; float exposure;
    uint2 size; uint far_is_zero; float follow;
};
Texture2D<float4> colour : register(t0);
Texture2D<float> depth : register(t1);
RWTexture2D<float4> fogged : register(u0);
RWStructuredBuffer<float4> sky : register(u1);

static const float TURN = 6.2831853;
bool is_sky(float d) { return far_is_zero ? d <= 1e-7 : d >= 0.9999999; }

// One thread a direction: the sky's texels 1 to 7 degrees above the horizon there.
[numthreads(16, 1, 1)]
void look(uint at : SV_DispatchThreadID) {
    static const float rise[4] = { 0.0175, 0.044, 0.079, 0.122 };
    float4 seen[24];
    float least = 1e30;
    [loop] for (uint i = 0; i < 24; i++) {
        seen[i] = 0;
        float turn = (float(at) + (float(i / 4) + 0.5) / 6.0 - 0.5) / 16.0 * TURN;
        float e = rise[i % 4];
        float3 ray = float3(cos(turn) * cos(e), sin(turn) * cos(e), sin(e));
        float z = dot(ray, forward);
        if (z < 0.05) continue;
        float2 p = float2(dot(ray, right) / (z * tan_x), -dot(ray, up) / (z * tan_y)) * 0.5 + 0.5;
        if (any(p < 0) || any(p >= 1)) continue;
        int3 texel = int3(int2(p * float2(size)), 0);
        if (!is_sky(depth.Load(texel))) continue;
        float3 c = max(colour.Load(texel).rgb, 0) / exposure;
        if (any(isnan(c)) || any(isinf(c))) continue;
        float light = dot(c, float3(0.2126, 0.7152, 0.0722));
        seen[i] = float4(c, 1);
        least = min(least, light);
    }
    // Not the sun, its glare or a lit cloud: what is over three times as bright as the darkest.
    float4 sum = 0;
    [loop] for (uint k = 0; k < 24; k++) {
        if (seen[k].w > 0 && dot(seen[k].rgb, float3(0.2126, 0.7152, 0.0722)) <= 3 * least + 1e-4) sum += seen[k];
    }
    float4 before = sky[at];
    if (sum.w > 0) {
        float3 now = sum.rgb / sum.w;
        sky[at] = float4(before.w > 0 ? lerp(before.rgb, now, follow) : now, 1);
    } else if (follow >= 1) {
        sky[at] = 0;
    }
}

float4 towards(float turn) {
    float p = frac(turn / TURN + 1.0) * 16.0;
    uint i = uint(p) % 16, j = (i + 1) % 16;
    float4 a = sky[i], b = sky[j];
    float t = frac(p);
    float wa = a.w * (1 - t), wb = b.w * t;
    if (wa + wb > 0.001) return float4((a.rgb * wa + b.rgb * wb) / (wa + wb), 1);
    // Neither was seen: the nearest one that was.
    [loop] for (uint k = 1; k <= 8; k++) {
        a = sky[(i + 16 - k) % 16]; b = sky[(i + k) % 16];
        if (a.w + b.w > 0) return float4((a.rgb * a.w + b.rgb * b.w) / (a.w + b.w), 1);
    }
    return 0;
}

[numthreads(8, 8, 1)]
void lay(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size)) return;
    float4 c = colour.Load(int3(at, 0));
    float d = depth.Load(int3(at, 0));
    if (!is_sky(d)) {
        float2 p = (float2(at) + 0.5) / float2(size) * 2 - 1;
        float3 ray = forward + right * (p.x * tan_x) - up * (p.y * tan_y);
        // (Both signs are turned where the far plane is at 1.)
        float metres = abs(depth_b) / max(abs(d + depth_a), 1e-9) * length(ray);
        float f = saturate((metres - start) * per_metre);
        if (f > 0) {
            float4 far = towards(atan2(ray.y, ray.x));
            f *= f * (3 - 2 * f);
            c.rgb = lerp(c.rgb, far.rgb * exposure, f * far.w);
        }
    }
    fogged[at] = c;
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
#[allow(dead_code)]
struct Constants {
    right: [f32; 3],
    tan_x: f32,
    up: [f32; 3],
    tan_y: f32,
    forward: [f32; 3],
    depth_a: f32,
    depth_b: f32,
    start: f32,
    per_metre: f32,
    exposure: f32,
    size: [u32; 2],
    far_is_zero: u32,
    follow: f32,
}

const CONSTANTS: u32 = (size_of::<Constants>() / 4) as u32;
const _: () = assert!(CONSTANTS == 20);

/// The frame the fog goes into, as the title's dispatch names it.
pub(crate) struct Frame<'a> {
    pub colour: &'a ID3D12Resource,
    pub depth: &'a ID3D12Resource,
    pub size: [u32; 2],
    pub exposure: f32,
    pub depth_inverted: bool,
    pub cut: bool,
}

/// Where the fog starts and ends, in metres (`fog`); `None`: no fog.
fn asked() -> Option<(f32, f32)> {
    static ASKED: OnceLock<Option<(f32, f32)>> = OnceLock::new();
    *ASKED.get_or_init(|| {
        let text = larp_core::config::active().fog.clone().filter(|t| !t.trim().is_empty())?;
        let found = range(&text);
        match found {
            Some((start, end)) => tracing::info!(start, end, "fog: from and to, in metres (fog)"),
            None => tracing::warn!(text, "fog: fog is not <start>,<end> in metres, the start 0 or more and the end past it: no fog"),
        }
        found
    })
}

fn range(text: &str) -> Option<(f32, f32)> {
    let (start, end) = text.split_once(',')?;
    let (start, end) = (start.trim().parse::<f32>().ok()?, end.trim().parse::<f32>().ok()?);
    (start.is_finite() && end.is_finite() && start >= 0.0 && end >= start + 1.0).then_some((start, end))
}

/// The constants of a camera, if it is one: its axes of length one and at right angles, its planes
/// and field of view in order (as the frame generation asks of it, `crate::dlssfg`).
fn constants(camera: &crate::dlssfg::Camera, frame: &Frame, (start, end): (f32, f32)) -> Option<Constants> {
    let axis = |i: usize| [camera.matrix[i][0], camera.matrix[i][1], camera.matrix[i][2]];
    let (right, up, back) = (axis(0), axis(1), axis(2));
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let unit = |a: [f32; 3]| (dot(a, a) - 1.0).abs() < 0.02;
    if !(unit(right) && unit(up) && unit(back))
        || [dot(right, up), dot(up, back), dot(back, right)].iter().any(|d| !(d.abs() < 0.02))
    {
        return None;
    }
    let (near, far) = (camera.near.min(camera.far), camera.near.max(camera.far));
    let fov = camera.fov_degrees.to_radians();
    if !(near > 0.0 && far > near && far.is_finite() && fov > 0.01 && fov < 3.1 && camera.aspect > 0.1 && camera.aspect < 10.0) {
        return None;
    }
    // The depth of a thing z metres ahead is b / z - a with the far plane at 0, and a - b / z the
    // other way round: z = b / (d + a) with both signs of the second turned.
    let (near, far) = (f64::from(near), f64::from(far));
    let (a, b) = if frame.depth_inverted {
        (near / (far - near), near * far / (far - near))
    } else {
        (-far / (far - near), -near * far / (far - near))
    };
    let tan_y = (fov / 2.0).tan();
    let exposure = if frame.exposure.is_finite() && frame.exposure > 0.0 { frame.exposure } else { 1.0 };
    Some(Constants {
        right,
        tan_x: tan_y * camera.aspect,
        up,
        tan_y,
        forward: back.map(|v| -v),
        depth_a: a as f32,
        depth_b: b as f32,
        start,
        per_metre: 1.0 / (end - start),
        exposure,
        size: frame.size,
        far_is_zero: u32::from(frame.depth_inverted),
        follow: if frame.cut { 1.0 } else { 1.0 / 6.0 },
    })
}

/// The format a depth texture's depth is read in.
pub(crate) fn depth_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_R24G8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_R32_FLOAT => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_R16_UNORM => DXGI_FORMAT_R16_UNORM,
        _ => return None,
    })
}

/// The format of the picture's view and of ours: the typed one of a typeless picture.
pub(crate) fn picture_view(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R32G32B32A32_TYPELESS => DXGI_FORMAT_R32G32B32A32_FLOAT,
        other => other,
    }
}

const SETS: u32 = 64;
const SET: u32 = 3;

struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    look: ID3D12PipelineState,
    lay: ID3D12PipelineState,
    /// The sky's colour by direction; always in the unordered access state.
    sky: ID3D12Resource,
    /// The fogged picture; between lists in the state shaders read in.
    ours: Mutex<Option<ID3D12Resource>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

static GIVEN_UP: OnceLock<()> = OnceLock::new();
static LAID: AtomicU64 = AtomicU64::new(0);
static NO_CAMERA: AtomicU64 = AtomicU64::new(0);

fn give_up(why: String) {
    if GIVEN_UP.set(()).is_ok() {
        tracing::warn!("fog: given up for the run, the picture stays as the title made it: {why}");
    }
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let range = |kind, register, at, count| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: register,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0, 0, 2), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 0, 2, 1)];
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
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 1, RegisterSpace: 0 },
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
            let make = |entry| -> windows::core::Result<ID3D12PipelineState> {
                let code = crate::host::compile(SOURCE, entry, s!("cs_5_1"))?;
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            };
            let (look, lay) = (make(s!("look"))?, make(s!("lay"))?);
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: SETS * SET,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?;
            // (A committed resource's memory is zeros: no direction seen yet.)
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut sky: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: u64::from(DIRECTIONS) * 16,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..Default::default()
                },
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut sky,
            )?;
            Ok(Pass {
                cpu: views.GetCPUDescriptorHandleForHeapStart().ptr,
                gpu: views.GetGPUDescriptorHandleForHeapStart().ptr,
                step: device.GetDescriptorHandleIncrementSize(kind),
                views,
                next: AtomicU32::new(0),
                root,
                look,
                lay,
                sky: sky.ok_or_else(windows::core::Error::empty)?,
                ours: Mutex::new(None),
            })
        }
    }

    /// The fog's commands into `l`: the picture and its depth, each with the format it is viewed in,
    /// where compute shaders read them; `ours` in the state they read in, before and after.
    fn commands(
        &self,
        device: &ID3D12Device,
        l: &ID3D12GraphicsCommandList,
        constants: &Constants,
        [(colour, format), (depth, depth_format)]: [(&ID3D12Resource, DXGI_FORMAT); 2],
        ours: &ID3D12Resource,
    ) {
        #[cfg(test)]
        let l = &recorder::Recorder(l, self);
        let set = self.next.fetch_add(1, Relaxed) % SETS * SET;
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((set + at) * self.step) as usize };
        let read = |format| D3D12_SHADER_RESOURCE_VIEW_DESC {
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
        let settled = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                    // SAFETY: a borrowed pointer the barrier never releases.
                    pResource: unsafe { std::mem::transmute_copy(&self.sky) },
                }),
            },
        };
        let unordered = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        // SAFETY: an open list; slots of our heap no list in flight reads (64 sets, one a frame); live
        // resources, ours kept by the list and by the pass; constants of the root signature's count.
        unsafe {
            device.CreateShaderResourceView(colour, Some(&read(format)), cpu(0));
            device.CreateShaderResourceView(depth, Some(&read(depth_format)), cpu(1));
            device.CreateUnorderedAccessView(ours, None::<&ID3D12Resource>, Some(&write), cpu(2));
            l.ResourceBarrier(&[crate::host::transition(ours, READ, unordered), settled.clone()]);
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetComputeRoot32BitConstants(0, CONSTANTS, std::ptr::from_ref(constants).cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(set * self.step) });
            l.SetComputeRootUnorderedAccessView(2, self.sky.GetGPUVirtualAddress());
            l.SetPipelineState(&self.look);
            l.Dispatch(1, 1, 1);
            l.ResourceBarrier(&[settled]);
            l.SetPipelineState(&self.lay);
            l.Dispatch(constants.size[0].div_ceil(8), constants.size[1].div_ceil(8), 1);
            l.ResourceBarrier(&[crate::host::transition(ours, unordered, READ)]);
        }
    }

    /// Our picture for the title's of `desc`, the one there is if it is of its size and format.
    fn ours(&self, device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, format: DXGI_FORMAT) -> Option<ID3D12Resource> {
        let mut ours = self.ours.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = ours.as_ref() {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            if (d.Width, d.Height, d.Format) == (desc.Width, desc.Height, format) {
                return Some(t.clone());
            }
        }
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
        // SAFETY: a plain query into a struct of its size.
        let known = unsafe {
            device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut support).cast(), size_of_val(&support) as u32)
        };
        if known.is_err()
            || support.Support1.0 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW.0 == 0
            || support.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 == 0
        {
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
        tracing::info!(size = format_args!("{}x{}", desc.Width, desc.Height), format = format.0, "fog: a picture of ours made");
        *ours = Some(made.clone());
        Some(made)
    }
}

const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;

/// Records the fog for `frame` into `list`, where the title's picture and depth stand as compute
/// shaders read them: the fogged picture, in the state they read in, for the upscaler in place of
/// the title's. `None`: no fog asked for or possible; nothing was recorded. The list is left with a
/// heap, root signature and pipeline of ours (`crate::draw::State::after_foreign`).
pub(crate) fn record(list: &HostList, frame: &Frame) -> Option<ID3D12Resource> {
    // (Nearer with the world's other ranges where `target_ms` brings them in.)
    let range = asked().map(|(start, end)| (start * crate::steady::world(), end * crate::steady::world()))?;
    if GIVEN_UP.get().is_some() || frame.size.contains(&0) {
        return None;
    }
    let host = crate::host::host()?;
    let Some(constants) = crate::dlssfg::camera().and_then(|c| constants(&c, frame, range)) else {
        if NO_CAMERA.fetch_add(1, Relaxed) == 0 {
            tracing::warn!("fog: a frame without the title's camera, left without fog (said once; counted)");
        }
        return None;
    };
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    let pass = PASS
        .get_or_init(|| Pass::new(&host.device).map_err(|e| give_up(format!("its programs or their root ({e})"))).ok())
        .as_ref()?;
    // SAFETY: live resources.
    let (picture, depth) = unsafe { (frame.colour.GetDesc(), frame.depth.GetDesc()) };
    let plain = |d: &D3D12_RESOURCE_DESC| {
        d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
            && d.SampleDesc.Count == 1
            && u64::from(frame.size[0]) <= d.Width
            && frame.size[1] <= d.Height
    };
    let Some(depth_format) = depth_view(depth.Format).filter(|_| plain(&picture) && plain(&depth)) else {
        give_up(format!(
            "the picture ({}x{} format {}) or its depth ({}x{} format {}) is none it can read for {:?}",
            picture.Width, picture.Height, picture.Format.0, depth.Width, depth.Height, depth.Format.0, frame.size
        ));
        return None;
    };
    let format = picture_view(picture.Format);
    let ours = pass.ours(&host.device, &picture, format)?;
    crate::cardzones::own(list, "layer: fog");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "fog (ours): the upscaler's picture, read with its depth, into a texture of ours".to_owned());
    pass.commands(&host.device, list.list(), &constants, [(frame.colour, format), (frame.depth, depth_format)], &ours);
    list.keep(&ours);
    if LAID.fetch_add(1, Relaxed) == 0 {
        tracing::info!(size = ?frame.size, exposure = frame.exposure, inverted = frame.depth_inverted, "fog: the first frame with it");
    }
    Some(ours)
}

/// For the frame report: frames fogged and frames without a camera since the last one.
pub(crate) fn counts() -> Option<(u64, u64)> {
    asked()?;
    static LAST: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let since = |now: u64, last: &AtomicU64| now - last.swap(now, Relaxed);
    Some((since(LAID.load(Relaxed), &LAST[0]), since(NO_CAMERA.load(Relaxed), &LAST[1])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::Interface;

    #[test]
    fn a_range_is_two_metres_in_order() {
        assert_eq!(range("180, 700"), Some((180.0, 700.0)));
        for bad in ["", "180", "700,180", "a,b", "-1,50", "5,5", "nan,9"] {
            assert_eq!(range(bad), None, "{bad}");
        }
    }

    /// The fog's own commands on this machine's card, over a made scene: a plain with towers 60, 250,
    /// 420 and 900 metres away under a sky that brightens to the horizon. Run by hand
    /// (`--ignored`; no game at the time); `fog_test_out` names a folder for the two pictures.
    #[test]
    #[ignore]
    fn the_far_goes_into_the_sky_and_the_near_stays() {
        use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
        const W: usize = 480;
        const H: usize = 272;
        let (near, far, fov, aspect) = (0.1f64, 8000.0f64, 50.0f64, 480.0 / 272.0);
        let tan_y = (fov.to_radians() / 2.0).tan();
        // 1.7 m over the plain, looking along the second axis, a little down.
        let pitch = -2.0f64.to_radians();
        let forward = [0.0, pitch.cos(), pitch.sin()];
        let up = [0.0, -pitch.sin(), pitch.cos()];
        let camera = crate::dlssfg::Camera {
            matrix: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, up[1] as f32, up[2] as f32, 0.0],
                [0.0, -forward[1] as f32, -forward[2] as f32, 0.0],
                [0.0, 0.0, 1.7, 1.0],
            ],
            near: near as f32,
            far: far as f32,
            fov_degrees: fov as f32,
            aspect: aspect as f32,
        };
        let towers = [(-0.55, 60.0, 22.0), (-0.2, 250.0, 60.0), (0.15, 420.0, 90.0), (0.5, 900.0, 230.0)];
        let sky = |rise: f64| {
            let t = (rise / 0.45).clamp(0.0, 1.0);
            [1.6 - 1.35 * t, 1.7 - 1.2 * t, 1.9 - 0.9 * t]
        };
        let (mut colour, mut depth, mut metres) = (vec![[0f32; 4]; W * H], vec![0f32; W * H], vec![f64::MAX; W * H]);
        for y in 0..H {
            for x in 0..W {
                let (px, py) = ((x as f64 + 0.5) / W as f64 * 2.0 - 1.0, (y as f64 + 0.5) / H as f64 * 2.0 - 1.0);
                let (a, b) = (px * tan_y * aspect, -py * tan_y);
                let ray = [a, forward[1] + up[1] * b, forward[2] + up[2] * b];
                let length = (ray[0] * ray[0] + ray[1] * ray[1] + ray[2] * ray[2]).sqrt();
                // Along the ray, in steps of the depth ahead: the plain, then a tower in front of it.
                let mut hit = None;
                if ray[2] < 0.0 && 1.7 / -ray[2] < far {
                    hit = Some((1.7 / -ray[2], [0.16, 0.22, 0.08]));
                }
                for (at, away, tall) in towers {
                    let (wide, z) = (0.09, away / ray[1]);
                    if (a / ray[1] - at * tan_y * aspect).abs() < wide
                        && (0.0..tall).contains(&(1.7 + ray[2] * z))
                        && hit.is_none_or(|h| z < h.0)
                    {
                        hit = Some((z, [0.5, 0.12, 0.1]));
                    }
                }
                let i = y * W + x;
                let c = match hit {
                    Some((z, c)) => {
                        depth[i] = (near * (far - z) / (z * (far - near))) as f32;
                        metres[i] = z * length;
                        c
                    }
                    // (The sun's disc, which must not colour the fog.)
                    None if (px + 0.02).hypot((py + 0.12) / aspect) < 0.03 => [900.0, 800.0, 600.0],
                    None => sky(ray[2] / length),
                };
                colour[i] = [c[0] as f32, c[1] as f32, c[2] as f32, 0.25];
            }
        }
        // SAFETY: plain use of a device of our own, every object alive to the end of the wait.
        unsafe {
            // (With the system's checker where it is installed: no call of the fog's may be one it refuses.)
            let mut checker: Option<ID3D12Debug> = None;
            if D3D12GetDebugInterface(&mut checker).is_ok()
                && let Some(checker) = &checker
            {
                checker.EnableDebugLayer();
            }
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            let device = device.unwrap();
            // The formats a picture of the title's comes in: shaders here can store each.
            for format in [DXGI_FORMAT_R11G11B10_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_R10G10B10A2_UNORM] {
                let mut s = D3D12_FEATURE_DATA_FORMAT_SUPPORT { Format: format, ..Default::default() };
                device.CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, (&raw mut s).cast(), size_of_val(&s) as u32).unwrap();
                assert!(s.Support2.0 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE.0 != 0, "{format:?}");
            }
            let pass = Pass::new(&device).unwrap();
            let buffer = |heap, bytes: usize, state| {
                let mut made: Option<ID3D12Resource> = None;
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes as u64,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap();
                made.unwrap()
            };
            let texture = |format| {
                let mut made: Option<ID3D12Resource> = None;
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: W as u64,
                    Height: H as u32,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                };
                let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut made)
                    .unwrap();
                made.unwrap()
            };
            let (picture, deep) = (texture(DXGI_FORMAT_R32G32B32A32_FLOAT), texture(DXGI_FORMAT_R32_FLOAT));
            let rows = |bytes: usize| (W * bytes).next_multiple_of(256);
            let (sent, sent_deep) = (
                buffer(D3D12_HEAP_TYPE_UPLOAD, rows(16) * H, D3D12_RESOURCE_STATE_GENERIC_READ),
                buffer(D3D12_HEAP_TYPE_UPLOAD, rows(4) * H, D3D12_RESOURCE_STATE_GENERIC_READ),
            );
            let back = buffer(D3D12_HEAP_TYPE_READBACK, rows(16) * H, D3D12_RESOURCE_STATE_COPY_DEST);
            let mut at = std::ptr::null_mut();
            sent.Map(0, None, Some(&mut at)).unwrap();
            for y in 0..H {
                at.cast::<u8>().add(y * rows(16)).cast::<[f32; 4]>().copy_from_nonoverlapping(colour[y * W..].as_ptr(), W);
            }
            sent_deep.Map(0, None, Some(&mut at)).unwrap();
            for y in 0..H {
                at.cast::<u8>().add(y * rows(4)).cast::<f32>().copy_from_nonoverlapping(depth[y * W..].as_ptr(), W);
            }
            let desc = picture.GetDesc();
            let ours = pass.ours(&device, &desc, desc.Format).unwrap();
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let l: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            let in_texture = |t: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(t),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let in_buffer = |b: &ID3D12Resource, format, bytes| D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(b),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: W as u32,
                            Height: H as u32,
                            Depth: 1,
                            RowPitch: rows(bytes) as u32,
                        },
                    },
                },
            };
            l.CopyTextureRegion(&in_texture(&picture), 0, 0, 0, &in_buffer(&sent, DXGI_FORMAT_R32G32B32A32_FLOAT, 16), None);
            l.CopyTextureRegion(&in_texture(&deep), 0, 0, 0, &in_buffer(&sent_deep, DXGI_FORMAT_R32_FLOAT, 4), None);
            let turned = |t, from, to| crate::host::transition(t, from, to);
            l.ResourceBarrier(&[
                turned(&picture, D3D12_RESOURCE_STATE_COPY_DEST, READ),
                turned(&deep, D3D12_RESOURCE_STATE_COPY_DEST, READ),
            ]);
            let frame = Frame {
                colour: &picture,
                depth: &deep,
                size: [W as u32, H as u32],
                exposure: 2.0,
                depth_inverted: true,
                cut: true,
            };
            let c = constants(&camera, &frame, (180.0, 700.0)).unwrap();
            // (64 of them between two stamps of the card's clock: what one costs.)
            let mut stamps: Option<ID3D12QueryHeap> = None;
            let asked = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
            device.CreateQueryHeap(&asked, &mut stamps).unwrap();
            let stamps = stamps.unwrap();
            let clock = buffer(D3D12_HEAP_TYPE_READBACK, 16, D3D12_RESOURCE_STATE_COPY_DEST);
            l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            for _ in 0..64 {
                pass.commands(&device, &l, &c, [(&picture, desc.Format), (&deep, DXGI_FORMAT_R32_FLOAT)], &ours);
            }
            recorder::finish();
            l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
            l.ResourceBarrier(&[turned(&ours, READ, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            l.CopyTextureRegion(&in_buffer(&back, DXGI_FORMAT_R32G32B32A32_FLOAT, 16), 0, 0, 0, &in_texture(&ours), None);
            l.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Signal(&fence, 1).unwrap();
            let began = std::time::Instant::now();
            while fence.GetCompletedValue() < 1 {
                assert!(began.elapsed().as_secs() < 10, "the card did not finish");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            device.GetDeviceRemovedReason().unwrap();
            if let Ok(said) = device.cast::<ID3D12InfoQueue>() {
                let count = said.GetNumStoredMessages();
                larp_core::outln!("the checker is on: {count} messages");
                for i in 0..count {
                    let mut size = 0;
                    let _ = said.GetMessage(i, None, &mut size);
                    let mut bytes = vec![0u64; size.div_ceil(8)];
                    let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    said.GetMessage(i, Some(message), &mut size).unwrap();
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength.saturating_sub(1));
                    larp_core::outln!("  severity {} id {}: {}", m.Severity.0, m.ID.0, String::from_utf8_lossy(text));
                    assert!(m.Severity.0 > D3D12_MESSAGE_SEVERITY_ERROR.0);
                }
            } else {
                larp_core::outln!("the checker is not installed");
            }
            clock.Map(0, None, Some(&mut at)).unwrap();
            let times = at.cast::<[u64; 2]>().read();
            larp_core::outln!("one fog: {:.3} ms", (times[1] - times[0]) as f64 * 1000.0 / queue.GetTimestampFrequency().unwrap() as f64 / 64.0);
            back.Map(0, None, Some(&mut at)).unwrap();
            let mut fogged = vec![[0f32; 4]; W * H];
            for y in 0..H {
                fogged[y * W..][..W]
                    .as_mut_ptr()
                    .copy_from_nonoverlapping(at.cast::<u8>().add(y * rows(16)).cast::<[f32; 4]>(), W);
            }
            if let Some(folder) = larp_core::config::active().fog_test_out.as_deref() {
                for (name, pixels) in [("before.ppm", &colour), ("after.ppm", &fogged)] {
                    let mut out = format!("P6 {W} {H} 255\n").into_bytes();
                    for p in pixels {
                        out.extend([0, 1, 2].map(|i| ((p[i] / (1.0 + p[i])).powf(1.0 / 2.2) * 255.0) as u8));
                    }
                    std::fs::write(folder.join(name), out).unwrap();
                }
            }
            let horizon = {
                let rises = [0.0175f64, 0.044, 0.079, 0.122].map(|e| sky(e.sin()));
                [0, 1, 2].map(|k| rises.iter().map(|c| c[k]).sum::<f64>() / 4.0)
            };
            let (mut near_seen, mut far_seen, mut sky_seen, mut between) = (0, 0, 0, 0);
            for i in 0..W * H {
                let (was, now) = (colour[i], fogged[i]);
                assert!(now.iter().all(|v| v.is_finite()), "{i}");
                assert_eq!(was[3], now[3]);
                let moved = (0..3).map(|k| (was[k] - now[k]).abs()).fold(0.0, f32::max);
                if metres[i] == f64::MAX {
                    sky_seen += 1;
                    assert_eq!(moved, 0.0, "the sky itself changed at {i}");
                } else if metres[i] < 179.0 {
                    near_seen += 1;
                    assert_eq!(moved, 0.0, "something near changed at {i}: {} m", metres[i]);
                } else if metres[i] > 705.0 {
                    far_seen += 1;
                    for k in 0..3 {
                        assert!((f64::from(now[k]) - horizon[k]).abs() < 0.06, "{i} at {} m: {now:?}, the sky {horizon:?}", metres[i]);
                    }
                } else {
                    between += 1;
                }
            }
            assert!(near_seen > 5000 && far_seen > 500 && sky_seen > 5000 && between > 500, "{near_seen} {far_seen} {sky_seen} {between}");
        }
    }

    #[test]
    fn depth_gives_back_the_metres_it_was_made_of() {
        let camera = crate::dlssfg::Camera {
            matrix: [[1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, -1.0, 0.0, 0.0], [5.0, 6.0, 7.0, 1.0]],
            near: 0.1,
            far: 8000.0,
            fov_degrees: 50.0,
            aspect: 16.0 / 9.0,
        };
        for inverted in [true, false] {
            // SAFETY: never used as resources: `constants` reads neither.
            let none = unsafe { std::mem::ManuallyDrop::new(ID3D12Resource::from_raw(std::ptr::dangling_mut())) };
            let frame = Frame { colour: &none, depth: &none, size: [480, 272], exposure: 0.0, depth_inverted: inverted, cut: false };
            let c = constants(&camera, &frame, (100.0, 600.0)).unwrap();
            assert_eq!((c.exposure, c.forward), (1.0, [-0.0, 1.0, -0.0]));
            for z in [0.2f64, 5.0, 120.0, 900.0, 7000.0] {
                let (n, f) = (f64::from(0.1f32), 8000.0f64);
                let d = if inverted { n * (f - z) / (z * (f - n)) } else { f * (z - n) / (z * (f - n)) };
                let back = f64::from(c.depth_b) / (d + f64::from(c.depth_a));
                assert!((back - z).abs() < z * 0.01, "{inverted} {z} {back}");
            }
        }
        // A matrix whose axes are no camera's.
        let mut bent = camera;
        bent.matrix[1] = [0.7, 0.0, 0.7, 0.0];
        // SAFETY: as above.
        let none = unsafe { std::mem::ManuallyDrop::new(ID3D12Resource::from_raw(std::ptr::dangling_mut())) };
        let frame = Frame { colour: &none, depth: &none, size: [1, 1], exposure: 1.0, depth_inverted: true, cut: false };
        assert!(constants(&bent, &frame, (1.0, 2.0)).is_none());
    }
}

#[cfg(test)]
#[path = "fog_recorder.rs"]
mod recorder;
