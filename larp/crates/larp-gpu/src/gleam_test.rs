use super::*;
use crate::uncover::tests::Card;

const W: usize = 960;
const H: usize = 544;
const NEAR: f32 = 0.05;
const TALL: f32 = 0.478;

/// A camera that looks along y, 1.5 above the ground, as the title's record has it.
fn look() -> [f32; LOOK_WORDS] {
    let wide = TALL * W as f32 / H as f32;
    [NEAR, 0.0, wide, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, TALL, 0.0]
}

/// The record in memory the card reads.
fn record(device: &ID3D12Device, words: &[f32; LOOK_WORDS]) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size_of_val(words) as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    // SAFETY: plain creation, and a write within the mapped memory.
    unsafe {
        let mut made: Option<ID3D12Resource> = None;
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut made).unwrap();
        let made = made.unwrap();
        let mut at = std::ptr::null_mut();
        made.Map(0, None, Some(&mut at)).unwrap();
        at.cast::<f32>().copy_from_nonoverlapping(words.as_ptr(), words.len());
        made
    }
}

fn way(x: usize, y: usize) -> [f32; 3] {
    let n = [(x as f32 + 0.5) / W as f32 * 2.0 - 1.0, 1.0 - (y as f32 + 0.5) / H as f32 * 2.0, 1.0];
    let l = look();
    [2, 5, 8].map(|k| l[k] * n[0] + l[k + 1] * n[1] + l[k + 2] * n[2])
}

/// A normal as the title keeps it with a ray.
fn kept_normal(n: [f32; 3]) -> u32 {
    let s = n.iter().map(|v| v.abs()).sum::<f32>();
    let (mut x, mut y) = (n[0] / s, n[1] / s);
    if n[2] < 0.0 {
        (x, y) = ((1.0 - y.abs()) * x.signum(), (1.0 - x.abs()) * y.signum());
    }
    let whole = |v: f32| ((v * 0.5 + 0.5) * 4095.0).round() as u32;
    whole(x) | whole(y) << 12
}

fn half(v: f32) -> u16 {
    if v <= 0.0 { 0 } else { (((v.to_bits() >> 13) as i32) - (112 << 10)).clamp(0, 0x7bff) as u16 }
}

fn of_half(h: u16) -> f32 {
    if h & 0x7fff < 0x400 { f32::from(h & 0x3ff) / 16_777_216.0 } else { f32::from_bits((u32::from(h & 0x7fff) + (112 << 10)) << 13) }
}

#[test]
fn only_the_two_steps_have_one_of_ours() {
    assert_eq!(behind("0000000000000000"), None);
    // (Without `gleam` none has.)
    assert_eq!(behind(KEEPS), None);
}

/// A street by the chip's own programs: dark ground, a red wall on the left, a dark one on the right, sky above. What ground
/// and walls mirror, and what the programs take. Run by hand (`--ignored`).
#[test]
#[ignore = "needs the card"]
fn the_card_answers_rays_that_missed() {
    let mut card = Card::new();
    let pass = Pass::new(&card.device).unwrap();
    let (mut depth, mut away, mut rays, mut light) = (vec![0f32; W * H], vec![0f32; W * H], vec![1u32 << 30; W * H], vec![[0u16; 4]; W * H]);
    let sky = [0.2, 0.4, 1.0].map(half);
    for y in 0..H {
        for x in 0..W {
            let (i, d) = (y * W + x, way(x, y));
            // The ground, and two walls 6 to either side, 8 high, 60 long.
            let mut far = f32::MAX;
            let mut what = ([0.0; 3], [0.2, 0.4, 1.0]);
            if d[2] < 0.0 {
                (far, what) = (-1.5 / d[2], ([0.0, 0.0, 1.0], [0.02, 0.02, 0.02]));
            }
            for (side, colour) in [(-6.0, [3.0, 0.1, 0.1]), (6.0, [0.02, 0.02, 0.02])] {
                let t = side / d[0];
                if t > 0.0 && t < far && t < 60.0 && t * d[2] < 6.5 {
                    (far, what) = (t, ([-f32::signum(side), 0.0, 0.0], colour));
                }
            }
            light[i] = [half(what.1[0]), half(what.1[1]), half(what.1[2]), half(1.0)];
            if far < 1000.0 {
                (depth[i], away[i], rays[i]) = (1.0 - NEAR / far, far, kept_normal(what.0));
            }
        }
    }
    // (The title's depth: near 1 - or near 0? The record's two numbers say which; here one minus near over far.)
    let size = [W as u32, H as u32];
    let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let d = card.texture(size, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    let a = card.texture(size, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    let r = card.texture(size, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_NONE);
    let l = card.texture(size, DXGI_FORMAT_R16G16B16A16_FLOAT, uav);
    card.fill(&d, DXGI_FORMAT_R32_FLOAT, &depth);
    card.fill(&a, DXGI_FORMAT_R32_FLOAT, &away);
    card.fill(&r, DXGI_FORMAT_R32_UINT, &rays);
    card.fill(&l, DXGI_FORMAT_R16G16B16A16_FLOAT, &light);
    assert_eq!(of_light(&card.device, DXGI_FORMAT_R16G16B16A16_TYPELESS), Some(DXGI_FORMAT_R16G16B16A16_FLOAT));
    const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let to = |card: &Card, from, to| {
        // SAFETY: an open list and a live texture.
        unsafe { card.list.ResourceBarrier(&[crate::host::transition(&l, from, to)]) };
    };
    let all = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Anonymous: D3D12_RESOURCE_BARRIER_0 { UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER::default()) },
        ..Default::default()
    };
    // SAFETY: an open list.
    let wait = |card: &Card| unsafe { card.list.ResourceBarrier(std::slice::from_ref(&all)) };
    let kind = (&l, DXGI_FORMAT_R16G16B16A16_FLOAT);
    let pictures = [(&d, DXGI_FORMAT_R32_FLOAT), (&r, DXGI_FORMAT_R32_UINT), (&a, DXGI_FORMAT_R32_FLOAT), kind];
    let set = words(1.0, size, size);
    let (sound, none) = (record(&card.device, &look()), record(&card.device, &[0.0; LOOK_WORDS]));
    // SAFETY: live buffers.
    let [sound, none] = [&sound, &none].map(|r| unsafe { r.GetGPUVirtualAddress() });
    to(&card, READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    pass.kept(&card.device, &card.list, kind, &|| wait(&card));
    to(&card, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, READ);
    // Every ray that missed brings the open sky.
    let missed = vec![[sky[0], sky[1], sky[2], half(1.0)]; W * H];
    card.fill(&l, DXGI_FORMAT_R16G16B16A16_FLOAT, &missed);
    // With no record the sky stays.
    to(&card, READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    pass.missed(&card.device, &card.list, pictures, none, &set, &|| wait(&card));
    to(&card, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, READ);
    assert!(card.read::<[u16; 4]>(&l, DXGI_FORMAT_R16G16B16A16_FLOAT) == missed);
    to(&card, READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    pass.missed(&card.device, &card.list, pictures, sound, &set, &|| wait(&card));
    to(&card, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, READ);
    let got: Vec<[f32; 4]> = card.read::<[u16; 4]>(&l, DXGI_FORMAT_R16G16B16A16_FLOAT).iter().map(|t| t.map(of_half)).collect();
    assert!(got.iter().flatten().all(|v| v.is_finite()));
    let at = |x: usize, y: usize| got[y * W + x];
    larp_core::outln!("ground left {:?}\nground right {:?}\nred wall {:?}\ndark wall {:?}\nsky {:?}", at(300, 500), at(660, 500), at(100, 300), at(860, 300), at(480, 100));
    // The sky has no ray: as it was.
    assert!(rays[100 * W + 480] >> 30 == 1 && (at(480, 100)[2] - 1.0).abs() < 1e-2);
    // The red wall mirrors the dark one and not itself: far below its own 3.
    assert!(at(100, 300)[0] < 1.0, "{:?}", at(100, 300));
    // The dark wall mirrors the red one; the ground nearer to the red wall is redder than beside the dark one.
    assert!(at(860, 300)[0] > 2.0 * at(860, 300)[2], "{:?}", at(860, 300));
    assert!(at(200, 420)[0] > 1.3 * at(760, 420)[0], "{:?} {:?}", at(200, 420), at(760, 420));
    // What it takes: a hundred pictures, less an empty list.
    let time = |card: &mut Card, n: usize| {
        to(card, READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        for _ in 0..n {
            pass.kept(&card.device, &card.list, kind, &|| wait(card));
            pass.missed(&card.device, &card.list, pictures, sound, &set, &|| wait(card));
        }
        to(card, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, READ);
        let began = std::time::Instant::now();
        card.run();
        began.elapsed().as_secs_f64() * 1e3
    };
    let empty = (0..5).map(|_| time(&mut card, 0)).fold(f64::MAX, f64::min);
    let some = (0..5).map(|_| time(&mut card, 30)).fold(f64::MAX, f64::min);
    larp_core::outln!("{:.3} ms a picture on this chip", (some - empty) / 30.0);
}
