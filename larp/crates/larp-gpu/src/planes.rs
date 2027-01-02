//! The display planes of a present, drawn into the window's back buffer.
//!
//! The title hands the display one or two planes with each present
//! (`frame_end`): its back buffer, and, where its video settings ask for a
//! user interface of its own size (its Series S preset does), a second
//! back buffer that its HUD phase draws the whole interface into: start
//! screen, menus, map, HUD (`pass_rphase_hud_postfx_q`; with one plane it
//! draws the interface into a target of its own and lays that over its
//! back buffer itself). Each plane covers the whole screen (the placement
//! it passes is the constant 0, 0, 1, 1) whatever its size, and the
//! console's display lays them over each other.
//!
//! Here the window's back buffer is the screen: every plane is drawn over
//! all of it, stretched if it is of another size, in the order the title
//! gives them, the first as it is and each later one blended over what is
//! there by its alpha. The blend takes the plane's colours as already
//! weighted by its alpha (one, one minus alpha): that is what blending
//! interface elements into a cleared target leaves in it.
//!
//! geneva (25 Dec 2026), `last_smooth = <strength>`, above 0 to 1 (off when not set): the first plane, where it has the
//! window's size, is not copied but drawn with its stepped edges smoothed ([`smooths`]). It is the title's finished picture
//! without its interface, so no letter is touched. XeSS smooths an edge by the pictures it has seen of it; what moves at 18
//! pictures a second has few, and shows a step at every row of the picture. The pass is in the manner of FXAA (Timothy
//! Lottes, NVIDIA, 2009 to 2011; written anew), on the colours as the eye takes them, which they are in here.
//!
//! geneva (26 Dec 2026), `last_sharp = <strength>`, above 0 to 1 (off when not set): the same pass makes what is on no such
//! edge clearer: what a texel differs by from its four neighbours grows, as far as it stays within what they span, and half
//! as much where it stands alone among them (grain). That is the sharpening of AMD's FidelityFX Super Resolution 1.0 (RCAS,
//! Copyright (c) 2021 Advanced Micro Devices, Inc., MIT licence; written anew).
//!
//! geneva (26 Dec 2026), `present_size = window`: the window's picture has the window's own size, not the first plane's. The
//! first plane is finished at its own size in a texture of ours ([`finished`]) and enlarged by five reads ([`How::Fit`]), in
//! place of the system's soft stretch; the title's interface, which it draws at the size of the screen the layer reports
//! (3840x2160), is laid over that once, where it was shrunk to 1920x1080 and stretched again. In the lab 0.4 to 0.9 ms for
//! the one and 0.2 for the stretch it stands for, at 2999x1685.
//!
//! geneva (2 Jan 2027): a plane keeps its shape. It is laid as large as it fits into the middle of the window's picture ([`place`]),
//! and what is left beside it is black. Before, it was stretched over all of it, as the lines above say: on a whole screen of 16:10
//! everything was a ninth too tall, and in the usual window, whose frame takes more of its height than of its width, 4 % too wide.
//!
//! Not read in the title: the blend its own one-plane path uses for the
//! same picture, and the order under an HDR output mode, where `frame_end`
//! gives the interface first (the layer reports no such mode).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SOURCE: &str = r#"
Texture2D<float4> plane : register(t0);
SamplerState stretch : register(s0);
cbuffer Laid : register(b0) { float2 size; float strength; float sharp; };
struct Corner {
    float4 at : SV_Position;
    float2 uv : TEXCOORD0;
};
Corner corner(uint i : SV_VertexID) {
    Corner c;
    c.uv = float2(float(i & 1), float(i >> 1)) * 2.0;
    c.at = float4(c.uv.x * 2.0 - 1.0, 1.0 - c.uv.y * 2.0, 0.0, 1.0);
    return c;
}
float4 texel(Corner c) : SV_Target {
    return plane.Sample(stretch, c.uv);
}
// By its alpha over what is there: where it is empty that stays, and is neither read nor written.
float4 over(Corner c) : SV_Target {
    float4 laid = plane.Sample(stretch, c.uv);
    if (!any(laid)) discard;
    return laid;
}
// Catmull-Rom in five reads, held within the four texels around the place.
float4 fitted(Corner c) : SV_Target {
    float2 p = c.uv * size, i = floor(p - 0.5) + 0.5, f = p - i;
    float2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f)), w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f)), w3 = f * f * (-0.5 + 0.5 * f), w = w1 + w2;
    float2 a = (i - 1.0) / size, b = (i + w2 / w) / size, d = (i + 2.0) / size;
    float4 s = float4(plane.SampleLevel(stretch, float2(b.x, a.y), 0).rgb, 1) * (w.x * w0.y)
             + float4(plane.SampleLevel(stretch, float2(a.x, b.y), 0).rgb, 1) * (w0.x * w.y)
             + float4(plane.SampleLevel(stretch, b, 0).rgb, 1) * (w.x * w.y)
             + float4(plane.SampleLevel(stretch, float2(d.x, b.y), 0).rgb, 1) * (w3.x * w.y)
             + float4(plane.SampleLevel(stretch, float2(b.x, d.y), 0).rgb, 1) * (w.x * w3.y);
    int2 last = int2(size) - 1, q = int2(i - 0.5);
    float3 n = plane.Load(int3(clamp(q, 0, last), 0)).rgb, e = plane.Load(int3(clamp(q + int2(1, 0), 0, last), 0)).rgb;
    float3 g = plane.Load(int3(clamp(q + int2(0, 1), 0, last), 0)).rgb, h = plane.Load(int3(clamp(q + 1, 0, last), 0)).rgb;
    return float4(clamp(s.rgb / s.a, min(min(n, e), min(g, h)), max(max(n, e), max(g, h))), 1);
}
"#;

/// [`smooths`]: a texel whose light differs from its neighbours' by an eighth of the brightest, and by more than the
/// picture's own grain, is on an edge. The edge is followed both ways to where it steps, a longer stride each time, and the
/// texel takes from the one across the edge what a straight line between the two steps would cover of it. What is thinner than
/// a texel takes a part of its surroundings. Any other texel is passed on after five reads, clearer by `last_sharp`.
const SMOOTHED: &str = r#"
Texture2D<float4> plane : register(t0);
SamplerState stretch : register(s0);
// (`begins`: where the plane's first texel lies in the window's picture.)
cbuffer Laid : register(b0) { float2 size; float strength; float sharp; float2 begins; };
struct Corner {
    float4 at : SV_Position;
    float2 uv : TEXCOORD0;
};
float light(float3 c) { return dot(c, float3(0.299, 0.587, 0.114)); }
static const float AT[8] = { 1, 2, 3, 4.5, 6.5, 9.5, 13.5, 19.5 };

// How far along the edge it steps; the sign of the step's difference in `turn`.
float ends(float2 on, float2 along, float mean, float enough, out float turn) {
    turn = 0;
    [loop] for (int i = 0; i < 8; i++) {
        float d = light(plane.SampleLevel(stretch, on + along * AT[i], 0).rgb) - mean;
        if (abs(d) >= enough) { turn = d; return AT[i] - 0.5; }
    }
    return 20;
}

float4 smoothed(Corner c) : SV_Target {
    float2 here = c.at.xy - begins;
    int3 p = int3(here, 0);
    float4 own = plane.Load(p);
    float3 up = plane.Load(p, int2(0, -1)).rgb, down = plane.Load(p, int2(0, 1)).rgb;
    float3 left = plane.Load(p, int2(-1, 0)).rgb, right = plane.Load(p, int2(1, 0)).rgb;
    float m = light(own.rgb), n = light(up), s = light(down), w = light(left), e = light(right);
    float high = max(m, max(max(n, s), max(w, e))), low = min(m, min(min(n, s), min(w, e)));
    float range = high - low;
    // How much of the four neighbours can be taken off before one of the three colours leaves what they span.
    float3 least = min(min(up, down), min(left, right)), most = max(max(up, down), max(left, right));
    float3 span = max(-least / max(4 * most, 1e-5), (1 - most) / min(4 * least - 4, -1e-5));
    float lobe = max(-0.1875, min(max(span.r, max(span.g, span.b)), 0)) * sharp;
    lobe *= 1 - 0.5 * saturate(abs(0.25 * (n + s + w + e) - m) / max(range, 1e-5));
    float3 clear = (lobe * (up + down + left + right) + own.rgb) / (4 * lobe + 1);
    if (!(range > max(high * 0.125, 0.028))) return float4(clear, own.a);
    float nw = light(plane.Load(p, int2(-1, -1)).rgb), ne = light(plane.Load(p, int2(1, -1)).rgb);
    float sw = light(plane.Load(p, int2(-1, 1)).rgb), se = light(plane.Load(p, int2(1, 1)).rgb);
    float around = (2 * (n + s + w + e) + nw + ne + sw + se) / 12;
    float alone = saturate(abs(around - m) / range);
    alone = alone * alone * (3 - 2 * alone);
    alone = alone * alone * 0.6;
    bool level = abs(nw + sw - 2 * w) + 2 * abs(n + s - 2 * m) + abs(ne + se - 2 * e)
              >= abs(nw + ne - 2 * n) + 2 * abs(w + e - 2 * m) + abs(sw + se - 2 * s);
    float a = level ? n : w, b = level ? s : e;
    bool first = abs(a - m) >= abs(b - m);
    float2 texel = 1 / size;
    float2 across = (level ? float2(0, texel.y) : float2(texel.x, 0)) * (first ? -1 : 1);
    float2 along = level ? float2(texel.x, 0) : float2(0, texel.y);
    float mean = ((first ? a : b) + m) * 0.5, enough = max(abs(a - m), abs(b - m)) * 0.25;
    // Between the two rows of the edge: one read there is the mean of both.
    float2 mid = here * texel, on = mid + across * 0.5;
    float turn_a, turn_b;
    float to_a = ends(on, -along, mean, enough, turn_a), to_b = ends(on, along, mean, enough, turn_b);
    // Of the side the edge steps to at its nearer end, only the texels on this one are covered by it.
    float turn = to_a < to_b ? turn_a : turn_b;
    float covered = turn != 0 && (turn < 0) != (m - mean < 0) ? 0.5 - min(to_a, to_b) / (to_a + to_b) : 0;
    float part = max(covered, alone) * strength;
    // (A texel that is smoothed is not made clearer: that would put the step back.)
    float3 mine = lerp(clear, own.rgb, saturate(4 * part));
    return float4(lerp(mine, plane.SampleLevel(stretch, mid + across, 0).rgb, part), own.a);
}
"#;

/// Where a plane of `plane` texels goes in a picture of `window`, as left, top, width and height: as large as it fits in its own
/// shape, in the middle. All of the picture where no more than four rows or columns would be left over.
pub(crate) fn place(window: [u32; 2], plane: [u32; 2]) -> [u32; 4] {
    let ([w, h], [pw, ph]) = (window.map(u64::from), plane.map(u64::from));
    if [w, h, pw, ph].contains(&0) {
        return [0, 0, window[0], window[1]];
    }
    // (To the nearest whole number.)
    let (rows, columns) = ((2 * w * ph + pw) / (2 * pw), (2 * h * pw + ph) / (2 * ph));
    let (width, height) = if rows <= h { (w, rows) } else { (columns.min(w), h) };
    if w - width <= 4 && h - height <= 4 {
        return [0, 0, window[0], window[1]];
    }
    [(w - width) / 2, (h - height) / 2, width, height].map(|n| n as u32)
}

/// What [`place`] leaves of a picture of `window`: nothing, or a bar on two sides.
fn beside([w, h]: [u32; 2], [x, y, width, height]: [u32; 4]) -> Vec<RECT> {
    let all = [[0, 0, w, y], [0, y + height, w, h], [0, y, x, y + height], [x + width, y, w, y + height]];
    let some = all.into_iter().filter(|[left, top, right, bottom]| left < right && top < bottom);
    some.map(|r| r.map(|n| n as i32)).map(|[left, top, right, bottom]| RECT { left, top, right, bottom }).collect()
}

/// Where the title's picture stands in its window, as parts of the window's inside: left, top, right, bottom.
static STANDS: [AtomicU32; 4] = [const { AtomicU32::new(0) }, const { AtomicU32::new(0) }, const { AtomicU32::new(ONE) }, const { AtomicU32::new(ONE) }];
/// The bits of 1.0.
const ONE: u32 = 0x3F80_0000;

/// A picture of `window` is shown with the title's at `[x, y, width, height]` in it.
pub(crate) fn stands([w, h]: [u32; 2], [x, y, width, height]: [u32; 4]) {
    let part = |at: u32, of: u32| at as f32 / of.max(1) as f32;
    for (kept, now) in STANDS.iter().zip([part(x, w), part(y, h), part(x + width, w), part(y + height, h)]) {
        kept.store(now.to_bits(), Ordering::Relaxed);
    }
}

/// Where the title's picture stands in its window, as parts of the window's inside (left, top, right, bottom): for what the mouse
/// points at (`larp-hle`).
pub fn picture_in_the_window() -> [f32; 4] {
    STANDS.each_ref().map(|kept| f32::from_bits(kept.load(Ordering::Relaxed)))
}

/// How a plane is laid into the window's picture.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    /// In place of what is there, over all of its place.
    Whole,
    /// The same, texel for texel, with its edges smoothed and the rest made clearer ([`smooths`]).
    Smooth,
    /// Enlarged to all of it by five reads a texel.
    Fit,
    /// Over what is there, by its alpha: asked for so, laid as `OverAll` ([`record`]). With the trial flag `over_some`
    /// nothing is done where it is empty (geneva, 28 Dec 2026).
    Over,
    /// The same with every texel blended in: an empty one leaves what is there as it is. (29 Dec 2026: a frame of the
    /// street took 0.6 and 1.1 ms less with it than with the way out for empty texels, in two runs.)
    OverAll,
}

/// The strength of the last smoothing (`last_smooth`), if it is asked for and not left out by the trial flag `no_last_smooth`.
fn strength() -> Option<f32> {
    static ASKED: OnceLock<Option<f32>> = OnceLock::new();
    static NOT_NOW: crate::trial::Quick = crate::trial::Quick::new("no_last_smooth");
    let asked = *ASKED.get_or_init(|| {
        let asked = larp_core::config::active().last_smooth.filter(|&s| s > 0.0).map(|s| s.min(1.0));
        if let Some(strength) = asked {
            tracing::info!(strength, "present: the finished picture's edges are smoothed as it is laid into the window (last_smooth)");
        }
        asked
    });
    asked.filter(|_| !NOT_NOW.on())
}

/// How much clearer the last smoothing makes what is on no edge (`last_sharp`), 0 where it is not asked for or left out by the
/// trial flag `no_last_sharp`.
fn sharp() -> f32 {
    static ASKED: OnceLock<f32> = OnceLock::new();
    static NOT_NOW: crate::trial::Quick = crate::trial::Quick::new("no_last_sharp");
    let asked = *ASKED.get_or_init(|| {
        let asked = larp_core::config::active().last_sharp.unwrap_or(0.0).clamp(0.0, 1.0);
        if asked > 0.0 {
            tracing::info!(strength = asked, "present: what is on no edge of the finished picture is made clearer (last_sharp)");
        }
        asked
    });
    if NOT_NOW.on() { 0.0 } else { asked }
}

/// Whether the first plane is drawn smoothed or clearer now: it is asked for, and there is something to draw it with into `format`.
pub(crate) fn smooths(host: &crate::host::Host, format: DXGI_FORMAT) -> bool {
    (strength().is_some() || sharp() > 0.0)
        && pass(&host.device).is_some_and(|pass| pass.pipeline(&host.device, format, How::Smooth).is_some())
}

/// The first plane, smoothed and made clearer at its own `size` in a texture of ours, which pixel shaders may read until the
/// next call. None if there is nothing to do that with. `plane` is readable by pixel shaders.
pub(crate) fn finished(
    host: &crate::host::Host,
    list: &ID3D12GraphicsCommandList,
    plane: &ID3D12Resource,
    size: [u32; 2],
    format: DXGI_FORMAT,
) -> Option<ID3D12Resource> {
    static OURS: Mutex<Option<(ID3D12Resource, [u32; 2], i32)>> = Mutex::new(None);
    let mut ours = OURS.lock().unwrap_or_else(|e| e.into_inner());
    if ours.as_ref().is_none_or(|(_, s, f)| (*s, *f) != (size, format.0)) {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation.
        let result = unsafe {
            host.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, None, &mut made)
        };
        if let Err(e) = result {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(error = %e, ?size, "present planes: no texture to finish the picture in; it is enlarged as it is"));
            return None;
        }
        if let Some((old, ..)) = ours.take() {
            // (Lists that read it may still be on their way.)
            crate::host::retire(old);
        }
        *ours = made.map(|t| (t, size, format.0));
    }
    let texture = ours.as_ref()?.0.clone();
    let (rest, drawn) = (D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET);
    // SAFETY: an open list and a texture of ours, at rest between two calls.
    unsafe { list.ResourceBarrier(&[crate::host::transition(&texture, rest, drawn)]) };
    let done = record(host, list, &texture, size, format, plane, format, How::Smooth);
    // SAFETY: as above.
    unsafe { list.ResourceBarrier(&[crate::host::transition(&texture, drawn, rest)]) };
    done.then_some(texture)
}

/// Views of planes, in a heap of ours used as a ring: a view lasts until
/// its list has run, and a present records one for each plane it draws.
const VIEWS: u32 = 64;

/// What the planes are drawn with: the heap of their views, the root
/// signature, and a pipeline for each back buffer format, blending or not
/// (`None`: the host refused).
struct Pass {
    views: ID3D12DescriptorHeap,
    cpu: usize,
    gpu: u64,
    step: u32,
    next: AtomicU32,
    root: ID3D12RootSignature,
    made: Mutex<Vec<(i32, How, Option<ID3D12PipelineState>)>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

fn pass(device: &ID3D12Device) -> Option<&'static Pass> {
    static PASS: OnceLock<Option<Pass>> = OnceLock::new();
    PASS.get_or_init(|| match Pass::new(device) {
        Ok(pass) => Some(pass),
        Err(e) => {
            tracing::warn!(error = %e, "present planes: nothing to draw them with, only the first is shown, if it has the window's size");
            None
        }
    })
    .as_ref()
}

impl Pass {
    fn new(device: &ID3D12Device) -> windows::core::Result<Pass> {
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
        };
        let param = D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            MaxLOD: f32::MAX,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            ..Default::default()
        };
        let numbers = D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 6 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let params = [param, numbers];
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        // SAFETY: the description points at the live parameter, range and
        // sampler; the blob's bytes are used before it is dropped; plain
        // heap creation and queries.
        unsafe {
            let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
            let blob = blob.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let views: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: VIEWS,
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
                made: Mutex::default(),
            })
        }
    }

    /// The pipeline that draws into a target of `format`, as `how` says.
    fn pipeline(&self, device: &ID3D12Device, format: DXGI_FORMAT, how: How) -> Option<ID3D12PipelineState> {
        let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, pipeline)) = made.iter().find(|m| (m.0, m.1) == (format.0, how)) {
            return pipeline.clone();
        }
        let pipeline = match self.make(device, format, how) {
            Ok(pipeline) => Some(pipeline),
            Err(e) => {
                tracing::warn!(error = %e, format = format.0, over = how == How::Over, smooth = how == How::Smooth, "present planes: no pipeline to draw one");
                None
            }
        };
        made.push((format.0, how, pipeline.clone()));
        pipeline
    }

    fn make(&self, device: &ID3D12Device, format: DXGI_FORMAT, how: How) -> windows::core::Result<ID3D12PipelineState> {
        use windows::core::s;
        let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
        let ps = match how {
            How::Smooth => crate::host::compile(SMOOTHED, s!("smoothed"), s!("ps_5_1"))?,
            How::Fit => crate::host::compile(SOURCE, s!("fitted"), s!("ps_5_1"))?,
            How::Over => crate::host::compile(SOURCE, s!("over"), s!("ps_5_1"))?,
            How::Whole | How::OverAll => crate::host::compile(SOURCE, s!("texel"), s!("ps_5_1"))?,
        };
        let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
        let mut blending = D3D12_BLEND_DESC::default();
        blending.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: matches!(how, How::Over | How::OverAll).into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ONE,
            DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: D3D12_LOGIC_OP_NOOP,
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
            ..Default::default()
        };
        let mut targets = [DXGI_FORMAT_UNKNOWN; 8];
        targets[0] = format;
        // SAFETY: the description points at live data through the call.
        unsafe {
            let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&self.root),
                VS: code(&vs[..]),
                PS: code(&ps[..]),
                BlendState: blending,
                SampleMask: u32::MAX,
                RasterizerState: D3D12_RASTERIZER_DESC {
                    FillMode: D3D12_FILL_MODE_SOLID,
                    CullMode: D3D12_CULL_MODE_NONE,
                    DepthClipEnable: true.into(),
                    ..Default::default()
                },
                PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                NumRenderTargets: 1,
                RTVFormats: targets,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            };
            device.CreateGraphicsPipelineState(&desc)
        }
    }
}

/// Records into `list`, a list of the layer's own, the draw of `plane`
/// into its place in `back` ([`place`]): `back` a render target of `size` and
/// `format`, `plane` readable by pixel shaders and viewed as `viewed`; blended
/// over what `back` holds, or in place of it and black beside it (`how`). The draw sets the list's
/// descriptor heap, root signature, pipeline, target, viewport, scissor
/// and topology and puts none of them back. False if nothing was drawn.
pub(crate) fn record(
    host: &crate::host::Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    size: [u32; 2],
    format: DXGI_FORMAT,
    plane: &ID3D12Resource,
    viewed: DXGI_FORMAT,
    how: How,
) -> bool {
    static SOME: crate::trial::Quick = crate::trial::Quick::new("over_some");
    let how = if how == How::Over && !SOME.on() { How::OverAll } else { how };
    let Some(pass) = pass(&host.device) else { return false };
    let Some(pipeline) = pass.pipeline(&host.device, format, how) else { return false };
    let slot = pass.next.fetch_add(1, Ordering::Relaxed) % VIEWS;
    let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: viewed,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1, ..Default::default() },
        },
    };
    let cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: pass.cpu + (slot * pass.step) as usize };
    let gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: pass.gpu + u64::from(slot * pass.step) };
    let target = host.rtv(0, Some(back), None);
    // SAFETY: an open list; a slot of our heap; live resources and objects
    // (the pass's own live as long as the process).
    unsafe {
        let from = plane.GetDesc();
        let [x, y, width, height] = place(size, [from.Width as u32, from.Height]);
        let numbers = [from.Width as f32, from.Height as f32, strength().unwrap_or(0.0), sharp(), x as f32, y as f32];
        host.device.CreateShaderResourceView(plane, Some(&view), cpu);
        crate::shows::wrote(cpu, Some(plane), "as a pass's view of a plane");
        list.SetDescriptorHeaps(&[Some(pass.views.clone())]);
        list.SetGraphicsRootSignature(&pass.root);
        list.SetPipelineState(&pipeline);
        list.SetGraphicsRootDescriptorTable(0, gpu);
        list.SetGraphicsRoot32BitConstants(1, numbers.len() as u32, numbers.as_ptr().cast(), 0);
        list.OMSetRenderTargets(1, Some(&target), false, None);
        // (A buffer of the window's begins with what was in it some pictures ago, or with nothing at all.)
        let beside = beside(size, [x, y, width, height]);
        if !beside.is_empty() && !matches!(how, How::Over | How::OverAll) {
            list.ClearRenderTargetView(target, &[0.0, 0.0, 0.0, 1.0], Some(&beside));
        }
        list.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: x as f32,
            TopLeftY: y as f32,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        list.RSSetScissorRects(&[RECT { left: x as i32, top: y as i32, right: (x + width) as i32, bottom: (y + height) as i32 }]);
        list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
        list.DrawInstanced(3, 1, 0, 0);
    }
    true
}

#[cfg(test)]
#[path = "planes_test.rs"]
mod planes_test;
