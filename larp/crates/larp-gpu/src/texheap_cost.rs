//! geneva (26 Dec 2026): what the making of streamed textures costs on this card, by step and by number of threads. A
//! measurement, not a check: run by hand (`texheap_cost`).
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

fn desc(i: usize) -> D3D12_RESOURCE_DESC {
    // Sizes and formats as a street's streaming has them, block compressed, all levels.
    const SIZES: [u64; 8] = [64, 128, 256, 512, 128, 256, 1024, 64];
    const FORMATS: [DXGI_FORMAT; 4] = [DXGI_FORMAT_BC7_UNORM_SRGB, DXGI_FORMAT_BC5_UNORM, DXGI_FORMAT_BC1_UNORM_SRGB, DXGI_FORMAT_BC4_UNORM];
    let size = SIZES[i % SIZES.len()];
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: size,
        Height: size as u32,
        DepthOrArraySize: 1,
        MipLevels: (size.ilog2() - 1) as u16,
        Format: FORMATS[(i / 8) % 4],
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
        ..Default::default()
    }
}

fn said(name: &str, took: &mut [f64], whole: f64) {
    took.sort_by(f64::total_cmp);
    let at = |p: f64| took[((took.len() - 1) as f64 * p) as usize];
    println!(
        "{name:<34} {:5} in {whole:7.1} ms: each middle {:6.3}, 90% {:6.3}, 99% {:6.3}, longest {:7.3} ms",
        took.len(),
        at(0.5),
        at(0.9),
        at(0.99),
        at(1.0)
    );
}

#[test]
#[ignore = "requires a local graphics device; a measurement"]
fn texheap_cost() {
    let host = crate::host::host().expect("graphics device");
    let n = 800usize;
    // The heaps alone.
    let mut heaps = Vec::new();
    let mut took = Vec::new();
    let all = std::time::Instant::now();
    for _ in 0..12 {
        let d = D3D12_HEAP_DESC {
            SizeInBytes: 32 << 20,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
        };
        let t = std::time::Instant::now();
        let mut heap: Option<ID3D12Heap> = None;
        unsafe { host.device.CreateHeap(&d, &mut heap) }.expect("a heap");
        took.push(t.elapsed().as_secs_f64() * 1e3);
        heaps.push(heap);
    }
    said("a heap of 32 MB alone", &mut took, all.elapsed().as_secs_f64() * 1e3);
    let t = std::time::Instant::now();
    let count = heaps.len();
    drop(heaps);
    println!("  given back: {:.2} ms each", t.elapsed().as_secs_f64() * 1e3 / count as f64);
    // One texture's steps, one thread, in a heap that is there.
    for threads in [1usize, 2, 4, 6] {
        for again in ["heaps made", "heaps there"] {
            let next = std::sync::atomic::AtomicUsize::new(0);
            let all = std::time::Instant::now();
            let mut parts: Vec<(Vec<f64>, Vec<ID3D12Resource>)> = std::thread::scope(|s| {
                let hands: Vec<_> = (0..threads)
                    .map(|_| {
                        s.spawn(|| {
                            let (mut took, mut kept) = (Vec::new(), Vec::new());
                            loop {
                                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if i >= n {
                                    return (took, kept);
                                }
                                let d = desc(i);
                                let t = std::time::Instant::now();
                                let made = super::texture(host, &d, D3D12_RESOURCE_STATE_COMMON).expect("a texture");
                                took.push(t.elapsed().as_secs_f64() * 1e3);
                                kept.push(made);
                            }
                        })
                    })
                    .collect();
                hands.into_iter().map(|h| h.join().unwrap()).collect()
            });
            let whole = all.elapsed().as_secs_f64() * 1e3;
            let mut took: Vec<f64> = parts.iter_mut().flat_map(|p| std::mem::take(&mut p.0)).collect();
            said(&format!("{threads} threads, {again}"), &mut took, whole);
            if again == "heaps made" {
                // One texture of each heap stays, so that the heaps do.
                let mut seen = std::collections::BTreeSet::new();
                let keep: Vec<ID3D12Resource> = parts
                    .iter()
                    .flat_map(|p| p.1.iter())
                    .step_by(9)
                    .filter(|t| seen.insert(windows::core::Interface::as_raw(*t) as usize))
                    .cloned()
                    .collect();
                let t = std::time::Instant::now();
                drop(parts);
                println!("  let go: {:.3} ms each", t.elapsed().as_secs_f64() * 1e3 / (n - keep.len()) as f64);
                std::mem::forget(keep);
            }
        }
    }
    // The steps, one after the other, in a heap of the test's own.
    let mut heap: Option<ID3D12Heap> = None;
    let d = D3D12_HEAP_DESC {
        SizeInBytes: 256 << 20,
        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
    };
    unsafe { host.device.CreateHeap(&d, &mut heap) }.expect("a heap");
    let heap = heap.unwrap();
    let (mut asked, mut placed, mut noted) = (Vec::new(), Vec::new(), Vec::new());
    let mut at = 0u64;
    let mut kept = Vec::new();
    for i in 0..n {
        let d = desc(i);
        let t = std::time::Instant::now();
        let info = unsafe { host.device.GetResourceAllocationInfo(0, &[d]) };
        asked.push(t.elapsed().as_secs_f64() * 1e3);
        at = at.next_multiple_of(info.Alignment);
        if at + info.SizeInBytes > 256 << 20 {
            break;
        }
        let t = std::time::Instant::now();
        let mut made: Option<ID3D12Resource> = None;
        unsafe { host.device.CreatePlacedResource(&heap, at, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }.expect("a placed texture");
        placed.push(t.elapsed().as_secs_f64() * 1e3);
        at += info.SizeInBytes;
        let made = made.unwrap();
        let t = std::time::Instant::now();
        unsafe {
            let d = made.GetDesc();
            std::hint::black_box(host.device.GetResourceAllocationInfo(0, &[d]).SizeInBytes);
        }
        noted.push(t.elapsed().as_secs_f64() * 1e3);
        kept.push(made);
    }
    said("the size asked", &mut asked, 0.0);
    said("placed in a heap that is there", &mut placed, 0.0);
    said("described and asked again", &mut noted, 0.0);
    let t = std::time::Instant::now();
    let count = kept.len();
    drop(kept);
    println!("  let go: {:.3} ms each", t.elapsed().as_secs_f64() * 1e3 / count as f64);
}

/// What the recording and sending of the levels' copies costs, on the copy queue and on the graphics queue: 300 textures
/// with all their levels out of one upload buffer, as `Host::mips_send` records them.
#[test]
#[ignore = "requires a local graphics device; a measurement"]
fn texcopy_cost() {
    let host = crate::host::host().expect("graphics device");
    let n = 300usize;
    let upload = {
        let d = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 128 << 20,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let p = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
        let mut b: Option<ID3D12Resource> = None;
        unsafe { host.device.CreateCommittedResource(&p, D3D12_HEAP_FLAG_NONE, &d, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut b) }.expect("upload memory");
        b.unwrap()
    };
    let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    let mut value = 0;
    for (kind, name) in [(D3D12_COMMAND_LIST_TYPE_COPY, "copy queue"), (D3D12_COMMAND_LIST_TYPE_DIRECT, "graphics queue")] {
        let queue: ID3D12CommandQueue = unsafe { host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }) }.unwrap();
        for round in 0..3 {
            let textures: Vec<ID3D12Resource> =
                (0..n).map(|i| super::texture(host, &desc(i + round * 7), D3D12_RESOURCE_STATE_COMMON).unwrap()).collect();
            let allocator: ID3D12CommandAllocator = unsafe { host.device.CreateCommandAllocator(kind) }.unwrap();
            let list: ID3D12GraphicsCommandList = unsafe { host.device.CreateCommandList(0, kind, &allocator, None) }.unwrap();
            let mut took = Vec::new();
            let mut at = 0u64;
            let mut copies = 0;
            let mut bytes = 0u64;
            let all = std::time::Instant::now();
            for t in &textures {
                let d = unsafe { t.GetDesc() };
                let levels = u32::from(d.MipLevels);
                let mut prints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); levels as usize];
                let mut total = 0u64;
                unsafe { host.device.GetCopyableFootprints(&d, 0, levels, 0, Some(prints.as_mut_ptr()), None, None, Some(&mut total)) };
                if at + total > 128 << 20 {
                    at = 0;
                }
                let begun = std::time::Instant::now();
                for (i, mut f) in prints.into_iter().enumerate() {
                    f.Offset += at;
                    let to = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: unsafe { std::mem::transmute_copy(t) },
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
                    };
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: unsafe { std::mem::transmute_copy(&upload) },
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: f },
                    };
                    unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
                    copies += 1;
                }
                took.push(begun.elapsed().as_secs_f64() * 1e3);
                at = (at + total).next_multiple_of(512);
                bytes += total;
            }
            let recorded = all.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            unsafe { list.Close() }.unwrap();
            let closed = t.elapsed().as_secs_f64() * 1e3;
            let t = std::time::Instant::now();
            let l: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
            unsafe { queue.ExecuteCommandLists(&[Some(l)]) };
            let sent = t.elapsed().as_secs_f64() * 1e3;
            value += 1;
            unsafe { queue.Signal(&fence, value) }.unwrap();
            while unsafe { fence.GetCompletedValue() } < value {
                std::thread::yield_now();
            }
            let ran = t.elapsed().as_secs_f64() * 1e3;
            said(&format!("{name}, round {round}"), &mut took, recorded);
            println!("    {copies} copies, {} MB; closing {closed:.2} ms, sending {sent:.2} ms, done on the card after {ran:.2} ms", bytes >> 20);
        }
    }
}

/// The same makings while the card is busy: a thread keeps two lists of about 40 ms on the graphics queue all the time.
#[test]
#[ignore = "requires a local graphics device; a measurement"]
fn texbusy_cost() {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
    let host = crate::host::host().expect("graphics device");
    let buffer = |size: u64| {
        let d = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let p = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut b: Option<ID3D12Resource> = None;
        unsafe { host.device.CreateCommittedResource(&p, D3D12_HEAP_FLAG_NONE, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut b) }.expect("a buffer");
        b.unwrap()
    };
    const BYTES: u64 = 256 << 20;
    for (kinds, name) in [
        (vec![], "card idle"),
        (vec![D3D12_COMMAND_LIST_TYPE_DIRECT], "graphics busy"),
        (vec![D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COMPUTE], "graphics and compute busy"),
        (vec![D3D12_COMMAND_LIST_TYPE_COPY], "copy queue busy"),
    ] {
        let stop = AtomicBool::new(false);
        let ran = AtomicU64::new(0);
        std::thread::scope(|s| {
            for &kind in &kinds {
                let (stop, ran, buffer) = (&stop, &ran, &buffer);
                s.spawn(move || {
                    let (from, to) = (buffer(BYTES), buffer(BYTES));
                    let queue: ID3D12CommandQueue =
                        unsafe { host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }) }.unwrap();
                    let fence: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
                    let ring: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> = (0..3)
                        .map(|_| {
                            let a: ID3D12CommandAllocator = unsafe { host.device.CreateCommandAllocator(kind) }.unwrap();
                            let l: ID3D12GraphicsCommandList = unsafe { host.device.CreateCommandList(0, kind, &a, None) }.unwrap();
                            unsafe { l.Close() }.unwrap();
                            (a, l)
                        })
                        .collect();
                    let mut n = 0u64;
                    while !stop.load(Relaxed) {
                        let (a, l) = &ring[(n % 3) as usize];
                        while unsafe { fence.GetCompletedValue() } + 2 <= n {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        unsafe {
                            a.Reset().unwrap();
                            l.Reset(a, None).unwrap();
                            for _ in 0..8 {
                                l.CopyBufferRegion(&to, 0, &from, 0, BYTES);
                            }
                            l.Close().unwrap();
                            let one: ID3D12CommandList = windows::core::Interface::cast(l).unwrap();
                            queue.ExecuteCommandLists(&[Some(one)]);
                            n += 1;
                            queue.Signal(&fence, n).unwrap();
                        }
                    }
                    while unsafe { fence.GetCompletedValue() } < n {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    ran.fetch_add(n, Relaxed);
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
            let began = std::time::Instant::now();
            let small: ID3D12CommandQueue =
                unsafe { host.device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() }) }.unwrap();
            let upload = {
                let d = D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: 4 << 20,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                };
                let p = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
                let mut b: Option<ID3D12Resource> = None;
                unsafe { host.device.CreateCommittedResource(&p, D3D12_HEAP_FLAG_NONE, &d, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut b) }.unwrap();
                b.unwrap()
            };
            let (mut heap, mut up, mut placed, mut sent, mut gone) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
            let mut kept = Vec::new();
            for i in 0..40usize {
                let ms = |t: std::time::Instant| t.elapsed().as_secs_f64() * 1e3;
                let make = |kind, flags| {
                    let d = D3D12_HEAP_DESC {
                        SizeInBytes: 32 << 20,
                        Properties: D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() },
                        Alignment: 0,
                        Flags: flags | D3D12_HEAP_FLAG_CREATE_NOT_ZEROED,
                    };
                    let mut h: Option<ID3D12Heap> = None;
                    unsafe { host.device.CreateHeap(&d, &mut h) }.expect("a heap");
                    h.unwrap()
                };
                let t = std::time::Instant::now();
                let h = make(D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES);
                heap.push(ms(t));
                let t = std::time::Instant::now();
                let u = make(D3D12_HEAP_TYPE_UPLOAD, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS);
                up.push(ms(t));
                let d = desc(0);
                let t = std::time::Instant::now();
                let mut made: Option<ID3D12Resource> = None;
                unsafe { host.device.CreatePlacedResource(&h, 0, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut made) }.unwrap();
                let made = made.unwrap();
                placed.push(ms(t));
                // A list that fills it, on a copy queue of its own.
                let a: ID3D12CommandAllocator = unsafe { host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY) }.unwrap();
                let l: ID3D12GraphicsCommandList = unsafe { host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &a, None) }.unwrap();
                let mut print = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 1];
                unsafe { host.device.GetCopyableFootprints(&d, 0, 1, 0, Some(print.as_mut_ptr()), None, None, None) };
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: unsafe { std::mem::transmute_copy(&made) },
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: unsafe { std::mem::transmute_copy(&upload) },
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: print[0] },
                };
                unsafe { l.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
                unsafe { l.Close() }.unwrap();
                let one: ID3D12CommandList = windows::core::Interface::cast(&l).unwrap();
                let t = std::time::Instant::now();
                unsafe { small.ExecuteCommandLists(&[Some(one)]) };
                sent.push(ms(t));
                let t = std::time::Instant::now();
                drop(u);
                gone.push(ms(t));
                kept.push((h, made, a, l));
                if i % 4 == 3 {
                    std::thread::sleep(std::time::Duration::from_millis(7));
                }
            }
            println!("-- {name} ({:.0} ms)", began.elapsed().as_secs_f64() * 1e3);
            said("  a heap of 32 MB on the card", &mut heap, 0.0);
            said("  a heap of 32 MB for uploads", &mut up, 0.0);
            said("  a texture placed", &mut placed, 0.0);
            said("  the first list with it sent", &mut sent, 0.0);
            said("  the upload heap given back", &mut gone, 0.0);
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(kept);
            stop.store(true, Relaxed);
        });
        println!("   the load ran {} lists", ran.load(Relaxed));
    }
}

/// What the coming and going of 32 MB upload heaps does to other threads: their longest stop in small work (fresh memory
/// touched, a small committed buffer made and let go, a view made), with none, and with a street's burst of heaps.
#[test]
#[ignore = "requires a local graphics device; a measurement"]
fn heapchurn_cost() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    let host = crate::host::host().expect("graphics device");
    let texture = super::texture(host, &desc(2), D3D12_RESOURCE_STATE_COMMON).unwrap();
    let views: ID3D12DescriptorHeap = unsafe {
        host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: 64,
            ..Default::default()
        })
    }
    .unwrap();
    for (rate, reuse, name) in [(0u32, false, "no heaps"), (50, false, "50 heaps a second, made and let go"), (50, true, "50 a second, used again")] {
        let stop = AtomicBool::new(false);
        let (mut fresh, mut small, mut view, mut made) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        std::thread::scope(|s| {
            let churn = (rate > 0).then(|| {
                let stop = &stop;
                s.spawn(move || {
                    let mut took = Vec::new();
                    let mut ring: std::collections::VecDeque<(ID3D12Heap, ID3D12Resource, usize)> = Default::default();
                    let began = std::time::Instant::now();
                    let bytes = vec![7u8; 32 << 20];
                    let mut n = 0u32;
                    while !stop.load(Relaxed) {
                        let t = std::time::Instant::now();
                        let one = if reuse && ring.len() >= 12 {
                            ring.pop_front().unwrap()
                        } else {
                            let d = D3D12_HEAP_DESC {
                                SizeInBytes: 32 << 20,
                                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
                                Alignment: 0,
                                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                            };
                            let mut h: Option<ID3D12Heap> = None;
                            unsafe { host.device.CreateHeap(&d, &mut h) }.expect("a heap");
                            let h = h.unwrap();
                            let d = D3D12_RESOURCE_DESC {
                                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                                Width: 32 << 20,
                                Height: 1,
                                DepthOrArraySize: 1,
                                MipLevels: 1,
                                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                                ..Default::default()
                            };
                            let mut b: Option<ID3D12Resource> = None;
                            unsafe { host.device.CreatePlacedResource(&h, 0, &d, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut b) }.unwrap();
                            let b = b.unwrap();
                            let mut p = std::ptr::null_mut();
                            unsafe { b.Map(0, None, Some(&mut p)) }.unwrap();
                            (h, b, p as usize)
                        };
                        took.push(t.elapsed().as_secs_f64() * 1e3);
                        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), one.2 as *mut u8, 32 << 20) };
                        ring.push_back(one);
                        while !reuse && ring.len() > 12 {
                            ring.pop_front();
                        }
                        n += 1;
                        let due = std::time::Duration::from_secs_f64(f64::from(n) / f64::from(rate));
                        std::thread::sleep(due.saturating_sub(began.elapsed()));
                    }
                    took
                })
            });
            let work = |what: u32| {
                let (stop, texture, views) = (&stop, &texture, &views);
                s.spawn(move || {
                    let mut took = Vec::new();
                    let at = unsafe { views.GetCPUDescriptorHandleForHeapStart() };
                    while !stop.load(Relaxed) {
                        let t = std::time::Instant::now();
                        match what {
                            0 => {
                                // Memory of its own from the system, touched, and given back.
                                let mut v: Vec<u8> = Vec::with_capacity(2 << 20);
                                for i in (0..2 << 20).step_by(4096) {
                                    unsafe { v.as_mut_ptr().add(i).write_volatile(1) };
                                }
                                std::hint::black_box(&v);
                            }
                            1 => {
                                let d = D3D12_RESOURCE_DESC {
                                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                                    Width: 64 << 10,
                                    Height: 1,
                                    DepthOrArraySize: 1,
                                    MipLevels: 1,
                                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                                    ..Default::default()
                                };
                                let p = D3D12_HEAP_PROPERTIES {
                                    Type: D3D12_HEAP_TYPE_CUSTOM,
                                    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                                    MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                                    ..Default::default()
                                };
                                let mut b: Option<ID3D12Resource> = None;
                                unsafe { host.device.CreateCommittedResource(&p, D3D12_HEAP_FLAG_NONE, &d, D3D12_RESOURCE_STATE_COMMON, None, &mut b) }.unwrap();
                                drop(b);
                            }
                            _ => {
                                for i in 0..32usize {
                                    let to = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: at.ptr + i * 32 };
                                    unsafe { host.device.CreateShaderResourceView(texture, None, to) };
                                }
                            }
                        }
                        took.push(t.elapsed().as_secs_f64() * 1e3);
                        std::thread::sleep(std::time::Duration::from_micros(300));
                    }
                    took
                })
            };
            let hands: Vec<_> = (0..9).map(|i| (i % 3, work(i % 3))).collect();
            std::thread::sleep(std::time::Duration::from_secs(5));
            stop.store(true, Relaxed);
            for (what, h) in hands {
                let took = h.join().unwrap();
                match what {
                    0 => fresh.extend(took),
                    1 => small.extend(took),
                    _ => view.extend(took),
                }
            }
            if let Some(c) = churn {
                made = c.join().unwrap();
            }
        });
        println!("-- {name}");
        said("  2 MB of fresh memory touched", &mut fresh, 0.0);
        said("  a buffer of 64 KB made and let go", &mut small, 0.0);
        said("  32 views made", &mut view, 0.0);
        if !made.is_empty() {
            said("  the heap itself", &mut made, 0.0);
        }
    }
}

/// How long a thread of the highest priority waits for a lock that others take over and over: the standard lock as it is,
/// and one whose other takers step back while it waits.
#[test]
#[ignore = "a measurement"]
fn lockcrowd_cost() {
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
    use windows::Win32::System::Threading::*;
    let spin = |ns: u64| {
        let t = std::time::Instant::now();
        while (t.elapsed().as_nanos() as u64) < ns {
            std::hint::spin_loop();
        }
    };
    for (others, held, between) in [(4u32, 1000u64, 4000u64), (8, 1000, 4000), (12, 1000, 4000), (16, 1000, 4000), (12, 2000, 2000), (12, 300, 1000), (16, 5000, 5000)] {
        for polite in [false, true] {
            let lock = std::sync::Mutex::new(0u64);
            let wanted = AtomicU32::new(0);
            let stop = AtomicBool::new(false);
            let got = AtomicU64::new(0);
            let mut took = Vec::new();
            std::thread::scope(|s| {
                for _ in 0..others {
                    s.spawn(|| {
                        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
                        while !stop.load(Relaxed) {
                            if polite && wanted.load(Relaxed) != 0 {
                                let t = std::time::Instant::now();
                                while wanted.load(Relaxed) != 0 && t.elapsed().as_micros() < 50 {
                                    std::hint::spin_loop();
                                }
                            }
                            {
                                let mut g = lock.lock().unwrap();
                                *g += 1;
                                spin(held);
                            }
                            got.fetch_add(1, Relaxed);
                            spin(between);
                        }
                    });
                }
                let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
                std::thread::sleep(std::time::Duration::from_millis(50));
                let all = std::time::Instant::now();
                while all.elapsed().as_millis() < 700 {
                    let t = std::time::Instant::now();
                    if polite {
                        wanted.fetch_add(1, Relaxed);
                        let mut g = None;
                        while t.elapsed().as_micros() < 200 {
                            if let Ok(x) = lock.try_lock() {
                                g = Some(x);
                                break;
                            }
                            std::hint::spin_loop();
                        }
                        let g = g.unwrap_or_else(|| lock.lock().unwrap());
                        wanted.fetch_sub(1, Relaxed);
                        took.push(t.elapsed().as_secs_f64() * 1e3);
                        drop(g);
                    } else {
                        let g = lock.lock().unwrap();
                        took.push(t.elapsed().as_secs_f64() * 1e3);
                        drop(g);
                    }
                    spin(20_000);
                }
                stop.store(true, Relaxed);
                let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) };
            });
            said(&format!("{others} others, {held} ns in {between}{}", if polite { ", polite" } else { "" }), &mut took, 700.0);
        }
    }
}

/// What raising the calling thread's priority and putting it back costs; and how long a thread of the title's highest
/// priority waits for a lock that a thread of the lowest holds now and then, while thirteen others work in bursts: as it
/// is, with the holder at the workers' priority, and with the holder raised while it holds.
#[test]
#[ignore = "a measurement"]
fn holder_cost() {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use windows::Win32::System::Threading::*;
    let set = |p: THREAD_PRIORITY| {
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), p) };
    };
    let t = std::time::Instant::now();
    for _ in 0..100_000 {
        set(THREAD_PRIORITY_TIME_CRITICAL);
        set(THREAD_PRIORITY_NORMAL);
    }
    println!("raised and put back: {:.3} us", t.elapsed().as_secs_f64() * 1e6 / 1e5);
    let spin = |us: u64| {
        let t = std::time::Instant::now();
        while (t.elapsed().as_micros() as u64) < us {
            std::hint::spin_loop();
        }
    };
    for (burst_ms, name) in [(10u64, "bursts of 10 ms"), (40, "bursts of 40 ms")] {
        for (how, said_how) in [(0, "holders at 8"), (1, "holders at 10"), (2, "holders raised while they hold")] {
            let lock = std::sync::Mutex::new(0u64);
            let stop = AtomicBool::new(false);
            let burst = AtomicBool::new(false);
            let mut took = Vec::new();
            let bind = |mask: usize| {
                let _ = unsafe { SetThreadAffinityMask(GetCurrentThread(), mask) };
            };
            std::thread::scope(|s| {
                for _ in 0..15 {
                    s.spawn(|| {
                        bind(0x3FFF);
                        set(THREAD_PRIORITY_HIGHEST);
                        while !stop.load(Relaxed) {
                            if burst.load(Relaxed) {
                                spin(200);
                            } else {
                                std::thread::sleep(std::time::Duration::from_micros(500));
                            }
                        }
                    });
                }
                for i in 0..8 {
                    let (lock, stop, spin, set, bind) = (&lock, &stop, &spin, &set, &bind);
                    s.spawn(move || {
                        bind(if i < 5 { 0x3FFF } else { 0x3FC });
                        if how == 1 {
                            set(THREAD_PRIORITY_HIGHEST);
                        }
                        while !stop.load(Relaxed) {
                            if how == 2 {
                                set(THREAD_PRIORITY_TIME_CRITICAL);
                            }
                            {
                                let mut g = lock.lock().unwrap();
                                *g += 1;
                                spin(8);
                            }
                            if how == 2 {
                                set(THREAD_PRIORITY_NORMAL);
                            }
                            spin(90);
                        }
                    });
                }
                s.spawn(|| {
                    set(THREAD_PRIORITY_TIME_CRITICAL);
                    while !stop.load(Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                        burst.store(true, Relaxed);
                        std::thread::sleep(std::time::Duration::from_millis(burst_ms));
                        burst.store(false, Relaxed);
                    }
                });
                bind(0x3FFF);
                set(THREAD_PRIORITY_TIME_CRITICAL);
                let all = std::time::Instant::now();
                while all.elapsed().as_millis() < 5000 {
                    let t = std::time::Instant::now();
                    drop(lock.lock().unwrap());
                    took.push(t.elapsed().as_secs_f64() * 1e3);
                    std::thread::sleep(std::time::Duration::from_micros(500));
                }
                stop.store(true, Relaxed);
                set(THREAD_PRIORITY_NORMAL);
                bind(0xFFFF);
            });
            let long = took.iter().filter(|t| **t > 5.0).count();
            said(&format!("{name}, {said_how}: {long} waits over 5 ms"), &mut took, 5000.0);
        }
    }
}
