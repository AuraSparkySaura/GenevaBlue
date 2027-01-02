//! geneva (23 Dec 2026): where the past of this picture is not to be trusted, for an upscaler that does
//! not find it by itself (`crate::xess`; FSR does).
//!
//! # Why
//!
//! An upscaler builds a picture from the ones before it: each texel takes its past from where the
//! title's motion vectors say it was. Where something near has moved off what stands behind it, that
//! place holds the near thing, and XeSS (SDK 3.0.2) leaves its ghost there: on the made-up street of the
//! measurements in `crate::xess`, a dark pole stood a second time beside every pole at 50 pixels a frame.
//! With this mask it is gone, and nothing changes while the camera is still (mean error of 255 at
//! 960x540: 5.96 to 5.44 at 50 pixels a frame, 6.44 to 5.81 at 150, 3.15 both at rest).
//!
//! # How
//!
//! As FSR's own reconstructed depth (AMD FidelityFX Super Resolution 2 and 3, MIT; written anew here):
//! every texel writes how near it is to the place it had a frame ago, where the nearest stays; then each
//! looks at its own such place. Something nearer there, by a twentieth, than all that stands around the
//! texel now has moved off it. A past outside the picture is none either. The depth is this frame's in
//! both, so a camera that goes forward or back changes nothing.
//!
//! geneva (2 Jan 2027): that way finds only what is still in the picture. What has left it, or gone behind
//! something, writes nothing; and the road that comes out from under a driven car was farther off a picture
//! ago, when the car's rear stood before it, than the rear is now: half of it went unmarked, and a red copy of
//! the tail lights lay on it. So the picture's depth is kept for the next one. Where a texel's motion vector is
//! the camera's own way, what it shows stands still: then the two cameras say how near it stood a picture ago,
//! and anything nearer there by a twentieth, then, was before it. For what moves by itself (and where the
//! camera was not read) the first way stays, and all four texels of its past nearer by a fifth count as well.
//! On recorded frames this marks as much of the picture as before, and below the car at 98 km/h 82% in place
//! of 36; a falsely read camera changes nothing, for then no vector is its own.
//!
//! The title's own reactive mask (what is
//! drawn see-through, and has no motion vectors) is laid over it, the greater of the two at each texel.
//!
//! Three small compute passes at the render size: on an Arc 140T half a millisecond at 960x544 and 0.85 at
//! 1280x720, 0.09 and 0.15 of them for the depth and the camera of the picture before.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::host::HostList;

const SOURCE: &str = r#"
cbuffer C : register(b0) {
    uint2 size; float2 scale; uint given;
    uint known;                 // of the picture before: 0 nothing, 1 its depth, 2 its camera as well
    uint2 unused;
    row_major float4x4 onto;    // this picture's clip space to that of the one before, a point as a row
};
Texture2D<float> depth : register(t0);       // nearer is greater
Texture2D<float2> motion : register(t1);     // times `scale`: from here to where it was, in texels
Texture2D<float> reactive : register(t2);    // the title's, where `given`
RWTexture2D<uint> stood : register(u0);
RWTexture2D<float> mask : register(u1);
RWTexture2D<float> kept : register(u2);      // this picture's depth, for the next one
RWTexture2D<float> last : register(u3);      // the depth of the picture before

float2 past(uint2 at) { return float2(at) + motion.Load(int3(at, 0)) * scale; }
float2 texel(float4 clip) { return (clip.xy / clip.w * float2(0.5, -0.5) + 0.5) * size - 0.5; }

[numthreads(8, 8, 1)]
void clear(uint2 at : SV_DispatchThreadID) { if (all(at < size)) stood[at] = 0; }

[numthreads(8, 8, 1)]
void stand(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size)) return;
    float here = max(depth.Load(int3(at, 0)), 0);
    kept[at] = here;
    uint near = asuint(here);
    float2 was = past(at);
    int2 p = int2(floor(was));
    float2 f = was - p;
    [unroll] for (int i = 0; i < 4; i++) {
        int2 o = int2(i & 1, i >> 1);
        float w = (o.x ? f.x : 1 - f.x) * (o.y ? f.y : 1 - f.y);
        if (w > 0.1 && all(p + o >= 0) && all(p + o < int2(size))) InterlockedMax(stood[p + o], near);
    }
}

[numthreads(8, 8, 1)]
void look(uint2 at : SV_DispatchThreadID) {
    if (any(at >= size)) return;
    // The nearest around here now: at the rim of a near thing the near thing's past is meant.
    float here = 0;
    [unroll] for (int y = -1; y <= 1; y++)
        [unroll] for (int x = -1; x <= 1; x++)
            here = max(here, depth.Load(int3(clamp(int2(at) + int2(x, y), 0, int2(size) - 1), 0)));
    float2 was = past(at);
    int2 p = int2(floor(was));
    float2 f = was - p;
    // What stands still: how near it was to the camera of the picture before.
    bool still = false;
    float then = 0;
    if (known > 1) {
        float2 seen = (float2(at) + 0.5) / size * float2(2, -2) + float2(-1, 1);
        float4 own = mul(float4(seen, depth.Load(int3(at, 0)), 1), onto);
        float4 front = mul(float4(seen, here, 1), onto);
        float4 away = mul(float4(seen, 0, 1), onto);    // by the camera's turn alone
        if (own.w > 0 && front.w > 0 && away.w > 0) {
            float2 place = texel(own), turned = texel(away);
            // (Where the two lie together, as around the point a camera drives to, a car ahead that keeps its distance has the
            // vector of something still: the first way for those.)
            still = distance(place, was) <= 1.5 && distance(place, turned) > 3;
            then = max(front.z / front.w, 0);
        }
    }
    float covered = 0;
    float least = 1;
    [unroll] for (int i = 0; i < 4; i++) {
        int2 o = int2(i & 1, i >> 1);
        float w = (o.x ? f.x : 1 - f.x) * (o.y ? f.y : 1 - f.y);
        int2 t = clamp(p + o, 0, int2(size) - 1);
        float stand = last[t];
        if (w > 0.05) least = min(least, stand);
        // (5e-6: five kilometres off. Farther things are all alike.)
        if (still ? stand > then * 1.05 + 5e-6 : asfloat(stood[t]) > here * 1.05) covered += w;
    }
    bool outside = any(was < -0.5) || any(was > float2(size) - 0.5);
    float doubt = outside ? 1 : saturate(covered * 2);
    if (known > 0 && !still && least > here * 1.2 + 5e-6) doubt = 1;
    mask[at] = given ? max(doubt, saturate(reactive.Load(int3(at, 0)))) : doubt;
}
"#;

const CONSTANTS: u32 = 24;
/// Views in our heap, seven a frame, used in turn: a pass a frame, and no list is 32 frames old.
const SETS: u32 = 32;
const SET: u32 = 7;
const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WRITE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;

static GIVEN_UP: OnceLock<()> = OnceLock::new();

fn give_up(why: String) {
    if GIVEN_UP.set(()).is_ok() {
        tracing::warn!("uncovered places: not marked in this run, what moves may leave a ghost: {why}");
    }
}

/// The pictures a mask is made from, all where compute programs read them.
pub(crate) struct Frame<'a> {
    pub depth: &'a ID3D12Resource,
    pub motion: &'a ID3D12Resource,
    /// The title's reactive mask, where it gives one.
    pub reactive: Option<&'a ID3D12Resource>,
    /// The texels rendered, from each picture's first.
    pub size: [u32; 2],
    /// What the motion vectors are multiplied by for texels.
    pub scale: [f32; 2],
    /// The title begins anew with this picture: the one before says nothing.
    pub reset: bool,
    /// The camera it was drawn with, where it could be read.
    pub seen: Option<crate::dlssfg::Seen>,
}

/// Our pictures: the nearest that stood at each place and the depth of this picture and of the one before (in
/// turn), always in the unordered access state; and the mask (between lists in the state shaders read in).
#[derive(Clone)]
struct Ours {
    stood: ID3D12Resource,
    mask: ID3D12Resource,
    deep: [ID3D12Resource; 2],
}

/// What is known of the picture before: which of [`Ours::deep`] holds its depth, if one does, and its camera.
#[derive(Clone, Copy, Default)]
struct Before {
    at: Option<usize>,
    seen: Option<crate::dlssfg::Seen>,
}

struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    passes: [ID3D12PipelineState; 3],
    ours: Mutex<Option<Ours>>,
    before: Mutex<Before>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

/// The format the motion vectors are read in; `None`: none of two numbers.
pub(crate) fn motion_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS | DXGI_FORMAT_R16G16B16A16_FLOAT => DXGI_FORMAT_R16G16B16A16_FLOAT,
        _ => return None,
    })
}

/// The format the title's reactive mask is read in; `None`: not one of a single share.
pub(crate) fn share_view(format: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match format {
        DXGI_FORMAT_R8_TYPELESS | DXGI_FORMAT_R8_UNORM => DXGI_FORMAT_R8_UNORM,
        DXGI_FORMAT_R8G8_TYPELESS | DXGI_FORMAT_R8G8_UNORM => DXGI_FORMAT_R8G8_UNORM,
        DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_R16_FLOAT => format,
        _ => return None,
    })
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        use windows::core::s;
        let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: count,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: at,
        };
        let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 4, 3)];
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
            let pass = |entry| -> windows::core::Result<ID3D12PipelineState> {
                let code = crate::host::compile(SOURCE, entry, s!("cs_5_1"))?;
                device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                    ..Default::default()
                })
            };
            let passes = [pass(s!("clear"))?, pass(s!("stand"))?, pass(s!("look"))?];
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: SETS * SET,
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
                passes,
                ours: Mutex::new(None),
                before: Mutex::new(Before::default()),
            })
        }
    }

    /// Our pictures for `size` texels: those there are where they are of that size, else new ones.
    fn ours(&self, device: &ID3D12Device, size: [u32; 2]) -> Option<Ours> {
        let mut ours = self.ours.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(o) = ours.as_ref() {
            // SAFETY: a live resource.
            let d = unsafe { o.mask.GetDesc() };
            if (d.Width, d.Height) == (u64::from(size[0]), size[1]) {
                return Some(o.clone());
            }
        }
        let texture = |format, state| {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: u64::from(size[0]),
                Height: size[1],
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ..Default::default()
            };
            // SAFETY: plain creation of a texture.
            unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.ok()?;
            made
        };
        let deep = || texture(DXGI_FORMAT_R32_FLOAT, WRITE);
        let (Some(stood), Some(mask), Some(one), Some(other)) = (texture(DXGI_FORMAT_R32_UINT, WRITE), texture(DXGI_FORMAT_R8_UNORM, READ), deep(), deep()) else {
            give_up(format!("no pictures of {}x{}", size[0], size[1]));
            return None;
        };
        *self.before.lock().unwrap_or_else(|e| e.into_inner()) = Before::default();
        let made = Ours { stood, mask, deep: [one, other] };
        *ours = Some(made.clone());
        Some(made)
    }

    /// The passes into `l`, over `frame` with its depth, motion vectors and reactive mask viewed in
    /// `formats`.
    fn commands(&self, device: &ID3D12Device, l: &ID3D12GraphicsCommandList, frame: &Frame, formats: [DXGI_FORMAT; 3], ours: &Ours) {
        let set = self.next.fetch_add(1, Relaxed) % SETS * SET;
        let cpu = |at: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + ((set + at) * self.step) as usize };
        let read = |picture: Option<&ID3D12Resource>, format, at| {
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
                },
            };
            // SAFETY: a slot of our heap no list in flight reads ([`SETS`]); a live texture or none.
            unsafe { device.CreateShaderResourceView(picture, Some(&view), cpu(at)) };
        };
        read(Some(frame.depth), formats[0], 0);
        read(Some(frame.motion), formats[1], 1);
        read(frame.reactive, formats[2], 2);
        let ([w, h], [x, y]) = (frame.size, frame.scale.map(f32::to_bits));
        // The picture before, and this one in its place for the next.
        let (now, then) = {
            let mut before = self.before.lock().unwrap_or_else(|e| e.into_inner());
            let then = if frame.reset { Before::default() } else { *before };
            let now = before.at.map_or(0, |at| at ^ 1);
            *before = Before { at: Some(now), seen: frame.seen };
            (now, then)
        };
        let onto = then.at.and_then(|_| Some(frame.seen?.onto(then.seen.as_ref()?)));
        let known = if onto.is_some() { 2 } else { u32::from(then.at.is_some()) };
        let mut constants = [0u32; CONSTANTS as usize];
        constants[..6].copy_from_slice(&[w, h, x, y, u32::from(frame.reactive.is_some()), known]);
        for (c, v) in constants[8..].iter_mut().zip(onto.unwrap_or_default().iter().flatten()) {
            *c = v.to_bits();
        }
        let done = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
        // SAFETY: an open list; slots of our heap as above; live resources, ours kept by the list and by
        // the pass; constants of the root signature's count.
        unsafe {
            device.CreateUnorderedAccessView(&ours.stood, None::<&ID3D12Resource>, None, cpu(3));
            device.CreateUnorderedAccessView(&ours.mask, None::<&ID3D12Resource>, None, cpu(4));
            device.CreateUnorderedAccessView(&ours.deep[now], None::<&ID3D12Resource>, None, cpu(5));
            device.CreateUnorderedAccessView(&ours.deep[now ^ 1], None::<&ID3D12Resource>, None, cpu(6));
            l.ResourceBarrier(&[crate::host::transition(&ours.mask, READ, WRITE)]);
            l.SetDescriptorHeaps(&[Some(self.views.clone())]);
            l.SetComputeRootSignature(&self.root);
            l.SetComputeRoot32BitConstants(0, CONSTANTS, constants.as_ptr().cast(), 0);
            l.SetComputeRootDescriptorTable(1, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu + u64::from(set * self.step) });
            for pass in &self.passes {
                l.SetPipelineState(pass);
                l.Dispatch(w.div_ceil(8), h.div_ceil(8), 1);
                l.ResourceBarrier(std::slice::from_ref(&done));
            }
            l.ResourceBarrier(&[crate::host::transition(&ours.mask, WRITE, READ)]);
        }
    }
}

/// Records the mask of `frame` into `list`: 1 where its past is another's, 0 where it is its own; read by
/// compute programs after it. `None`: not possible here, said once; nothing was recorded. The list is
/// left with a heap, root signature and pipeline of ours (`crate::draw::State::after_foreign`).
pub(crate) fn record(list: &HostList, frame: &Frame) -> Option<ID3D12Resource> {
    if GIVEN_UP.get().is_some() || frame.size.contains(&0) {
        return None;
    }
    let host = crate::host::host()?;
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    let pass = PASS
        .get_or_init(|| Pass::new(&host.device).map_err(|e| give_up(format!("its programs or their root ({e})"))).ok())
        .as_ref()?;
    // SAFETY: live resources.
    let [depth, motion] = [frame.depth, frame.motion].map(|t| unsafe { t.GetDesc() });
    let holds = |d: &D3D12_RESOURCE_DESC| {
        d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
            && d.SampleDesc.Count == 1
            && u64::from(frame.size[0]) <= d.Width
            && frame.size[1] <= d.Height
    };
    let (Some(near), Some(moved)) = (crate::fog::depth_view(depth.Format), motion_view(motion.Format)) else {
        give_up(format!("depth of format {}, motion vectors of format {}", depth.Format.0, motion.Format.0));
        return None;
    };
    if !holds(&depth) || !holds(&motion) {
        give_up(format!(
            "depth {}x{}, motion vectors {}x{} for {:?} rendered",
            depth.Width, depth.Height, motion.Width, motion.Height, frame.size
        ));
        return None;
    }
    // SAFETY: as above.
    let theirs = frame.reactive.map(|t| unsafe { t.GetDesc() });
    let given = theirs.as_ref().map(|d| (d.Width, d.Height, d.Format.0));
    let share = theirs.filter(&holds).and_then(|d| share_view(d.Format));
    let frame = Frame { reactive: frame.reactive.filter(|_| share.is_some()), ..*frame };
    let ours = pass.ours(&host.device, frame.size)?;
    crate::cardzones::own(list, "layer: uncovered places");
    #[cfg(feature = "diagnostics")]
    list.note_op(|| "uncovered places (ours): a mask for the upscaler".to_owned());
    pass.commands(&host.device, list.list(), &frame, [near, moved, share.unwrap_or(DXGI_FORMAT_R8_UNORM)], &ours);
    list.keep(&ours.mask);
    list.keep(&ours.stood);
    ours.deep.iter().for_each(|d| list.keep(d));
    static SAID: OnceLock<()> = OnceLock::new();
    if SAID.set(()).is_ok() {
        tracing::info!(
            size = ?frame.size,
            depth = depth.Format.0,
            motion = motion.Format.0,
            titles_mask = share.map_or(0, |f| f.0),
            titles_picture = ?given,
            camera = frame.seen.is_some(),
            "uncovered places: the first frame's marked for the upscaler"
        );
    }
    Some(ours.mask)
}

#[cfg(test)]
#[path = "uncover_test.rs"]
pub(crate) mod tests;
