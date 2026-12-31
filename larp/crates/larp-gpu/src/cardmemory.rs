//! How fast this card reads and writes each kind of memory the layer uses, apart from any title.
//!
//! A test of its own device, left out of the normal runs (it measures, it does not check):
//!
//! ```text
//! cargo test --release --offline -p larp-gpu cardmemory -- --ignored --nocapture
//! ```
//!
//! The kinds are those of `crate::host`'s buffer makers: the card's own memory (`uav_buffer`), upload
//! memory, the PC's write-back memory shaders may write (`shared_buffer`), and memory of the card that
//! the processor maps (`card_mapped_buffer`). Pictures are drawn to and read with the flags the title's
//! picture targets get, to see what a flag costs.

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D::*;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    use windows::core::s;

    const PROGRAMS: &str = r#"
ByteAddressBuffer src : register(t0);
RWByteAddressBuffer dst : register(u0);
Texture2D<float4> tex : register(t1);
RWTexture2D<float4> rwt : register(u1);
cbuffer C : register(b0) { uint mask; };
[numthreads(64, 1, 1)] void cs_read(uint3 id : SV_DispatchThreadID) {
    uint4 s = 0;
    [loop] for (uint k = 0; k < 64; k++) s += src.Load4(((id.x * 64 + k) * 16) & mask);
    if (all(s == 0xdeadbeef)) dst.Store(0, s.x);
}
[numthreads(64, 1, 1)] void cs_word(uint3 id : SV_DispatchThreadID) {
    uint s = 0;
    [loop] for (uint k = 0; k < 64; k++) s += src.Load(((id.x * 64 + k) * 16) & mask);
    if (s == 0xdeadbeef) dst.Store(0, s);
}
[numthreads(64, 1, 1)] void cs_write(uint3 id : SV_DispatchThreadID) {
    [loop] for (uint k = 0; k < 64; k++) dst.Store4(((id.x * 64 + k) * 16) & mask, uint4(0, 0, 0, 0));
}
[numthreads(32, 1, 1)] void cs_chain(uint t : SV_GroupThreadID) {
    uint a = t;
    [loop] for (uint k = 0; k < 100; k++) a = src.Load((a * 4 + k * 64) & mask) + t;
    if (a == 0xdeadbeef) dst.Store(0, a);
}
[numthreads(8, 8, 1)] void cs_tex(uint3 id : SV_DispatchThreadID) {
    float4 s = tex.Load(int3(id.xy, 0));
    if (s.x == 77.0) dst.Store(0, 1);
}
[numthreads(8, 8, 1)] void cs_texwrite(uint3 id : SV_DispatchThreadID) { rwt[id.xy] = float4(id.xy / 4096.0, 0, 1); }
float4 vs(uint id : SV_VertexID) : SV_Position { return float4(id == 1 ? 3 : -1, id == 2 ? 3 : -1, 0.5, 1); }
float4 ps(float4 p : SV_Position) : SV_Target { return float4(p.xy / 4096.0, 0, 1); }
"#;

    #[test]
    #[ignore = "measures the card; run it by name"]
    fn speeds() {
        const SIZE: u64 = 32 << 20;
        const W: u32 = 3840;
        const H: u32 = 2160;
        // SAFETY: plain use of a device of our own; every object lives to the end of its wait.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            let device = device.unwrap();
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
                .unwrap();
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let ticks = queue.GetTimestampFrequency().unwrap() as f64;
            let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
            device.CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut arch).cast(), size_of_val(&arch) as u32).unwrap();
            let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            let _ = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, (&raw mut o16).cast(), size_of_val(&o16) as u32);
            println!(
                "shared memory {}, coherent {}, upload heaps on the card {}",
                arch.UMA.as_bool(),
                arch.CacheCoherentUMA.as_bool(),
                o16.GPUUploadHeapSupported.as_bool()
            );
            for kind in [D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_UPLOAD, D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_GPU_UPLOAD] {
                let p = device.GetCustomHeapProperties(0, kind);
                println!("heap type {}: page property {}, pool {}", kind.0, p.CPUPageProperty.0, p.MemoryPoolPreference.0);
            }

            let buffer = |heap: D3D12_HEAP_PROPERTIES, bytes: u64, flags, state| -> Option<ID3D12Resource> {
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
                device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).ok()?;
                made
            };
            let typed = |t| D3D12_HEAP_PROPERTIES { Type: t, ..Default::default() };
            let custom = |page, pool| D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: page,
                MemoryPoolPreference: pool,
                ..Default::default()
            };
            const UAV: D3D12_RESOURCE_FLAGS = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
            const COMMON: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COMMON;
            let sink = buffer(typed(D3D12_HEAP_TYPE_DEFAULT), 4096, UAV, COMMON).unwrap();
            let clock = buffer(typed(D3D12_HEAP_TYPE_READBACK), 16, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST).unwrap();

            let range = |kind, register| D3D12_DESCRIPTOR_RANGE {
                RangeType: kind,
                NumDescriptors: 1,
                BaseShaderRegister: register,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
            };
            let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1)];
            let root_view = |kind, register| D3D12_ROOT_PARAMETER {
                ParameterType: kind,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let table = |r: &D3D12_DESCRIPTOR_RANGE| D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: r },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            };
            let params = [
                root_view(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
                root_view(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 1 },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                table(&ranges[0]),
                table(&ranges[1]),
            ];
            let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: params.len() as u32, pParameters: params.as_ptr(), ..Default::default() };
            let mut blob: Option<ID3DBlob> = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
            let blob = blob.unwrap();
            let root: ID3D12RootSignature = device
                .CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize()))
                .unwrap();
            let code = |b: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: b.as_ptr().cast(), BytecodeLength: b.len() };
            let compute = |entry| -> ID3D12PipelineState {
                let cs = crate::host::compile(PROGRAMS, entry, s!("cs_5_1")).unwrap();
                device
                    .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                        pRootSignature: std::mem::transmute_copy(&root),
                        CS: code(&cs),
                        ..Default::default()
                    })
                    .unwrap()
            };
            let (read, word, write, chain) =
                (compute(s!("cs_read")), compute(s!("cs_word")), compute(s!("cs_write")), compute(s!("cs_chain")));
            let (tex_read, tex_write) = (compute(s!("cs_tex")), compute(s!("cs_texwrite")));
            let vs = crate::host::compile(PROGRAMS, s!("vs"), s!("vs_5_1")).unwrap();
            let ps = crate::host::compile(PROGRAMS, s!("ps"), s!("ps_5_1")).unwrap();
            let mut blend = D3D12_BLEND_DESC::default();
            blend.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
            let mut formats = [DXGI_FORMAT_UNKNOWN; 8];
            formats[0] = DXGI_FORMAT_R16G16B16A16_FLOAT;
            let fill: ID3D12PipelineState = device
                .CreateGraphicsPipelineState(&D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    VS: code(&vs),
                    PS: code(&ps),
                    BlendState: blend,
                    SampleMask: u32::MAX,
                    RasterizerState: D3D12_RASTERIZER_DESC {
                        FillMode: D3D12_FILL_MODE_SOLID,
                        CullMode: D3D12_CULL_MODE_NONE,
                        ..Default::default()
                    },
                    PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                    NumRenderTargets: 1,
                    RTVFormats: formats,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                })
                .unwrap();

            let mut stamps: Option<ID3D12QueryHeap> = None;
            device
                .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut stamps)
                .unwrap();
            let stamps = stamps.unwrap();
            let heap_of = |kind, flags| -> ID3D12DescriptorHeap {
                device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: 2, Flags: flags, NodeMask: 0 })
                    .unwrap()
            };
            let views = heap_of(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE);
            let targets = heap_of(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_DESCRIPTOR_HEAP_FLAG_NONE);
            let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;

            let mut signalled = 0u64;
            // The best of six runs of what `record` puts in one list, in ms by the card's clock.
            let mut best = |record: &dyn Fn(&ID3D12GraphicsCommandList)| -> f64 {
                let mut least = f64::MAX;
                for _ in 0..6 {
                    let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                    let l: ID3D12GraphicsCommandList =
                        device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                    l.SetDescriptorHeaps(&[Some(views.clone())]);
                    l.SetComputeRootSignature(&root);
                    l.SetGraphicsRootSignature(&root);
                    l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    record(&l);
                    l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                    l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
                    l.Close().unwrap();
                    queue.ExecuteCommandLists(&[Some(windows::core::Interface::cast(&l).unwrap())]);
                    signalled += 1;
                    queue.Signal(&fence, signalled).unwrap();
                    let began = std::time::Instant::now();
                    while fence.GetCompletedValue() < signalled {
                        assert!(began.elapsed().as_secs() < 20, "the card did not finish");
                        std::hint::spin_loop();
                    }
                    device.GetDeviceRemovedReason().unwrap();
                    let mut at = std::ptr::null_mut();
                    clock.Map(0, None, Some(&mut at)).unwrap();
                    let t = at.cast::<[u64; 2]>().read();
                    clock.Unmap(0, None);
                    least = least.min(t[1].wrapping_sub(t[0]) as f64 * 1000.0 / ticks);
                }
                least
            };
            let between = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };

            const REPEATS: u32 = 16;
            const GROUPS: u32 = (SIZE / 1024 / 64) as u32;
            let gb = |bytes: f64, ms: f64| bytes / ms / 1e6;
            let all = REPEATS as f64 * SIZE as f64;
            println!(
                "\n{:<46} {:>9} {:>9} {:>9} {:>9} {:>9} {:>10}",
                "buffers, GB/s (chain: ns a read)", "read all", "hot 64KB", "hot 1word", "write", "write hot", "chain ns"
            );
            let kinds = [
                ("the card's (uav_buffer)", typed(D3D12_HEAP_TYPE_DEFAULT), UAV, COMMON),
                ("upload", typed(D3D12_HEAP_TYPE_UPLOAD), D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ),
                ("the PC's, write-back (shared_buffer)", custom(D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_MEMORY_POOL_L0), UAV, COMMON),
                ("the PC's, write-combined", custom(D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, D3D12_MEMORY_POOL_L0), UAV, COMMON),
                ("card, processor maps (card_mapped_buffer)", typed(D3D12_HEAP_TYPE_GPU_UPLOAD), UAV, COMMON),
            ];
            for (name, heap, flags, state) in kinds {
                let Some(b) = buffer(heap, SIZE, flags, state) else {
                    println!("{name:<46} refused by the driver");
                    continue;
                };
                let at = b.GetGPUVirtualAddress();
                let run = |l: &ID3D12GraphicsCommandList, p: &ID3D12PipelineState, mask: u32, writes: bool| {
                    l.SetPipelineState(p);
                    l.SetComputeRootShaderResourceView(1, if writes { sink.GetGPUVirtualAddress() } else { at });
                    l.SetComputeRootUnorderedAccessView(0, if writes { at } else { sink.GetGPUVirtualAddress() });
                    l.SetComputeRoot32BitConstant(2, mask, 0);
                };
                let whole = SIZE as u32 - 1;
                let many = |l: &ID3D12GraphicsCommandList| (0..REPEATS).for_each(|_| l.Dispatch(GROUPS, 1, 1));
                let a = best(&|l| { run(l, &read, whole, false); many(l) });
                let h = best(&|l| { run(l, &read, 0xffff, false); many(l) });
                let o = best(&|l| { run(l, &word, 0xffff, false); many(l) });
                let c = best(&|l| {
                    run(l, &chain, 0xfffc, false);
                    for _ in 0..500 {
                        l.Dispatch(1, 1, 1);
                        l.ResourceBarrier(&[between.clone()]);
                    }
                });
                let (w, wh) = if flags == UAV {
                    (
                        best(&|l| { run(l, &write, whole, true); many(l) }),
                        best(&|l| { run(l, &write, 0xffff, true); many(l) }),
                    )
                } else {
                    (f64::INFINITY, f64::INFINITY)
                };
                println!(
                    "{name:<46} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>10.1}",
                    gb(all, a), gb(all, h), gb(all / 4.0, o), gb(all, w), gb(all, wh), c * 1e6 / 500.0 / 100.0
                );
            }

            println!("\n{:<46} {:>9} {:>9} {:>9}", "a 3840x2160 half-float picture, ms a pass", "drawn", "read", "written");
            const TARGET: D3D12_RESOURCE_FLAGS = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
            let pictures = [
                ("target", TARGET, DXGI_FORMAT_R16G16B16A16_FLOAT),
                ("target, shaders write", TARGET | UAV, DXGI_FORMAT_R16G16B16A16_FLOAT),
                ("target, shaders write, no fixed format", TARGET | UAV, DXGI_FORMAT_R16G16B16A16_TYPELESS),
                ("the same, shared between queues", TARGET | UAV | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS, DXGI_FORMAT_R16G16B16A16_FLOAT),
            ];
            for (name, flags, format) in pictures {
                let desc = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                    Width: W as u64,
                    Height: H,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Flags: flags,
                    ..Default::default()
                };
                let mut made: Option<ID3D12Resource> = None;
                device
                    .CreateCommittedResource(&typed(D3D12_HEAP_TYPE_DEFAULT), D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET, None, &mut made)
                    .unwrap();
                let t = made.unwrap();
                let rtv = targets.GetCPUDescriptorHandleForHeapStart();
                let rtv_desc = D3D12_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                };
                device.CreateRenderTargetView(&t, Some(&rtv_desc), rtv);
                let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
                    },
                };
                let cpu = views.GetCPUDescriptorHandleForHeapStart();
                device.CreateShaderResourceView(&t, Some(&srv_desc), cpu);
                let writes = flags & UAV == UAV;
                if writes {
                    let uav_desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                        Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                        ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D,
                        ..Default::default()
                    };
                    device.CreateUnorderedAccessView(&t, None, Some(&uav_desc), D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu.ptr + step });
                }
                let gpu = views.GetGPUDescriptorHandleForHeapStart();
                let turn = |l: &ID3D12GraphicsCommandList, from, to| {
                    l.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                        Anonymous: D3D12_RESOURCE_BARRIER_0 {
                            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                                pResource: std::mem::transmute_copy(&t),
                                Subresource: 0,
                                StateBefore: from,
                                StateAfter: to,
                            }),
                        },
                        ..Default::default()
                    }]);
                };
                const RT: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RENDER_TARGET;
                const SEEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
                const WRITTEN: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
                let draw = |l: &ID3D12GraphicsCommandList, n: u32| {
                    l.SetPipelineState(&fill);
                    l.OMSetRenderTargets(1, Some(&rtv), false, None);
                    l.RSSetViewports(&[D3D12_VIEWPORT { Width: W as f32, Height: H as f32, MaxDepth: 1.0, ..Default::default() }]);
                    l.RSSetScissorRects(&[RECT { left: 0, top: 0, right: W as i32, bottom: H as i32 }]);
                    l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                    (0..n).for_each(|_| l.DrawInstanced(3, 1, 0, 0));
                };
                let drawn = best(&|l| draw(l, 10));
                let mut drawn_and = |n: u32| {
                    best(&|l| {
                        draw(l, 1);
                        turn(l, RT, SEEN);
                        l.SetPipelineState(&tex_read);
                        l.SetComputeRootUnorderedAccessView(0, sink.GetGPUVirtualAddress());
                        l.SetComputeRootDescriptorTable(3, gpu);
                        (0..n).for_each(|_| l.Dispatch(W / 8, H / 8, 1));
                        turn(l, SEEN, RT);
                    })
                };
                let one = drawn_and(1);
                let many = drawn_and(11);
                let written = if writes {
                    best(&|l| {
                        turn(l, RT, WRITTEN);
                        l.SetPipelineState(&tex_write);
                        l.SetComputeRootDescriptorTable(4, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu.ptr + step as u64 });
                        (0..10).for_each(|_| l.Dispatch(W / 8, H / 8, 1));
                        turn(l, WRITTEN, RT);
                    }) / 10.0
                } else {
                    f64::NAN
                };
                println!("{name:<46} {:>9.2} {:>9.2} {:>9.2}", drawn / 10.0, (many - one) / 10.0, written);
            }
        }
    }
}
