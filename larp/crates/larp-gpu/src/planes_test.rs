//! The last step on this machine's card (geneva, 26 Dec 2026).
use super::*;
use windows::core::Interface;

/// `pixels`, `[w, h]` of them, laid into a picture of `to`: finished at its own size first, then enlarged, by the pass's own
/// commands; and the picture finished at its own size.
fn laid(pixels: &[[u8; 4]], [w, h]: [u32; 2], to: [u32; 2]) -> (Vec<[u8; 4]>, Vec<[u8; 4]>) {
    let host = crate::host::host().expect("graphics device");
    let device = &host.device;
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let row = |w: u32| (w as usize * 4).next_multiple_of(256);
    // SAFETY: plain use of the device, every object alive to the end of the wait; mapped memory read and written within.
    unsafe {
        let made = |heap, dimension, width: u64, height: u32, format, layout, flags, state| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: dimension,
                Width: width,
                Height: height,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: layout,
                Flags: flags,
                ..Default::default()
            };
            let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
            let mut made: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made).unwrap();
            made.unwrap()
        };
        let texture = |[w, h]: [u32; 2], flags, state| {
            made(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DIMENSION_TEXTURE2D, u64::from(w), h, format, D3D12_TEXTURE_LAYOUT_UNKNOWN, flags, state)
        };
        let buffer = |heap, bytes: usize, state| {
            let (dimension, layout) = (D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_TEXTURE_LAYOUT_ROW_MAJOR);
            made(heap, dimension, bytes as u64, 1, DXGI_FORMAT_UNKNOWN, layout, D3D12_RESOURCE_FLAG_NONE, state)
        };
        let plane = texture([w, h], D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let back = texture(to, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_RENDER_TARGET);
        let sent = buffer(D3D12_HEAP_TYPE_UPLOAD, row(w) * h as usize, D3D12_RESOURCE_STATE_GENERIC_READ);
        let read = [[w, h], to].map(|[w, h]| buffer(D3D12_HEAP_TYPE_READBACK, row(w) * h as usize, D3D12_RESOURCE_STATE_COPY_DEST));
        let mut at = std::ptr::null_mut();
        sent.Map(0, None, Some(&mut at)).unwrap();
        for y in 0..h as usize {
            at.cast::<u8>().add(y * row(w)).cast::<[u8; 4]>().copy_from_nonoverlapping(pixels[y * w as usize..].as_ptr(), w as usize);
        }
        let direct = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: direct, ..Default::default() }).unwrap();
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(direct).unwrap();
        let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, direct, &allocator, None).unwrap();
        let picture = |t: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(t),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let rows = |b: &ID3D12Resource, [w, h]: [u32; 2]| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(b),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: w, Height: h, Depth: 1, RowPitch: row(w) as u32 },
                },
            },
        };
        let (target, copied, shown) =
            (D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list.CopyTextureRegion(&picture(&plane), 0, 0, 0, &rows(&sent, [w, h]), None);
        list.ResourceBarrier(&[crate::host::transition(&plane, D3D12_RESOURCE_STATE_COPY_DEST, shown)]);
        let own = finished(host, &list, &plane, [w, h], format).expect("a finished picture");
        assert!(record(host, &list, &back, to, format, &own, format, How::Fit));
        list.ResourceBarrier(&[crate::host::transition(&own, shown, copied), crate::host::transition(&back, target, copied)]);
        list.CopyTextureRegion(&rows(&read[0], [w, h]), 0, 0, 0, &picture(&own), None);
        list.CopyTextureRegion(&rows(&read[1], to), 0, 0, 0, &picture(&back), None);
        list.ResourceBarrier(&[crate::host::transition(&own, copied, shown)]);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        fence.SetEventOnCompletion(1, windows::Win32::Foundation::HANDLE::default()).unwrap();
        assert!(device.GetDeviceRemovedReason().is_ok());
        let sizes = [[w, h], to];
        let out = sizes.iter().zip(&read).map(|(&[w, h], b)| {
            let mut at = std::ptr::null_mut();
            b.Map(0, None, Some(&mut at)).unwrap();
            (0..h as usize).flat_map(|y| std::slice::from_raw_parts(at.cast::<u8>().add(y * row(w)).cast::<[u8; 4]>(), w as usize).to_vec()).collect::<Vec<_>>()
        });
        let [own, back] = <[Vec<[u8; 4]>; 2]>::try_from(out.collect::<Vec<_>>()).unwrap();
        (own, back)
    }
}

#[test]
#[ignore = "requires a local graphics device"]
fn a_picture_is_enlarged_to_the_window_and_only_its_detail_made_clearer() {
    // (The settings are those of the process: this test is run alone.)
    let asked = larp_core::config::Profile { last_smooth: Some(0.75), last_sharp: Some(0.9), ..Default::default() };
    larp_core::config::install(asked).expect("run alone");
    let (size, to) = ([192u32, 108u32], [300u32, 169u32]);
    let of = |f: &dyn Fn(u32, u32) -> [u8; 4]| (0..size[1]).flat_map(|y| (0..size[0]).map(move |x| (x, y))).map(|(x, y)| f(x, y)).collect::<Vec<_>>();
    // One colour stays that colour in every texel, to the border.
    let (own, back) = laid(&of(&|_, _| [40, 90, 200, 255]), size, to);
    assert!(own.iter().chain(&back).all(|p| *p == [40, 90, 200, 255]), "{:?} {:?}", own[0], back[0]);
    // A slope stays one: each texel of the larger picture has what a straight line gives there.
    let (_, back) = laid(&of(&|x, y| [(x + 20) as u8, (y + 60) as u8, 100, 255]), size, to);
    for (i, p) in back.iter().enumerate() {
        let (x, y) = ((i as u32 % to[0]) as f32, (i as u32 / to[0]) as f32);
        let at = [(x + 0.5) * 192.0 / 300.0 - 0.5 + 20.0, (y + 0.5) * 108.0 / 169.0 - 0.5 + 60.0];
        // (At the border the four texels end.)
        let inside = (3.0..297.0).contains(&x) && (3.0..166.0).contains(&y);
        assert!(!inside || (0..2).all(|c| (f32::from(p[c]) - at[c]).abs() < 1.6), "{x} {y} {p:?} {at:?}");
    }
    // Faint stripes grow stronger and keep their middle; a texel alone among its neighbours half as much.
    let faint = |on: bool| if on { [104u8, 104, 104, 255] } else { [100, 100, 100, 255] };
    let (stripes, _) = laid(&of(&|x, _| faint(x / 2 % 2 == 0)), size, to);
    let row = &stripes[50 * 192 + 40..][..8];
    let (low, high) = (row.iter().map(|p| p[0]).min().unwrap(), row.iter().map(|p| p[0]).max().unwrap());
    assert!(high >= 105 && low <= 99 && (i32::from(high) + i32::from(low) - 204).abs() <= 1, "{row:?}");
    let (alone, _) = laid(&of(&|x, y| faint(x == 90 && y == 50)), size, to);
    let grain = alone[50 * 192 + 90][0];
    assert!((104..=107).contains(&grain), "{grain}");
}
