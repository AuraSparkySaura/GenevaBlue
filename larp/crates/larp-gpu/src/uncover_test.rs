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
    let frame = Frame { depth: &near, motion: &moved, reactive: share.as_ref(), size, scale: [2.0, 2.0], reset: true, seen: None };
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

/// The size of the two tests below: of the game's shape, and the ground's rows near enough to each other.
const WIDE: usize = 480;
const HIGH: usize = 272;

/// The mask of the second of two pictures, each its depth, its motion vectors in texels and its camera.
fn mask_after(card: &mut Card, pictures: [(&[f32], &[[f32; 2]], Option<crate::dlssfg::Seen>); 2]) -> Vec<u8> {
    let size = [WIDE as u32, HIGH as u32];
    let pass = Pass::new(&card.device).unwrap();
    let ours = pass.ours(&card.device, size).unwrap();
    let formats = [DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R8_UNORM];
    let mut held = Vec::new();
    for (i, (depth, motion, seen)) in pictures.into_iter().enumerate() {
        let near = card.texture(size, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
        let moved = card.texture(size, DXGI_FORMAT_R32G32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
        card.fill(&near, DXGI_FORMAT_R32_FLOAT, depth);
        card.fill(&moved, DXGI_FORMAT_R32G32_FLOAT, motion);
        let frame = Frame { depth: &near, motion: &moved, reactive: None, size, scale: [1.0, 1.0], reset: i == 0, seen };
        pass.commands(&card.device, &card.list, &frame, formats, &ours);
        held.push((near, moved));
    }
    card.read(&ours.mask, DXGI_FORMAT_R8_UNORM)
}

const PLANES: [f32; 2] = [10000.0, 0.05];
const FOV: f32 = 0.9;

/// A camera a metre and a half above the ground, `ahead` metres on its way and turned by `turn`.
fn camera(ahead: f32, turn: f32) -> crate::dlssfg::Camera {
    let (s, c) = turn.sin_cos();
    crate::dlssfg::Camera {
        matrix: [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [300.0, 1.5, 70.0 - ahead, 1.0]],
        near: PLANES[1],
        far: PLANES[0],
        fov_degrees: FOV.to_degrees(),
        aspect: WIDE as f32 / HIGH as f32,
    }
}

/// What has left the picture is marked where it stood, with the camera known and without; a second picture in which nothing moved is
/// marked nowhere.
#[test]
#[ignore = "needs the card"]
fn marked_is_where_something_stood_that_is_gone() {
    let mut card = Card::new();
    let still = vec![[0f32; 2]; WIDE * HIGH];
    let wall = vec![0.002f32; WIDE * HIGH];
    let pole: Vec<f32> = (0..WIDE * HIGH).map(|i| if i % WIDE < 9 || (50..60).contains(&(i % WIDE)) { 0.02 } else { 0.002 }).collect();
    let seen = crate::dlssfg::Seen::of(&camera(0.0, 0.3), PLANES, FOV, true);
    assert!(seen.is_some());
    for seen in [None, seen] {
        let mask = mask_after(&mut card, [(&pole, &still, seen), (&wall, &still, seen)]);
        for (i, m) in mask.iter().enumerate() {
            let x = i % WIDE;
            assert_eq!(*m, if x < 9 || (50..60).contains(&x) { 255 } else { 0 }, "camera {} at {x},{}", seen.is_some(), i / WIDE);
        }
        let mask = mask_after(&mut card, [(&pole, &still, seen), (&pole, &still, seen)]);
        assert!(mask.iter().all(|m| *m == 0), "camera {}: nothing moved", seen.is_some());
    }
}

/// The camera drives forward behind a car: of the ground, which stands still, just what the car stood before a picture ago is marked,
/// though that ground was farther off then than the car is now. And a turn on the spot marks only what comes in.
#[test]
#[ignore = "needs the card"]
fn marked_is_the_ground_from_under_the_car() {
    let mut card = Card::new();
    let (tan, aspect) = ((FOV / 2.0).tan(), WIDE as f32 / HIGH as f32);
    let nearness = |z: f32| (PLANES[1] * PLANES[0] / z - PLANES[1]) / (PLANES[0] - PLANES[1]);
    let car = |x: usize, y: usize| (150..330).contains(&x) && (120..245).contains(&y);
    const REAR: f32 = 3.7;
    for (ahead, turn) in [(1.4f32, 0.0f32), (0.0, 0.05), (1.4, -0.03), (-0.6, 0.0)] {
        // The ground's texels: how far each is, and where it was with the camera before.
        let distance = |y: usize| {
            let up = (1.0 - 2.0 * (y as f32 + 0.5) / HIGH as f32) * tan;
            if up < -1e-4 { (1.5 / -up).min(9000.0) } else { 9000.0 }
        };
        let picture = |_: usize| (0..WIDE * HIGH).map(|i| nearness(if car(i % WIDE, i / WIDE) { REAR } else { distance(i / WIDE) })).collect::<Vec<f32>>();
        let (s, c) = turn.sin_cos();
        let past = |x: usize, y: usize| {
            let z = distance(y);
            let (vx, vy) = ((2.0 * (x as f32 + 0.5) / WIDE as f32 - 1.0) * tan * aspect * z, (1.0 - 2.0 * (y as f32 + 0.5) / HIGH as f32) * tan * z);
            // To the world (the camera looks down its negative third axis), from there to the camera before: at the start, not turned.
            let (wx, wz) = (c * vx - s * z, -s * vx - c * z - ahead);
            let before = -wz;
            [(wx / (before * tan * aspect) + 1.0) / 2.0 * WIDE as f32 - 0.5, (1.0 - vy / (before * tan)) / 2.0 * HIGH as f32 - 0.5]
        };
        let motion: Vec<[f32; 2]> = (0..WIDE * HIGH)
            .map(|i| {
                let (x, y) = (i % WIDE, i / WIDE);
                let p = past(x, y);
                if car(x, y) { [0.0; 2] } else { [p[0] - x as f32, p[1] - y as f32] }
            })
            .collect();
        let seen = |ahead, turn| crate::dlssfg::Seen::of(&camera(ahead, turn), PLANES, FOV, true);
        let (first, second) = (seen(0.0, 0.0), seen(ahead, turn));
        assert!(first.is_some() && second.is_some());
        let none = vec![[0f32; 2]; WIDE * HIGH];
        let (one, two) = (picture(0), picture(1));
        let mask = mask_after(&mut card, [(&one, &none, first), (&two, &motion, second)]);
        let (mut marked, mut free) = (0, 0);
        for (i, m) in mask.iter().enumerate() {
            let (x, y) = (i % WIDE, i / WIDE);
            let [u, v] = past(x, y);
            // (The car moves by itself: the first way, which also marks it where ground that is nearer than it now was behind it.)
            if car(x, y) {
                continue;
            }
            if u < -0.5 || v < -0.5 || u > WIDE as f32 - 0.5 || v > HIGH as f32 - 0.5 {
                assert_eq!(*m, 255, "{ahead} {turn}: from outside at {x},{y}");
                continue;
            }
            // (At the car's rim the nearest around is meant, and half a texel is neither.)
            let rim = (149..331).contains(&x) && (119..246).contains(&y);
            let (inside, clear) = ((151.0..328.0).contains(&u) && (121.0..243.0).contains(&v), !(149.0..331.0).contains(&u) || !(119.0..246.0).contains(&v));
            if !rim && inside && distance(y) + ahead > REAR * 1.1 {
                assert_eq!(*m, 255, "{ahead} {turn}: covered a picture ago at {x},{y} (from {u:.1},{v:.1})");
                marked += 1;
            } else if clear {
                assert_eq!(*m, 0, "{ahead} {turn}: seen a picture ago at {x},{y} (from {u:.1},{v:.1})");
                free += 1;
            }
        }
        assert!(free > 50_000 && (ahead <= 0.0 || marked > 1500), "{ahead} {turn}: {marked} marked, {free} free");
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
