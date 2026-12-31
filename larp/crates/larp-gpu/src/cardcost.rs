//! What this card's time goes to, measured apart from any title.
//!
//! A test of its own device, left out of the normal runs (it measures, it does not check):
//!
//! ```text
//! cargo test --release --offline -p larp-gpu cardcost -- --ignored --nocapture
//! ```
//!
//! The same small draw, dispatch or mesh dispatch is recorded 2,000 times in different orders between
//! two stamps of the card's clock, and the cost of each is printed: what a new command list costs, a
//! barrier, a change between drawing and compute, a triangle, a thread group. Nothing of the layer's
//! own state is used. Run it on a card before believing a guess about where that card's time goes.
//!
//! - `LARP_CARDCOST_BURN=1` (or `=flood`): instead of the table, twelve seconds of full load (compute,
//!   or small triangles from mesh programs), for reading the card's power and clock beside it.
//! - The mesh programs need the Windows SDK's `dxc.exe` (`LARP_DXC`, else the newest SDK found);
//!   without it the test says so and fails.

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::core::{Interface, s};

    const OLD: &str = r#"
RWByteAddressBuffer out_ : register(u0);
groupshared uint shared_[64];
float4 vs(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? -0.9 : -1.0, id == 2 ? 0.9 : 1.0, 0.5, 1);
}
float4 ps() : SV_Target { return float4(1, 0, 0, 1); }
float4 ps2() : SV_Target { return float4(0, 0, 1, 1); }
[numthreads(32, 1, 1)] void cs(uint t : SV_GroupThreadID) { out_.Store(t * 4, t); }
[numthreads(64, 1, 1)] void cs_plain(uint t : SV_GroupThreadID) {
    uint v = t;
    [unroll] for (uint k = 0; k < 8; k++) { v = (v + k) * 3 + 1; }
    out_.Store(t * 4, v);
}
[numthreads(64, 1, 1)] void cs_meet(uint t : SV_GroupThreadID) {
    uint v = t;
    [unroll] for (uint k = 0; k < 8; k++) {
        shared_[t] = v + k;
        GroupMemoryBarrierWithGroupSync();
        v = shared_[63 - t] * 3 + 1;
    }
    out_.Store(t * 4, v);
}
ByteAddressBuffer data_ : register(t0);
// A hundred reads, each at a place the one before gave: what one read takes from asking to having.
[numthreads(32, 1, 1)] void cs_loads(uint t : SV_GroupThreadID) {
    uint a = t;
    [loop] for (uint k = 0; k < 100; k++) a = data_.Load((a * 4 + k * 4) & 0xffc) + t;
    out_.Store(t * 4, a);
}
// A hundred reads at places that do not depend on each other, summed.
[numthreads(32, 1, 1)] void cs_free(uint t : SV_GroupThreadID) {
    uint a = 0;
    [loop] for (uint k = 0; k < 100; k++) a += data_.Load(((t + k * 7) * 4) & 0xffc);
    out_.Store(t * 4, a);
}
// A hundred reads in a chain, four words fetched each time.
[numthreads(32, 1, 1)] void cs_wide(uint t : SV_GroupThreadID) {
    uint a = t;
    [loop] for (uint k = 0; k < 100; k++) { uint4 w = data_.Load4((a * 4 + k * 4) & 0xff0); a = w.x + w.y + w.z + w.w + t; }
    out_.Store(t * 4, a);
}
ByteAddressBuffer far_ : register(t1);
// A hundred reads in a chain, each somewhere else in 256 MB.
[numthreads(32, 1, 1)] void cs_far(uint t : SV_GroupThreadID) {
    uint a = t;
    [loop] for (uint k = 0; k < 100; k++) { a = far_.Load(((a + (k + t * 131) * 2654435761u) >> 4) & 0xffffffc) + t; }
    out_.Store(t * 4, a);
}
// The same chain kept inside 64 KB of the 256 MB.
[numthreads(32, 1, 1)] void cs_near(uint t : SV_GroupThreadID) {
    uint a = t;
    [loop] for (uint k = 0; k < 100; k++) { a = far_.Load(((a + (k + t * 131) * 2654435761u) >> 4) & 0xfffc) + t; }
    out_.Store(t * 4, a);
}
// A thousand sums, each on the one before.
[numthreads(32, 1, 1)] void cs_sums(uint t : SV_GroupThreadID) {
    float v = t;
    [loop] for (uint k = 0; k < 1000; k++) v = v * 1.0001 + 0.5;
    out_.Store(t * 4, asuint(v));
}
"#;

    const NEW: &str = r#"
struct V { float4 p : SV_Position; };
ByteAddressBuffer data : register(t0);
float4 corner(uint t, uint x) { return float4(t == 1 ? -0.9 : -1.0, t == 2 ? 0.9 : 1.0, 0.5 + (x & 1) * 0.0001, 1); }
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void ms128(uint t : SV_GroupThreadID, out vertices V v[3], out indices uint3 i[1]) {
    SetMeshOutputCounts(3, 1);
    if (t < 3) v[t].p = corner(t, 0);
    if (t == 0) i[0] = uint3(0, 1, 2);
}
[outputtopology("triangle")] [numthreads(1, 1, 1)]
void ms1(out vertices V v[3], out indices uint3 i[1]) {
    SetMeshOutputCounts(3, 1);
    for (uint t = 0; t < 3; t++) v[t].p = corner(t, 0);
    i[0] = uint3(0, 1, 2);
}
// Every thread reads the same hundred words (what a console wave reads once).
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void ms128same(uint t : SV_GroupThreadID, out vertices V v[3], out indices uint3 i[1]) {
    SetMeshOutputCounts(3, 1);
    uint x = 0;
    for (uint k = 0; k < 100; k++) x ^= data.Load(k * 4);
    if (t < 3) v[t].p = corner(t, x);
    if (t == 0) i[0] = uint3(0, 1, 2);
}
// Every thread reads a hundred words of its own.
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void ms128own(uint t : SV_GroupThreadID, out vertices V v[3], out indices uint3 i[1]) {
    SetMeshOutputCounts(3, 1);
    uint x = 0;
    for (uint k = 0; k < 100; k++) x ^= data.Load(((k + t) * 4) & 0xffc);
    if (t < 3) v[t].p = corner(t, x);
    if (t == 0) i[0] = uint3(0, 1, 2);
}
float4 flood_at(uint t, uint g, float size) {
    float2 base = float2((g % 480) / 240.0 - 1.0, ((g / 480) % 272) / 136.0 - 1.0);
    return float4(base + float2((t & 1) * size, (t >> 1) * size * 0.5), 0.5, 1);
}
uint3 flood_tri(uint t) { return (t & 1) ? uint3(t, t + 2, t + 1) : uint3(t, t + 1, t + 2); }
// 126 triangles a group, each far smaller than a pixel: geometry with next to nothing to shade.
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void msflood_tiny(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices V v[128], out indices uint3 i[126]) {
    SetMeshOutputCounts(128, 126);
    v[t].p = flood_at(t, g.x, 0.0004);
    if (t < 126) i[t] = flood_tri(t);
}
// The same, each a few pixels.
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void msflood_small(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices V v[128], out indices uint3 i[126]) {
    SetMeshOutputCounts(128, 126);
    v[t].p = flood_at(t, g.x, 0.012);
    if (t < 126) i[t] = flood_tri(t);
}
// Groups that put out nothing (a meshlet its own program culls).
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void msflood_none(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices V v[128], out indices uint3 i[126]) {
    bool some = g.x == 0xffffffff;
    SetMeshOutputCounts(some ? 128 : 0, some ? 126 : 0);
    if (some) { v[t].p = flood_at(t, g.x, 0.0004); if (t < 126) i[t] = flood_tri(t); }
}
// One thread a group makes all 126 triangles.
[outputtopology("triangle")] [numthreads(1, 1, 1)]
void msflood_one(uint3 g : SV_GroupID, out vertices V v[128], out indices uint3 i[126]) {
    SetMeshOutputCounts(128, 126);
    for (uint t = 0; t < 128; t++) { v[t].p = flood_at(t, g.x, 0.0004); if (t < 126) i[t] = flood_tri(t); }
}
// 32 threads a group, 30 triangles.
[outputtopology("triangle")] [numthreads(32, 1, 1)]
void msflood_32(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices V v[32], out indices uint3 i[30]) {
    SetMeshOutputCounts(32, 30);
    v[t].p = flood_at(t, g.x, 0.0004);
    if (t < 30) i[t] = flood_tri(t);
}
// 126 triangles a group and eight more values a vertex (what a real program hands on).
struct W { float4 p : SV_Position; float4 a : A; float4 b : B; float4 c : C; float4 d : D; float4 e : E; float4 f : F; float4 g : G; float4 h : H; };
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void msflood_wide(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices W v[128], out indices uint3 i[126]) {
    SetMeshOutputCounts(128, 126);
    W w; w.p = flood_at(t, g.x, 0.0004); w.a = t; w.b = t + 1; w.c = t + 2; w.d = t + 3; w.e = t + 4; w.f = t + 5; w.g = t + 6; w.h = t + 7;
    v[t] = w;
    if (t < 126) i[t] = flood_tri(t);
}
float4 psw(W i) : SV_Target { return i.a + i.b + i.c + i.d + i.e + i.f + i.g + i.h; }
struct P { bool cull : SV_CullPrimitive; };
// 126 triangles a group, every one marked as not to be drawn by the program itself.
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void msflood_cull(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices V v[128], out indices uint3 i[126], out primitives P p[126]) {
    SetMeshOutputCounts(128, 126);
    v[t].p = flood_at(t, g.x, 0.0004);
    if (t < 126) { i[t] = flood_tri(t); p[t].cull = true; }
}
// The same triangles, each thread looking at its own three corners (kept by the group, one meeting)
// and marking it if it faces away, lies outside, or covers no pixel's middle: what stays is drawn.
groupshared float4 corners[128];
[outputtopology("triangle")] [numthreads(128, 1, 1)]
void msflood_look(uint t : SV_GroupThreadID, uint3 g : SV_GroupID, out vertices V v[128], out indices uint3 i[126], out primitives P p[126]) {
    SetMeshOutputCounts(128, 126);
    float4 at = flood_at(t, g.x, 0.0004);
    v[t].p = at;
    corners[t] = at;
    GroupMemoryBarrierWithGroupSync();
    if (t < 126) {
        uint3 tri = flood_tri(t);
        i[t] = tri;
        float4 a = corners[tri.x], b = corners[tri.y], c = corners[tri.z];
        float2 size = float2(480, 272) * 0.5;
        float2 pa = a.xy / a.w * size, pb = b.xy / b.w * size, pc = c.xy / c.w * size;
        float2 lo = min(pa, min(pb, pc)), hi = max(pa, max(pb, pc));
        bool small = any(round(lo) == round(hi));
        bool out_ = any(lo > size) || any(hi < -size);
        p[t].cull = small || out_;
    }
}
float4 psm(V i) : SV_Target { return float4(0, 1, 0, 1); }
"#;

    /// The SDK's compiler: `LARP_DXC`, else the newest under the Windows Kits' `bin`.
    fn dxc_path() -> Option<std::path::PathBuf> {
        if let Some(path) = std::env::var_os("LARP_DXC") {
            return Some(path.into());
        }
        let bin = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(bin)
            .ok()?
            .flatten()
            .map(|e| e.path().join("x64").join("dxc.exe"))
            .filter(|p| p.is_file())
            .collect();
        found.sort();
        found.pop()
    }

    /// `NEW`'s entry compiled by the SDK's dxc (mesh programs have no older form).
    fn dxc(entry: &str, target: &str) -> Vec<u8> {
        let dir = std::env::temp_dir();
        let source = dir.join("larp-cardcost.hlsl");
        let out = dir.join(format!("larp-cardcost-{entry}.bin"));
        std::fs::write(&source, NEW).unwrap();
        let exe = dxc_path().expect("no dxc.exe: set LARP_DXC or install a Windows SDK");
        let ran = std::process::Command::new(exe)
            .args(["-T", target, "-E", entry, "-Fo"])
            .arg(&out)
            .arg(&source)
            .output()
            .unwrap();
        assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
        std::fs::read(out).unwrap()
    }

    #[repr(C, align(8))]
    struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);

    #[derive(Clone, Copy, PartialEq)]
    enum Op {
        /// A draw of three vertices with graphics pipeline n.
        Draw(usize),
        /// A dispatch of one group with compute pipeline n.
        Dispatch(usize),
        /// A mesh dispatch of one group with mesh pipeline n.
        Mesh(usize),
        IndirectDraw,
        IndirectMesh,
        /// A barrier on the buffer the dispatches write.
        Barrier,
        /// The other render target.
        Target(usize),
        /// Render target n made readable by shaders and a render target again: what a title does
        /// between drawing into a texture and sampling it.
        Flip(usize),
        /// Render target n cleared.
        Clear(usize),
        /// 32,768 groups of the sums: work for every unit of the card at once.
        Big,
        /// 4,096 groups of 126 small triangles with mesh pipeline n.
        Flood(usize),
        /// A reading of the card's clock, as the timers of `arc_detail_phase` place them.
        Timer,
    }

    #[test]
    #[ignore = "measures the card: run alone, with --ignored --nocapture"]
    fn costs() {
        const N: usize = 2000;
        // SAFETY: plain use of a device of our own; every object lives to the end of its wait.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            let device = device.unwrap();
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let mut signalled = 0u64;

            let buffer = |heap, bytes: u64, flags, state| {
                let mut made: Option<ID3D12Resource> = None;
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: bytes,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: flags,
                    ..Default::default()
                };
                let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap();
                made.unwrap()
            };
            let written = buffer(
                D3D12_HEAP_TYPE_DEFAULT,
                4096,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            );
            let data = buffer(
                D3D12_HEAP_TYPE_DEFAULT,
                4096,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            );
            let far = buffer(
                D3D12_HEAP_TYPE_DEFAULT,
                256 << 20,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
            );
            let arguments = buffer(D3D12_HEAP_TYPE_UPLOAD, 64, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
            let clock = buffer(D3D12_HEAP_TYPE_READBACK, 16, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
            let mut at = std::ptr::null_mut();
            arguments.Map(0, None, Some(&mut at)).unwrap();
            // (a draw's record at 0, a mesh dispatch's at 32)
            at.cast::<[u32; 4]>().write([3, 1, 0, 0]);
            at.cast::<u8>().add(32).cast::<[u32; 3]>().write([1, 1, 1]);
            arguments.Unmap(0, None);

            let targets: Vec<ID3D12Resource> = (0..3)
                .map(|i| {
                    // (the third is a large one: a shadow map's or a full picture's size)
                    let (width, height) = if i == 2 { (2048, 2048) } else { (480, 272) };
                    let mut made: Option<ID3D12Resource> = None;
                    let desc = D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                        Width: width,
                        Height: height,
                        DepthOrArraySize: 1,
                        MipLevels: 1,
                        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                        ..Default::default()
                    };
                    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                    device
                        .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut made)
                        .unwrap();
                    made.unwrap()
                })
                .collect();
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: 3,
                    ..Default::default()
                })
                .unwrap();
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let first = views.GetCPUDescriptorHandleForHeapStart();
            let view = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: first.ptr + i * step };
            for (i, t) in targets.iter().enumerate() {
                device.CreateRenderTargetView(t, None, view(i));
            }

            let params = [
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_SRV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 1, RegisterSpace: 0 } },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
            ];
            let desc = D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
                ..Default::default()
            };
            let mut blob: Option<ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
            let blob = blob.unwrap();
            let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes).unwrap();

            let code = |b: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: b.as_ptr().cast(), BytecodeLength: b.len() };
            let mut blend = D3D12_BLEND_DESC::default();
            blend.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
            let raster = D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
            formats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
            let vs = crate::host::compile(OLD, s!("vs"), s!("vs_5_1")).unwrap();
            let graphics: Vec<ID3D12PipelineState> = [s!("ps"), s!("ps2")]
                .into_iter()
                .map(|entry| {
                    let ps = crate::host::compile(OLD, entry, s!("ps_5_1")).unwrap();
                    device
                        .CreateGraphicsPipelineState(&D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                            pRootSignature: std::mem::transmute_copy(&root),
                            VS: code(&vs),
                            PS: code(&ps),
                            BlendState: blend,
                            SampleMask: u32::MAX,
                            RasterizerState: raster,
                            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                            NumRenderTargets: 1,
                            RTVFormats: formats,
                            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                            ..Default::default()
                        })
                        .unwrap()
                })
                .collect();
            let compute: Vec<ID3D12PipelineState> = [s!("cs"), s!("cs_plain"), s!("cs_meet"), s!("cs_loads"), s!("cs_sums"), s!("cs_free"), s!("cs_wide"), s!("cs_far"), s!("cs_near")]
                .into_iter()
                .map(|entry| {
                    let cs = crate::host::compile(OLD, entry, s!("cs_5_1")).unwrap();
                    device
                        .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                            pRootSignature: std::mem::transmute_copy(&root),
                            CS: code(&cs),
                            ..Default::default()
                        })
                        .unwrap()
                })
                .collect();
            let psm = dxc("psm", "ps_6_5");
            let device2 = device.cast::<ID3D12Device2>().unwrap();
            let mesh: Vec<ID3D12PipelineState> = ["ms128", "ms1", "ms128same", "ms128own", "msflood_tiny", "msflood_small", "msflood_none", "msflood_one", "msflood_32", "msflood_wide", "msflood_cull", "msflood_look"]
                .into_iter()
                .map(|entry| {
                    #[repr(C)]
                    struct Stream {
                        root: Sub<*mut std::ffi::c_void>,
                        ms: Sub<D3D12_SHADER_BYTECODE>,
                        ps: Sub<D3D12_SHADER_BYTECODE>,
                        blend: Sub<D3D12_BLEND_DESC>,
                        mask: Sub<u32>,
                        raster: Sub<D3D12_RASTERIZER_DESC>,
                        depth: Sub<D3D12_DEPTH_STENCIL_DESC>,
                        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
                        samples: Sub<DXGI_SAMPLE_DESC>,
                        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
                    }
                    let ms = dxc(entry, "ms_6_5");
                    let psw = dxc("psw", "ps_6_5");
                    let wide = entry == "msflood_wide";
                    let mut stream = Stream {
                        root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
                        ms: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, code(&ms)),
                        ps: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, if wide { code(&psw) } else { code(&psm) }),
                        blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, blend),
                        mask: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, u32::MAX),
                        raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, raster),
                        depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, D3D12_DEPTH_STENCIL_DESC::default()),
                        targets: Sub(
                            D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
                            D3D12_RT_FORMAT_ARRAY { RTFormats: formats, NumRenderTargets: 1 },
                        ),
                        samples: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }),
                        topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE),
                    };
                    let desc = D3D12_PIPELINE_STATE_STREAM_DESC {
                        SizeInBytes: size_of::<Stream>(),
                        pPipelineStateSubobjectStream: (&raw mut stream).cast(),
                    };
                    device2.CreatePipelineState(&desc).unwrap()
                })
                .collect();
            let signature = |kind: D3D12_INDIRECT_ARGUMENT_TYPE, stride| {
                let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
                let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: stride, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 };
                let mut made: Option<ID3D12CommandSignature> = None;
                device.CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut made).unwrap();
                made.unwrap()
            };
            let draws = signature(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW, 16);
            let meshes = signature(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH, 12);
            let mut stamps: Option<ID3D12QueryHeap> = None;
            device
                .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2 + N as u32, NodeMask: 0 }, &mut stamps)
                .unwrap();
            let stamps = stamps.unwrap();
            let ticks = queue.GetTimestampFrequency().unwrap() as f64;

            // One run of `ops`, a new host list every `cut` of them: (ms by the card's clock, ms waited).
            let mut run = |ops: &[Op], cut: usize| -> (f64, f64) {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let mut lists: Vec<Option<ID3D12CommandList>> = Vec::new();
                let parts: Vec<&[Op]> = ops.chunks(cut).collect();
                for (n, part) in parts.iter().enumerate() {
                    let l: ID3D12GraphicsCommandList =
                        device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                    let l6 = l.cast::<ID3D12GraphicsCommandList6>().unwrap();
                    if n == 0 {
                        l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    }
                    l.SetGraphicsRootSignature(&root);
                    l.SetComputeRootSignature(&root);
                    l.SetGraphicsRootUnorderedAccessView(0, written.GetGPUVirtualAddress());
                    l.SetGraphicsRootShaderResourceView(1, data.GetGPUVirtualAddress());
                    l.SetComputeRootUnorderedAccessView(0, written.GetGPUVirtualAddress());
                    l.SetComputeRootShaderResourceView(1, data.GetGPUVirtualAddress());
                    l.SetGraphicsRootShaderResourceView(2, far.GetGPUVirtualAddress());
                    l.SetComputeRootShaderResourceView(2, far.GetGPUVirtualAddress());
                    l.OMSetRenderTargets(1, Some(&view(0)), false, None);
                    l.RSSetViewports(&[D3D12_VIEWPORT { Width: 480.0, Height: 272.0, MaxDepth: 1.0, ..Default::default() }]);
                    l.RSSetScissorRects(&[RECT { left: 0, top: 0, right: 480, bottom: 272 }]);
                    l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    let mut bound: Option<Op> = None;
                    let mut timer = 2;
                    for &op in *part {
                        let pipeline = match op {
                            Op::Draw(i) => Some((Op::Draw(i), &graphics[i])),
                            Op::IndirectDraw => Some((Op::Draw(0), &graphics[0])),
                            Op::Dispatch(i) => Some((Op::Dispatch(i), &compute[i])),
                            Op::Mesh(i) => Some((Op::Mesh(i), &mesh[i])),
                            Op::Big => Some((Op::Dispatch(3), &compute[3])),
                            Op::Flood(i) => Some((Op::Mesh(i), &mesh[i])),
                            Op::IndirectMesh => Some((Op::Mesh(0), &mesh[0])),
                            Op::Barrier | Op::Target(_) | Op::Flip(_) | Op::Clear(_) | Op::Timer => None,
                        };
                        if let Some((key, p)) = pipeline
                            && bound != Some(key)
                        {
                            l.SetPipelineState(p);
                            bound = Some(key);
                        }
                        match op {
                            Op::Draw(_) => l.DrawInstanced(3, 1, 0, 0),
                            Op::Dispatch(_) => l.Dispatch(1, 1, 1),
                            Op::Mesh(_) => l6.DispatchMesh(1, 1, 1),
                            Op::Big => l.Dispatch(2048, 16, 1),
                            Op::Flood(_) => l6.DispatchMesh(4096, 1, 1),
                            Op::IndirectDraw => l.ExecuteIndirect(&draws, 1, &arguments, 0, None::<&ID3D12Resource>, 0),
                            Op::IndirectMesh => l.ExecuteIndirect(&meshes, 1, &arguments, 32, None::<&ID3D12Resource>, 0),
                            Op::Barrier => l.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                                Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                    UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                                        pResource: std::mem::transmute_copy(&written),
                                    }),
                                },
                            }]),
                            Op::Target(i) => l.OMSetRenderTargets(1, Some(&view(i)), false, None),
                            Op::Clear(i) => l.ClearRenderTargetView(view(i), &[0.0, 0.0, 0.0, 0.0], None),
                            Op::Timer => {
                                l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, timer);
                                timer += 1;
                            }
                            Op::Flip(i) => {
                                let turn = |before, after| D3D12_RESOURCE_BARRIER {
                                    Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                                        Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                            pResource: std::mem::transmute_copy(&targets[i]),
                                            Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                                            StateBefore: before,
                                            StateAfter: after,
                                        }),
                                    },
                                };
                                l.ResourceBarrier(&[turn(D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)]);
                                l.ResourceBarrier(&[turn(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET)]);
                            }
                        }
                    }
                    if n + 1 == parts.len() {
                        l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                        l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
                    }
                    l.Close().unwrap();
                    lists.push(Some(l.cast().unwrap()));
                }
                let began = std::time::Instant::now();
                queue.ExecuteCommandLists(&lists);
                signalled += 1;
                queue.Signal(&fence, signalled).unwrap();
                while fence.GetCompletedValue() < signalled {
                    assert!(began.elapsed().as_secs() < 20, "the card did not finish");
                    std::hint::spin_loop();
                }
                let waited = began.elapsed().as_secs_f64() * 1000.0;
                device.GetDeviceRemovedReason().unwrap();
                let mut at = std::ptr::null_mut();
                clock.Map(0, None, Some(&mut at)).unwrap();
                let times = at.cast::<[u64; 2]>().read();
                clock.Unmap(0, None);
                ((times[1].wrapping_sub(times[0])) as f64 * 1000.0 / ticks, waited)
            };

            if std::env::var_os("LARP_CARDCOST_BURN").is_some() {
                let began = std::time::Instant::now();
                let mut n = 0;
                while began.elapsed().as_secs() < 12 {
                    let flood = std::env::var("LARP_CARDCOST_BURN").is_ok_and(|v| v == "flood");
                    let _ = if flood { run(&[Op::Flood(4); 8], usize::MAX) } else { run(&[Op::Big; 8], usize::MAX) };
                    n += 8;
                }
                println!("burn: {n} dispatches of 32,768 groups in {:.1} s", began.elapsed().as_secs_f64());
                return;
            }
            let each = |op: Op| vec![op; N];
            let turns = |a: Op, b: Op| (0..N).map(|i| if i % 2 == 0 { a } else { b }).collect::<Vec<_>>();
            let with = |op: Op, extra: &dyn Fn(usize) -> Op| (0..N).flat_map(|i| [extra(i), op]).collect::<Vec<_>>();
            let rows: Vec<(&str, Vec<Op>, usize)> = vec![
                ("FLOOD: 516,096 triangles under a pixel each (us per op)", vec![Op::Flood(4); 20], usize::MAX),
                ("flood: 516,096 triangles of a few pixels each", vec![Op::Flood(5); 20], usize::MAX),
                ("flood: 4,096 groups that put out nothing", vec![Op::Flood(6); 20], usize::MAX),
                ("flood: 4,096 groups, one thread makes the 126", vec![Op::Flood(7); 20], usize::MAX),
                ("flood: 4,096 groups of 32 threads, 30 triangles", vec![Op::Flood(8); 20], usize::MAX),
                ("flood: 4,096 groups, 126 triangles, 8 more values a vertex", vec![Op::Flood(9); 20], usize::MAX),
                ("flood: 516,096 triangles, all marked not to draw", vec![Op::Flood(10); 20], usize::MAX),
                ("flood: 516,096 under a pixel, the program culls them itself", vec![Op::Flood(11); 20], usize::MAX),
                ("draws, one pipeline", each(Op::Draw(0)), usize::MAX),
                ("draws, two pipelines in turns", turns(Op::Draw(0), Op::Draw(1)), usize::MAX),
                ("draws, a new list every 32", each(Op::Draw(0)), 32),
                ("draws, a new list every 8", each(Op::Draw(0)), 8),
                ("draws, a buffer barrier before each", with(Op::Draw(0), &|_| Op::Barrier), usize::MAX),
                ("draws, the other target before each", with(Op::Draw(0), &|i| Op::Target(i % 2)), usize::MAX),
                ("draws, their target made readable and back before each", with(Op::Draw(0), &|_| Op::Flip(0)), usize::MAX),
                ("draws, a large other target made readable and back", with(Op::Draw(0), &|_| Op::Flip(2)), usize::MAX),
                ("draws to the large target, made readable and back", (0..N).flat_map(|i| [if i == 0 { Op::Target(2) } else { Op::Flip(2) }, Op::Draw(0)]).collect(), usize::MAX),
                ("large target: cleared, drawn to, made readable, back", (0..N).flat_map(|i| [if i == 0 { Op::Target(2) } else { Op::Flip(2) }, Op::Clear(2), Op::Draw(0)]).collect(), usize::MAX),
                ("indirect draws", each(Op::IndirectDraw), usize::MAX),
                ("dispatches (32 threads)", each(Op::Dispatch(0)), usize::MAX),
                ("draw and dispatch in turns", turns(Op::Draw(0), Op::Dispatch(0)), usize::MAX),
                ("draw and dispatch in turns, a barrier between", (0..N / 2).flat_map(|_| [Op::Draw(0), Op::Barrier, Op::Dispatch(0), Op::Barrier]).collect(), usize::MAX),
                ("dispatches (64 threads), no meetings", each(Op::Dispatch(1)), usize::MAX),
                ("dispatches (64 threads), 8 meetings", each(Op::Dispatch(2)), usize::MAX),
                ("mesh dispatches, 1 thread", each(Op::Mesh(1)), usize::MAX),
                ("mesh dispatches, 128 threads", each(Op::Mesh(0)), usize::MAX),
                ("mesh, 128 threads, each reads the same 100 words", each(Op::Mesh(2)), usize::MAX),
                ("mesh, 128 threads, each reads 100 words of its own", each(Op::Mesh(3)), usize::MAX),
                ("indirect mesh dispatches, 128 threads", each(Op::IndirectMesh), usize::MAX),
                ("mesh (128) and dispatch in turns", turns(Op::Mesh(0), Op::Dispatch(0)), usize::MAX),
                ("mesh (128) and draw in turns", turns(Op::Mesh(0), Op::Draw(0)), usize::MAX),
                ("mesh reading 100 words: two such programs in turns", turns(Op::Mesh(3), Op::Mesh(2)), usize::MAX),
                ("mesh reading 100 words, and a plain draw, in turns", turns(Op::Mesh(3), Op::Draw(0)), usize::MAX),
                ("mesh reading 100 words, the other target before each", with(Op::Mesh(3), &|i| Op::Target(i % 2)), usize::MAX),
                ("mesh reading 100 words, target made readable and back", with(Op::Mesh(3), &|_| Op::Flip(0)), usize::MAX),
                ("mesh reading 100 words, a new list every 8", each(Op::Mesh(3)), 8),
                ("ONE AT A TIME (a barrier before each): dispatch", with(Op::Dispatch(0), &|_| Op::Barrier), usize::MAX),
                ("one at a time: dispatch, 100 reads in a chain", with(Op::Dispatch(3), &|_| Op::Barrier), usize::MAX),
                ("one at a time: dispatch, 1000 sums in a chain", with(Op::Dispatch(4), &|_| Op::Barrier), usize::MAX),
                ("one at a time: mesh, 128 threads", with(Op::Mesh(0), &|_| Op::Barrier), usize::MAX),
                ("one at a time: mesh, 100 words of its own", with(Op::Mesh(3), &|_| Op::Barrier), usize::MAX),
                ("one at a time: 100 reads that do not depend on each other", with(Op::Dispatch(5), &|_| Op::Barrier), usize::MAX),
                ("one at a time: 100 chained reads of four words each", with(Op::Dispatch(6), &|_| Op::Barrier), usize::MAX),
                ("one at a time: 100 chained reads spread over 256 MB", with(Op::Dispatch(7), &|_| Op::Barrier), usize::MAX),
                ("one at a time: 100 chained reads within 64 KB of it", with(Op::Dispatch(8), &|_| Op::Barrier), usize::MAX),
                ("side by side: 100 chained reads spread over 256 MB", each(Op::Dispatch(7)), usize::MAX),
                ("side by side: dispatch, 100 reads in a chain", each(Op::Dispatch(3)), usize::MAX),
                ("side by side: dispatch, 1000 sums in a chain", each(Op::Dispatch(4)), usize::MAX),
                ("TIMER before each: draws, one pipeline", with(Op::Draw(0), &|_| Op::Timer), usize::MAX),
                ("TIMER before each: dispatch, 100 reads in a chain", with(Op::Dispatch(3), &|_| Op::Timer), usize::MAX),
                ("TIMER before each: mesh, 100 words of its own", with(Op::Mesh(3), &|_| Op::Timer), usize::MAX),
                ("TIMER before each: mesh and draw in turns", (0..N / 2).flat_map(|_| [Op::Timer, Op::Mesh(3), Op::Timer, Op::Draw(0)]).collect(), usize::MAX),
                ("TIMER before each: large draws (flood)", vec![[Op::Timer, Op::Flood(4)]; 20].concat(), usize::MAX),
            ];
            println!("{:<52} {:>6} {:>12} {:>12}", "2,000 of each", "ops", "card us/op", "waited us/op");
            // (`LARP_CARDCOST_ROWS=<text>`: only the rows whose name holds it.)
            let only = std::env::var("LARP_CARDCOST_ROWS").unwrap_or_default();
            for (name, ops, cut) in rows.iter().filter(|r| r.0.contains(&only)) {
                let count = ops.iter().filter(|o| !matches!(o, Op::Barrier | Op::Target(_) | Op::Flip(_) | Op::Clear(_) | Op::Timer)).count();
                let _ = run(ops, *cut);
                let mut best = (f64::MAX, f64::MAX);
                for _ in 0..5 {
                    let (card, waited) = run(ops, *cut);
                    best = (best.0.min(card), best.1.min(waited));
                }
                println!("{name:<52} {count:>6} {:>12.2} {:>12.2}", best.0 * 1000.0 / count as f64, best.1 * 1000.0 / count as f64);
            }
        }
    }
}
