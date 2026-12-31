use super::*;
use windows::core::Interface;

/// The pass's own commands on this machine's card over `pixels`, `times` over: what it made of them and
/// what one pass cost, in milliseconds.
fn smoothed(pixels: &[[f32; 4]], [w, h]: [usize; 2], strength: f32, times: u32) -> (Vec<[f32; 4]>, f64) {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    let format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    let row = (w * 16).next_multiple_of(256);
    // SAFETY: plain use of a device of our own, every object alive to the end of the wait; the mapped
    // memory is of `row` bytes a line, read and written within.
    unsafe {
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
        let device = device.unwrap();
        let pass = Pass::new(&device).unwrap();
        let resource = |heap, dimension, width: usize, height: usize, format, layout, state| {
            let mut made: Option<ID3D12Resource> = None;
            let desc = D3D12_RESOURCE_DESC {
                Dimension: dimension,
                Width: width as u64,
                Height: height as u32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: layout,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap();
            made.unwrap()
        };
        let buffer = |heap, bytes, state| {
            let (dimension, layout) = (D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_TEXTURE_LAYOUT_ROW_MAJOR);
            resource(heap, dimension, bytes, 1, DXGI_FORMAT_UNKNOWN, layout, state)
        };
        let copied = D3D12_RESOURCE_STATE_COPY_DEST;
        let picture = resource(
            D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE2D, w, h, format, D3D12_TEXTURE_LAYOUT_UNKNOWN, copied,
        );
        let sent = buffer(D3D12_HEAP_TYPE_UPLOAD, row * h, D3D12_RESOURCE_STATE_GENERIC_READ);
        let back = buffer(D3D12_HEAP_TYPE_READBACK, row * h, copied);
        let clock = buffer(D3D12_HEAP_TYPE_READBACK, 16, copied);
        let mut at = std::ptr::null_mut();
        sent.Map(0, None, Some(&mut at)).unwrap();
        for y in 0..h {
            at.cast::<u8>().add(y * row).cast::<[f32; 4]>().copy_from_nonoverlapping(pixels[y * w..].as_ptr(), w);
        }
        let ours = pass.ours(&device, &picture.GetDesc(), format).unwrap();
        let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue =
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: direct, ..Default::default() }).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(direct).unwrap();
        let l: ID3D12GraphicsCommandList = device.CreateCommandList(0, direct, &allocator, None).unwrap();
        let texture = |t: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(t),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let lines = |b: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(b),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: format,
                        Width: w as u32,
                        Height: h as u32,
                        Depth: 1,
                        RowPitch: row as u32,
                    },
                },
            },
        };
        let mut stamps: Option<ID3D12QueryHeap> = None;
        let asked = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
        device.CreateQueryHeap(&asked, &mut stamps).unwrap();
        let stamps = stamps.unwrap();
        l.CopyTextureRegion(&texture(&picture), 0, 0, 0, &lines(&sent), None);
        l.ResourceBarrier(&[crate::host::transition(&picture, copied, READ)]);
        l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0);
        for _ in 0..times {
            pass.commands(&device, &l, (&picture, format), &ours, [w as u32, h as u32], strength);
        }
        l.EndQuery(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        l.ResolveQueryData(&stamps, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &clock, 0);
        l.ResourceBarrier(&[crate::host::transition(&ours, READ, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        l.CopyTextureRegion(&lines(&back), 0, 0, 0, &texture(&ours), None);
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
        clock.Map(0, None, Some(&mut at)).unwrap();
        let ticks = at.cast::<[u64; 2]>().read();
        let cost = (ticks[1] - ticks[0]) as f64 * 1000.0 / queue.GetTimestampFrequency().unwrap() as f64 / f64::from(times);
        back.Map(0, None, Some(&mut at)).unwrap();
        let mut out = vec![[0f32; 4]; w * h];
        for y in 0..h {
            out[y * w..][..w]
                .as_mut_ptr()
                .copy_from_nonoverlapping(at.cast::<u8>().add(y * row).cast::<[f32; 4]>(), w);
        }
        (out, cost)
    }
}

/// A straight edge one texel up in `run`, sampled at the texels' middles: the pass brings each texel
/// on it nearer to what the edge covers of it, and touches nothing else. Run by hand (`--ignored`).
#[test]
#[ignore]
fn steps_become_a_slope_and_the_flat_stays() {
    const W: usize = 96;
    const H: usize = 64;
    let (dark, bright) = (0.04f32, 0.81f32);
    for (run, level) in [(3.0f64, true), (7.0, true), (7.0, false), (1.0, true)] {
        // Where the edge is `x` texels along: above it bright, below it dark.
        let edge = |x: f64| 20.0 + x / run;
        let (mut stepped, mut truth) = (vec![[0f32; 4]; W * H], vec![0f64; W * H]);
        for y in 0..H {
            for x in 0..W {
                let (along, up) = if level { (x, y) } else { (y, x) };
                let part = |along: f64, up: f64| f64::from(u8::from(up < edge(along)));
                let v = if part(along as f64 + 0.5, up as f64 + 0.5) > 0.0 { bright } else { dark };
                stepped[y * W + x] = [v, v, v, 0.25];
                for i in 0..64 {
                    let (i, j) = (f64::from(i % 8), f64::from(i / 8));
                    truth[y * W + x] += part(along as f64 + (i + 0.5) / 8.0, up as f64 + (j + 0.5) / 8.0) / 64.0;
                }
            }
        }
        let (out, _) = smoothed(&stepped, [W, H], 1.0, 1);
        let part = |v: f32| f64::from((v.sqrt() - dark.sqrt()) / (bright.sqrt() - dark.sqrt()));
        let (mut before, mut after, mut on) = (0.0, 0.0, 0);
        for y in 12..H - 12 {
            for x in 12..W - 12 {
                let i = y * W + x;
                assert_eq!(out[i][3], 0.25);
                let (along, up) = if level { (x, y) } else { (y, x) };
                if (up as f64 + 0.5 - edge(along as f64 + 0.5)).abs() > 2.5 {
                    assert_eq!(out[i], stepped[i], "{run} {level}: a flat texel changed at {x},{y}");
                    continue;
                }
                if truth[i] > 0.0 && truth[i] < 1.0 {
                    before += (part(stepped[i][0]) - truth[i]).powi(2);
                    after += (part(out[i][0]) - truth[i]).powi(2);
                    on += 1;
                }
            }
        }
        let [before, after] = [before, after].map(|v: f64| (v / f64::from(on)).sqrt());
        larp_core::outln!("one up in {run}, level {level}: off by {before:.3} of the step, smoothed {after:.3} ({on} texels)");
        // (At 45 degrees every step is one texel long and there is no edge to follow: little is won.)
        assert!(after < before * if run > 1.0 { 0.5 } else { 0.9 }, "{run} {level}: {before} {after}");
    }
}

/// Every `<name>.in.ppm` in the folder `fog_test_out` names, smoothed into `<name>.out.ppm`, with
/// what a pass over it costs. Run by hand (`--ignored`).
#[test]
#[ignore]
fn pictures_of_a_folder() {
    let Some(folder) = larp_core::config::active().fog_test_out.as_deref() else { return };
    for file in std::fs::read_dir(folder).unwrap().map(|f| f.unwrap().path()) {
        let Some(name) = file.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".in.ppm")) else { continue };
        let bytes = std::fs::read(&file).unwrap();
        let end = bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').nth(2).unwrap().0 + 1;
        let head: Vec<usize> = std::str::from_utf8(&bytes[2..end]).unwrap().split_whitespace().map(|n| n.parse().unwrap()).collect();
        let size = [head[0], head[1]];
        let pixels: Vec<[f32; 4]> = bytes[end..]
            .chunks_exact(3)
            .map(|p| {
                let [r, g, b] = [p[0], p[1], p[2]].map(|v| (f32::from(v) / 255.0).powf(2.2));
                [r, g, b, 1.0]
            })
            .collect();
        for strength in [0.75, 1.0] {
            let (out, cost) = smoothed(&pixels, size, strength, 32);
            let changed = out.iter().zip(&pixels).filter(|(a, b)| a != b).count();
            larp_core::outln!("{name} at {strength}: {cost:.3} ms a pass, {:.1}% of it changed", changed as f64 * 100.0 / out.len() as f64);
            let mut ppm = format!("P6\n{} {}\n255\n", size[0], size[1]).into_bytes();
            for p in &out {
                ppm.extend([0, 1, 2].map(|i| (p[i].powf(1.0 / 2.2) * 255.0 + 0.5) as u8));
            }
            std::fs::write(folder.join(format!("{name}.{}.ppm", (strength * 100.0) as u32)), ppm).unwrap();
        }
    }
}
