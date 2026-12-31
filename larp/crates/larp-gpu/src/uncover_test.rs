use super::*;
use windows::core::Interface;

/// This machine's card with one list, for tests of passes by themselves.
pub(crate) struct Card {
    pub device: ID3D12Device,
    pub list: ID3D12GraphicsCommandList,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    fence: ID3D12Fence,
    ran: u64,
    /// What the list open now copies from.
    sent: Vec<ID3D12Resource>,
}

impl Card {
    pub fn new() -> Card {
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        // SAFETY: plain creation of a device of our own and its objects.
        unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(None, windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0, &mut device).unwrap();
            let device = device.unwrap();
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() }).unwrap();
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind).unwrap();
            let list = device.CreateCommandList(0, kind, &allocator, None).unwrap();
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            Card { device, list, queue, allocator, fence, ran: 0, sent: Vec::new() }
        }
    }

    fn resource(&self, heap: D3D12_HEAP_TYPE, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    }

    fn buffer(&self, heap: D3D12_HEAP_TYPE, bytes: usize, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        self.resource(heap, &desc, state)
    }

    /// A texture in the state compute programs read in.
    pub fn texture(&self, [w, h]: [u32; 2], format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(w),
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: flags,
            ..Default::default()
        };
        self.resource(D3D12_HEAP_TYPE_DEFAULT, &desc, READ)
    }

    fn places(t: &ID3D12Resource, b: &ID3D12Resource, format: DXGI_FORMAT, texel: usize) -> [D3D12_TEXTURE_COPY_LOCATION; 2] {
        // SAFETY: a live texture; borrowed pointers the locations never release.
        unsafe {
            let d = t.GetDesc();
            [
                D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(t),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                },
                D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(b),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                            Offset: 0,
                            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                                Format: format,
                                Width: d.Width as u32,
                                Height: d.Height,
                                Depth: 1,
                                RowPitch: (d.Width as usize * texel).next_multiple_of(256) as u32,
                            },
                        },
                    },
                },
            ]
        }
    }

    /// Copies `texels`, line by line, into `t` (its first plane), a texel as `format` has it.
    pub fn fill<T: Copy>(&mut self, t: &ID3D12Resource, format: DXGI_FORMAT, texels: &[T]) {
        // SAFETY: an open list, live resources, writes within the mapped memory.
        unsafe {
            let d = t.GetDesc();
            let (w, h, texel) = (d.Width as usize, d.Height as usize, size_of::<T>());
            assert_eq!(texels.len(), w * h);
            let row = (w * texel).next_multiple_of(256);
            let sent = self.buffer(D3D12_HEAP_TYPE_UPLOAD, row * h, D3D12_RESOURCE_STATE_GENERIC_READ);
            let mut at = std::ptr::null_mut();
            sent.Map(0, None, Some(&mut at)).unwrap();
            for y in 0..h {
                at.cast::<u8>().add(y * row).cast::<T>().copy_from_nonoverlapping(texels[y * w..].as_ptr(), w);
            }
            let [to, from] = Card::places(t, &sent, format, texel);
            self.list.ResourceBarrier(&[crate::host::transition(t, READ, D3D12_RESOURCE_STATE_COPY_DEST)]);
            self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            self.list.ResourceBarrier(&[crate::host::transition(t, D3D12_RESOURCE_STATE_COPY_DEST, READ)]);
            self.sent.push(sent);
        }
    }

    /// Runs the list, waits for its end and opens it again.
    pub fn run(&mut self) {
        // SAFETY: an open list of this card's; nothing of it is touched until the fence is reached.
        unsafe {
            self.list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(self.list.cast().unwrap())]);
            self.ran += 1;
            self.queue.Signal(&self.fence, self.ran).unwrap();
            let began = std::time::Instant::now();
            while self.fence.GetCompletedValue() < self.ran {
                assert!(began.elapsed().as_secs() < 10, "the card did not finish");
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            self.device.GetDeviceRemovedReason().unwrap();
            self.allocator.Reset().unwrap();
            self.list.Reset(&self.allocator, None).unwrap();
        }
        self.sent.clear();
    }

    /// What `t` holds once everything recorded has run, a texel as `format` has it.
    pub fn read<T: Copy + Default>(&mut self, t: &ID3D12Resource, format: DXGI_FORMAT) -> Vec<T> {
        // SAFETY: as in `fill`; read after the list has run.
        unsafe {
            let d = t.GetDesc();
            let (w, h, texel) = (d.Width as usize, d.Height as usize, size_of::<T>());
            let row = (w * texel).next_multiple_of(256);
            let back = self.buffer(D3D12_HEAP_TYPE_READBACK, row * h, D3D12_RESOURCE_STATE_COPY_DEST);
            let [from, to] = Card::places(t, &back, format, texel);
            self.list.ResourceBarrier(&[crate::host::transition(t, READ, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            self.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            self.list.ResourceBarrier(&[crate::host::transition(t, D3D12_RESOURCE_STATE_COPY_SOURCE, READ)]);
            self.run();
            let mut at = std::ptr::null_mut();
            back.Map(0, None, Some(&mut at)).unwrap();
            let mut out = vec![T::default(); w * h];
            for y in 0..h {
                out[y * w..][..w]
                    .as_mut_ptr()
                    .copy_from_nonoverlapping(at.cast::<u8>().add(y * row).cast::<T>(), w);
            }
            out
        }
    }
}

const W: usize = 96;
const H: usize = 64;

/// The mask of a picture of `depth` and `motion` (and the title's own mask), the depth in a texture of
/// `format`.
fn mask_of(card: &mut Card, format: DXGI_FORMAT, depth: &[f32], motion: &[[f32; 2]], reactive: Option<&[u8]>) -> Vec<u8> {
    let size = [W as u32, H as u32];
    let kind = if format == DXGI_FORMAT_R32_FLOAT { D3D12_RESOURCE_FLAG_NONE } else { D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL };
    let near = card.texture(size, format, kind);
    let moved = card.texture(size, DXGI_FORMAT_R32G32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    card.fill(&near, if format == DXGI_FORMAT_R32_FLOAT { format } else { DXGI_FORMAT_R32_TYPELESS }, depth);
    card.fill(&moved, DXGI_FORMAT_R32G32_FLOAT, motion);
    let share = reactive.map(|r| {
        let t = card.texture(size, DXGI_FORMAT_R8_UNORM, D3D12_RESOURCE_FLAG_NONE);
        card.fill(&t, DXGI_FORMAT_R8_UNORM, r);
        t
    });
    let pass = Pass::new(&card.device).unwrap();
    let ours = pass.ours(&card.device, size).unwrap();
    // (The motion vectors here are of half texels: the scale is heeded.)
    let frame = Frame { depth: &near, motion: &moved, reactive: share.as_ref(), size, scale: [2.0, 2.0] };
    let formats = [crate::fog::depth_view(format).unwrap(), DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R8_UNORM];
    for _ in 0..3 {
        pass.commands(&card.device, &card.list, &frame, formats, &ours);
    }
    card.read(&ours.mask, DXGI_FORMAT_R8_UNORM)
}

/// A near bar has moved left off a far wall: marked is where it stood, and what came in from outside,
/// and nothing else; the title's own mask lies over it. Run by hand (`--ignored`).
#[test]
#[ignore = "needs the card"]
fn marked_is_what_the_bar_has_left() {
    let mut card = Card::new();
    for format in [DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G8X24_TYPELESS] {
        let bar = |x: usize| (30..38).contains(&x);
        let (mut depth, mut motion, mut share) = (vec![0f32; W * H], vec![[0f32; 2]; W * H], vec![0u8; W * H]);
        for i in 0..W * H {
            let (x, y) = (i % W, i / W);
            depth[i] = if bar(x) { 0.05 } else { 0.001 };
            motion[i] = if bar(x) { [6.0, 0.0] } else if x >= 90 { [10.0, 0.0] } else { [0.0, 0.0] };
            share[i] = if x < 10 && y < 10 { 128 } else { 0 };
        }
        for given in [None, Some(&share[..])] {
            let mask = mask_of(&mut card, format, &depth, &motion, given);
            for i in 0..W * H {
                let (x, y) = (i % W, i / W);
                let doubt = if (42..50).contains(&x) || x >= 90 { 255 } else if given.is_some() { share[i] } else { 0 };
                assert_eq!(mask[i], doubt, "format {} at {x},{y}", format.0);
            }
        }
    }
}

/// A floor seen at a low angle, whose lines lie ever farther apart in depth, slides by and is marked
/// nowhere but at the rim it comes in by.
#[test]
#[ignore = "needs the card"]
fn a_floor_sliding_by_is_not_marked() {
    let mut card = Card::new();
    for moved in [[0.0f32, 1.7], [0.35, 0.0], [-2.2, 0.8], [0.0, -1.7]] {
        let depth: Vec<f32> = (0..W * H).map(|i| 0.002 * ((i / W) as f32 + 0.5)).collect();
        let mask = mask_of(&mut card, DXGI_FORMAT_R32_FLOAT, &depth, &vec![moved; W * H], None);
        for (i, m) in mask.iter().enumerate() {
            let (x, y) = ((i % W) as f32 + 2.0 * moved[0], (i / W) as f32 + 2.0 * moved[1]);
            let outside = x < -0.5 || y < -0.5 || x > W as f32 - 0.5 || y > H as f32 - 0.5;
            assert_eq!(*m, if outside { 255 } else { 0 }, "moved {moved:?} at {},{}", i % W, i / W);
        }
    }
}
