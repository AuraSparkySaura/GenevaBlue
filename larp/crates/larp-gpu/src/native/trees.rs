//! The far trees near to far on the card (`native.hlsl`, `trees`), over trees made up here: two rows of the same draws, one
//! as `corners` makes them, one that `trees` puts in order behind that. The second has the triangles of the first, each
//! once, and from one tree to the next the distance rises. A draw whose model is not made of cards, and one of no trees,
//! stays as it was. And what the card counts for the log is so.

use std::collections::{BTreeMap, HashSet};

use windows::Win32::Graphics::Dxgi::Common::*;

use super::*;

/// The heap slots of the made-up buffers.
const LISTS: u32 = 5;
const MODELS_AT: u32 = 3;
const COPIES: u32 = 7;
const THINGS: u32 = 9;
const BOXES: u32 = 11;
const SHOWN: u32 = 13;
const STAND: u32 = 15;
const VIEWS: u32 = 17;
const NAMES: u32 = 19;
/// The byte, in the lists, of the table that all draws share, and of the first one's own.
const SHARED: u32 = 0x40;
const OWN: u32 = 0x1000;
const OWN_BYTES: u32 = 0x80;
const DRAWS: u32 = 200;
/// Where the second row's groups begin.
const BEHIND: u32 = 20_000;

struct Dice(u64);
impl Dice {
    fn word(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 24) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        self.word() % n
    }

    fn words(&mut self, n: u32) -> Vec<u32> {
        (0..n).map(|_| self.word()).collect()
    }
}

/// A draw made up here.
struct Draw {
    /// Its model ([`model`]), the copies a group as a power of two, its groups, the flags the title would give it.
    kind: u32,
    k: u32,
    x: u32,
    flags: u32,
    /// The copies there are.
    copies: u32,
    /// The first of its numbers in the list of shown trees, its box and its view.
    shown: u32,
    frame: u32,
    view: u32,
}

impl Draw {
    /// Whether it is put in order: a model of sixteen cards, one or two copies a group, and there are some.
    fn sorted(&self) -> bool {
        matches!(self.kind, 0 | 4) && self.k < 2 && self.copies != 0
    }
}

/// The made-up memory by heap slot, which of its model's vertices each corner of a kind is, and the draws.
struct Woods {
    raw: BTreeMap<u32, Vec<u32>>,
    vertices: Vec<[u16; 64]>,
    draws: Vec<Draw>,
}

/// A model from word `kind` * 0x400 + 4 on: 0 sixteen cards, 1 the same with a triangle over two of them, 2 the same in two
/// meshlets, 3 eight cards, 4 sixteen cards in another order than their triangles. Which vertex each of its corners is.
fn model(kind: u32, words: &mut [u32], dice: &mut Dice) -> [u16; 64] {
    let at = kind as usize * 0x400 + 4;
    let (meshlets, np): (u32, u32) = (if kind == 2 { 2 } else { 1 }, if kind == 3 { 16 } else { 32 });
    // (The triangles lie behind the meshlets and the vertices' numbers `GAP` words behind those; a meshlet's own begin
    // somewhere in each.)
    const GAP: u32 = 90;
    let (triangle, vertex) = (5 + dice.below(20), 7 + dice.below(30));
    words[at] = meshlets | dice.below(1 << 15) << 17;
    words[at + 1] = GAP;
    for i in 0..meshlets as usize {
        words[at + 3 + i * 4] = 63 | (np - 1) << 7 | dice.below(1 << 16) << 16;
        words[at + 4 + i * 4] = triangle << 16 | vertex;
    }
    let mut order: [u16; 16] = std::array::from_fn(|c| c as u16);
    if kind == 4 {
        for c in (1..16).rev() {
            order.swap(c, dice.below(c as u32 + 1) as usize);
        }
    }
    let vertices: [u16; 64] = std::array::from_fn(|c| order[c / 4] * 4 + (c % 4) as u16);
    let triangles = at + 3 + meshlets as usize * 4;
    for (c, v) in vertices.iter().enumerate() {
        let half = (triangles + GAP as usize) * 2 + vertex as usize + c;
        let shift = half % 2 * 16;
        words[half / 2] = (words[half / 2] & !(0xFFFF_u32 << shift)) | (u32::from(*v) << shift);
    }
    for p in 0..np {
        let q = p / 2 * 4;
        let mut t = if p % 2 == 0 { [q, q + 1, q + 2] } else { [q + 2, q + 1, q + 3] };
        if kind == 1 && p == 9 {
            t[2] = (q + 9) & 63;
        }
        words[triangles + (triangle + p) as usize] = t[0] | t[1] << 7 | t[2] << 14 | dice.below(1 << 11) << 21;
    }
    vertices
}

impl Woods {
    fn new(dice: &mut Dice) -> Woods {
        let mut models = dice.words(5 * 0x400 + 4);
        let vertices = (0..5).map(|kind| model(kind, &mut models, dice)).collect();
        let mut lists = dice.words((OWN + DRAWS * OWN_BYTES) / 4);
        let mut name = |entry: u32, slot: u32, at: u32| lists[entry as usize / 4..][..2].copy_from_slice(&[slot, at]);
        name(SHARED + 688, COPIES, 64);
        name(SHARED + 712, THINGS, 32);
        name(SHARED + 232, BOXES, 16);
        let (mut copies, mut things, mut names) = (dice.words(1024), dice.words(8 + 300 * 12), dice.words(DRAWS * 4 + 8));
        let mut boxes = dice.words(4 + 32 * 16);
        for frame in boxes[4..].chunks_mut(16) {
            for corner in &mut frame[..3] {
                *corner = (dice.below(8001) as f32 - 4000.0).to_bits();
            }
            for side in &mut frame[3..6] {
                *side = ((40 + dice.below(900)) as f32).to_bits();
            }
        }
        // (The numbers that give a position its w, of view 3 none, as of one that looks at all from the same distance; and its own
        // place, in two signed halves of a word how many times 32 go to the first two numbers. They lie closer than they are long.)
        let mut views = dice.words(65 * 64);
        for view in 0..64 {
            let of = &mut views[view * 64..][..104];
            for side in 0..3 {
                let number = if view == 3 { 0.0 } else { (dice.below(2001) as f32 - 1000.0) / 1000.0 };
                of[91 + side * 4] = number.to_bits();
                of[52 + side] = (dice.below(3200) as f32 / 100.0).to_bits();
            }
            let halves = [0; 2].map(|_| (dice.below(201) + 65_436) & 65_535);
            of[55] = halves[0] | halves[1] << 16;
            of[103] = (dice.below(100) as f32 / 10.0).to_bits();
        }
        let mut shown = Vec::new();
        let mut draws = Vec::new();
        let mut view = 0;
        for i in 0..DRAWS {
            let kind = match (i % 5, i % 2) {
                (4, _) => dice.below(5),
                (_, 1) => 0,
                _ => 4,
            };
            let k = match i % 7 {
                3 => 0,
                6 if i % 2 == 0 => 2,
                _ => 1,
            };
            let x = match i {
                5 => LARGEST,
                50 => 700,
                _ if i % 25 == 9 => 0,
                _ => 1 + dice.below(40),
            };
            let room = x << k;
            // (More than there is room for, as many, one fewer, none; and the number not said at all.)
            let many = match i % 4 {
                _ if i % 40 == 12 => 0,
                0 => room + dice.below(9),
                1 => room,
                _ => room.saturating_sub(dice.below(2)),
            };
            let (said, place) = (i % 33 != 20, 100 + i * 3);
            copies[16 + place as usize] = many << 15 | dice.below(1 << 15);
            let (thing, frame) = (i * 37 % 300, dice.below(32));
            // (Three draws out of four follow one of the same view.)
            view = match i {
                7 => 3,
                _ if i % 4 == 0 => dice.below(64),
                _ => view,
            };
            names[i as usize * 4 + 5] = thing;
            things[8 + thing as usize * 12 + 2] = frame << 16 | dice.below(1 << 16);
            let own = OWN + i * OWN_BYTES;
            name(own + 8, NAMES, i * 16);
            name(own + 16, STAND, 48);
            name(own + 24, MODELS_AT, kind * 0x1000 + 16);
            name(own + 40, SHOWN, shown.len() as u32 * 4);
            name(own + 56, VIEWS, view * 256);
            draws.push(Draw {
                kind,
                k,
                x,
                flags: k << 29 | u32::from(said) << 27 | place,
                copies: if k == 0 { x } else if said { room.min(many) } else { 0 },
                shown: shown.len() as u32,
                frame,
                view,
            });
            // (One tree in eight is none the memory has.)
            shown.extend((0..room * 16).map(|_| {
                let tree = if dice.below(8) == 0 { dice.below(1 << 16) } else { dice.below(4096) };
                tree | dice.below(1 << 16) << 16
            }));
        }
        let stand = dice.words(12 + 4096 * 4);
        let raw = [
            (LISTS, lists),
            (MODELS_AT, models),
            (COPIES, copies),
            (THINGS, things),
            (BOXES, boxes),
            (SHOWN, shown),
            (STAND, stand),
            (VIEWS, views),
            (NAMES, names),
        ];
        Woods { raw: raw.into(), vertices, draws }
    }

    fn word(&self, slot: u32, at: u32) -> u32 {
        self.raw[&slot].get(at as usize / 4).copied().unwrap_or(0)
    }

    /// The sides of the box of draw `w`'s trees along its view, and how far the corner of its smallest numbers stands.
    fn frame(&self, w: &Draw) -> ([f64; 3], f64) {
        let float = |slot: u32, at: u32| f64::from(f32::from_bits(self.word(slot, at)));
        let (frame, view) = (16 + w.frame * 64, w.view * 256);
        let halves = self.word(VIEWS, view + 220);
        let more = [f64::from(halves as i16), f64::from((halves >> 16) as i16), 0.0].map(|n| n * 32.0);
        let (mut sides, mut corner) = ([0.0; 3], float(VIEWS, view + 412));
        for (i, side) in (0u32..).zip(&mut sides) {
            let row = float(VIEWS, view + 364 + i * 16);
            *side = float(BOXES, frame + 12 + i * 4) * row;
            corner += (float(BOXES, frame + i * 4) - float(VIEWS, view + 208 + i * 4) - more[i as usize]) * row;
        }
        (sides, corner)
    }

    /// How far the nearest and the farthest corner of that box stand.
    fn reach(&self, w: &Draw) -> [f64; 2] {
        let (sides, corner) = self.frame(w);
        [f64::min, f64::max].map(|of| corner + sides.iter().map(|side| of(*side, 0.0)).sum::<f64>())
    }

    /// How far the tree of number `number` in draw `w`'s list stands, as the title's vertex program has it for one that is no
    /// more than a point.
    fn way(&self, w: &Draw, number: u32) -> f64 {
        let (sides, corner) = self.frame(w);
        let tree = self.word(SHOWN, (w.shown + number) * 4) & 65535;
        let (xy, z) = (self.word(STAND, 48 + tree * 16), self.word(STAND, 52 + tree * 16));
        let parts = [xy & 65535, xy >> 16, z & 65535];
        corner + sides.iter().zip(parts).map(|(side, part)| side * f64::from(part) / 65535.0).sum::<f64>()
    }
}

#[test]
#[ignore = "D3D12 device, no game or cached shader input"]
fn the_card_puts_far_trees_near_to_far() {
    let mut dice = Dice(0x0F1E_2D3C_4B5A_6978);
    let woods = Woods::new(&mut dice);
    let host = crate::host::host().expect("a card");
    let d = &host.device;
    // SAFETY: plain use of a device; every object lives to the end of the wait.
    unsafe {
        let queue: ID3D12CommandQueue =
            d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let upload = |words: &[u32]| {
            let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Bind, size_of_val(words) as u64).unwrap();
            std::ptr::copy_nonoverlapping(words.as_ptr().cast::<u8>(), data, size_of_val(words));
            buffer
        };
        let heap: ID3D12DescriptorHeap = d
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let step = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let mut kept = Vec::new();
        for (slot, words) in &woods.raw {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: 0,
                        NumElements: words.len() as u32,
                        StructureByteStride: 0,
                        Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                    },
                },
            };
            let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap.GetCPUDescriptorHandleForHeapStart().ptr + *slot as usize * step };
            let buffer = upload(words);
            d.CreateShaderResourceView(&buffer, Some(&desc), at);
            kept.push(buffer);
        }

        // The same draws twice, a third with groups the title gives, the others of records.
        let records: Vec<u32> = woods.draws.iter().flat_map(|w| [w.x, 1, 1]).collect();
        let records = upload(&records);
        let mut lists = [Natives::default(), Natives::default()];
        let mut args = [Vec::new(), Vec::new()];
        for (i, w) in (0u32..).zip(&woods.draws) {
            let of = Model { numbers: TREES_NUMBERS, lists: 0, words: 0, picks: [Some(0), Some(1), Some(2)], trees: true };
            let had = [(OWN + i * OWN_BYTES) << 2, SHARED << 2, w.flags];
            let groups = if i % 3 == 0 {
                Groups::Known(w.x)
            } else {
                Groups::Record { buffer: records.GetGPUVirtualAddress(), at: i * 12 }
            };
            for (natives, at) in lists.iter_mut().zip(&mut args) {
                let heaps = || ([Some(heap.clone()), None], 1);
                at.push(natives.add(&of, groups, (&had, LISTS), [7, 0], heaps, None).unwrap());
            }
        }
        // (As the trial flag has it, for the second ones alone.)
        for drawn in &mut lists[1].drawn {
            drawn.entry[0] |= NEAR_FIRST;
        }

        let pool = Pool::new(d, host.uav_buffer(crate::hostmem::Pool::Bind, SIZE).unwrap()).unwrap();
        assert!(pool.trees.is_some(), "the device takes the program");
        let further = Span { base: BEHIND, end: MOST, shared: false };
        let rows = [(&lists[0], Span::WHOLE), (&lists[1], further)]
            .map(|(natives, span)| Row::of(std::iter::once(natives), (1, 0), span).unwrap().unwrap());
        assert_eq!([rows[0].laid.trees, rows[1].laid.trees], [0, DRAWS]);
        let allocator: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        let bytes = u64::from(AT_INDICES) + 2 * u64::from(BEHIND) * u64::from(GROUP);
        let back = host.read_back_buffer(crate::hostmem::Pool::Bind, bytes).unwrap();
        for row in &rows {
            crate::barriers::buffers_on(&list).unwrap();
            row.begin(&list, &pool).unwrap();
            row.record(&list, &pool).unwrap();
            crate::barriers::made_ahead(&list, true, true).unwrap();
        }
        crate::barriers::sync_on(&list).unwrap();
        list.CopyBufferRegion(&back, 0, &pool.buffer, 0, bytes);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        let began = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(began.elapsed().as_secs() < 10, "the card did not finish");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        d.GetDeviceRemovedReason().unwrap();
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p)).unwrap();
        let had = std::slice::from_raw_parts(p.cast::<u32>(), (bytes / 4) as usize);

        let numbers = |at: u32| -> [u32; 5] { std::array::from_fn(|j| had[at as usize / 4 + j]) };
        let triangle = |first: u32, t: u32| -> [u32; 3] { std::array::from_fn(|c| had[(AT_INDICES / 4 + first + t * 3) as usize + c]) };
        let (mut put, mut trees, mut left) = (0u32, 0u32, 0u32);
        let (mut depths, mut follow, mut in_front) = (0.0, 0u32, 0u32);
        for (i, w) in woods.draws.iter().enumerate() {
            let (was, is) = (numbers(args[0][i]), numbers(args[1][i]));
            assert_eq!([was[0], was[1], was[3], was[4]], [w.x * 384, 1, 0, 0], "draw {i}");
            let all = (0..w.x * 128).map(|t| triangle(was[2], t));
            if !w.sorted() {
                assert_eq!([is[0], is[1], is[3], is[4]], [w.x * 384, 1, 0, 0], "draw {i} of kind {}", w.kind);
                assert!(all.eq((0..w.x * 128).map(|t| triangle(is[2], t))), "draw {i} of kind {} stays as it was", w.kind);
                left += u32::from(w.x != 0 && w.copies != 0);
                continue;
            }
            // (A lane that makes no triangle has one corner three times.)
            let mut unsorted: HashSet<[u32; 3]> = all.filter(|t| t[0] != t[1] || t[1] != t[2]).collect();
            let n = w.copies * 16;
            assert_eq!(unsorted.len() as u32, n * 2, "draw {i}: two triangles a card, all different");
            assert_eq!([is[0], is[1], is[3], is[4]], [n * 6, 1, 0, 0], "draw {i}");
            let [near, far] = woods.reach(w);
            let deep = far - near;
            let (mut nearest, mut farthest) = (f64::INFINITY, f64::NEG_INFINITY);
            for c in 0..n {
                let two = [triangle(is[2], c * 2), triangle(is[2], c * 2 + 1)];
                for t in two {
                    assert!(unsorted.remove(&t), "draw {i}: {t:?} is none of its triangles, or there twice");
                }
                // (Which of the draw's list a corner's tree is, as the title's vertex program works it out.)
                let number = |corner: u32| {
                    let copy = ((corner >> 7) << w.k) + (corner & 127) / 64;
                    copy * 16 + u32::from(woods.vertices[w.kind as usize][(corner & 63) as usize]) / 4
                };
                let card = number(two[0][0]);
                assert!(two.iter().flatten().all(|corner| number(*corner) == card), "draw {i}: a card's two triangles lie together");
                let way = woods.way(w, card);
                // (Within one of the sort's steps, a 1,024th of the box, the order is free.)
                assert!(way >= farthest - deep / 1024.0 * 1.001, "draw {i}: a tree at {way} behind one at {farthest} of {deep}");
                (nearest, farthest) = (nearest.min(way), farthest.max(way));
            }
            assert!(unsorted.is_empty(), "draw {i}: every triangle is there");
            assert!(n < 64 || farthest - nearest >= deep / 8.0, "draw {i}: trees that stand apart");
            put += 1;
            trees += n;
            depths += deep;
            // (Where the draw before it is of the same view and has groups: whether this one stands wholly in front of it.)
            if let Some(before) = i.checked_sub(1).map(|b| &woods.draws[b]).filter(|b| b.x != 0 && b.view == w.view) {
                follow += 1;
                in_front += u32::from(far < woods.reach(before)[0]);
            }
        }
        let counts = &had[AT_COUNTS as usize / 4 + 6..][..6];
        larp_core::outln!(
            "{put} draws of {trees} trees near to far in boxes of {depths:.0} altogether, {left} left as they were; of {follow} that follow another \
             of their view {in_front} stand in front of it; counts {counts:?}"
        );
        assert_eq!([counts[0], counts[1], counts[2], counts[4], counts[5]], [put, trees, left, follow, in_front]);
        // (Each depth cut to a whole number.)
        assert!((depths - f64::from(put) - 1.0..=depths + 1.0).contains(&f64::from(counts[3])));
        assert!(put > 100 && trees > 150_000 && left > 10 && in_front > 10 && follow > in_front + 10);
        for natives in &mut lists {
            natives.clear();
        }
    }
}
