//! XeSS frame generation on this machine's card, through the layer's own present (geneva, 31 Dec 2026).
use super::*;
use std::sync::Arc;
use windows::Win32::Foundation::{LPARAM, RECT, WPARAM};

#[test]
fn the_key_goes_round() {
    let mut each = 1;
    let seen = [(); 4].map(|()| {
        each = after(each);
        name(each)
    });
    assert_eq!(seen, ["3x", "4x", "off", "2x"]);
}

/// The set up takes so much longer.
pub(super) static HELD_UP_MS: AtomicU64 = AtomicU64::new(0);

/// The log's lines on the test's output.
struct Lines;

impl tracing::Subscriber for Lines {
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        *m.level() <= tracing::Level::INFO
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Said(String);
        impl tracing::field::Visit for Said {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                let _ = if field.name() == "message" { write!(self.0, " {value:?}") } else { write!(self.0, " {}={value:?}", field.name()) };
            }
        }
        let mut said = Said(String::new());
        event.record(&mut said);
        larp_core::outln!("{} {}:{}", event.metadata().level(), event.metadata().target(), said.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// Opens a window for some seconds. By itself: `LARP_XESS_PATH=<folder> .. xefg_test --include-ignored --nocapture`; with
/// `LARP_TEST_CHECKER=1` under Direct3D's checker; with `LARP_XEFG_SHOT=<file.bmp>` a picture of the window with nothing but
/// made-up pictures in it (and `<file.bmp>.whole.bmp`, the same over the whole screen); with `LARP_TEST_GIVE_UP=1` a set up that does
/// not end in time; with `LARP_TEST_LINES=1080` in pictures of no more rows than that (`present_lines`).
#[test]
#[ignore = "opens a window; needs LARP_XESS_PATH"]
fn pictures_are_made_up_between_presents() {
    let env = |name: &str| std::env::var(name).ok();
    let checked = env("LARP_TEST_CHECKER").is_some();
    let _ = tracing::subscriber::set_global_default(Lines);
    larp_core::config::install(larp_core::config::Profile {
        xess_path: Some(env("LARP_XESS_PATH").expect("LARP_XESS_PATH").into()),
        present_size: Some("window".into()),
        present_lines: env("LARP_TEST_LINES").map(|n| n.parse().expect("a number of rows")),
        one_list: Some(true),
        last_smooth: Some(0.75),
        last_sharp: Some(0.9),
        no_tearing: Some(true),
        d3d12_debug: Some(checked),
        ..Default::default()
    })
    .expect("alone in its process");
    crate::dlssfg::ask_generator(Some(3));
    crate::dlssfg::ask(1);
    let gives_up = env("LARP_TEST_GIVE_UP").is_some();
    if gives_up {
        LONGEST.store(1500, Relaxed);
        HELD_UP_MS.store(4000, Relaxed);
    }
    let host = crate::host::host().expect("graphics device");
    let device = &host.device;
    let rgba = DXGI_FORMAT_R8G8B8A8_UNORM;
    let texture = |[w, h]: [u32; 2], format, flags, state| {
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
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: a plain creation.
        unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made) }.unwrap();
        made.unwrap()
    };
    let (target, common, rest) = (D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COMMON, crate::dlssfg::FOR_INTEL_REST);
    let (small, drawn, large) = ([960, 544], [1920, 1080], [3840, 2160]);
    let scene = texture(drawn, rgba, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, common);
    let letters = texture(large, rgba, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, common);
    // (The title's own kind of depth: with a stencil.)
    let written = D3D12_RESOURCE_STATE_DEPTH_WRITE;
    let depth = texture(small, DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, written);
    let motion = texture(small, DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, target);
    let queue = host.drawing_queue();
    let lists: Vec<(ID3D12CommandAllocator, ID3D12GraphicsCommandList)> = (0..8)
        .map(|_| {
            // SAFETY: plain creations.
            unsafe {
                let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
                let list: ID3D12GraphicsCommandList =
                    device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
                list.Close().unwrap();
                (allocator, list)
            }
        })
        .collect();
    // SAFETY: a plain creation.
    let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    // The title's picture: bars that all go 16 pixels to the right a frame; its interface: a white box, a half dark one.
    let draw = |frame: u64| {
        let (allocator, list) = &lists[frame as usize % lists.len()];
        // SAFETY: a list whose last run is waited for, live textures in the states every list here leaves them in.
        unsafe {
            if frame > 8 {
                let run = fence.GetCompletedValue();
                if run < frame - 8 {
                    fence.SetEventOnCompletion(frame - 8, windows::Win32::Foundation::HANDLE::default()).unwrap();
                }
            }
            allocator.Reset().unwrap();
            list.Reset(allocator, None).unwrap();
            list.ResourceBarrier(&[transition(&scene, common, target)]);
            let view = host.rtv(0, Some(&scene), None);
            list.ClearRenderTargetView(view, &[0.25, 0.3, 0.35, 1.0], None);
            let bars: Vec<RECT> = (0..12)
                .map(|i| (i * 160 + frame as i32 * 16) % 1920)
                .map(|x| RECT { left: x, top: 0, right: (x + 60).min(1920), bottom: 1080 })
                .collect();
            list.ClearRenderTargetView(view, &[0.8, 0.5, 0.2, 1.0], Some(&bars));
            list.ResourceBarrier(&[transition(&scene, target, common)]);
            if frame == 1 {
                list.ResourceBarrier(&[transition(&letters, common, target)]);
                let view = host.rtv(0, Some(&letters), None);
                list.ClearRenderTargetView(view, &[0.0; 4], None);
                list.ClearRenderTargetView(view, &[1.0; 4], Some(&[RECT { left: 300, top: 300, right: 1300, bottom: 420 }]));
                list.ClearRenderTargetView(view, &[0.0, 0.0, 0.0, 0.5], Some(&[RECT { left: 300, top: 900, right: 1300, bottom: 1500 }]));
                list.ResourceBarrier(&[transition(&letters, target, common)]);
                // (From this picture to the one before: 8 of its own pixels to the left.)
                list.ClearRenderTargetView(host.rtv(0, Some(&motion), None), &[-8.0, 0.0, 0.0, 0.0], None);
                let of = D3D12_DEPTH_STENCIL_VIEW_DESC {
                    Format: DXGI_FORMAT_D32_FLOAT_S8X24_UINT,
                    ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                };
                list.ClearDepthStencilView(host.dsv(&depth, Some(&of)), D3D12_CLEAR_FLAG_DEPTH | D3D12_CLEAR_FLAG_STENCIL, 0.01, 0, None);
                list.ResourceBarrier(&[transition(&motion, target, rest), transition(&depth, written, rest)]);
            }
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
            queue.Signal(&fence, frame).unwrap();
        }
    };
    let shown = crate::resource::HostTexture::displayed(scene.clone());
    let over = [Arc::new(crate::resource::HostTexture::displayed(letters.clone()))];
    let mut frame = 0u64;
    // The library sets itself up beside these presents, which show nothing. (Under a file name the driver has not seen: all of it.)
    let (began, mut skipped, mut longest) = (Instant::now(), 0, Duration::ZERO);
    loop {
        frame += 1;
        draw(frame);
        let at = Instant::now();
        let shows = host.present(&shown, &over, frame).is_some();
        if shows {
            larp_core::outln!(
                "the first picture after {:.1} s and {skipped} presents that showed nothing, none longer than {longest:?}; this one {:?}",
                began.elapsed().as_secs_f32(),
                at.elapsed()
            );
            break;
        }
        longest = longest.max(at.elapsed());
        skipped += 1;
        assert!(still_to_come(), "nothing is shown, and nothing is waited for");
    }
    if gives_up {
        // The layer's own swap chain shows the pictures, also when the library is done after all.
        assert!(!there() && !still_to_come() && began.elapsed() < Duration::from_secs(3));
        while began.elapsed() < Duration::from_secs(8) {
            frame += 1;
            draw(frame);
            assert!(host.present(&shown, &over, frame).is_some(), "not presented");
        }
        assert!(!there());
        // SAFETY: a plain query.
        unsafe { device.GetDeviceRemovedReason() }.expect("the device is there");
        return;
    }
    assert!(there() && !still_to_come());
    let mut run = |what: &str, frames: u32, inputs: bool| {
        if let Some(made) = held().as_mut() {
            made.tally = Tally::new();
        }
        for _ in 0..frames {
            frame += 1;
            draw(frame);
            if inputs {
                crate::dlssfg::pretend(&depth, &motion, small, frame == 1);
            }
            assert!(host.present(&shown, &over, frame).is_some(), "{what}: not presented");
            std::thread::sleep(Duration::from_millis(if checked { 30 } else { 15 }));
        }
        let held = held();
        let t = &held.as_ref().expect("Intel's swap chain").tally;
        larp_core::outln!("{what}: {} presents, {} named, {} shown, said {:?}, now {}, interface {:?}", t.presents, t.named, t.shown, t.said, now(),
            held.as_ref().unwrap().interface.as_ref().map(|i| i.1));
        (t.presents, t.named, t.shown)
    };
    run("the start", 1, true);
    let (_, named, count) = run("2x", 60, true);
    assert_eq!(named, 60);
    assert!(count >= 2 * 60 - 3, "2x: {count} shown of 60");
    if let Some(path) = env("LARP_XEFG_SHOT") {
        // SAFETY: the library's context; 0: nothing but made-up pictures.
        held().as_mut().map(|m| unsafe { (m.api.debug)(m.context, 0, 1, std::ptr::null_mut()) });
        run("made-up pictures alone", 30, true);
        grab(&path);
        held().as_mut().map(|m| unsafe { (m.api.debug)(m.context, 0, 0, std::ptr::null_mut()) });
    }
    crate::dlssfg::ask(0);
    let (presents, named, count) = run("off", 20, true);
    assert_eq!((named, count), (0, presents));
    crate::dlssfg::ask(3);
    let (.., count) = run("4x", 30, true);
    assert!(count >= 4 * 30 - 8, "4x: {count} shown of 30");
    crate::dlssfg::ask(1);
    let (presents, named, count) = run("without inputs", 12, false);
    assert_eq!((named, count), (0, presents));
    let (.., count) = run("with them again", 30, true);
    assert!(count >= 2 * 30 - 3, "again: {count} shown of 30");
    // Another size of the window: the buffers are made again after ten presents.
    let hwnd = crate::host::window_shown_in();
    for size in [[1500, 900], [1100, 700]] {
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos};
        // SAFETY: our window.
        unsafe { SetWindowPos(hwnd, None, 0, 0, size[0], size[1], SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) }.unwrap();
        let (_, named, count) = run("another size", 50, true);
        assert!(named == 50 && count >= 2 * 50 - 6, "another size: {named} named, {count} shown of 50");
    }
    // The whole screen, by the key: no frame, the picture in its own shape with black beside it, and as it was by the key again.
    let rect = || {
        let mut r = RECT::default();
        // SAFETY: our window; room for the answer.
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut r) }.unwrap();
        r
    };
    let key = || {
        use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_SYSKEYDOWN};
        // SAFETY: a message with plain values to our window, whose thread answers it.
        unsafe { SendMessageW(hwnd, WM_SYSKEYDOWN, Some(WPARAM(0x0D)), Some(LPARAM(1 << 29))) };
    };
    let screen = {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
        let mut told = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: plain questions; room for the answer, whose size is said.
        assert!(unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut told) }.as_bool());
        told.rcMonitor
    };
    let framed = rect();
    key();
    assert_eq!(rect(), screen);
    let (_, named, count) = run("the whole screen", 50, true);
    assert!(named == 50 && count >= 2 * 50 - 6, "the whole screen: {named} named, {count} shown of 50");
    larp_core::outln!("the picture stands at {:?} of the window", crate::planes::picture_in_the_window());
    if let Some(path) = env("LARP_XEFG_SHOT") {
        // SAFETY: as above.
        held().as_mut().map(|m| unsafe { (m.api.debug)(m.context, 0, 1, std::ptr::null_mut()) });
        run("the whole screen, made-up pictures alone", 30, true);
        grab(&format!("{path}.whole.bmp"));
        held().as_mut().map(|m| unsafe { (m.api.debug)(m.context, 0, 0, std::ptr::null_mut()) });
    }
    key();
    assert_eq!(rect(), framed);
    let (_, named, count) = run("with its frame again", 50, true);
    assert!(named == 50 && count >= 2 * 50 - 6, "with its frame again: {named} named, {count} shown of 50");
    // What a call waits for: the queue stands at a value that comes two seconds later. A call that waits for the queue is a danger where
    // the title's picture is made: what the queue stands at may be waiting for the lock that thread holds.
    struct Given(ID3D12Fence);
    // SAFETY: a fence may be signalled from any thread.
    unsafe impl Send for Given {}
    // SAFETY: a plain creation.
    let stand: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.unwrap();
    let mut value = 0u64;
    let mut while_it_stands = |what: &str, call: &mut dyn FnMut()| {
        value += 1;
        let (given, now) = (Given(stand.clone()), value);
        // SAFETY: the thread below gives the value.
        unsafe { queue.Wait(&stand, now) }.unwrap();
        let gives = std::thread::spawn(move || {
            let given = given;
            std::thread::sleep(Duration::from_secs(2));
            // SAFETY: as above.
            unsafe { given.0.Signal(now) }.unwrap();
        });
        let at = Instant::now();
        call();
        let took = at.elapsed();
        larp_core::outln!("while the queue stands, {what}: {took:?}{}", if took > Duration::from_millis(1800) { " WAITS FOR THE QUEUE" } else { "" });
        gives.join().unwrap();
    };
    while_it_stands("another number of pictures", &mut || held().as_mut().unwrap().tell(2, None));
    while_it_stands("off", &mut || held().as_mut().unwrap().tell(0, None));
    while_it_stands("on again", &mut || held().as_mut().unwrap().tell(1, None));
    while_it_stands("a present with a named frame", &mut || {
        frame += 1;
        draw(frame);
        crate::dlssfg::pretend(&depth, &motion, small, false);
        assert!(host.present(&shown, &over, frame).is_some(), "not presented");
    });
    // SAFETY: a plain query.
    unsafe { device.GetDeviceRemovedReason() }.expect("the device is there");
    std::thread::sleep(Duration::from_millis(300));
}

/// What ended a start on 2 Jan 2027: the frame generation's programs made by the driver while the upscaler had it make its own. By itself: `LARP_XESS_PATH=<folder> .. its_programs_beside_others --include-ignored --nocapture`: both are
/// made again and again for `LARP_TEST_SECONDS` (30; 0: once). `LARP_TEST_TOGETHER=1`: without taking turns (`crate::taketurns`), which
/// is to show the fault. `LARP_TEST_STORED=<the folder of a package that was played>`: and beside them every saved program of the
/// title's once.
#[test]
#[ignore = "needs LARP_XESS_PATH; the process ends where the driver does not stand it"]
fn its_programs_beside_others() {
    let env = |name: &str| std::env::var(name).ok();
    let _ = tracing::subscriber::set_global_default(Lines);
    let folder = std::path::PathBuf::from(env("LARP_XESS_PATH").expect("LARP_XESS_PATH"));
    let mut profile = larp_core::config::Profile::default();
    let package = env("LARP_TEST_STORED");
    if let Some(package) = &package {
        let file = std::path::Path::new(package).join("settings.ini");
        let lines = std::fs::read_to_string(&file).unwrap().replace("@here", package);
        profile = larp_core::config::Profile::parse(&file, &lines, None, |_, _| true).unwrap();
        profile.pipeline_workers = Some(16);
    }
    profile.xess_path = Some(folder.clone());
    let cache = profile.cache_dir.clone();
    larp_core::config::install(profile).expect("alone in its process");
    if let Some(cache) = cache {
        crate::pipeline::use_pipeline_cache(cache.join("pipelines"));
        crate::shader_cache::use_shader_cache(cache.join("shaders"));
        crate::shader_replace::open().unwrap();
    }
    crate::taketurns::OFF.store(env("LARP_TEST_TOGETHER").is_some(), Relaxed);
    let host = crate::host::host().expect("graphics device");
    crate::xess::prepare().unwrap();
    let api = api::load(&folder).unwrap();
    let most = Duration::from_secs(env("LARP_TEST_SECONDS").map_or(30, |n| n.parse().unwrap()));
    let (began, over, mut times) = (Instant::now(), AtomicBool::new(false), 0);
    let (upscalers, late) = (std::sync::atomic::AtomicU32::new(0), std::sync::atomic::AtomicU32::new(0));
    struct Over<'a>(&'a AtomicBool);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }
    std::thread::scope(|s| {
        // (Also where the set ups end in a panic: the scope waits for the upscalers' thread.)
        let _over = Over(&over);
        if package.is_some() {
            let all = || crate::pipeline::load_listed(0, 14, None, |line| larp_core::outln!("{line}")).unwrap();
            std::thread::Builder::new().name("larp-test-all".into()).spawn_scoped(s, all).unwrap();
        }
        s.spawn(|| {
            while !over.load(Relaxed) {
                let (context, answer) = crate::xess::create(0x29, [1280, 720], [1920, 1080]);
                assert_eq!(answer, crate::ffx::OK);
                // Put off, it is asked for again at each picture, as the title's dispatches do.
                let mut times = 0;
                while !context.stands() {
                    if over.load(Relaxed) {
                        return;
                    }
                    times += 1;
                    std::thread::sleep(Duration::from_millis(16));
                }
                late.fetch_add(u32::from(times > 0), Relaxed);
                drop(context);
                upscalers.fetch_add(1, Relaxed);
            }
        });
        loop {
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 1920,
                Height: 1080,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            // SAFETY: a plain creation.
            let factory: IDXGIFactory2 = unsafe { CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)) }.unwrap();
            let hidden = Hidden::new(&desc).unwrap();
            let work = Work { device: host.device.clone(), hwnd: hidden.hwnd, desc, queue: host.drawing_queue().clone(), factory, began: Instant::now() };
            let turn = crate::taketurns::turn(Duration::from_secs(60)).expect("the upscaler lets its turn go");
            let (asked, before) = (work.began.elapsed(), upscalers.load(Relaxed));
            let ([latency, context], _) = on(&api, &work, hidden.hwnd).unwrap();
            // SAFETY: contexts of ours that nothing uses, the one that leans on the other first.
            unsafe {
                (api.destroy)(context);
                (api.ll_destroy)(latency);
            }
            let beside = upscalers.load(Relaxed) - before;
            drop(turn);
            times += 1;
            larp_core::outln!("set up {times}: {:?}, {asked:?} of them until its turn; {beside} upscalers made meanwhile", work.began.elapsed());
            if began.elapsed() >= most {
                break;
            }
        }
    });
    // SAFETY: a plain query.
    unsafe { host.device.GetDeviceRemovedReason() }.expect("the device is there");
    larp_core::outln!("{times} set ups and {} upscalers stood, {} of these put off first", upscalers.load(Relaxed), late.load(Relaxed));
}

/// What the screen shows of the window, as a .bmp.
fn grab(path: &str) {
    save_picture(crate::host::window_shown_in(), path);
}

/// See [`grab`].
pub(crate) fn save_picture(hwnd: HWND, path: &str) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    // SAFETY: plain drawing calls with objects made and let go here.
    unsafe {
        let (mut r, mut at) = (RECT::default(), POINT::default());
        GetClientRect(hwnd, &mut r).unwrap();
        let _ = ClientToScreen(hwnd, &mut at);
        let (w, h) = (r.right, r.bottom);
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(dc, bitmap.into());
        BitBlt(dc, 0, 0, w, h, Some(screen), at.x, at.y, SRCCOPY).unwrap();
        let header = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        SelectObject(dc, old);
        GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        let mut out = b"BM".to_vec();
        out.extend((54 + pixels.len() as u32).to_le_bytes());
        out.extend([0u8; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(40u32.to_le_bytes());
        out.extend(w.to_le_bytes());
        out.extend((-h).to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        out.extend([0u8; 24]);
        out.extend(pixels);
        std::fs::write(path, out).unwrap();
    }
}
