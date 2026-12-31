use super::*;
use crate::uncover::tests::Card;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const RENDER: [u32; 2] = [320, 180];
const OUTPUT: [u32; 2] = [640, 360];

/// A place of the made-up picture, in texels of the output, `shift` texels on: its light, how far it
/// goes a frame of what the camera does, and its depth. A pole in front, wide sloped stripes behind (so
/// that a ghost of the pole is what is wrong beside it, not the stripes' own edges).
fn scene(x: f32, y: f32, shift: f32) -> (f32, f32, f32) {
    let pole = (x + 2.0 * shift).rem_euclid(220.0);
    if pole < 10.0 {
        return (0.02, 2.0, 0.05);
    }
    let (x, y) = (x + 0.5 * shift, y);
    let stripe = (x + 0.37 * y).rem_euclid(97.0) < 40.0;
    let mark = (x.rem_euclid(94.0) - 40.0).hypot(y.rem_euclid(78.0) - 36.0) < 13.0;
    (if stripe != mark { 0.8 } else { 0.4 }, 0.5, 0.002)
}

fn halton(mut i: u32, base: u32) -> f32 {
    let (mut part, mut sum) = (1.0, 0.0);
    while i > 0 {
        part /= base as f32;
        sum += part * (i % base) as f32;
        i /= base;
    }
    sum
}

/// `frames` pictures through the layer's own code, the camera `speed` texels of the output on at each;
/// how far the last is off from the truth, over all and beside the poles, of 255. `turned`: the
/// jitter's and the motion vectors' signs.
fn off(card: &mut Card, api: &Api, speed: f32, frames: u32, turned: [f32; 2], masked: bool) -> [f64; 2] {
    const FLAGS: u32 = FFX_HDR | DEPTH_INVERTED | FFX_AUTO_EXPOSURE;
    let (runtime, built) = Runtime::new(api, card.device.as_raw(), init_flags(FLAGS, false, masked)).map_err(says).unwrap();
    assert!(built >= 0, "{}", says(built));
    let half4 = DXGI_FORMAT_R16G16B16A16_FLOAT;
    let writes = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    let colour = card.texture(RENDER, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    let depth = card.texture(RENDER, DXGI_FORMAT_R32_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    let motion = card.texture(RENDER, DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    let mask = card.texture(RENDER, DXGI_FORMAT_R8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    let output = card.texture(OUTPUT, half4, writes);
    let [w, h] = RENDER.map(|v| v as usize);
    let big = OUTPUT[0] as f32 / RENDER[0] as f32;
    let (reads, unordered) = (D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    for n in 0..frames {
        let shift = speed * n as f32;
        let jitter = [halton(n % 32 + 1, 2) - 0.5, halton(n % 32 + 1, 3) - 0.5];
        let (mut c, mut z, mut m, mut doubt) = (vec![[0f32; 4]; w * h], vec![0f32; w * h], vec![[0u16; 2]; w * h], vec![0u8; w * h]);
        for i in 0..w * h {
            let at = [(i % w) as f32 + 0.5 - jitter[0], (i / w) as f32 + 0.5 - jitter[1]].map(|v| v * big);
            let (light, part, near) = scene(at[0], at[1], shift);
            c[i] = [light, light, light, 1.0];
            z[i] = near;
            m[i] = [half(speed * part / big), 0];
            // Where a pole stood in the frame before, and none stands now.
            let was = [at[0] + speed * part, at[1]];
            doubt[i] = if part < 1.0 && n > 0 && scene(was[0], was[1], shift - speed).1 > 1.0 { 255 } else { 0 };
        }
        card.fill(&colour, DXGI_FORMAT_R32G32B32A32_FLOAT, &c);
        card.fill(&depth, DXGI_FORMAT_R32_TYPELESS, &z);
        card.fill(&motion, DXGI_FORMAT_R16G16_FLOAT, &m);
        card.fill(&mask, DXGI_FORMAT_R8_UNORM, &doubt);
        // SAFETY: a plain structure of numbers and pointers, all nothing.
        let mut d: DispatchUpscale = unsafe { std::mem::zeroed() };
        d.command_list = card.list.as_raw();
        for (i, r) in [(0, &colour), (1, &depth), (2, &motion), (6, &output)] {
            d.resources[i].resource = r.as_raw();
        }
        d.jitter = jitter.map(|v| v * turned[0]);
        d.vectors_scale = [turned[1]; 2];
        (d.render, d.upscale, d.pre_exposure) = (RENDER, OUTPUT, 1.0);
        // SAFETY: an open list and live resources, in the states named.
        unsafe { card.list.ResourceBarrier(&[crate::host::transition(&output, reads, unordered)]) };
        assert!(runtime.upscale(api, FLAGS, [RENDER, OUTPUT], &d, masked.then(|| mask.clone())), "frame {n}");
        // SAFETY: as above.
        unsafe { card.list.ResourceBarrier(&[crate::host::transition(&output, unordered, reads)]) };
        card.run();
    }
    let got: Vec<[u16; 4]> = card.read(&output, half4);
    let shift = speed * (frames - 1) as f32;
    let (mut all, mut beside, mut places) = (0.0, 0.0, 0.0);
    for (i, p) in got.iter().enumerate() {
        let (x, y) = ((i as u32 % OUTPUT[0]) as f32, (i as u32 / OUTPUT[0]) as f32);
        let truth = (0..16).map(|k| scene(x + ((k % 4) as f32 + 0.5) / 4.0, y + ((k / 4) as f32 + 0.5) / 4.0, shift).0).sum::<f32>() / 16.0;
        let wrong = f64::from((unhalf(p[1]) - truth).abs()) * 255.0;
        all += wrong;
        let (_, part, _) = scene(x + 0.5, y + 0.5, shift);
        if part < 1.0 && scene(x + 0.5 + speed * part, y + 0.5, shift - speed).1 > 1.0 {
            (beside, places) = (beside + wrong, places + 1.0);
        }
    }
    [all / got.len() as f64, beside / f64::max(places, 1.0)]
}

/// A number from 2^-14 up to a few thousand, or nothing, as half a float.
fn half(v: f32) -> u16 {
    if v == 0.0 { 0 } else { ((v.to_bits() >> 16 & 0x8000) | ((v.to_bits() & 0x7FFF_FFFF) - (112 << 23)) >> 13) as u16 }
}

fn unhalf(v: u16) -> f32 {
    match (v >> 10 & 31, f32::from(v & 1023)) {
        (0, m) => m / 16_777_216.0,
        (e, m) => (1.0 + m / 1024.0) * 2f32.powi(i32::from(e) - 15),
    }
}

/// The layer's own code gives XeSS what it asks: with the jitter or the motion vectors turned round the
/// picture is worse, and the mask takes away the ghost beside what moves. Run by hand (`--ignored`),
/// with `xess_path`.
#[test]
#[ignore = "needs the card and Intel's library"]
fn the_picture_is_nearest_with_the_title_s_own_signs() {
    let folder = std::env::var_os("LARP_XESS_PATH").expect("LARP_XESS_PATH: the folder of libxess.dll");
    let (api, version) = library(std::path::Path::new(&folder)).unwrap();
    let api = API.get_or_init(|| api);
    let mut card = Card::new();
    let still = off(&mut card, api, 0.0, 40, [1.0, 1.0], true)[0];
    let still_turned = off(&mut card, api, 0.0, 40, [-1.0, 1.0], true)[0];
    let moving = off(&mut card, api, 24.0, 40, [1.0, 1.0], true);
    let moving_turned = off(&mut card, api, 24.0, 40, [1.0, -1.0], true)[0];
    let bare = off(&mut card, api, 24.0, 40, [1.0, 1.0], false);
    larp_core::outln!(
        "XeSS {version}, off by of 255: at rest {still:.2} (jitter turned {still_turned:.2}); moving {:.2} (vectors turned \
         {moving_turned:.2}, no mask {:.2}); beside the poles {:.1} (no mask {:.1})",
        moving[0], bare[0], moving[1], bare[1]
    );
    assert!(still < 0.7 * still_turned, "{still} {still_turned}");
    assert!(moving[0] < 0.8 * moving_turned, "{} {moving_turned}", moving[0]);
    assert!(moving[1] < 0.8 * bare[1], "{moving:?} {bare:?}");
}

/// The card's memory this process holds, in MB.
fn held(device: &ID3D12Device) -> f64 {
    use windows::Win32::Graphics::Dxgi::*;
    // SAFETY: plain queries.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory1().unwrap();
        let adapter: IDXGIAdapter3 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).unwrap();
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info).unwrap();
        info.CurrentUsage as f64 / 1_048_576.0
    }
}

/// The title makes its context anew at each change of the render size: sixty in turn, three pictures
/// each, hold no more memory at the end than the first few did. Run by hand (`--ignored`), with
/// `xess_path`.
#[test]
#[ignore = "needs the card and Intel's library"]
fn contexts_come_and_go() {
    let folder = std::env::var_os("LARP_XESS_PATH").expect("LARP_XESS_PATH: the folder of libxess.dll");
    let (api, _) = library(std::path::Path::new(&folder)).unwrap();
    let api = API.get_or_init(|| api);
    let mut card = Card::new();
    let began = std::time::Instant::now();
    let mut seen = Vec::new();
    for n in 0..60 {
        off(&mut card, api, 6.0, 3, [1.0, 1.0], n % 3 != 0);
        seen.push(held(&card.device));
    }
    larp_core::outln!("held after 5: {:.0} MB, after 60: {:.0} MB; {:.0} ms a context with its three pictures", seen[4], seen[59], began.elapsed().as_secs_f64() * 1000.0 / 60.0);
    assert!(seen[59] < seen[4] + 30.0, "{seen:?}");
}
