//! The two ways of [`crate::slices`] on the card: the same texels, and the same to a depth test behind them.

use crate::barriers::{Texture, WHOLE, copied_into, record, short_side, side};
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, s};

/// What the title says of a depth texture that is read, one that is drawn into, one its programs write, and one it
/// says nothing of (layout, access, sync).
const READ: [u32; 3] = [6, 0x80, 0x1000];
const DRAWN: [u32; 3] = [4, 0x20, 0x20];
const WRITTEN: [u32; 3] = [3, 0x10, 0x80];
const COMMON: [u32; 3] = [0, 0, 1];
/// Every wait there is.
const ALL: crate::barriers::Global = crate::barriers::Global { sync: [1, 1], access: [0, 0] };

#[test]
#[ignore = "D3D12 device, no game or cached shader input"]
fn slices_copied_as_slices_are_what_the_twin_gives() {
    for wide in [false, true] {
        in_form(wide, [512, 512, 48]);
        // geneva (28 Dec 2026): a lamp's pictures of one slice (`crate::slices::lamp`).
        for shape in [[1536, 1536, 1], [768, 768, 1], [512, 384, 1]] {
            in_form(wide, shape);
        }
    }
}

/// 16 bits, or the 32 the layer makes of them (`wide`, `crate::resource::depth16_as_32`); textures of that size and as many slices.
#[allow(non_snake_case)]
fn in_form(wide: bool, [WIDTH, HEIGHT, SLICES]: [u32; 3]) {
    let one = SLICES == 1;
    let texel = if wide { 4u32 } else { 2 };
    let (typeless, of_depth) = if wide { (DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_D32_FLOAT) } else { (DXGI_FORMAT_R16_TYPELESS, DXGI_FORMAT_D16_UNORM) };
    // A texel of this depth, as it lies in memory.
    let lies = |value: f32| if wide { value.to_bits() } else { (value * 65535.0 + 0.5) as u32 };
    // SAFETY: all objects and lists live through the fence, mappings are within the buffers.
    unsafe {
        // (With the system's checker where it is installed: no wait or copy may be one it refuses.)
        let mut checker: Option<ID3D12Debug> = None;
        if D3D12GetDebugInterface(&mut checker).is_ok()
            && let Some(checker) = &checker
        {
            checker.EnableDebugLayer();
        }
        let mut dev: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut dev).unwrap();
        let d = dev.unwrap();
        // (A process has one device for the card: what the tests before this one were told goes.)
        if let Ok(said) = d.cast::<ID3D12InfoQueue>() {
            said.ClearStoredMessages();
        }
        let q: ID3D12CommandQueue =
            d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let ticks = q.GetTimestampFrequency().unwrap() as f64;
        let make = |desc: &D3D12_RESOURCE_DESC, heap, state| {
            let mut made: Option<ID3D12Resource> = None;
            let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            d.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made).unwrap();
            made.unwrap()
        };
        let bytes = |len: u64| D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: len,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let array = |flags| D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(WIDTH),
            Height: HEIGHT,
            DepthOrArraySize: SLICES as u16,
            MipLevels: 1,
            Format: typeless,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        };
        let depth = || make(&array(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL), D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
        let (source, direct, through) = (depth(), depth(), depth());
        let rests = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let twin = make(&array(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), D3D12_HEAP_TYPE_DEFAULT, rests);
        let slice = u64::from(WIDTH * HEIGHT * texel);
        let up = make(&bytes(2 * slice * u64::from(SLICES)), D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
        let back = make(&bytes(2 * slice * u64::from(SLICES)), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        let texels = (WIDTH * HEIGHT) as usize;
        let mut held = vec![0u32; 2 * texels * SLICES as usize];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for (i, h) in held.iter_mut().enumerate() {
            // (Rough and smooth slices.)
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let step = if i / texels % 3 == 0 { (i / 700 % 65536) as u16 } else { seed as u16 };
            *h = lies(f32::from(step) / 65535.0);
        }
        let mut at = std::ptr::null_mut();
        up.Map(0, None, Some(&mut at)).unwrap();
        for (i, &h) in held.iter().enumerate() {
            if wide { at.cast::<u32>().add(i).write(h) } else { at.cast::<u16>().add(i).write(h as u16) }
        }
        up.Unmap(0, None);

        let alloc: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let l: ID3D12GraphicsCommandList7 = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None).unwrap();
        let fence: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let mut seq = 0;
        let mut flush = || {
            l.Close().unwrap();
            q.ExecuteCommandLists(&[Some(l.cast().unwrap())]);
            seq += 1;
            q.Signal(&fence, seq).unwrap();
            let begin = std::time::Instant::now();
            while fence.GetCompletedValue() < seq {
                assert!(begin.elapsed().as_secs() < 10);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            d.GetDeviceRemovedReason().unwrap();
            alloc.Reset().unwrap();
            l.Reset(&alloc, None).unwrap();
        };
        // A barrier of the title's, as the layer passes it on.
        let to = |texture: &ID3D12Resource, says: [[u32; 3]; 2]| {
            let [before, after] = says.map(|[layout, access, sync]| if wide { side(layout, access, sync, true) } else { short_side([layout, access, sync]) });
            let entry = Texture {
                sync: [before.2, after.2],
                access: [before.1, after.1],
                layout: [before.0, after.0],
                resource: texture.as_raw(),
                sub: WHOLE,
                flags: 0,
            };
            record(&l, &[], &[entry]);
        };
        let place = |texture: &ID3D12Resource, index: u32| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: index },
        };
        let lines = |buffer: &ID3D12Resource, index: u32| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: slice * u64::from(index),
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: typeless,
                        Width: WIDTH,
                        Height: HEIGHT,
                        Depth: 1,
                        RowPitch: WIDTH * texel,
                    },
                },
            },
        };
        // The source holds the first half, the two targets the second.
        for i in 0..SLICES {
            l.CopyTextureRegion(&place(&source, i), 0, 0, 0, &lines(&up, i), None);
            l.CopyTextureRegion(&place(&direct, i), 0, 0, 0, &lines(&up, SLICES + i), None);
            l.CopyTextureRegion(&place(&through, i), 0, 0, 0, &lines(&up, SLICES + i), None);
        }
        // Slices left by a clear, whose depth the card keeps apart: read from, written over, and left alone.
        let heap: ID3D12DescriptorHeap = d
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_DSV, NumDescriptors: 3 * SLICES, ..Default::default() })
            .unwrap();
        let step = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV) as usize;
        let dsv = |which: usize, i: u32| {
            let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap.GetCPUDescriptorHandleForHeapStart().ptr + (which * SLICES as usize + i as usize) * step };
            let view = D3D12_DEPTH_STENCIL_VIEW_DESC {
                Format: of_depth,
                ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2DARRAY,
                Flags: D3D12_DSV_FLAG_NONE,
                Anonymous: D3D12_DEPTH_STENCIL_VIEW_DESC_0 {
                    Texture2DArray: D3D12_TEX2D_ARRAY_DSV { MipSlice: 0, FirstArraySlice: i, ArraySize: 1 },
                },
            };
            d.CreateDepthStencilView([&source, &direct, &through][which], Some(&view), at);
            at
        };
        for texture in [&source, &direct, &through] {
            to(texture, [COMMON, DRAWN]);
        }
        let cleared = [(0, 3, 0.25f32), (0, 4, 1.0), (1, 20, 0.0), (2, 20, 0.0), (1, 21, 1.0), (2, 21, 1.0), (1, 40, 0.75), (2, 40, 0.75)];
        for (which, i, value) in cleared.into_iter().filter(|c| c.1 < SLICES) {
            l.ClearDepthStencilView(dsv(which, i), D3D12_CLEAR_FLAG_DEPTH, value, 0, None);
            if which != 2 {
                let first = (which * SLICES as usize + i as usize) * texels;
                held[first..first + texels].fill(lies(value));
            }
        }
        for texture in [&source, &direct, &through] {
            to(texture, [DRAWN, READ]);
        }
        flush();

        let mut stamps: Option<ID3D12QueryHeap> = None;
        let queries = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 4, NodeMask: 0 };
        d.CreateQueryHeap(&queries, &mut stamps).unwrap();
        let stamps = stamps.unwrap();
        let clock = make(&bytes(4096), D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        // Eight slices, some of them cleared, over cleared and rough ones.
        let several = vec![(3, 20), (4, 22), (5, 21), (6, 23), (7, 30), (8, 31), (30, 0), (47, 47)];
        let pairs: Vec<(u32, u32)> = if one { vec![(0, 0)] } else { several };
        let just: &[(u32, f32)] = if one { &[(0, 0.5)] } else { &[(20, 0.0), (21, 1.0), (23, 0.25)] };
        let mut times = [Vec::new(), Vec::new()];
        for _ in 0..8 {
            // (Three of the slices copied over were just cleared.)
            for (which, texture) in [(1, &direct), (2, &through)] {
                to(texture, [READ, DRAWN]);
                for &(i, value) in just {
                    l.ClearDepthStencilView(dsv(which, i), D3D12_CLEAR_FLAG_DEPTH, value, 0, None);
                }
                to(texture, [DRAWN, READ]);
            }
            l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            to(&direct, [READ, WRITTEN]);
            crate::host::record_slices(&l, &source, (&direct, !wide), &pairs);
            to(&direct, [WRITTEN, DRAWN]);
            l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            to(&through, [READ, WRITTEN]);
            l.ResourceBarrier(&[crate::host::transition(&twin, rests, D3D12_RESOURCE_STATE_COPY_DEST)]);
            l.CopyResource(&twin, &through);
            record(&l, &[ALL], &[]);
            crate::host::record_slices(&l, &source, (&twin, false), &pairs);
            l.ResourceBarrier(&[crate::host::transition(&twin, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            if !wide {
                copied_into(&l, &through, &[], true);
            }
            l.CopyResource(&through, &twin);
            if !wide {
                copied_into(&l, &through, &[], false);
            }
            l.ResourceBarrier(&[crate::host::transition(&twin, D3D12_RESOURCE_STATE_COPY_SOURCE, rests)]);
            to(&through, [WRITTEN, DRAWN]);
            l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 2);
            to(&direct, [DRAWN, READ]);
            to(&through, [DRAWN, READ]);
            l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 3, &clock, 0);
            flush();
            let mut at = std::ptr::null_mut();
            clock.Map(0, None, Some(&mut at)).unwrap();
            let t = std::slice::from_raw_parts(at.cast::<u64>(), 3);
            times[0].push((t[1] - t[0]) as f64 / ticks * 1000.0);
            times[1].push((t[2] - t[1]) as f64 / ticks * 1000.0);
            clock.Unmap(0, None);
        }
        let middle = |t: &mut Vec<f64>| {
            t.sort_by(f64::total_cmp);
            t[t.len() / 2]
        };
        larp_core::outln!(
            "{} slices of {SLICES} ({WIDTH}x{HEIGHT}, {} bits): as slices {:.3} ms, through the twin {:.3} ms",
            pairs.len(),
            8 * texel,
            middle(&mut times[0]),
            middle(&mut times[1]),
        );

        // What a depth test finds in every slice, ahead of the read back (which may settle what the card keeps apart).
        let root = {
            let desc = D3D12_ROOT_SIGNATURE_DESC::default();
            let mut code = None;
            D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut code, None).unwrap();
            let code = code.unwrap();
            let words = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
            d.CreateRootSignature::<ID3D12RootSignature>(0, words).unwrap()
        };
        // (Between two steps where the card compares floats, on one where it compares steps.)
        let at = if wide { "32767.5" } else { "32767.0" };
        let corner = format!("float4 corner(uint i : SV_VertexID) : SV_Position {{ return float4(i == 1 ? 3 : -1, i == 2 ? 3 : -1, {at} / 65535.0, 1); }}");
        let vs = crate::host::compile(&corner, s!("corner"), s!("vs_5_1")).unwrap();
        let mut pipeline = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
            SampleMask: u32::MAX,
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            DSVFormat: of_depth,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        pipeline.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
        pipeline.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        pipeline.DepthStencilState.DepthEnable = true.into();
        pipeline.DepthStencilState.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ZERO;
        pipeline.DepthStencilState.DepthFunc = D3D12_COMPARISON_FUNC_LESS;
        let pso: ID3D12PipelineState = d.CreateGraphicsPipelineState(&pipeline).unwrap();
        let mut counts: Option<ID3D12QueryHeap> = None;
        let queries = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION, Count: 2 * SLICES, NodeMask: 0 };
        d.CreateQueryHeap(&queries, &mut counts).unwrap();
        let counts = counts.unwrap();
        to(&direct, [READ, DRAWN]);
        to(&through, [READ, DRAWN]);
        l.SetGraphicsRootSignature(&root);
        l.SetPipelineState(&pso);
        l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        l.RSSetViewports(&[D3D12_VIEWPORT { Width: WIDTH as f32, Height: HEIGHT as f32, MaxDepth: 1.0, ..Default::default() }]);
        l.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: WIDTH as i32, bottom: HEIGHT as i32 }]);
        for which in 0..2 {
            for i in 0..SLICES {
                let query = which as u32 * SLICES + i;
                l.OMSetRenderTargets(0, None, false, Some(&dsv(1 + which, i)));
                l.BeginQuery(&counts, D3D12_QUERY_TYPE_OCCLUSION, query);
                l.DrawInstanced(3, 1, 0, 0);
                l.EndQuery(&counts, D3D12_QUERY_TYPE_OCCLUSION, query);
            }
        }
        l.ResolveQueryData(&counts, D3D12_QUERY_TYPE_OCCLUSION, 0, 2 * SLICES, &clock, 0);
        to(&direct, [DRAWN, READ]);
        to(&through, [DRAWN, READ]);
        flush();
        let mut at = std::ptr::null_mut();
        clock.Map(0, None, Some(&mut at)).unwrap();
        let passed = std::slice::from_raw_parts(at.cast::<u64>(), 2 * SLICES as usize).to_vec();
        clock.Unmap(0, None);
        for i in 0..SLICES {
            l.CopyTextureRegion(&lines(&back, i), 0, 0, 0, &place(&direct, i), None);
            l.CopyTextureRegion(&lines(&back, SLICES + i), 0, 0, 0, &place(&through, i), None);
        }
        flush();
        let mut at = std::ptr::null_mut();
        back.Map(0, None, Some(&mut at)).unwrap();
        let got: Vec<u32> = if wide {
            std::slice::from_raw_parts(at.cast::<u32>(), held.len()).to_vec()
        } else {
            std::slice::from_raw_parts(at.cast::<u16>(), held.len()).iter().map(|&t| u32::from(t)).collect()
        };
        back.Unmap(0, None);
        let n = SLICES as usize;
        if let Ok(said) = d.cast::<ID3D12InfoQueue>() {
            let count = said.GetNumStoredMessages();
            let mut others = 0;
            for i in 0..count {
                let mut size = 0;
                let _ = said.GetMessage(i, None, &mut size);
                let mut bytes = vec![0u64; size.div_ceil(8)];
                let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                said.GetMessage(i, Some(message), &mut size).unwrap();
                let m = &*message;
                // (No clear value was given to the textures: as slow as it may be.)
                if m.ID == D3D12_MESSAGE_ID_CLEARDEPTHSTENCILVIEW_MISMATCHINGCLEARVALUE {
                    continue;
                }
                others += 1;
                let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength.saturating_sub(1));
                larp_core::outln!("  severity {} id {}: {}", m.Severity.0, m.ID.0, String::from_utf8_lossy(text));
                assert!(m.Severity.0 > D3D12_MESSAGE_SEVERITY_ERROR.0);
            }
            larp_core::outln!("the checker is on: {others} messages of {count} beside those on clear values");
        }
        for i in 0..n {
            let from = pairs.iter().find(|p| p.1 as usize == i).map_or(n + i, |p| p.0 as usize);
            let want = &held[from * texels..(from + 1) * texels];
            for (which, how) in ["as slices", "through the twin"].iter().enumerate() {
                let have = &got[(which * n + i) * texels..(which * n + i + 1) * texels];
                let wrong = want.iter().zip(have).filter(|(a, b)| a != b).count();
                assert_eq!(wrong, 0, "slice {i} {how}: {wrong} texels of {texels} are others");
                let farther = want.iter().filter(|&&t| t >= lies(32768.0 / 65535.0)).count() as u64;
                assert_eq!(passed[which * n + i], farther, "slice {i} {how}: what a depth test finds");
            }
        }
    }
}
