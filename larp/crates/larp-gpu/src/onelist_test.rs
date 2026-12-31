//! Tests of `onelist.rs`: what is played is what was recorded, and each tape starts from the state a list starts with.

use super::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// A number that stands for an object: a tape only hands it on.
fn object(n: usize) -> *mut c_void {
    (n * 0x10) as *mut c_void
}

fn tape_for_test() -> ID3D12GraphicsCommandList7 {
    let list = made(None, DIRECT);
    assert!(begin(&list.cast().unwrap()).unwrap());
    list
}

fn words(list: &ID3D12GraphicsCommandList7) -> Vec<u64> {
    tape(list).unwrap().me().words.0.clone()
}

/// geneva (28 Dec 2026): a dispatch and the layer's copy behind it left out of a recording, with all else in its place.
#[test]
fn what_is_left_out_of_a_recording_leaves_the_rest_as_it_was() {
    let head = |op: u8, a: u64| u64::from(op) | a << 32;
    let list = tape_for_test();
    let base: ID3D12GraphicsCommandList = list.cast().unwrap();
    unsafe {
        list.Dispatch(5, 6, 7);
        list.Dispatch(240, 135, 1);
    }
    let program = place(&base).unwrap();
    assert_eq!(program, words(&list).len());
    // As the layer records it, with the number of a note, a stamp and a wait of the title's about it.
    let mut all = words(&list);
    all.extend([head(op::NOTE, 9), head(op::END_QUERY, 2), 0x20, 4]);
    let from = all.len() - 3;
    all.extend([head(op::LEGACY, 1), 1, 2, 3, 4, head(op::COPY_RESOURCE, 0), 5, 6, head(op::LEGACY, 1), 1, 2, 4, 3]);
    let to = all.len();
    all.extend([head(op::COPY_RESOURCE, 0), 7, 8]);
    let mut left = all.clone();
    assert!(emptied(&mut left, program, Some((from, to))));
    // The first dispatch as it was, the second of no groups.
    assert_eq!(left[..2], all[..2]);
    assert_eq!(left[2..4], [head(op::DISPATCH, 0), all[3]]);
    // The note and the stamp, then nothing where the copy and its waits were, then the copy that is another's.
    assert_eq!(left[4..from + 3], all[4..from + 3]);
    assert!(left[from + 3..to].iter().all(|&w| w == u64::from(op::NOTE)));
    assert_eq!(left[to..], all[to..]);
    // Without its copy; and where no dispatch ends nothing is changed.
    assert!(emptied(&mut all.clone(), program, None));
    let mut same = all.clone();
    assert!(!emptied(&mut same, program + 1, Some((from, to))) && !emptied(&mut same, 1, None) && same == all);
}

fn play_into(from: &[&ID3D12GraphicsCommandList7]) -> (Vec<u64>, Left) {
    let to = tape_for_test();
    let on = Calls::of(&to);
    let mut left = Left::default();
    for tape in from {
        unsafe {
            left.put_back(&on);
            play(&words(tape), &on, &mut left, &mut None);
        }
    }
    (words(&to), left)
}

/// Every call a tape keeps, each argument another number.
fn every_call(list: &ID3D12GraphicsCommandList7) {
    let on = Calls::of(list);
    let t = on.this;
    let rects = [RECT { left: 1, top: 2, right: 3, bottom: 4 }, RECT { left: 5, top: 6, right: 7, bottom: 8 }];
    let view = |n: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: 0x9000 + n };
    unsafe {
        (on.l0.SetDescriptorHeaps)(t, 2, [object(1), object(2)].as_ptr());
        (on.l0.SetGraphicsRootSignature)(t, object(3));
        (on.l0.SetComputeRootSignature)(t, object(4));
        (on.l0.SetPipelineState)(t, object(5));
        (on.l0.IASetPrimitiveTopology)(t, D3D_PRIMITIVE_TOPOLOGY(5));
        (on.l0.RSSetViewports)(t, 1, &D3D12_VIEWPORT { TopLeftX: 1.0, TopLeftY: 2.0, Width: 3.0, Height: 4.0, MinDepth: 0.25, MaxDepth: 0.75 });
        (on.l0.RSSetScissorRects)(t, 2, rects.as_ptr());
        (on.l0.OMSetBlendFactor)(t, [0.1f32, 0.2, 0.3, 0.4].as_ptr());
        (on.l0.OMSetStencilRef)(t, 77);
        (on.l0.OMSetRenderTargets)(t, 3, [view(1), view(2), view(3)].as_ptr(), false.into(), &view(4));
        (on.l0.OMSetRenderTargets)(t, 0, std::ptr::null(), false.into(), &view(5));
        (on.l0.IASetIndexBuffer)(t, &D3D12_INDEX_BUFFER_VIEW { BufferLocation: 0x1_2345_6789, SizeInBytes: 99, Format: DXGI_FORMAT(42) });
        let vertices = [3u32, 4, 5].map(|n| D3D12_VERTEX_BUFFER_VIEW { BufferLocation: u64::from(n) << 40, SizeInBytes: n, StrideInBytes: n + 9 });
        (on.l0.IASetVertexBuffers)(t, 2, 3, vertices.as_ptr());
        for graphics in [false, true] {
            let table = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: 0xABCD_EF01_2345 };
            let few = [1u32, 2, 3, 4, 5];
            let l = on.l0;
            if graphics {
                (l.SetGraphicsRootDescriptorTable)(t, 1, table);
                (l.SetGraphicsRoot32BitConstant)(t, 2, 3, 4);
                (l.SetGraphicsRoot32BitConstants)(t, 3, 5, few.as_ptr().cast(), 6);
                (l.SetGraphicsRootConstantBufferView)(t, 4, 0x1000_0000_0001);
                (l.SetGraphicsRootShaderResourceView)(t, 5, 0x1000_0000_0002);
                (l.SetGraphicsRootUnorderedAccessView)(t, 6, 0x1000_0000_0003);
            } else {
                (l.SetComputeRootDescriptorTable)(t, 1, table);
                (l.SetComputeRoot32BitConstant)(t, 2, 3, 4);
                (l.SetComputeRoot32BitConstants)(t, 3, 5, few.as_ptr().cast(), 6);
                (l.SetComputeRootConstantBufferView)(t, 4, 0x1000_0000_0001);
                (l.SetComputeRootShaderResourceView)(t, 5, 0x1000_0000_0002);
                (l.SetComputeRootUnorderedAccessView)(t, 6, 0x1000_0000_0003);
            }
        }
        (on.l1.OMSetDepthBounds)(t, 0.125, 0.875);
        (on.l5.RSSetShadingRate)(t, D3D12_SHADING_RATE(5), [D3D12_SHADING_RATE_COMBINER(1), D3D12_SHADING_RATE_COMBINER(2)].as_ptr());
        (on.l0.DrawInstanced)(t, 11, 12, 13, 14);
        (on.l0.DrawIndexedInstanced)(t, 21, 22, 23, -24, 25);
        (on.l0.Dispatch)(t, 31, 32, 33);
        (on.l6.DispatchMesh)(t, 41, 42, 43);
        (on.l0.ExecuteIndirect)(t, object(7), 51, object(8), 1 << 33, object(9), 1 << 34);
        (on.l0.CopyBufferRegion)(t, object(10), 1 << 35, object(11), 1 << 36, 1 << 37);
        let place = |n: usize, sub: u32| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute::<*mut c_void, std::mem::ManuallyDrop<Option<ID3D12Resource>>>(object(n)),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub },
        };
        // (Written over from nought, so that the places no field takes are the same on every copy.)
        let whole = |n, sub| {
            let mut at: D3D12_TEXTURE_COPY_LOCATION = std::mem::zeroed();
            let from = place(n, sub);
            (at.pResource, at.Type, at.Anonymous.SubresourceIndex) = (from.pResource, from.Type, sub);
            at
        };
        let (to, from) = (whole(12, 1), whole(13, 2));
        (on.l0.CopyTextureRegion)(t, &to, 61, 62, 63, &from, std::ptr::null());
        (on.l0.CopyTextureRegion)(t, &to, 64, 65, 66, &from, &D3D12_BOX { left: 1, top: 2, front: 3, right: 4, bottom: 5, back: 6 });
        (on.l0.CopyResource)(t, object(14), object(15));
        (on.l0.ResolveSubresource)(t, object(16), 71, object(17), 72, DXGI_FORMAT(73));
        (on.l1.ResolveSubresourceRegion)(t, object(18), 81, 82, 83, object(19), 84, &rects[0], DXGI_FORMAT(85), D3D12_RESOLVE_MODE(3));
        (on.l0.ClearDepthStencilView)(t, view(6), D3D12_CLEAR_FLAGS(3), 0.5, 200, 2, rects.as_ptr());
        (on.l0.ClearRenderTargetView)(t, view(7), [0.5f32, 0.6, 0.7, 0.8].as_ptr(), 0, std::ptr::null());
        (on.l0.BeginQuery)(t, object(20), D3D12_QUERY_TYPE(1), 91);
        (on.l0.EndQuery)(t, object(20), D3D12_QUERY_TYPE(2), 92);
        (on.l0.ResolveQueryData)(t, object(20), D3D12_QUERY_TYPE(1), 93, 94, object(21), 1 << 38);
        (on.l0.SetMarker)(t, 1, b"thirteen bytes".as_ptr().cast(), 13);
        (on.l0.BeginEvent)(t, 2, b"name".as_ptr().cast(), 4);
        (on.l0.EndEvent)(t);
        let values = [1u64, 2, 3].map(|n| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: n << 32, Value: n as u32 });
        let mut plain = [D3D12_WRITEBUFFERIMMEDIATE_PARAMETER::default(); 3];
        std::ptr::write_bytes(plain.as_mut_ptr(), 0, 3);
        for (p, v) in plain.iter_mut().zip(values) {
            (p.Dest, p.Value) = (v.Dest, v.Value);
        }
        (on.l2.WriteBufferImmediate)(t, 3, plain.as_ptr(), std::ptr::null());
        (on.l2.WriteBufferImmediate)(t, 3, plain.as_ptr(), [1, 2, 0].map(D3D12_WRITEBUFFERIMMEDIATE_MODE).as_ptr());
        let mut legacy: [D3D12_RESOURCE_BARRIER; 2] = std::mem::zeroed();
        legacy[0].Type = D3D12_RESOURCE_BARRIER_TYPE_UAV;
        legacy[1].Type = D3D12_RESOURCE_BARRIER_TYPE_ALIASING;
        (on.l0.ResourceBarrier)(t, 2, legacy.as_ptr());
        let globals = [1, 2].map(|n| D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC(n),
            SyncAfter: D3D12_BARRIER_SYNC(n + 1),
            AccessBefore: D3D12_BARRIER_ACCESS(n + 2),
            AccessAfter: D3D12_BARRIER_ACCESS(n + 3),
        });
        let mut textures: [D3D12_TEXTURE_BARRIER; 3] = std::mem::zeroed();
        for (n, b) in textures.iter_mut().enumerate() {
            (b.SyncBefore, b.LayoutAfter, b.Subresources.NumPlanes) = (D3D12_BARRIER_SYNC(n as i32 + 50), D3D12_BARRIER_LAYOUT(n as i32 + 60), n as u32);
        }
        let mut buffer: D3D12_BUFFER_BARRIER = std::mem::zeroed();
        (buffer.Offset, buffer.Size) = (1 << 39, u64::MAX);
        let group = |kind, n, at: *const c_void| D3D12_BARRIER_GROUP { Type: kind, NumBarriers: n, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: at.cast() } };
        let groups = [
            group(D3D12_BARRIER_TYPE_GLOBAL, 2, globals.as_ptr().cast()),
            group(D3D12_BARRIER_TYPE_TEXTURE, 3, textures.as_ptr().cast()),
            group(D3D12_BARRIER_TYPE_BUFFER, 1, (&raw const buffer).cast()),
        ];
        (on.l7.Barrier)(t, 3, groups.as_ptr());
        // (More groups than fit the small array.)
        (on.l7.Barrier)(t, 6, [groups, groups].concat().as_ptr());
    }
}

#[test]
fn what_is_played_is_what_was_recorded() {
    let from = tape_for_test();
    every_call(&from);
    let (recorded, (played, left)) = (words(&from), play_into(&[&from]));
    let calls = {
        let mut at = 0;
        let mut seen = std::collections::BTreeSet::new();
        // (Every number of a call is met: a call of the list above left out would say nothing.)
        while at < recorded.len() {
            seen.insert(recorded[at] as u8);
            // The next call's place is found by playing this one alone.
            at = recorded.len().min((at + 1..=recorded.len()).find(|&end| whole(&recorded[at..end])).unwrap());
        }
        seen
    };
    // (What reads a tape without playing it takes every call for as long as it is.)
    let lengths = |words: &[u64]| {
        let mut at = 0;
        while at < words.len() {
            at += aside::length(words, at);
        }
        at
    };
    assert_eq!(lengths(&recorded), recorded.len());
    // (39 was a call no tape keeps any more.)
    assert_eq!(calls.into_iter().collect::<Vec<_>>(), (op::DRAW..=op::BARRIER).filter(|&n| n != 39).collect::<Vec<_>>());
    assert_eq!(recorded, played);
    let all = Left {
        targets: true,
        blend: true,
        stencil: true,
        bounds: true,
        rate: true,
        viewports: true,
        scissors: true,
        index_buffer: true,
        vertex_buffers: 5,
    };
    assert_eq!(left, all);
    assert!(tape(&from).unwrap().me().units > 0);
}

/// Whether `words` is one call and nothing more or less.
fn whole(words: &[u64]) -> bool {
    let to = tape_for_test();
    let on = Calls::of(&to);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let played = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { play_one(words, &on) }));
    std::panic::set_hook(hook);
    played.is_ok_and(|n| n == words.len())
}

/// Plays the first call in `words`: the words it took.
unsafe fn play_one(words: &[u64], on: &Calls) -> usize {
    // (Played whole, the words of the tape it went into are the words of the call.)
    unsafe { play(words, on, &mut Left::default(), &mut None) };
    words.len()
}

#[test]
fn each_tape_starts_as_a_list_does() {
    let (first, second) = (tape_for_test(), tape_for_test());
    every_call(&first);
    unsafe { second.Dispatch(1, 2, 3) };
    let (played, left) = play_into(&[&first, &second]);
    assert_eq!(left, Left::default());
    // Between the two: each state back to what Direct3D starts a list with.
    let back = tape_for_test();
    unsafe {
        back.OMSetRenderTargets(0, None, false, None);
        back.OMSetBlendFactor(Some(&NO_FACTOR));
        back.OMSetStencilRef(0);
        back.OMSetDepthBounds(0.0, 1.0);
        back.RSSetShadingRate(D3D12_SHADING_RATE_1X1, Some(NO_COMBINERS.as_ptr()));
        back.RSSetViewports(&[D3D12_VIEWPORT::default()]);
        back.RSSetScissorRects(&[RECT::default()]);
        back.IASetIndexBuffer(Some(&NO_INDICES));
        back.IASetVertexBuffers(0, Some(&NO_VERTICES[..5]));
    }
    assert_eq!(played, [words(&first), words(&back), words(&second)].concat());
    // Nothing is put back where nothing was set, nor what a tape put back itself.
    let set_back = tape_for_test();
    unsafe {
        set_back.OMSetStencilRef(3);
        set_back.OMSetStencilRef(0);
        set_back.OMSetDepthBounds(0.5, 0.6);
        set_back.OMSetDepthBounds(0.0, 1.0);
    }
    assert_eq!(play_into(&[&second, &set_back, &second]).0, [words(&second), words(&set_back), words(&second)].concat());
}

#[test]
fn what_a_work_touches_is_told_and_not_played() {
    let told = tape_for_test();
    let plain = tape_for_test();
    for (list, tells) in [(&told, true), (&plain, false)] {
        let base: ID3D12GraphicsCommandList = list.cast().unwrap();
        let on = Calls::of(list);
        for n in 0..3u32 {
            if tells {
                touch(&base, false, 5, &vec![[1, 2, 3, u64::from(n)]; n as usize]);
                stated(&base, &[[4, 5, 6, 7]]);
            }
            // SAFETY: a tape of the test's.
            unsafe { (on.l0.Dispatch)(on.this, n + 1, 2, 3) };
        }
    }
    // (Three heads, three words of what is left out, and 0 + 1 + 2 touches of four words; and three stops of one entry.)
    assert_eq!(words(&told).len(), words(&plain).len() + 3 + 3 + 3 * 4 + 3 * (2 + 4));
    assert_eq!(words(&told)[..2], [u64::from(op::TOUCH), 5]);
    assert_eq!(words(&told)[2..8], [u64::from(op::TOUCH) | FLAG | 1 << 32, 0, 4, 5, 6, 7]);
    assert_eq!(play_into(&[&told]).0, words(&plain));
}

#[test]
fn a_tape_is_used_again() {
    let list = tape_for_test();
    let base: ID3D12GraphicsCommandList = list.cast().unwrap();
    assert!(is(&base));
    unsafe {
        base.Dispatch(1, 1, 1);
        base.Close().unwrap();
        // (Closed twice is an error, as with a list of Direct3D's.)
        assert!(base.Close().is_err());
    }
    assert_eq!(words(&list).len(), 2);
    assert!(begin(&base).unwrap());
    assert_eq!((words(&list).len(), tape(&list).unwrap().me().units), (0, 0));
    let_go(&base);
    assert!(!tape(&list).unwrap().me().open);
}

/// geneva (30 Dec 2026): lists recorded for the compute queue: that queue runs them in one list of its kind, or as lists of
/// their own from where one of them is no recording any more, and the drawing queue runs them in one of its: the same numbers.
#[test]
#[ignore = "needs the card"]
fn either_queue_runs_what_was_recorded_for_the_compute_queue() {
    const PLACES: usize = 8;
    const EACH: usize = 4096;
    const BYTES: u64 = (PLACES * EACH * 4) as u64;
    let host = crate::host::host().expect("graphics device");
    let d = &host.device;
    let buffer = |size: u64, heap, flags, state| -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut made = None;
        let of = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        unsafe { d.CreateCommittedResource(&of, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    };
    let start = buffer(BYTES, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ);
    let places = buffer(BYTES, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON);
    let back = buffer(BYTES + 64, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
    let mapped = |of: &ID3D12Resource| {
        let mut at = std::ptr::null_mut();
        unsafe { of.Map(0, None, Some(&mut at)) }.unwrap();
        at.cast::<u32>()
    };
    let (first, end) = (mapped(&start), mapped(&back));
    let (root, pipeline, times, queues, fence) = unsafe {
        let parameters = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 4 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: 0, RegisterSpace: 0 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: 2, pParameters: parameters.as_ptr(), ..Default::default() };
        let mut blob = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1_0, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        let root: ID3D12RootSignature = d.CreateRootSignature(0, bytes).unwrap();
        let code = include_bytes!("onelist/aside.compute.dxil");
        let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        };
        let pipeline: ID3D12PipelineState = d.CreateComputePipelineState(&desc).unwrap();
        let mut times: Option<ID3D12QueryHeap> = None;
        d.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut times).unwrap();
        let queues = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE]
            .map(|kind| d.CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap());
        (root, pipeline, times.unwrap(), queues, d.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).unwrap())
    };
    let turn = |from, to| D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(&places) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    let every = || D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
    let lists: Vec<ID3D12GraphicsCommandList> = (0..4).map(|_| new(d, COMPUTE).unwrap()).collect();
    assert!(lists.iter().all(|l| unsafe { l.GetType() } == D3D12_COMMAND_LIST_TYPE_COMPUTE));
    let (mut value, mut took) = (0, [f64::MAX; 2]);
    // By which queue, and whether the third is a list of Direct3D's from its middle on.
    for (round, (by, apart)) in [(1, false), (0, false), (1, true), (0, false), (1, false), (0, false)].into_iter().enumerate() {
        let mut held: Vec<u32> = (0..(PLACES * EACH) as u32).map(|i| i.wrapping_mul(2_654_435_761) ^ round as u32).collect();
        unsafe { std::ptr::copy_nonoverlapping(held.as_ptr(), first, held.len()) };
        for list in &lists {
            assert!(begin(list).unwrap() && movable(list));
        }
        let sent = unsafe {
            let [a, b, c, e] = &lists[..] else { unreachable!() };
            a.EndQuery(&times, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            a.CopyBufferRegion(&places, 0, &start, 0, BYTES);
            a.ResourceBarrier(&[turn(D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            for (list, links) in [(b, 0..24u32), (c, 24..48)] {
                if apart && links.start > 0 {
                    assert_ne!(real(list), list.as_raw());
                }
                list.SetComputeRootSignature(&root);
                list.SetPipelineState(&pipeline);
                list.SetComputeRootUnorderedAccessView(1, places.GetGPUVirtualAddress());
                for i in links {
                    let (from, to, turns) = (i as usize * 3 % PLACES, (i as usize * 5 + 1) % PLACES, 30 + i);
                    let salt = 0x9E37_79B9 ^ i << 8 | round as u32;
                    let words = [(from * EACH * 4) as u32, (to * EACH * 4) as u32, turns, salt];
                    list.SetComputeRoot32BitConstants(0, 4, words.as_ptr().cast(), 0);
                    list.Dispatch((EACH / 64) as u32, 1, 1);
                    list.ResourceBarrier(&[every()]);
                    let of = held[from * EACH..][..EACH].to_vec();
                    for (into, x) in held[to * EACH..][..EACH].iter_mut().zip(of) {
                        let mut x = x ^ salt;
                        (0..turns).for_each(|_| x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223) ^ x >> 13);
                        *into = into.wrapping_add(x);
                    }
                }
            }
            e.ResourceBarrier(&[turn(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            e.CopyBufferRegion(&back, 0, &places, 0, BYTES);
            let written = [D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: back.GetGPUVirtualAddress() + BYTES + 32, Value: 0xB00_0000 + round as u32 }];
            e.cast::<ID3D12GraphicsCommandList2>().unwrap().WriteBufferImmediate(1, written.as_ptr(), None);
            e.EndQuery(&times, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            e.ResolveQueryData(&times, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, BYTES);
            for list in &lists {
                list.Close().unwrap();
            }
            assert_eq!(movable(c), !apart);
            let given: Vec<_> = lists.iter().map(|l| Some(l.cast::<ID3D12CommandList>().unwrap())).collect();
            join_as(d, (by, [DIRECT, COMPUTE][by]), &given, (fence.GetCompletedValue(), value + 1)).expect("tapes")
        };
        assert_eq!(sent.len(), if apart { 3 } else { 1 });
        let kind = [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE][by];
        assert!(sent.iter().flatten().all(|l| tape(l).is_none() && unsafe { l.GetType() } == kind));
        unsafe {
            queues[by].ExecuteCommandLists(&sent);
            value += 1;
            queues[by].Signal(&fence, value).unwrap();
            fence.SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default()).unwrap();
            d.GetDeviceRemovedReason().unwrap();
            let left = std::slice::from_raw_parts(end, PLACES * EACH + 16);
            assert!(left[..PLACES * EACH] == held[..], "round {round}, queue {by}, a list of its own {apart}");
            assert_eq!(left[PLACES * EACH + 8], 0xB00_0000 + round as u32);
            let time = |i: usize| u64::from(left[PLACES * EACH + i]) | u64::from(left[PLACES * EACH + i + 1]) << 32;
            assert!(time(2) > time(0));
            took[by] = took[by].min((time(2) - time(0)) as f64 / queues[by].GetTimestampFrequency().unwrap() as f64 * 1e3);
        }
    }
    // (All of it has run: nothing is left that another test would take for its own.)
    SENT.iter().for_each(|sent| sent.lock().unwrap().clear());
    larp_core::outln!("48 links: the drawing queue {:.3} ms, the compute queue {:.3} ms", took[0], took[1]);
}

/// What tapes leave on the card, sent as one list and as lists of their own: the same picture and the same numbers, and the
/// view of a target that is written over right after the call it was named in.
#[test]
#[ignore = "needs the card"]
fn the_card_sees_the_same() {
    const SIZE: u32 = 64;
    const PITCH: u32 = 256;
    let host = crate::host::host().expect("graphics device");
    let d = &host.device;
    let make = |desc: &D3D12_RESOURCE_DESC, heap, state| -> ID3D12Resource {
        let mut made = None;
        let of = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        unsafe { d.CreateCommittedResource(&of, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    };
    let picture = || {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: SIZE.into(),
            Height: SIZE,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        make(&desc, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COPY_SOURCE)
    };
    let bytes = |n: u64, heap, state| {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: n,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        make(&desc, heap, state)
    };
    let each = u64::from(PITCH * SIZE);
    let (red, green) = (picture(), picture());
    let back = bytes(2 * each + 256, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
    // One place for a target's view, as the layer has one for each target of a call: every view is written there.
    let (heap, times, queue, fence) = unsafe {
        let heap: ID3D12DescriptorHeap =
            d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default() }).unwrap();
        let mut times: Option<ID3D12QueryHeap> = None;
        d.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 }, &mut times).unwrap();
        let queue: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap();
        (heap, times.unwrap(), queue, d.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).unwrap())
    };
    let slot = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
    let view = |of: &ID3D12Resource| {
        unsafe { d.CreateRenderTargetView(of, None, slot) };
        slot
    };
    let turn = |of: &ID3D12Resource, from, to| D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(of) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    let (target, source) = (D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
    let lists: Vec<ID3D12GraphicsCommandList> = (0..5).map(|_| new(d, DIRECT).unwrap()).collect();
    let mut value = 0;
    // `apart`: the third is a list of Direct3D's from its middle on, as where a library records into it.
    for (round, apart) in [false, true, false, true, false].into_iter().enumerate() {
        let shade = 0.2 * (round + 1) as f32;
        for list in &lists {
            assert!(begin(list).unwrap());
        }
        unsafe {
            let [a, b, c, e, f] = &lists[..] else { unreachable!() };
            a.EndQuery(&times, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            a.ResourceBarrier(&[turn(&red, source, target), turn(&green, source, target)]);
            a.ClearRenderTargetView(view(&red), &[1.0, 0.0, 0.0, 1.0], None);
            a.ClearRenderTargetView(view(&green), &[0.0, 1.0, 0.0, shade], None);
            a.OMSetRenderTargets(1, Some(&view(&red)), false, None);
            // (Nothing is recorded into the second.)
            let _ = b;
            c.ClearRenderTargetView(view(&red), &[0.0, 0.0, 1.0, shade], Some(&[RECT { left: 8, top: 16, right: 24, bottom: 48 }]));
            if apart {
                assert_ne!(real(c), c.as_raw());
            }
            c.ClearRenderTargetView(view(&green), &[1.0, 1.0, 0.0, 1.0], Some(&[RECT { left: 0, top: 0, right: 4, bottom: 4 }]));
            e.ResourceBarrier(&[turn(&red, target, source), turn(&green, target, source)]);
            for (i, from) in [&red, &green].into_iter().enumerate() {
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&back),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: each * i as u64,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: SIZE, Height: SIZE, Depth: 1, RowPitch: PITCH },
                        },
                    },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(from),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                e.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            let written = [D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: back.GetGPUVirtualAddress() + 2 * each + 16, Value: 0x5EED_0000 + round as u32 }];
            f.cast::<ID3D12GraphicsCommandList2>().unwrap().WriteBufferImmediate(1, written.as_ptr(), None);
            f.EndQuery(&times, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            f.ResolveQueryData(&times, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &back, 2 * each);
            for list in &lists {
                list.Close().unwrap();
            }
            let given: Vec<_> = lists.iter().map(|l| Some(l.cast::<ID3D12CommandList>().unwrap())).collect();
            let sent = join(d, 1, &given, (fence.GetCompletedValue(), value + 1)).expect("tapes");
            assert_eq!(sent.len(), if apart { 3 } else { 1 });
            assert!(sent.iter().flatten().all(|l| tape(l).is_none()));
            queue.ExecuteCommandLists(&sent);
            value += 1;
            queue.Signal(&fence, value).unwrap();
            let begun = std::time::Instant::now();
            while fence.GetCompletedValue() < value {
                assert!(begun.elapsed().as_secs() < 10);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            d.GetDeviceRemovedReason().unwrap();
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            let held = std::slice::from_raw_parts(at.cast::<u8>(), (2 * each + 256) as usize);
            let texel = |which: usize, x: u32, y: u32| {
                let i = each as usize * which + (y * PITCH + 4 * x) as usize;
                [held[i], held[i + 1], held[i + 2], held[i + 3]]
            };
            let alpha = (shade * 255.0).round() as u8;
            for (x, y) in (0..SIZE).flat_map(|y| (0..SIZE).map(move |x| (x, y))) {
                let blue = (8..24).contains(&x) && (16..48).contains(&y);
                assert_eq!(texel(0, x, y), if blue { [0, 0, 255, alpha] } else { [255, 0, 0, 255] }, "round {round}, first picture at {x},{y}");
                assert_eq!(texel(1, x, y), if x < 4 && y < 4 { [255, 255, 0, 255] } else { [0, 255, 0, alpha] }, "round {round}, second picture at {x},{y}");
            }
            let word = |i: usize| u32::from_le_bytes(held[2 * each as usize + i..][..4].try_into().unwrap());
            let time = |i: usize| u64::from_le_bytes(held[2 * each as usize + i..][..8].try_into().unwrap());
            assert_eq!(word(16), 0x5EED_0000 + round as u32);
            assert!(time(8) > time(0), "the clock at the end of the last list is behind that at the start of the first");
            back.Unmap(0, None);
        }
        // Sent again as it is: a list the title submits twice.
        if !apart {
            let again: Vec<_> = lists[4..].iter().map(|l| Some(l.cast::<ID3D12CommandList>().unwrap())).collect();
            let sent = join(d, 1, &again, (value, value + 1)).unwrap();
            assert_eq!(sent.len(), 1);
            unsafe {
                queue.ExecuteCommandLists(&sent);
                value += 1;
                queue.Signal(&fence, value).unwrap();
                while fence.GetCompletedValue() < value {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
        for list in &lists {
            let_go(list);
        }
    }
    // (Three rounds and what was sent again: never more than two in the air, so two real lists did.)
    assert!(idle(DIRECT).len() + SENT[1].lock().unwrap().len() <= 4);
}

/// A pipeline of the small programs of `allocators/ahead.hlsl`: white at depth 1 where its 60 numbers are all ones, else black
/// at one half.
#[derive(Clone, Copy, Default)]
struct Kind {
    mesh: bool,
    /// The colour drawn is the blend factor.
    factor: bool,
    /// Drawn only where the stencil is the reference.
    stencil: bool,
    /// Drawn only where the depth is within the bounds.
    bounds: bool,
}

fn pipeline(d: &ID3D12Device, root: &ID3D12RootSignature, kind: Kind) -> ID3D12PipelineState {
    static MS: &[u8] = include_bytes!("allocators/ahead.mesh.dxil");
    static VS: &[u8] = include_bytes!("allocators/ahead.vertex.dxil");
    static PS: &[u8] = include_bytes!("allocators/ahead.pixel.dxil");
    #[repr(C, align(8))]
    struct Sub<T>(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE, T);
    #[repr(C)]
    struct Stream {
        root: Sub<*mut c_void>,
        first: Sub<D3D12_SHADER_BYTECODE>,
        pixel: Sub<D3D12_SHADER_BYTECODE>,
        blend: Sub<D3D12_BLEND_DESC>,
        raster: Sub<D3D12_RASTERIZER_DESC>,
        depth: Sub<D3D12_DEPTH_STENCIL_DESC1>,
        targets: Sub<D3D12_RT_FORMAT_ARRAY>,
        depth_format: Sub<DXGI_FORMAT>,
        topology: Sub<D3D12_PRIMITIVE_TOPOLOGY_TYPE>,
    }
    let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() };
    let mut targets = D3D12_RT_FORMAT_ARRAY { NumRenderTargets: 1, ..Default::default() };
    targets.RTFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: kind.factor.into(),
        SrcBlend: D3D12_BLEND_BLEND_FACTOR,
        DestBlend: D3D12_BLEND_ZERO,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: D3D12_BLEND_BLEND_FACTOR,
        DestBlendAlpha: D3D12_BLEND_ZERO,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        RenderTargetWriteMask: 15,
        ..Default::default()
    };
    let face = D3D12_DEPTH_STENCILOP_DESC {
        StencilFailOp: D3D12_STENCIL_OP_KEEP,
        StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
        StencilPassOp: D3D12_STENCIL_OP_KEEP,
        StencilFunc: D3D12_COMPARISON_FUNC_EQUAL,
    };
    let depth = D3D12_DEPTH_STENCIL_DESC1 {
        StencilEnable: kind.stencil.into(),
        StencilReadMask: 255,
        StencilWriteMask: 255,
        FrontFace: face,
        BackFace: face,
        DepthBoundsTestEnable: kind.bounds.into(),
        DepthFunc: D3D12_COMPARISON_FUNC_ALWAYS,
        ..Default::default()
    };
    let raster = D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, DepthClipEnable: true.into(), ..Default::default() };
    let first = if kind.mesh { (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, MS) } else { (D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, VS) };
    let mut stream = Stream {
        root: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, root.as_raw()),
        first: Sub(first.0, code(first.1)),
        pixel: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, code(PS)),
        blend: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, blend),
        raster: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, raster),
        depth: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, depth),
        targets: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, targets),
        depth_format: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT),
        topology: Sub(D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE),
    };
    let desc = D3D12_PIPELINE_STATE_STREAM_DESC { SizeInBytes: size_of::<Stream>(), pPipelineStateSubobjectStream: (&raw mut stream).cast() };
    unsafe { d.cast::<ID3D12Device2>().unwrap().CreatePipelineState(&desc) }.unwrap()
}

/// Every call a tape keeps, on the card and with things that are there, recorded into lists of Direct3D's of their own and into
/// tapes that are played into one: the same picture and the same bytes. A list that sets every state stands ahead of ones that
/// leave one of them each to what a list starts with.
#[test]
#[ignore = "needs the card"]
fn each_state_is_put_back_on_the_card() {
    use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
    const SIDE: u32 = 128;
    /// Cells of the picture: a draw each.
    const CELL: u32 = 8;
    const PITCH: u32 = 512;
    const PIXELS: u64 = (SIDE * PITCH) as u64;
    const BACK: u64 = PIXELS + 16 * 1024;
    let host = crate::host::host().expect("graphics device");
    let d = &host.device;
    let one = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
    let make = |desc: &D3D12_RESOURCE_DESC, heap, state| -> ID3D12Resource {
        let mut made = None;
        let of = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        unsafe { d.CreateCommittedResource(&of, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    };
    let picture = |format, sample, flags, state| {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: SIDE.into(),
            Height: SIDE,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: sample,
            Flags: flags,
            ..Default::default()
        };
        make(&desc, D3D12_HEAP_TYPE_DEFAULT, state)
    };
    let bytes = |n: u64, heap, state, flags| {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: n,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: one,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        make(&desc, heap, state)
    };
    let (target, source) = (D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
    let drawn = picture(DXGI_FORMAT_R8G8B8A8_UNORM, one, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, target);
    let other = picture(DXGI_FORMAT_R8G8B8A8_UNORM, one, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, target);
    let many = picture(DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC { Count: 4, Quality: 0 }, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, target);
    let deep = picture(DXGI_FORMAT_D32_FLOAT_S8X24_UINT, one, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, D3D12_RESOURCE_STATE_DEPTH_WRITE);
    let writes = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let held = bytes(65536, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, writes);
    let held_too = bytes(65536, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_COMMON, writes);
    let given = bytes(4096, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE);
    let backs = [0, 1].map(|_| bytes(BACK, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE));
    // At `given`: 256 bytes of ones, 256 of noughts, the indices of a triangle, the arguments of a draw, of a dispatch, a count.
    const ONES: u64 = 0;
    const NOUGHTS: u64 = 256;
    const INDICES: u64 = 512;
    const DRAW: u64 = 576;
    const DISPATCH: u64 = 640;
    const COUNT: u64 = 704;
    unsafe {
        let mut at = std::ptr::null_mut();
        given.Map(0, None, Some(&mut at)).unwrap();
        let words = std::slice::from_raw_parts_mut(at.cast::<u32>(), 1024);
        for (i, w) in words.iter_mut().enumerate() {
            *w = i as u32 * 0x0001_0203;
        }
        words[..64].fill(u32::MAX);
        words[64..128].fill(0);
        words[128..131].copy_from_slice(&[0, 1, 2]);
        words[144..148].copy_from_slice(&[3, 1, 0, 0]);
        words[160..163].copy_from_slice(&[1, 1, 1]);
        words[176] = 1;
        given.Unmap(0, None);
    }
    let at = |of: &ID3D12Resource, plus: u64| unsafe { of.GetGPUVirtualAddress() } + plus;
    let root: ID3D12RootSignature = unsafe {
        let range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 8,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let descriptor = |kind, register| D3D12_ROOT_PARAMETER {
            ParameterType: kind,
            Anonymous: D3D12_ROOT_PARAMETER_0 { Descriptor: D3D12_ROOT_DESCRIPTOR { ShaderRegister: register, RegisterSpace: 0 } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params = [
            descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
            descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 1, RegisterSpace: 0, Num32BitValues: 8 } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 { DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range } },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
        ];
        let desc = D3D12_ROOT_SIGNATURE_DESC { NumParameters: params.len() as u32, pParameters: params.as_ptr(), ..Default::default() };
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        d.CreateRootSignature(0, std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())).unwrap()
    };
    let compute: ID3D12PipelineState = unsafe {
        static CS: &[u8] = include_bytes!("allocators/ahead.compute.dxil");
        d.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: CS.as_ptr().cast(), BytecodeLength: CS.len() },
            ..Default::default()
        })
        .unwrap()
    };
    let plain = pipeline(d, &root, Kind::default());
    let mesh = pipeline(d, &root, Kind { mesh: true, ..Default::default() });
    let factor = pipeline(d, &root, Kind { factor: true, ..Default::default() });
    let stencil = pipeline(d, &root, Kind { stencil: true, ..Default::default() });
    let bounds = pipeline(d, &root, Kind { bounds: true, ..Default::default() });
    let heap = |kind, n, seen| -> ID3D12DescriptorHeap {
        let flags = if seen { D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE } else { D3D12_DESCRIPTOR_HEAP_FLAG_NONE };
        unsafe { d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: n, Flags: flags, NodeMask: 0 }) }.unwrap()
    };
    let (colours, depths) = (heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 3, false), heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1, false));
    let (tables, samplers) = (heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1, true), heap(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 1, true));
    let step = unsafe { d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) } as usize;
    let colour = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: unsafe { colours.GetCPUDescriptorHandleForHeapStart() }.ptr + i * step };
    let depth = unsafe { depths.GetCPUDescriptorHandleForHeapStart() };
    let table = unsafe { tables.GetGPUDescriptorHandleForHeapStart() };
    let (counted, queue, fence, by_draw, by_dispatch) = unsafe {
        for (i, of) in [&drawn, &other, &many].into_iter().enumerate() {
            d.CreateRenderTargetView(of, None, colour(i));
        }
        d.CreateDepthStencilView(&deep, None, depth);
        d.CreateShaderResourceView(&other, None, tables.GetCPUDescriptorHandleForHeapStart());
        let mut counted: Option<ID3D12QueryHeap> = None;
        d.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_OCCLUSION, Count: 2, NodeMask: 0 }, &mut counted).unwrap();
        let signature = |kind, stride| {
            let argument = D3D12_INDIRECT_ARGUMENT_DESC { Type: kind, ..Default::default() };
            let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: stride, NumArgumentDescs: 1, pArgumentDescs: &argument, NodeMask: 0 };
            let mut made: Option<ID3D12CommandSignature> = None;
            d.CreateCommandSignature(&desc, None, &mut made).unwrap();
            made.unwrap()
        };
        (
            counted.unwrap(),
            d.CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC::default()).unwrap(),
            d.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).unwrap(),
            signature(D3D12_INDIRECT_ARGUMENT_TYPE_DRAW, 16),
            signature(D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, 12),
        )
    };
    let turn = |of: &ID3D12Resource, from, to| D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(of) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    let part = |of: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
        pResource: unsafe { std::mem::transmute_copy(of) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
    };
    let rows = |of: &ID3D12Resource, offset: u64, side: u32, pitch: u32| D3D12_TEXTURE_COPY_LOCATION {
        pResource: unsafe { std::mem::transmute_copy(of) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: offset,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: side, Height: side, Depth: 1, RowPitch: pitch },
            },
        },
    };
    let cell = |i: u32| {
        let (x, y) = (i % (SIDE / CELL) * CELL, i / (SIDE / CELL) * CELL);
        RECT { left: x as i32, top: y as i32, right: (x + CELL) as i32, bottom: (y + CELL) as i32 }
    };
    /// What a list leaves as it finds it.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum But {
        Nothing,
        Factor,
        Stencil,
        Bounds,
        Rate,
        Viewport,
        Scissor,
        Indices,
        Vertices,
        Targets,
    }
    const BUT: [But; 10] =
        [But::Nothing, But::Factor, But::Stencil, But::Bounds, But::Rate, But::Viewport, But::Scissor, But::Indices, But::Vertices, But::Targets];
    // Every state a list has, but one.
    let states = |l: &ID3D12GraphicsCommandList, place: u32, but: But| unsafe {
        let set = |of: But| but != of;
        l.SetDescriptorHeaps(&[Some(tables.clone()), Some(samplers.clone())]);
        l.SetGraphicsRootSignature(&root);
        l.SetComputeRootSignature(&root);
        let few = [1u32, 2, 3, 4, 5];
        l.SetGraphicsRootConstantBufferView(0, at(&given, ONES));
        l.SetGraphicsRootUnorderedAccessView(1, at(&held, 0));
        l.SetGraphicsRootShaderResourceView(2, at(&given, 0));
        l.SetGraphicsRoot32BitConstants(3, 5, few.as_ptr().cast(), 1);
        l.SetGraphicsRoot32BitConstant(3, 9, 7);
        l.SetGraphicsRootDescriptorTable(4, table);
        l.SetComputeRootConstantBufferView(0, at(&given, ONES));
        l.SetComputeRootUnorderedAccessView(1, at(&held, 1024 + 256 * u64::from(place)));
        l.SetComputeRootShaderResourceView(2, at(&given, 0));
        l.SetComputeRoot32BitConstants(3, 5, few.as_ptr().cast(), 1);
        l.SetComputeRoot32BitConstant(3, 9, 7);
        l.SetComputeRootDescriptorTable(4, table);
        l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        let r = cell(place);
        if set(But::Targets) {
            l.OMSetRenderTargets(1, Some(&colour(0)), false, Some(&depth));
        }
        if set(But::Factor) {
            l.OMSetBlendFactor(Some(&[0.25, 0.5, 0.75, 0.125]));
        }
        if set(But::Stencil) {
            l.OMSetStencilRef(77);
        }
        if set(But::Bounds) {
            l.cast::<ID3D12GraphicsCommandList1>().unwrap().OMSetDepthBounds(0.6, 0.9);
        }
        if set(But::Rate) {
            let mix = [D3D12_SHADING_RATE_COMBINER_PASSTHROUGH, D3D12_SHADING_RATE_COMBINER_PASSTHROUGH];
            let l = l.cast::<ID3D12GraphicsCommandList5>().unwrap();
            if place % 2 == 0 { l.RSSetShadingRate(D3D12_SHADING_RATE_2X2, Some(mix.as_ptr())) } else { l.RSSetShadingRate(D3D12_SHADING_RATE_2X2, None) }
        }
        if set(But::Viewport) {
            l.RSSetViewports(&[D3D12_VIEWPORT {
                TopLeftX: r.left as f32,
                TopLeftY: r.top as f32,
                Width: CELL as f32,
                Height: CELL as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]);
        }
        if set(But::Scissor) {
            l.RSSetScissorRects(&[r]);
        }
        if set(But::Indices) {
            l.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW { BufferLocation: at(&given, INDICES), SizeInBytes: 12, Format: DXGI_FORMAT_R32_UINT }));
        }
        if set(But::Vertices) {
            let view = |n: u32| D3D12_VERTEX_BUFFER_VIEW { BufferLocation: at(&given, 0), SizeInBytes: 256 * n, StrideInBytes: 16 };
            l.IASetVertexBuffers(1, Some(&[view(1), view(2), view(3)]));
        }
    };
    // (The first and the last by themselves, two for each state between them.)
    let count = 2 * BUT.len() + 3;
    let record = |lists: &[ID3D12GraphicsCommandList], back: &ID3D12Resource| unsafe {
        assert_eq!(lists.len(), count);
        let first = &lists[0];
        let common = D3D12_RESOURCE_STATE_COMMON;
        first.ClearRenderTargetView(colour(0), &[0.2, 0.4, 0.6, 1.0], None);
        first.ClearRenderTargetView(colour(1), &[0.9, 0.8, 0.7, 0.6], None);
        first.ClearRenderTargetView(colour(2), &[0.0, 1.0, 1.0, 0.5], None);
        first.ClearDepthStencilView(depth, D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 0.5, 0, None);
        // (Where the reference of 77 is let through.)
        first.ClearDepthStencilView(depth, D3D12_CLEAR_FLAG_STENCIL, 0.5, 77, Some(&[cell(40), cell(41)]));
        first.ResourceBarrier(&[turn(&held, common, D3D12_RESOURCE_STATE_COPY_DEST), turn(&held_too, common, D3D12_RESOURCE_STATE_COPY_DEST)]);
        for i in 0..16 {
            first.CopyBufferRegion(&held, i * 4096, &given, 0, 4096);
            first.CopyBufferRegion(&held_too, i * 4096, &given, NOUGHTS, 256);
        }
        first.ResourceBarrier(&[
            turn(&held, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
            turn(&held_too, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        ]);
        for (i, but) in BUT.into_iter().enumerate() {
            // One that sets all of them, for the next to find them so.
            let (all, less) = (&lists[1 + 2 * i], &lists[2 + 2 * i]);
            let place = 2 * i as u32;
            states(all, place, But::Nothing);
            all.SetPipelineState(&factor);
            all.DrawIndexedInstanced(3, 1, 0, 0, 0);
            states(less, place + 1, but);
            let of = match but {
                But::Factor => &factor,
                But::Stencil => &stencil,
                But::Bounds => &bounds,
                _ => &plain,
            };
            // (With no targets there is nothing to draw to: the dispatch alone.)
            if but != But::Targets {
                less.SetPipelineState(of);
                less.DrawIndexedInstanced(3, 1, 0, 0, 0);
            }
            less.SetPipelineState(&compute);
            less.Dispatch(1, 1, 1);
        }
        let last = &lists[count - 2];
        states(last, 40, But::Nothing);
        last.SetMarker(1, Some(b"a mark\0".as_ptr().cast()), 7);
        last.BeginEvent(1, Some(b"a part\0".as_ptr().cast()), 7);
        last.SetPipelineState(&stencil);
        last.BeginQuery(&counted, D3D12_QUERY_TYPE_OCCLUSION, 0);
        last.DrawInstanced(3, 1, 0, 0);
        last.EndQuery(&counted, D3D12_QUERY_TYPE_OCCLUSION, 0);
        states(last, 42, But::Nothing);
        last.SetPipelineState(&mesh);
        last.cast::<ID3D12GraphicsCommandList6>().unwrap().DispatchMesh(1, 1, 1);
        states(last, 43, But::Nothing);
        last.SetPipelineState(&plain);
        last.ExecuteIndirect(&by_draw, 1, &given, DRAW, None, 0);
        states(last, 44, But::Nothing);
        last.ExecuteIndirect(&by_draw, 1, &given, DRAW, Some(&given), COUNT);
        last.SetPipelineState(&compute);
        last.ExecuteIndirect(&by_dispatch, 1, &given, DISPATCH, None, 0);
        last.EndEvent();
        let list7 = last.cast::<ID3D12GraphicsCommandList7>().unwrap();
        let global = D3D12_GLOBAL_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
        };
        let buffer = D3D12_BUFFER_BARRIER {
            SyncBefore: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            SyncAfter: D3D12_BARRIER_SYNC_COMPUTE_SHADING,
            AccessBefore: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            AccessAfter: D3D12_BARRIER_ACCESS_UNORDERED_ACCESS,
            pResource: std::mem::transmute_copy(&held),
            Offset: 0,
            Size: u64::MAX,
        };
        list7.Barrier(&[
            D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_GLOBAL, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: &global } },
            D3D12_BARRIER_GROUP { Type: D3D12_BARRIER_TYPE_BUFFER, NumBarriers: 1, Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: &buffer } },
        ]);
        last.SetComputeRootUnorderedAccessView(1, at(&held, 1024 + 256 * 45));
        last.Dispatch(1, 1, 1);
        let end = &lists[count - 1];
        let (into, out_of) = (D3D12_RESOURCE_STATE_RESOLVE_DEST, D3D12_RESOURCE_STATE_RESOLVE_SOURCE);
        end.ResourceBarrier(&[turn(&many, target, out_of), turn(&other, target, into)]);
        end.ResolveSubresource(&other, 0, &many, 0, DXGI_FORMAT_R8G8B8A8_UNORM);
        end.cast::<ID3D12GraphicsCommandList1>().unwrap().ResolveSubresourceRegion(
            &other, 0, 16, 24, &many, 0, Some(&cell(3)), DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOLVE_MODE_AVERAGE,
        );
        end.ResourceBarrier(&[turn(&many, out_of, target), turn(&other, into, source), turn(&drawn, target, D3D12_RESOURCE_STATE_COPY_DEST)]);
        let square = D3D12_BOX { left: 0, top: 0, front: 0, right: CELL, bottom: CELL, back: 1 };
        end.CopyTextureRegion(&part(&drawn), 96, 96, 0, &part(&other), Some(&square));
        end.CopyTextureRegion(&part(&drawn), 104, 104, 0, &rows(&given, 1024, 8, 256), None);
        end.ResourceBarrier(&[turn(&drawn, D3D12_RESOURCE_STATE_COPY_DEST, source)]);
        end.CopyTextureRegion(&rows(back, 0, SIDE, PITCH), 0, 0, 0, &part(&drawn), None);
        end.ResourceBarrier(&[
            turn(&drawn, source, target),
            turn(&other, source, target),
            turn(&held, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, source),
            turn(&held_too, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST),
        ]);
        end.CopyResource(&held_too, &held);
        end.ResolveQueryData(&counted, D3D12_QUERY_TYPE_OCCLUSION, 0, 1, back, PIXELS);
        // (Its first 15 KB: the numbers of the dispatches are among them.)
        end.ResourceBarrier(&[turn(&held_too, D3D12_RESOURCE_STATE_COPY_DEST, source)]);
        end.CopyBufferRegion(back, PIXELS + 256, &held_too, 0, 15 * 1024);
        end.ResourceBarrier(&[turn(&held, source, common), turn(&held_too, source, common)]);
        let written = [1u64, 2].map(|n| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER { Dest: at(back, PIXELS + 64 * n), Value: 0xABCD + n as u32 });
        let modes = [D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_IN, D3D12_WRITEBUFFERIMMEDIATE_MODE_MARKER_OUT];
        end.cast::<ID3D12GraphicsCommandList2>().unwrap().WriteBufferImmediate(2, written.as_ptr(), Some(modes.as_ptr()));
        for list in lists {
            list.Close().unwrap();
        }
    };
    let mut value = 0;
    let mut run = |lists: &[Option<ID3D12CommandList>]| unsafe {
        queue.ExecuteCommandLists(lists);
        value += 1;
        queue.Signal(&fence, value).unwrap();
        let begun = std::time::Instant::now();
        while fence.GetCompletedValue() < value {
            assert!(begun.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        d.GetDeviceRemovedReason().unwrap();
    };
    let of = |lists: &[ID3D12GraphicsCommandList]| -> Vec<_> { lists.iter().map(|l| Some(l.cast::<ID3D12CommandList>().unwrap())).collect() };
    let (allocators, apart): (Vec<ID3D12CommandAllocator>, Vec<ID3D12GraphicsCommandList>) = (0..count)
        .map(|_| unsafe {
            let from: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &from, None).unwrap();
            (from, list)
        })
        .unzip();
    record(&apart, &backs[0]);
    run(&of(&apart));
    let tapes: Vec<ID3D12GraphicsCommandList> = (0..count).map(|_| new(d, DIRECT).unwrap()).collect();
    for tape in &tapes {
        assert!(begin(tape).unwrap());
    }
    record(&tapes, &backs[1]);
    let joined = join(d, 0, &of(&tapes), (0, 1)).expect("tapes");
    assert_eq!(joined.len(), 1, "all of them in one list");
    run(&joined);
    let read = |from: &ID3D12Resource| unsafe {
        let mut at = std::ptr::null_mut();
        from.Map(0, None, Some(&mut at)).unwrap();
        let bytes = std::slice::from_raw_parts(at.cast::<u8>(), BACK as usize).to_vec();
        from.Unmap(0, None);
        bytes
    };
    let (was, is) = (read(&backs[0]), read(&backs[1]));
    // The texel near the lower left corner of each cell, which its triangle covers.
    let texel = |of: &[u8], place: u32| {
        let r = cell(place);
        let i = (r.bottom as u32 - 2) as usize * PITCH as usize + 4 * (r.left as usize + 1);
        [of[i], of[i + 1], of[i + 2], of[i + 3]]
    };
    let (cleared, white, dimmed) = ([51, 102, 153, 255], [255; 4], [64, 128, 191, 32]);
    for (i, but) in BUT.into_iter().enumerate() {
        let place = 2 * i as u32;
        for (name, of) in [("lists of their own", &was), ("one list", &is)] {
            assert_eq!(texel(of, place), dimmed, "{name}: the list ahead of the one without {but:?}");
            let seen = !matches!(but, But::Viewport | But::Scissor | But::Indices | But::Targets);
            assert_eq!(texel(of, place + 1), if seen { white } else { cleared }, "{name}: the one without {but:?}");
        }
    }
    for place in [40, 42, 43, 44] {
        assert_eq!((texel(&was, place), texel(&is, place)), (white, white), "the draw at {place}");
    }
    let word = |of: &[u8], at: u64| u32::from_le_bytes(of[at as usize..][..4].try_into().unwrap());
    assert!(word(&is, PIXELS) > 0, "no texel counted");
    assert_eq!([word(&is, PIXELS + 64), word(&is, PIXELS + 128)], [0xABCE, 0xABCF]);
    // Each dispatch wrote a one at its place.
    for place in [1, 3, 19, 44, 45] {
        assert_eq!(word(&is, PIXELS + 256 + 1024 + 256 * place), 1, "the dispatch at {place}");
    }
    let apart_at: Vec<usize> = (0..was.len()).filter(|&i| was[i] != is[i]).take(8).collect();
    assert!(apart_at.is_empty(), "the bytes at {apart_at:?} are not the same");
    // Once more, what each draw lights counted (`crate::drawcounts`): the same picture.
    let row: Vec<&Inner> = tapes.iter().map(|t| -> &Inner { tape(t).unwrap().me() }).collect();
    let joined = played(d, &row, true, DIRECT).unwrap();
    run(&[Some(joined.list.cast().unwrap())]);
    let again = read(&backs[1]);
    let apart_at: Vec<usize> = (0..was.len()).filter(|&i| was[i] != again[i]).take(8).collect();
    assert!(apart_at.is_empty(), "counted: the bytes at {apart_at:?} are not the same");
    let counted = crate::drawcounts::taken();
    let lit: Vec<Option<bool>> = counted.iter().map(|n| (n[0] != crate::drawcounts::NONE).then_some(n[0] > 0)).collect();
    let mut wanted = Vec::new();
    for but in BUT {
        wanted.push(Some(true));
        if but != But::Targets {
            wanted.push(Some(!matches!(but, But::Viewport | But::Scissor | But::Indices)));
        }
    }
    // (The one within a count of the title's own; a mesh draw, two by records, and a dispatch by a record.)
    wanted.extend([None, Some(true), Some(true), Some(true), Some(false)]);
    assert_eq!(lit, wanted);
    let weighed: Vec<_> = counted.iter().filter(|n| n[1] != crate::drawcounts::NONE).collect();
    assert!(weighed.len() >= 2 && weighed.iter().all(|n| (n[1], n[3]) == (3, 1)), "a triangle each: {weighed:?}");
    assert!(weighed.iter().all(|n| (n[0] > 0) == (n[5] > 0)), "lit by the pixels run: {weighed:?}");
    drop(allocators);
}
