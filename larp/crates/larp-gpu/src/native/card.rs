//! The two jobs on the card, over models made up here: where every draw of a row of three lists goes, and each corner of
//! its triangles, as the processor has them from the same memory.

use std::collections::BTreeMap;

use windows::Win32::Graphics::Dxgi::Common::*;

use super::*;

/// The made-up memory, by heap slot: raw words, and typed numbers.
struct Memory {
    raw: BTreeMap<u32, Vec<u32>>,
    typed: BTreeMap<u32, (DXGI_FORMAT, Vec<u32>)>,
}

const LISTS: u32 = 5;
const MODELS_AT: u32 = 3;
const COPIES: u32 = 7;
const IDS: u32 = 9;
const SCENE: u32 = 11;
const SCENE_IDS: u32 = 13;
/// The models, the bytes of each; those from `SMALL` on fit eight times into a group.
const COUNT: u32 = 16;
const BYTES: u32 = 0x4000;
const SMALL: u32 = 12;

struct Dice(u64);
impl Dice {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 24) % u64::from(n)) as u32
    }
}

impl Memory {
    fn new(dice: &mut Dice) -> Memory {
        let mut models = vec![0u32; (COUNT * BYTES / 4) as usize];
        let mut lists = vec![0u32; 0x1000 / 4];
        for m in 0..COUNT {
            let at = (m * BYTES / 4) as usize;
            let count = 3 + dice.below(30);
            models[at] = count | 0xABC << 17;
            let mut from = 0;
            for i in 0..count {
                let most = if m < SMALL { 100 } else { 16 };
                let (nv, np) = (3 + dice.below(most - 2), 1 + dice.below(most));
                let head = at + 3 + i as usize * 4;
                models[head] = (nv - 1) | (np - 1) << 7 | dice.below(1 << 10) << 16;
                models[head + 1] = from << 16 | dice.below(1 << 16);
                for t in 0..np {
                    let v = [0; 3].map(|_| dice.below(nv));
                    models[at + 3 + (count * 4 + from + t) as usize] = v[0] | v[1] << 7 | v[2] << 14 | dice.below(1 << 11) << 21;
                }
                from += np;
            }
            assert!(12 + count * 16 + from * 4 < BYTES);
            lists[(0x100 + 8 * m) as usize / 4] = MODELS_AT;
            lists[(0x104 + 8 * m) as usize / 4] = m * BYTES;
        }
        lists[0x810 / 4..0x818 / 4].copy_from_slice(&[COPIES, 64]);
        lists[0x820 / 4..0x828 / 4].copy_from_slice(&[SCENE, 128]);
        // (How many copies, and where in the scene's list: 32767 for none of its own.)
        let copies = (0..0x4000).map(|_| (1 + dice.below(300)) << 15 | if dice.below(4) == 0 { 32767 } else { dice.below(1 << 10) }).collect();
        let mut scene = vec![0u32; 1024];
        scene[(128 + 2040) / 4] = SCENE_IDS | 1 << 31;
        let ids = (0..0x10000).map(|_| dice.below(30)).collect();
        let scene_ids = (0..0x10000).map(|_| if dice.below(6) == 0 { u32::MAX } else { dice.below(30) }).collect();
        Memory {
            raw: [(LISTS, lists), (MODELS_AT, models), (COPIES, copies), (SCENE, scene)].into(),
            typed: [(IDS, (DXGI_FORMAT_R16_UINT, ids)), (SCENE_IDS, (DXGI_FORMAT_R32_UINT, scene_ids))].into(),
        }
    }

    fn word(&self, slot: u32, at: u32) -> u32 {
        self.raw[&slot].get(at as usize / 4).copied().unwrap_or(0)
    }

    fn id(&self, slot: u32, at: u32) -> u32 {
        self.typed[&slot].1.get(at as usize).copied().unwrap_or(0)
    }

    /// `triangle_of` of `native.hlsl`, over this memory.
    fn triangle(&self, e: &[u32; ENTRY], g: u32, lane: u32) -> Option<[u32; 3]> {
        let (family, flags, lists) = (e[0] & 7, e[1], e[0] >> 8);
        let (slot, base) = (self.word(lists, e[2]), self.word(lists, e[2] + 4));
        let head = self.word(slot, base);
        let count = head & 0x1ffff;
        let k = if family >= 3 { flags >> 29 } else { 0 };
        let (mut first, mut x, mut copy) = (g, g, 0);
        if k != 0 {
            let h = self.word(slot, base + 12);
            first = g << k;
            x = first + lane / ((h & 127) + 1);
            copy = lane / ((h >> 7 & 127) + 1);
        }
        let given = flags & 1 << 27 != 0 && if family == 3 { k != 0 } else { family == 4 && flags & 1 << 28 != 0 };
        let word = if given {
            self.word(self.word(lists, e[3]), (flags << 2 & 0x1ffffffc) + self.word(lists, e[3] + 4))
        } else {
            0
        };
        let n = (first + (1 << k)).min(word >> 15).wrapping_sub(first);
        let mut id = None;
        if family != 1 && family != 3 && flags & 1 << 28 != 0 {
            let listed = if family == 4 && flags & 1 << 27 != 0 {
                (word & 32767 != 32767).then(|| {
                    let scene = self.word(self.word(lists, e[4]), self.word(lists, e[4] + 4) + 2040) & 0x7ffffff;
                    self.id(scene, ((word & 32767) << 4) + if k != 0 { ((word >> 15) - 1).min(x) } else { x })
                })
            } else {
                Some(self.id(flags & 1023, (flags >> 6 & 0x1ffff0) + x))
            };
            id = listed.filter(|v| family != 4 || *v as i32 > -1).map(|v| v & 0xffff);
        }
        let id = id.unwrap_or(if family < 2 { if g < count { g } else { 0 } } else { x % count });
        let at = base + ((id << 4) + 12);
        let (a, b) = (self.word(slot, at), self.word(slot, at + 4));
        let (nv, np) = ((a & 127) + 1, (a >> 7 & 127) + 1);
        let (own, before, all_v, all_p) = if k != 0 {
            (lane.wrapping_sub(np.wrapping_mul(copy)), nv * copy, n.wrapping_mul(nv), n.wrapping_mul(np))
        } else {
            (lane, 0, nv, np)
        };
        if lane >= all_p || all_v == 0 || all_v > 128 || all_p > 128 {
            return None;
        }
        let from = (a << 1 & 65536) | b >> 16;
        let v = self.word(slot, base.wrapping_add((own.wrapping_add(from) << 2).wrapping_add((head << 4 & 0x1ffff0) | 12)));
        let c = [v & 127, v >> 7 & 127, v >> 14 & 127].map(|c| c + before);
        c.iter().all(|c| *c < all_v).then_some(c)
    }
}

#[test]
#[ignore = "D3D12 device, no game or cached shader input"]
fn the_card_places_every_draw_and_makes_its_triangles() {
    let mut dice = Dice(0x1234_5678_9ABC_DEF1);
    let memory = Memory::new(&mut dice);
    // (Under the system's own checker where `LARP_TEST_CHECKER` asks for it: it is on before the device is made.)
    let checked = std::env::var_os("LARP_TEST_CHECKER").is_some();
    if checked {
        let mut checker: Option<ID3D12Debug1> = None;
        // SAFETY: plain calls, before any device of this process.
        unsafe {
            D3D12GetDebugInterface(&mut checker).expect("the checker is installed");
            let checker = checker.unwrap();
            checker.EnableDebugLayer();
            checker.SetEnableGPUBasedValidation(true);
        }
    }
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
                NumDescriptors: 1024,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let step = d.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
        let mut kept = Vec::new();
        let mut view = |slot: u32, format: DXGI_FORMAT, elements: u32, flags: D3D12_BUFFER_SRV_FLAGS, buffer: ID3D12Resource| {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV { FirstElement: 0, NumElements: elements, StructureByteStride: 0, Flags: flags },
                },
            };
            let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: heap.GetCPUDescriptorHandleForHeapStart().ptr + slot as usize * step };
            d.CreateShaderResourceView(&buffer, Some(&desc), at);
            kept.push(buffer);
        };
        for (slot, words) in &memory.raw {
            view(*slot, DXGI_FORMAT_R32_TYPELESS, words.len() as u32, D3D12_BUFFER_SRV_FLAG_RAW, upload(words));
        }
        for (slot, (format, numbers)) in &memory.typed {
            let words: Vec<u32> = if *format == DXGI_FORMAT_R16_UINT {
                numbers.chunks(2).map(|c| c[0] | c.get(1).unwrap_or(&0) << 16).collect()
            } else {
                numbers.clone()
            };
            view(*slot, *format, numbers.len() as u32, D3D12_BUFFER_SRV_FLAG_NONE, upload(&words));
        }

        // 600 draws of three lists: a third with groups the title gives, the others of records in seven buffers.
        const RECORDS_EACH: usize = 100;
        let mut records = vec![vec![0u32; RECORDS_EACH * 3]; 7];
        let buffers: Vec<_> = records.iter().map(|r| upload(r)).collect();
        let mut lists: Vec<Natives> = (0..3).map(|_| Natives::default()).collect();
        let mut draws = Vec::new();
        for i in 0..600usize {
            let family = dice.below(5);
            let k = if family >= 3 && dice.below(2) == 0 { 1 + dice.below(3) } else { 0 };
            let small = k != 0 || dice.below(8) == 0;
            let model = if small { SMALL + dice.below(COUNT - SMALL) } else { dice.below(SMALL) };
            let copies = family >= 3 && (k != 0 || dice.below(2) == 0);
            let listed = family != 1 && family != 3 && dice.below(3) != 0;
            // (With copies the low bits are the place of their number, else the list's slot and place.)
            let low = if copies { dice.below(0x3F00) } else { IDS | dice.below(1 << 11) << 10 };
            let flags = k << 29 | u32::from(listed) << 28 | u32::from(copies) << 27 | low;
            let numbers = Numbers { family, flags: Some(12 + i as u32 % 2), places: [0x20, 0x10, 0x20] };
            let of = Model { numbers, lists: 0, words: 0, picks: [Some(0), Some(1), Some(2)], trees: false };
            let had = [(0x100 + 8 * model - 0x20) << 2, 0x800 << 2, flags];
            let x = match i {
                40 => 70_000,
                43 => super::LARGEST + 1,
                41 => 0,
                _ => 1 + dice.below(30),
            };
            let heaps = || ([Some(heap.clone()), None], 1);
            let (groups, x) = if i % 3 == 0 {
                (Groups::Known(x), x)
            } else {
                let (b, r) = (dice.below(7) as usize, i / 6);
                let none = i % 50 == 1;
                records[b][r * 3..r * 3 + 3].copy_from_slice(&[x, u32::from(!none), 1]);
                let data = {
                    let mut p = std::ptr::null_mut();
                    buffers[b].Map(0, None, Some(&mut p)).unwrap();
                    p.cast::<u32>()
                };
                // (Each record is its draw's alone: a place taken twice in a buffer keeps the last, so ask the buffer.)
                std::ptr::copy_nonoverlapping(records[b][r * 3..].as_ptr(), data.add(r * 3), 3);
                (Groups::Record { buffer: buffers[b].GetGPUVirtualAddress(), at: r as u32 * 12 }, u32::MAX)
            };
            let at = lists[i / 200].add(&of, groups, (&had, LISTS), [7, i], heaps, None).unwrap();
            let entry = of.entry(&had, LISTS, groups, at).unwrap();
            let record = match groups {
                Groups::Record { buffer, at } => Some((buffers.iter().position(|b| b.GetGPUVirtualAddress() == buffer).unwrap(), at as usize / 12)),
                Groups::Known(_) => None,
            };
            draws.push((entry, at, x, record));
        }

        let pool = Pool::new(d, host.uav_buffer(crate::hostmem::Pool::Bind, SIZE).unwrap()).unwrap();
        // (Two rows of the same draws: one at the start of the index memory, one further on, which must leave the
        // first one's alone.)
        const BEHIND: u32 = 12_000;
        let further = Span { base: BEHIND, end: MOST, shared: false };
        let rows = [Span::WHOLE, further].map(|span| Row::of(lists.iter(), (1, 0), span).unwrap().unwrap());
        let allocator: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        let bytes = u64::from(AT_INDICES) + 2 * u64::from(BEHIND) * u64::from(GROUP);
        let back = host.read_back_buffer(crate::hostmem::Pool::Bind, bytes).unwrap();
        // (As a submission records them: the wait, the words, the jobs.)
        for row in &rows {
            crate::barriers::buffers_on(&list).unwrap();
            row.begin(&list, &pool).unwrap();
            row.record(&list, &pool).unwrap();
            crate::barriers::made_ahead(&list, true, true).unwrap();
        }
        crate::barriers::sync_on(&list).unwrap();
        // (By name where `LARP_TEST_NAMED_WAITS` asks for it, and only there.)
        let [open, named] = crate::barriers::take_open(1.0);
        let asked = std::env::var_os("LARP_TEST_NAMED_WAITS").is_some();
        assert!(if asked { open == 0.0 && named >= 3.0 } else { named == 0.0 && open >= 3.0 }, "{open} {named}");
        larp_core::outln!("waits for any access: {open} as they were, {named} by name");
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

        let (mut placed, mut triangles, mut known) = (BTreeMap::new(), 0u32, 0);
        for (i, (entry, at, x, record)) in draws.iter().enumerate() {
            let x = record.map_or(*x, |(b, r)| {
                let r = &records[b][r * 3..r * 3 + 3];
                if r[1] == 0 || r[2] == 0 || r[0] > super::LARGEST { 0 } else { r[0] }
            });
            let numbers = &had[*at as usize / 4..][..5];
            assert_eq!([numbers[0], numbers[1], numbers[3], numbers[4]], [x * 384, 1, 0, 0], "draw {i}");
            if record.is_none() {
                assert_eq!(numbers[2], (BEHIND + known) * 384, "draw {i}: the title's own come first, in order");
                // (The first row's are where they were: the title's own lie in the same order in every row.)
                for g in 0..x {
                    let at = (AT_INDICES + (known + g) * GROUP) as usize / 4;
                    for lane in 0..128 {
                        let want = memory.triangle(entry, g, lane).unwrap_or([0; 3]).map(|c| c + g * 128);
                        assert_eq!(&had[at + lane as usize * 3..][..3], want, "draw {i} of the first row, group {g}, lane {lane}");
                    }
                }
                known += x;
            }
            if x == 0 {
                continue;
            }
            assert_eq!(placed.insert(numbers[2] / 384 - BEHIND, x), None, "draw {i}: a place of its own");
            for g in 0..x {
                let at = (AT_INDICES + (numbers[2] / 384 + g) * GROUP) as usize / 4;
                for lane in 0..128 {
                    let is = &had[at + lane as usize * 3..][..3];
                    let want = memory.triangle(entry, g, lane);
                    triangles += u32::from(want.is_some());
                    assert_eq!(is, want.unwrap_or([0; 3]).map(|c| c + g * 128), "draw {i} form {} group {g} of {x}, lane {lane}", entry[0] & 7);
                }
            }
        }
        // (One behind another, with nothing between; the counts say as much.)
        let mut next = 0;
        for (from, x) in placed {
            assert_eq!(from, next);
            next = from + x;
        }
        assert!(next <= BEHIND, "the two rows lie apart");
        if checked {
            let said: ID3D12InfoQueue = d.cast().expect("the checker is on");
            let count = said.GetNumStoredMessages();
            let mut faults = 0;
            for i in 0..count {
                let mut size = 0;
                let _ = said.GetMessage(i, None, &mut size);
                let mut bytes = vec![0u64; size.div_ceil(8)];
                let message = bytes.as_mut_ptr().cast::<D3D12_MESSAGE>();
                said.GetMessage(i, Some(message), &mut size).unwrap();
                let m = &*message;
                // (It follows the older states, which no wait for all memory changes: it says so of the widest one too.
                // The state it takes for the words written, the one of a copy's write, is what our wait names.)
                if m.ID == D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE {
                    continue;
                }
                let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength.saturating_sub(1));
                larp_core::outln!("  severity {} id {}: {}", m.Severity.0, m.ID.0, String::from_utf8_lossy(text));
                faults += u32::from(m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0);
            }
            larp_core::outln!("the checker said {count} things, {faults} of them faults");
            assert_eq!(faults, 0);
        }
        let counts = &had[AT_COUNTS as usize / 4..][..6];
        larp_core::outln!("{next} groups placed, {known} of the title's own; {triangles} triangles the same; counts {counts:?}");
        assert_eq!([counts[0], counts[2], counts[3], counts[4], counts[5]], [next - known, 0, next - known, 1, 1]);
        assert!(triangles > 100_000);
        for l in &mut lists {
            l.clear();
        }
    }
}
