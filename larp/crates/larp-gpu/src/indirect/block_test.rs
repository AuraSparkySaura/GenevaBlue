use super::*;
use windows::Win32::Graphics::{Direct3D::D3D_FEATURE_LEVEL_12_0, Dxgi::Common::DXGI_SAMPLE_DESC};
use windows::core::Interface;

#[test]
#[ignore = "D3D12 device, no game or cached shader input"]
fn compare_block_kernels() {
    const COUNT: usize = 384;
    const WORDS: usize = 64 * 8;
    const TRIALS: usize = 18;
    // Each block or single command has a private budget. Include exact fits, bad counts, empty jobs,
    // and writes which cross neither an allocation nor a budget boundary.
    let mut src = vec![0u32; COUNT * WORDS];
    let mut start = vec![0u32; COUNT * 16];
    let cases = [0u32, 1, 2, 10];
    for i in 0..COUNT {
        for j in 0..64 {
            let off = i * WORDS + j * 8;
            let n = (i / 4 + j) % 12;
            src[off] = [
                0,
                1,
                2,
                65,
                1600,
                14080,
                14081,
                65535,
                65536,
                u32::MAX,
                127,
                128,
            ][n];
            src[off + 1] = if n == 2 { 3 } else { 1 };
            src[off + 2] = 1;
            src[off + 3..off + 8].fill((i * 64 + j) as u32);
        }
        start[16 * i] = [0, 65535, 65536, 65536 - 8192, 4096, 16384, 65000, 32768][i / 48];
    }
    // SAFETY: all buffers and lists live through the fence, mappings are within the buffers.
    unsafe {
        let mut checker: Option<ID3D12Debug> = None;
        if D3D12GetDebugInterface(&mut checker).is_ok()
            && let Some(c) = checker
        {
            c.EnableDebugLayer();
        }
        let mut dev: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut dev).unwrap();
        let d = dev.unwrap();
        let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        d.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS,
            (&raw mut opts).cast(),
            size_of_val(&opts) as u32,
        )
        .unwrap();
        larp_core::outln!(
            "conservative raster tier {}",
            opts.ConservativeRasterizationTier.0
        );
        let text = SOURCE
            .replace("ONE_D_GROUPS", "14080u")
            .replace("MOST_GROUPS", "65536u")
            .replace("LIST_BUDGET", "65536u");
        let blocks = [
            make_from(&d, &block_source(text.clone()).unwrap()).unwrap(),
            make_from(&d, &format!("#define SINGLE_CHARGE 1\n{text}")).unwrap(),
        ];
        let singles = [
            make_from(&d, &text).unwrap(),
            make_from(&d, &single_source(&text)).unwrap(),
        ];
        let q: ID3D12CommandQueue = d
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let ticks = q.GetTimestampFrequency().unwrap() as f64;
        let mut stamps: Option<ID3D12QueryHeap> = None;
        d.CreateQueryHeap(
            &D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                Count: 2,
                NodeMask: 0,
            },
            &mut stamps,
        )
        .unwrap();
        let stamps = stamps.unwrap();
        let create = |len: usize, heap, state| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: len as u64 * 4,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: if heap == D3D12_HEAP_TYPE_DEFAULT {
                    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
                } else {
                    D3D12_RESOURCE_FLAG_NONE
                },
                ..Default::default()
            };
            let mut buf: Option<ID3D12Resource> = None;
            d.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: heap,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut buf,
            )
            .unwrap();
            buf.unwrap()
        };
        let upload = |data: &[u32]| {
            let b = create(
                data.len(),
                D3D12_HEAP_TYPE_UPLOAD,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let mut p = std::ptr::null_mut();
            b.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::copy_nonoverlapping(data.as_ptr(), p.cast(), data.len());
            b.Unmap(0, None);
            b
        };
        let read = |b: &ID3D12Resource, n: usize| {
            let mut p = std::ptr::null_mut();
            b.Map(0, None, Some(&mut p)).unwrap();
            let words = std::slice::from_raw_parts(p.cast::<u32>(), n).to_vec();
            b.Unmap(0, None);
            words
        };
        let input = upload(&src);
        let seed = upload(&start);
        let output = create(
            src.len(),
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_COMMON,
        );
        let budget = create(
            start.len(),
            D3D12_HEAP_TYPE_DEFAULT,
            D3D12_RESOURCE_STATE_COMMON,
        );
        let result = create(
            src.len(),
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let charges = create(
            start.len(),
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
        );
        let clock = create(4, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
        let alloc: ID3D12CommandAllocator = d
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let l: ID3D12GraphicsCommandList = d
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &alloc, None)
            .unwrap();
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
        for (single, kernels) in [(false, blocks), (true, singles)] {
            let mut times = [Vec::new(), Vec::new()];
            let mut reference = None;
            for t in 0..TRIALS {
                for k in [t % 2, 1 - t % 2] {
                    l.CopyResource(&budget, &seed);
                    l.CopyResource(&output, &input);
                    flush();
                    l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                    for i in 0..COUNT {
                        let kind = cases[i % 4];
                        let at = (i * WORDS * 4) as u64;
                        let how = BLOCK_REQUEST
                            | if kind == 2 && i / 48 % 2 == 0 {
                                ONE_DIM
                            } else {
                                0
                            };
                        let n = [2, 7, 32, 64][i / 48 % 4];
                        let pass = if single {
                            // Exercise split dispatches, one-dimensional caps, disabled records,
                            // and commands with a count buffer. Use a separate word for the count.
                            let mode = (i / 4 + i / 48) % 6;
                            let count = if mode == 0 || mode == 1 {
                                Some((&input, if mode == 0 { 0 } else { 4 }))
                            } else {
                                None
                            };
                            let flags = match (kind, mode) {
                                (2, 2) => IN_PARTS,
                                (2, 3) => IN_PARTS | ONE_DIM,
                                (2, 4) => ONE_DIM,
                                _ => 0,
                            };
                            let stride = if flags & IN_PARTS != 0 { 12 } else { 32 };
                            pass_at(
                                (&output, at),
                                (&input, at),
                                count,
                                (kind, stride, 1),
                                flags,
                                42,
                            )
                            .unwrap()
                        } else {
                            pass_at((&output, at), (&input, at), None, (kind, 32, n), how, 42)
                                .unwrap()
                        };
                        record_passes(
                            &kernels[k],
                            &l,
                            budget.GetGPUVirtualAddress() + 64 * i as u64,
                            &[pass],
                        );
                    }
                    l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                    l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
                    flush();
                    l.CopyResource(&result, &output);
                    l.CopyResource(&charges, &budget);
                    flush();
                    let ts = read(&clock, 4);
                    let delta = (u64::from(ts[2]) + (u64::from(ts[3]) << 32))
                        - (u64::from(ts[0]) + (u64::from(ts[1]) << 32));
                    if t >= 2 {
                        times[k].push(delta as f64 * 1000.0 / ticks)
                    }
                    let out = read(&result, src.len());
                    let mut bill = read(&charges, start.len());
                    if k == 1 {
                        assert!(bill.chunks_exact(16).all(|b| b[13] <= 1));
                    }
                    // For single records every word must agree, even the diagnostics.
                    for b in bill.chunks_exact_mut(16).filter(|_| !single) {
                        // Legacy counters counted unused neighbours as issued. Only charges,
                        // executed work counters and output arguments are required equal.
                        b[13] = 0;
                        b[14] = 0;
                    }
                    let expected = reference.get_or_insert_with(|| (out.clone(), bill.clone()));
                    assert_eq!(
                        out.iter().zip(&expected.0).position(|(a, b)| a != b),
                        None,
                        "different output"
                    );
                    assert_eq!(
                        bill.iter().zip(&expected.1).position(|(a, b)| a != b),
                        None,
                        "different budget"
                    );
                    assert_ne!(src, out);
                    assert_ne!(bill, start);
                }
            }
            let name = if single { "single" } else { "batch" };
            larp_core::outln!(
                "{} commands per sample, {} milliseconds {:?}",
                COUNT,
                name,
                times
            );
        }
        // One true request per list, no imported data. Test both clamp
        // implementations against the same expected shader arguments.
        let limit: u32 = 1 << 27;
        let trial_src = text.replace("BUDGET = 65536u;", "BUDGET = 134217728u;");
        assert_ne!(trial_src, text);
        let trials = [
            make_from(&d, &trial_src).unwrap(),
            make_from(&d, &single_source(&trial_src)).unwrap(),
        ];
        let tag = 0xcfd83392u32;
        let cases = [
            // x, flags, caller tag, initial spend, expected x, expected second part
            (14080, ONE_DIM, tag, 0, 14080, 0),
            (14088, ONE_DIM, tag, 0, 0, 0),
            (15440, ONE_DIM, tag, 0, 0, 0),
            (14081, ONE_DIM, tag ^ 1, 0, 0, 0),
            (14080, ONE_DIM, tag, limit - 1, 0, 0),
            (14080, ONE_DIM, tag, limit - 14080 * 64, 14080, 0),
            (u32::MAX, ONE_DIM, tag, 0, 0, 0),
            (14080, ONE_DIM | IN_PARTS, tag, 0, 14080, 0),
            (14088, ONE_DIM | IN_PARTS, tag, 0, 0, 0),
            (65535, ONE_DIM | IN_PARTS, tag, 0, 0, 0),
            (65536, ONE_DIM | IN_PARTS, tag, 0, 0, 0),
            (65535, IN_PARTS, tag, 0, 65535, 0),
            (65536, IN_PARTS, tag, 0, 65535, 1),
        ];
        let mut args = vec![0u32; src.len()];
        let mut spend = vec![0u32; start.len()];
        for (i, &(x, _, _, spent, _, _)) in cases.iter().enumerate() {
            args[i * 8..i * 8 + 6].copy_from_slice(&[x, 1, 1, 0xdeadbeef, 12, 13]);
            spend[i * 16] = spent;
        }
        let source_args = upload(&args);
        let initial = upload(&spend);
        for kernel in &trials {
            l.CopyResource(&budget, &initial);
            l.CopyResource(&output, &source_args);
            flush();
            for (i, &(_, flags, key, _, _, _)) in cases.iter().enumerate() {
                let at = i as u64 * 32;
                let pass = pass_at((&output, at), (&source_args, at), None, (2, 12, 1), flags, key).unwrap();
                record_passes(kernel, &l, budget.GetGPUVirtualAddress() + 64 * i as u64, &[pass]);
            }
            flush();
            l.CopyResource(&result, &output);
            l.CopyResource(&charges, &budget);
            flush();
            let out = read(&result, args.len());
            let bill = read(&charges, spend.len());
            for (i, &(x, flags, caller, before, expected, tail)) in cases.iter().enumerate() {
                assert_eq!(out[i * 8], expected, "dispatch case {i}");
                if flags & IN_PARTS != 0 {
                    assert_eq!(out[i * 8 + 3], tail, "tail case {i}");
                }
                let cut = x > 14080 && flags & ONE_DIM != 0;
                let gather = cut && caller == tag;
                assert_eq!(bill[i * 16 + 3], u32::from(gather), "gather case {i}");
                assert_eq!(bill[i * 16 + 4], if gather { x } else { 0 });
                assert_eq!(bill[i * 16 + 10], u32::from(cut));
                if before == limit - 1 { assert_eq!(bill[i * 16 + 15], 1); }
            }
        }
        larp_core::outln!("gather and split checks {} cases x 2 kernels", cases.len());
        // Measure command overhead only. Both paths must execute the same
        // nonempty group once per pair. No artwork or runtime input.
        let tiny = make_from(&d, r#"
            cbuffer Base : register(b0) { uint base; };
            RWStructuredBuffer<uint> total : register(u1);
            [numthreads(1,1,1)]
            void main() {
                uint old;
                InterlockedAdd(total[base == 0 ? 0 : 1], 1u, old);
            }
        "#).unwrap();
        let arg = D3D12_INDIRECT_ARGUMENT_DESC {
            Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default()
        };
        let desc = D3D12_COMMAND_SIGNATURE_DESC {
            ByteStride: PART_BYTES as u32, NumArgumentDescs: 1, pArgumentDescs: &arg, NodeMask: 0
        };
        let mut command: Option<ID3D12CommandSignature> = None;
        d.CreateCommandSignature(&desc, None::<&ID3D12RootSignature>, &mut command).unwrap();
        let command = command.unwrap();
        let indirect = upload(&[1, 1, 1, 0, 1, 1]);
        let zero = upload(&vec![0u32; start.len()]);
        let mut times = [Vec::new(), Vec::new()];
        for t in 0..TRIALS {
            for k in [t % 2, 1 - t % 2] {
                let commands = if k == 0 { SPLIT } else { split_commands(Some(14_080), 0) };
                l.CopyResource(&budget, &zero);
                flush();
                l.SetComputeRootSignature(&tiny.root);
                l.SetPipelineState(&tiny.pso);
                l.SetComputeRootUnorderedAccessView(4, budget.GetGPUVirtualAddress());
                // Both variants bind a known zero base before the timed work.
                l.SetComputeRoot32BitConstant(0, 0, 0);
                l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                for _ in 0..COUNT {
                    for part in 0..commands {
                        if k == 0 { l.SetComputeRoot32BitConstant(0, part * PART, 0); }
                        l.ExecuteIndirect(&command, 1, &indirect, u64::from(part) * PART_BYTES, None, 0);
                    }
                    if commands > 1 { l.SetComputeRoot32BitConstant(0, 0, 0); }
                }
                l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
                flush();
                l.CopyResource(&charges, &budget);
                flush();
                assert_eq!(read(&charges, 2), [COUNT as u32, 0]);
                let ts = read(&clock, 4);
                let delta = (u64::from(ts[2]) + (u64::from(ts[3]) << 32))
                    - (u64::from(ts[0]) + (u64::from(ts[1]) << 32));
                if t >= 2 { times[k].push(delta as f64 * 1000.0 / ticks); }
            }
        }
        larp_core::outln!("{COUNT} commands per sample, tails milliseconds {times:?}");

        // Compare full and incremental root writes on a real command list.
        // Each row has its own UAV slice, so all six words can vary independently.
        let echo = make_from(&d, r#"
            cbuffer Values : register(b0) { uint4 first; uint2 last; };
            RWStructuredBuffer<uint> outv : register(u1);
            [numthreads(1,1,1)]
            void main() {
                outv[0] = first.x; outv[1] = first.y; outv[2] = first.z;
                outv[3] = first.w; outv[4] = last.x; outv[5] = last.y;
            }
        "#).unwrap();
        let mut row = [0u32; 6];
        let mut expected = vec![0u32; start.len()];
        for i in 0..COUNT {
            for (j, word) in row.iter_mut().enumerate() {
                if i & (1 << j) != 0 { *word = (i * 7 + j + 1) as u32; }
            }
            expected[i * 16..i * 16 + 6].copy_from_slice(&row);
        }
        let mut times = [Vec::new(), Vec::new()];
        let mut sent = [0usize; 2];
        for t in 0..TRIALS {
            for k in [t % 2, 1 - t % 2] {
                l.CopyResource(&budget, &zero);
                flush();
                l.SetComputeRootSignature(&echo.root);
                l.SetPipelineState(&echo.pso);
                l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
                let mut prior: &[u32] = &[];
                sent[k] = 0;
                for i in 0..COUNT {
                    let words = &expected[i * 16..i * 16 + 6];
                    let span = if k == 0 && prior != words { 0..6 } else { crate::draw::root_span(prior, words) };
                    if !span.is_empty() {
                        sent[k] += span.len();
                        let offset = span.start as u32;
                        l.SetComputeRoot32BitConstants(0, span.len() as u32, words[span].as_ptr().cast(), offset);
                    }
                    prior = words;
                    l.SetComputeRootUnorderedAccessView(4, budget.GetGPUVirtualAddress() + 64 * i as u64);
                    l.ExecuteIndirect(&command, 1, &indirect, 0, None, 0);
                }
                l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
                l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
                flush();
                l.CopyResource(&charges, &budget);
                flush();
                assert_eq!(read(&charges, start.len()), expected);
                let ts = read(&clock, 4);
                let delta = (u64::from(ts[2]) + (u64::from(ts[3]) << 32))
                    - (u64::from(ts[0]) + (u64::from(ts[1]) << 32));
                if t >= 2 { times[k].push(delta as f64 * 1000.0 / ticks); }
            }
        }
        assert!(sent[1] < sent[0]);
        larp_core::outln!("root words {sent:?}, identical output for {COUNT} rows");
        larp_core::outln!("{COUNT} commands per sample, roots milliseconds {times:?}");

        // Synthetic subpixel cable. Count unique covered rows per column
        // with an unordered-access mask. No game assets or pipeline cache.
        if opts.ConservativeRasterizationTier.0 >= 2 {
            use windows::Win32::Foundation::RECT;
            use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP;
            let src = r#"
                float4 vs(uint v : SV_VertexID) : SV_Position {
                    float x = (v >> 1) * 256.0;
                    float y = 5.2 + x * 0.061 + (v & 1) * 0.27;
                    return float4(x/128.0-1.0,1.0-y/16.0,0.5,1.0);
                }
                RWStructuredBuffer<uint> mask : register(u0);
                void ps(float4 p : SV_Position) {
                    InterlockedOr(mask[(uint)p.x], 1u << (uint)p.y);
                }
            "#;
            let compile = |entry, model| {
                let mut b: Option<ID3DBlob> = None;
                D3DCompile(
                    src.as_ptr().cast(),
                    src.len(),
                    s!("coverage"),
                    None,
                    None,
                    entry,
                    model,
                    0,
                    0,
                    &mut b,
                    None,
                )
                .unwrap();
                b.unwrap()
            };
            let vs = compile(s!("vs"), s!("vs_5_1"));
            let ps = compile(s!("ps"), s!("ps_5_1"));
            let root = crate::host::root_signature_from_params(
                &d,
                &[crate::host::root_param_descriptor(
                    D3D12_ROOT_PARAMETER_TYPE_UAV,
                    0,
                )],
            )
            .unwrap();
            let code = |b: &ID3DBlob| D3D12_SHADER_BYTECODE {
                pShaderBytecode: b.GetBufferPointer(),
                BytecodeLength: b.GetBufferSize(),
            };
            let blank = upload(&[0; 256]);
            let pixels = create(256, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
            let back = create(
                256,
                D3D12_HEAP_TYPE_READBACK,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            for mode in [
                D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
                D3D12_CONSERVATIVE_RASTERIZATION_MODE_ON,
            ] {
                let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    VS: code(&vs),
                    PS: code(&ps),
                    SampleMask: u32::MAX,
                    RasterizerState: D3D12_RASTERIZER_DESC {
                        FillMode: D3D12_FILL_MODE_SOLID,
                        CullMode: D3D12_CULL_MODE_NONE,
                        DepthClipEnable: true.into(),
                        ConservativeRaster: mode,
                        ..Default::default()
                    },
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                    ..Default::default()
                };
                let pipeline: ID3D12PipelineState = d.CreateGraphicsPipelineState(&desc).unwrap();
                l.CopyResource(&pixels, &blank);
                flush();
                l.SetGraphicsRootSignature(&root);
                l.SetGraphicsRootUnorderedAccessView(0, pixels.GetGPUVirtualAddress());
                l.SetPipelineState(&pipeline);
                l.RSSetViewports(&[D3D12_VIEWPORT {
                    Width: 256.,
                    Height: 32.,
                    MaxDepth: 1.,
                    ..Default::default()
                }]);
                l.RSSetScissorRects(&[RECT {
                    left: 0,
                    right: 256,
                    top: 0,
                    bottom: 32,
                }]);
                l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                l.DrawInstanced(4, 1, 0, 0);
                flush();
                l.CopyResource(&back, &pixels);
                flush();
                let bits = read(&back, 256);
                let hits = bits.iter().filter(|x| **x != 0).count();
                let samples = bits.iter().map(|b| b.count_ones()).sum::<u32>();
                larp_core::outln!(
                    "cable mode {} covered {hits} of 256 columns, {samples} samples",
                    mode.0
                );
                if mode.0 == 0 {
                    assert!((40..110).contains(&hits));
                } else {
                    assert_eq!(hits, 256);
                    assert!(samples < 512);
                }
            }
        }
        l.Close().unwrap();
        if let Ok(info) = d.cast::<ID3D12InfoQueue>() {
            let n = info.GetNumStoredMessages();
            larp_core::outln!("validation messages {n}");
            assert_eq!(n, 0);
        }
    }
}

/// Records clamped ahead of a list part hold what the part before it, in the same submission and with
/// no wait of the title's between, wrote into them (`crate::list` `maybe_cut`): 64 indirect dispatches
/// count their groups. Also says what 64 clamps cost with a barrier behind each, and ahead together.
#[test]
#[ignore = "D3D12 device, no game or cached shader input"]
fn records_ahead_of_a_part_are_as_the_part_before_left_them() {
    const N: usize = 64;
    const BIG: u64 = 64 << 20;
    // SAFETY: plain use of a device; every object lives to the end of the last wait.
    unsafe {
        let d = &host().expect("a card").device;
        let q: ID3D12CommandQueue = d
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })
            .unwrap();
        let buffer = |bytes: u64, kind, state| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: bytes,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: if kind == D3D12_HEAP_TYPE_DEFAULT { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
                ..Default::default()
            };
            let mut made: Option<ID3D12Resource> = None;
            d.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &desc,
                state,
                None,
                &mut made,
            )
            .unwrap();
            made.unwrap()
        };
        let upload = |words: &[u32]| {
            let b = buffer(words.len() as u64 * 4, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
            let mut p = std::ptr::null_mut();
            b.Map(0, None, Some(&mut p)).unwrap();
            std::ptr::copy_nonoverlapping(words.as_ptr(), p.cast(), words.len());
            b.Unmap(0, None);
            b
        };
        let common = |bytes| buffer(bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON);
        let asked = |round: u32, i: usize| (i as u32 * 7 + round * 13) % 97 + 1;
        let words = |round: u32| (0..N).flat_map(|i| [asked(round, i), 1, 1]).collect::<Vec<u32>>();
        let (records, scratch, counts, budget) = (common(N as u64 * 12), common(N as u64 * 12), common(4096), common(4096));
        let (from, to) = (common(BIG), common(BIG));
        let (back, clock) = (
            buffer(4096, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST),
            buffer(16, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST),
        );
        let zeros = upload(&[0; 1024]);
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 1 },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 2, pParameters: params.as_ptr(), ..Default::default() };
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
        let bytes = |b: &ID3DBlob| std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec();
        let root: ID3D12RootSignature = d.CreateRootSignature(0, &bytes(&blob.unwrap())).unwrap();
        let text = "cbuffer c : register(b0) { uint slot; } RWByteAddressBuffer n : register(u0);\n\
                    [numthreads(1, 1, 1)] void main() { uint o; n.InterlockedAdd(4 * slot, 1, o); }";
        let mut code: Option<ID3DBlob> = None;
        D3DCompile(text.as_ptr().cast(), text.len(), None, None, None, s!("main"), s!("cs_5_0"), 0, 0, &mut code, None).unwrap();
        let code = bytes(&code.unwrap());
        let count: ID3D12PipelineState = d
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })
            .unwrap();
        let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
        let mut signature: Option<ID3D12CommandSignature> = None;
        d.CreateCommandSignature(
            &D3D12_COMMAND_SIGNATURE_DESC { ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 },
            None,
            &mut signature,
        )
        .unwrap();
        let signature = signature.unwrap();
        let mut stamps: Option<ID3D12QueryHeap> = None;
        d.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut stamps).unwrap();
        let stamps = stamps.unwrap();
        let ticks = q.GetTimestampFrequency().unwrap() as f64;
        let fence: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let list = || {
            let a: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let l: ID3D12GraphicsCommandList = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None).unwrap();
            (a, l)
        };
        let clamp = batch_clamp().expect("the clamp");
        let mut least = [f64::MAX; 2];
        for round in 1..=24u32 {
            let ahead = round % 2 == 0;
            let new = upload(&words(round));
            let lists: Vec<_> = (0..4).map(|_| list()).collect();
            let [(_, reset), (_, before), (_, between), (_, part)] = &lists[..] else { unreachable!() };
            reset.CopyBufferRegion(&counts, 0, &zeros, 0, 4096);
            reset.CopyBufferRegion(&budget, 0, &zeros, 0, 4096);
            // The part before: a long copy, and only then this round's records over the last one's.
            before.CopyBufferRegion(&to, 0, &from, 0, BIG);
            before.CopyBufferRegion(&records, 0, &new, 0, N as u64 * 12);
            let pass = |i: usize, n: u32| {
                let at = i as u64 * 12;
                pass_at((&scratch, at), (&records, at), None, (2, 12, n), BLOCK_REQUEST, 0).unwrap()
            };
            between.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            if ahead {
                let words = budget.GetGPUVirtualAddress();
                if round % 4 == 0 {
                    // (As two lists' records in one row, each with its budget.)
                    let half = N as u32 / 2;
                    record_rows(between, &[(words, vec![pass(0, half)]), (words + 64, vec![pass(N / 2, half)])]).unwrap();
                } else {
                    record_ahead(between, &[pass(0, N as u32)], words, &Default::default()).unwrap();
                }
            } else {
                crate::barriers::sync_on(part).unwrap();
            }
            for i in 0..N {
                if !ahead {
                    record_passes(clamp, part, budget.GetGPUVirtualAddress(), &[pass(i, 1)]);
                    crate::barriers::clamped_on(part).unwrap();
                }
                part.SetComputeRootSignature(&root);
                part.SetPipelineState(&count);
                part.SetComputeRoot32BitConstant(0, i as u32, 0);
                part.SetComputeRootUnorderedAccessView(1, counts.GetGPUVirtualAddress());
                part.ExecuteIndirect(&signature, 1, &scratch, i as u64 * 12, None, 0);
            }
            part.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            part.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
            crate::barriers::sync_on(part).unwrap();
            part.CopyBufferRegion(&back, 0, &counts, 0, 4096);
            // (The last rounds, in the wrong order on purpose: the clamps ahead of the part before.)
            let early = round > 20 && ahead;
            let order = if early { [reset, between, before, part] } else { [reset, before, between, part] };
            let sent = order.map(|l| {
                l.Close().unwrap();
                Some(l.cast::<ID3D12CommandList>().unwrap())
            });
            q.ExecuteCommandLists(&sent);
            q.Signal(&fence, u64::from(round)).unwrap();
            let began = std::time::Instant::now();
            while fence.GetCompletedValue() < u64::from(round) {
                assert!(began.elapsed().as_secs() < 10, "the card did not finish");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            d.GetDeviceRemovedReason().unwrap();
            let read = |b: &ID3D12Resource, n: usize| {
                let mut p = std::ptr::null_mut();
                b.Map(0, None, Some(&mut p)).unwrap();
                let words = std::slice::from_raw_parts(p.cast::<u32>(), n).to_vec();
                b.Unmap(0, None);
                words
            };
            let ran = read(&back, N);
            let wanted = |round| (0..N).map(|i| asked(round, i)).collect::<Vec<_>>();
            assert_eq!(ran, wanted(if early { round - 1 } else { round }), "round {round}, ahead {ahead}, early {early}");
            let t = read(&clock, 4);
            let taken = (u64::from(t[2]) | u64::from(t[3]) << 32).wrapping_sub(u64::from(t[0]) | u64::from(t[1]) << 32);
            if !early {
                let k = usize::from(ahead);
                least[k] = least[k].min(taken as f64 * 1000.0 / ticks);
            }
        }
        larp_core::outln!("64 indirect dispatches: {:.3} ms with a clamp and a barrier each, {:.3} ms clamped ahead together", least[0], least[1]);
    }
}
