/// What the window's title says: the title's own text, how the queued pipelines stand while they
/// are being made ([`caption_status`]), and the meter's line.
struct Caption {
    own: Option<(usize, Vec<u16>)>,
    trial: Option<String>,
    status: Option<String>,
    meter: String,
}


/// geneva (12 Dec 2026): `status` stands in the window's title from now on (none: nothing does).
/// The thread that counts the pipelines calls it: it is seen while the title presents nothing, or
/// a black picture. Before the first second of presents there is no window known: from then on.
pub(crate) fn caption_status(status: Option<String>) {
    let mut parts = RUNTIME.caption.lock().unwrap_or_else(|e| e.into_inner());
    parts.status = status;
    parts.set();
}

/// What [`caption_status`] said last.
pub(crate) fn caption_status_now() -> Option<String> {
    RUNTIME.caption.lock().unwrap_or_else(|e| e.into_inner()).status.clone()
}

/// The trial under way (`crate::trial`), for the window's title.
pub(crate) fn trial_caption(trial: Option<String>) {
    let mut parts = RUNTIME.caption.lock().unwrap_or_else(|e| e.into_inner());
    parts.trial = trial;
    parts.set();
}

impl Caption {
    fn set(&self) {
        let Some((hwnd, own)) = &self.own else { return };
        let mut text = own.clone();
        for part in self.trial.iter().chain(&self.status).chain([&self.meter]).filter(|p| !p.is_empty()) {
            text.extend(" | ".encode_utf16().chain(part.encode_utf16()));
        }
        text.push(0);
        // Setting the text waits for the window's thread (a title thread,
        // which may not pump for a while), so a thread of ours does it and
        // presenting never waits; it takes the newest text when free.
        static PENDING: Mutex<Option<(usize, Vec<u16>)>> = Mutex::new(None);
        static SETTER: std::sync::Once = std::sync::Once::new();
        *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some((*hwnd, text));
        SETTER.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("larp-caption".into())
                .spawn(|| {
                    loop {
                        let next = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take();
                        match next {
                            // SAFETY: a window handle and a NUL-terminated text.
                            Some((hwnd, text)) => unsafe {
                                let _ = SetWindowTextW(HWND(hwnd as *mut _), PCWSTR(text.as_ptr()));
                            },
                            None => std::thread::sleep(std::time::Duration::from_millis(100)),
                        }
                    }
                });
        });
    }
}

/// The swap chain could not be made again at the window's size: its pictures keep the title's.
static NOT_THE_WINDOW_S: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the swap chain's pictures take in memory.
fn pictures_bytes(width: u32, height: u32) -> u64 {
    u64::from(BUFFERS) * u64::from(width) * u64::from(height) * 4
}

/// `present_size = window`: the size of the window the pictures are shown in, once it has stood still for ten of them (the
/// first at once), or a smaller one of its shape ([`no_larger`]). None where that is not asked for, or cannot be had, or is no size to
/// make pictures of. The title's own picture is of `own`.
fn window_size(own: (u32, u32)) -> Option<(u32, u32)> {
    static ASKED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let on = larp_core::config::active().present_size.as_deref().is_some_and(|v| v.trim() == "window");
        if on {
            tracing::info!("present: the picture at the window's own size (present_size = window)");
        }
        on
    });
    static OFF: crate::trial::Quick = crate::trial::Quick::new("no_window_size");
    if !*ASKED || NOT_THE_WINDOW_S.load(Ordering::Relaxed) || OFF.on() {
        return None;
    }
    static STILL: Mutex<Still> = Mutex::new(Still { taken: None, seen: (0, 0), times: 0 });
    let now = client_size()?;
    let window = STILL.lock().unwrap_or_else(|e| e.into_inner()).next(now)?;
    Some(no_larger(window, own, larp_core::config::active().present_lines))
}

/// geneva (2 Jan 2027): the picture for a window of `window`, in its shape: as large, but of no more pixels than 3840x2400 has, and with
/// `present_lines = <n>` no more than `most` rows of the title's picture (of the shape of `own`) in it. The system enlarges it to the
/// window: where that covers the screen, the screen's own scaler does it, and the card draws and makes up so many pixels less.
fn no_larger(window: (u32, u32), own: (u32, u32), most: Option<u32>) -> (u32, u32) {
    let place = |(w, h): (u32, u32)| crate::planes::place([w, h], [own.0, own.1]);
    let (wide, high, rows) = (f64::from(window.0), f64::from(window.1), f64::from(place(window)[3]));
    let kept = most.map_or(1.0, |most| f64::from(most) / rows).min((3840.0 * 2400.0 / (wide * high)).sqrt());
    if kept >= 1.0 {
        return window;
    }
    let even = |n: f64| (n * kept / 2.0).round() as u32 * 2;
    let size = (even(wide), even(high));
    // (Of the picture's shape but for a row or two: then of exactly that shape, or one of the title's own size would be stretched by these
    // and not finished texel for texel.)
    if place(size) == [0, 0, size.0, size.1] { (even(rows * f64::from(own.0) / f64::from(own.1)), even(rows)) } else { size }
}

/// A window's size as it is taken for its pictures.
struct Still {
    taken: Option<(u32, u32)>,
    seen: (u32, u32),
    times: u32,
}

impl Still {
    /// The window had the size `now` at a picture: the size the picture takes.
    fn next(&mut self, now: (u32, u32)) -> Option<(u32, u32)> {
        self.times = if now == self.seen { self.times.saturating_add(1) } else { 1 };
        self.seen = now;
        let sound = now.0 >= 640 && now.1 >= 360;
        if sound && (self.taken.is_none() || self.times >= 10) {
            self.taken = Some(now);
        }
        self.taken
    }
}

#[test]
fn a_smaller_picture_has_the_window_s_shape() {
    let own = (1920, 1080);
    // A screen of 16:10, where the title's picture then is as large as the title makes it; and its shape again on the same screen.
    assert_eq!(no_larger((3000, 1876), own, Some(1080)), (1920, 1200));
    assert_eq!(crate::planes::place([1920, 1200], [1920, 1080]), [0, 60, 1920, 1080]);
    assert_eq!(no_larger((3840, 2160), own, Some(1440)), (2560, 1440));
    // A framed window a row or two off that shape: the title's own size to the texel.
    for window in [(2972, 1671), (2542, 1429), (2974, 1672), (2560, 1441), (2560, 1444), (2560, 1446), (3000, 1684), (3000, 1695)] {
        assert_eq!(no_larger(window, own, Some(1080)), (1920, 1080), "{window:?}");
    }
    // None is made larger, and without the line all are as the window.
    for (window, most) in [((1920, 1200), Some(1080)), ((1280, 720), Some(1080)), ((3000, 1876), None), ((3840, 2400), None), ((2542, 1429), None)] {
        assert_eq!(no_larger(window, own, most), window);
    }
    // A screen of more pixels than 3840x2400 has its shape, too, and one that is only wide or upright all of its own.
    for (window, kept, at) in [
        ((5120, 2880), (4048, 2276), [0, 0, 4048, 2276]),
        ((3840, 2560), (3718, 2478), [0, 193, 3718, 2091]),
        ((5120, 1440), (5120, 1440), [1280, 0, 2560, 1440]),
        ((5760, 1080), (5760, 1080), [1920, 0, 1920, 1080]),
    ] {
        assert_eq!(no_larger(window, own, None), kept);
        assert_eq!(crate::planes::place([kept.0, kept.1], [1920, 1080]), at);
    }
}

#[test]
fn a_window_s_size_is_taken_at_once_and_a_new_one_when_it_stands() {
    let mut still = Still { taken: None, seen: (0, 0), times: 0 };
    assert_eq!(still.next((2999, 1685)), Some((2999, 1685)));
    // Closed to its bar, or drawn along by the hand: the pictures stay as they are.
    assert_eq!(still.next((0, 0)), Some((2999, 1685)));
    for w in 1..30 {
        assert_eq!(still.next((2999 - w, 1685)), Some((2999, 1685)));
    }
    for _ in 0..8 {
        assert_eq!(still.next((2970, 1685)), Some((2999, 1685)));
    }
    assert_eq!(still.next((2970, 1685)), Some((2970, 1685)));
    assert_eq!(Still { taken: None, seen: (0, 0), times: 0 }.next((200, 100)), None);
}

/// The window the pictures are shown in, for a test.
#[cfg(test)]
pub(crate) fn window_shown_in() -> HWND {
    HWND(RUNTIME.shown_in.load(Ordering::Acquire) as *mut _)
}

impl Host {
    /// The queue that draws, for a test.
    #[cfg(test)]
    pub(crate) fn drawing_queue(&self) -> &ID3D12CommandQueue {
        &self.queues[crate::queues::GRAPHICS]
    }

    /// Shows `shown`, a title texture's host copy, as frame `frame` (saved
    /// if captures are on), with the planes `over` laid over it in their
    /// order (`crate::planes`); the window's picture has the size of the
    /// largest of them. The title has handed them to the display, which
    /// on the host is the common layout (`crate::barriers`): the copy and
    /// the draws read them there, bracketed like any of the layer's own at
    /// a submission if they are not. `None` if nothing was shown; else, in
    /// diagnostics builds, whether the frame was black.
    pub(crate) fn present(
        &self,
        shown: &crate::resource::HostTexture,
        over: &[std::sync::Arc<crate::resource::HostTexture>],
        frame: u64,
    ) -> Option<bool> {
        let _zone = larp_tracy::zone!("present: copy and Present");
        let texture = &shown.texture;
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let Some(format) = swap_format(desc.Format) else {
            tracing::warn!(format = desc.Format.0, "present: a picture of this format cannot be presented");
            return None;
        };
        // The planes laid over the first, each with the format it is read
        // in: its own as the window has it.
        let over: Vec<(&crate::resource::HostTexture, DXGI_FORMAT, u32, u32)> = over
            .iter()
            .filter_map(|plane| {
                // SAFETY: a live resource.
                let of = unsafe { plane.texture.GetDesc() };
                let Some(viewed) = swap_format(of.Format) else {
                    static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                    if !ONCE.swap(true, Ordering::Relaxed) {
                        tracing::warn!(format = of.Format.0, "present: a plane of this format is not shown (said once)");
                    }
                    return None;
                };
                Some((&**plane, viewed, of.Width as u32, of.Height))
            })
            .collect();
        let own = (desc.Width as u32, desc.Height);
        // geneva (11 Dec 2026): `present_size=first` keeps the picture at the first plane's
        // size (the title's 3D picture, 1920x1080) and draws the later planes (its interface,
        // 3840x2160 for the 4K display the layer reports) shrunk over it, instead of stretching the
        // first plane to the largest. The window shows far fewer pixels than 4K on this laptop, and
        // the picture's passes run twice a title frame under frame generation. Unset: as before.
        static FIRST: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            let on = larp_core::config::active().present_size.as_deref().is_some_and(|v| matches!(v.trim(), "first" | "window"));
            if on {
                tracing::info!("present: the picture at the first plane's size, later planes drawn over it at that size (present_size=first)");
            }
            on
        });
        // geneva (26 Dec 2026): or at the window's own size (`present_size = window`), enlarged by the layer and not by the
        // system ([`crate::planes`]).
        let (width, height) = match window_size(own) {
            Some(window) => window,
            None if *FIRST => own,
            None => over.iter().fold(own, |(w, h), plane| (w.max(plane.2), h.max(plane.3))),
        };
        // geneva (2 Jan 2027): in the middle and in its own shape, where the window has another.
        let place = crate::planes::place([width, height], [own.0, own.1]);
        crate::planes::stands([width, height], place);
        let barred = [place[2], place[3]] != [width, height];
        // The first plane is copied where it has the picture's size, and
        // drawn stretched where it has not.
        let whole = own == (place[2], place[3]);
        let larger = own.0 < place[2] && own.1 < place[3];
        if !over.is_empty() {
            static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !ONCE.swap(true, Ordering::Relaxed) {
                tracing::debug!(
                    first = ?own,
                    over = ?over.iter().map(|plane| (plane.2, plane.3)).collect::<Vec<_>>(),
                    picture = ?(width, height),
                    frame,
                    "present: the title presents more than one plane; the later ones are blended over the first"
                );
            }
        }
        let mut presenter = self.presenter.lock().unwrap_or_else(|e| e.into_inner());
        if presenter.is_none() {
            // geneva (1 Jan 2027): Intel's library may still set itself up. The title goes on meanwhile, and nothing is shown.
            if !crate::xefg::sets_up() {
                *presenter = match self.presenter(width, height, format) {
                    Ok(p) => p,
                    Err(e) => {
                        static TIMES: AtomicU64 = AtomicU64::new(0);
                        if (TIMES.fetch_add(1, Ordering::Relaxed) + 1).is_power_of_two() {
                            tracing::warn!(error = %e, "swap chain: not made");
                        }
                        None
                    }
                };
            }
            if presenter.is_none() {
                drop(presenter);
                // (About the pace a screen would hold it to.)
                std::thread::sleep(std::time::Duration::from_millis(16));
                return None;
            }
        }
        let p = presenter.as_mut()?;
        if (p.width, p.height, p.format) != (width, height, format) {
            // Presents sent ahead hold back buffers until they have run.
            settle_now(WHY_SYNC);
            if p.even {
                crate::pacer::drain();
            }
            crate::dlssfg::before_resize();
            // geneva (2 Jan 2027): Intel's in its turn ([`crate::taketurns`]); where the upscaler is at its programs, at a later picture.
            let turn = if p.intel { Some(crate::taketurns::turn(std::time::Duration::from_secs(1))?) } else { None };
            if let Some(turn) = &turn {
                crate::xefg::before_resize(width, height, turn);
            }
            // geneva (28 Dec 2026): of whole pieces of the PC's memory (`crate::cushion`).
            crate::cushion::give(pictures_bytes(width, height));
            // SAFETY: no back buffer is held; every submission was waited for.
            let resized = unsafe {
                p.swap_chain
                    .ResizeBuffers(BUFFERS, width, height, format, swap_chain_flags())
            };
            drop(turn);
            match resized {
                Ok(()) => {
                    (p.width, p.height, p.format) = (width, height, format);
                    tracing::info!(
                        width,
                        height,
                        format = format.0,
                        frame,
                        "swap chain: buffers made again for another size or format"
                    );
                    self.log_video_memory("right after the swap chain's buffers were made again");
                }
                Err(e) => {
                    tracing::warn!(error = %e, width, height, "swap chain: not resized");
                    // (From the next picture on at the title's size again.)
                    NOT_THE_WINDOW_S.store(true, Ordering::Relaxed);
                    return None;
                }
            }
        }
        // Frame generation shows the frame itself, behind the frames it
        // generates before it, unless the frame is read back at once.
        let read_now = crate::capture::wanted(frame) || crate::capture::listed(frame);
        let laid: Vec<crate::dlssfg::Over> = over.iter().map(|plane| (plane.0, plane.1)).collect();
        if !p.even
            && crate::dlssfg::present(self, &p.swap_chain, shown, &laid, [own.0, own.1], [width, height], format, read_now)
        {
            p.meter.frame(p.hwnd);
            return Some(false);
        }
        // SAFETY: our swap chain, list and a live source texture.
        unsafe {
            let (index, back) = if p.even {
                // (A texture of ours: the window's buffers are for the swap chain's own queue alone.)
                crate::pacer::room(&self.device, width, height, format)?
            } else {
                let Ok(back) = p.swap_chain.GetBuffer::<ID3D12Resource>(p.swap_chain.GetCurrentBackBufferIndex()) else {
                    return None;
                };
                (0, back)
            };
            // Sent ahead ([`late`]) unless the frame is to be
            // read back at once (a saved or listed frame): then a list of
            // its own, one whose last flight has finished or a new one.
            let mut air = 0;
            let slot = if late() && !read_now {
                let finished = RUNTIME.finished.load(Ordering::Acquire);
                air = p.ahead.iter().filter(|(_, flown)| *flown > finished).count() as u64;
                p.ahead.iter().position(|(_, flown)| *flown <= finished).or_else(|| {
                    let list = self.new_list().ok()?;
                    list.close();
                    p.ahead.push((list, 0));
                    Some(p.ahead.len() - 1)
                })
            } else {
                None
            };
            let copy = match slot {
                Some(i) => &p.ahead[i].0,
                None => &p.copy,
            };
            copy.reset();
            // geneva (12 Dec 2026): it has work, whatever the count of the title's says. Without this
            // `skip_empty_lists=1` left the picture's copy out: the window was black wherever the
            // frame generation did not show the frame, so through every loading, and all through run
            // 32look, which had none.
            copy.clamp_blocks_end();
            let list = copy.list();
            // Its card time under its own name; it goes with the
            // submission made of it below (`crate::cardzones::layer`).
            crate::cardzones::layer(list, false, "layer: the present's copy");
            // `last_smooth`: the first plane is drawn with its edges smoothed, not copied.
            let smooth = (whole || larger) && crate::planes::smooths(self, format);
            let copied = whole && !smooth && !barred;
            let reads = if copied { crate::barriers::ACCESS_COPY_SOURCE } else { crate::barriers::ACCESS_SHADER_RESOURCE };
            let (mut read, mut unread) = crate::barriers::bracket(shown, reads);
            for plane in &over {
                let (there, from) = crate::barriers::bracket(plane.0, crate::barriers::ACCESS_SHADER_RESOURCE);
                read.extend(there);
                unread.extend(from);
            }
            crate::barriers::record_textures(list, &read);
            // geneva (31 Dec 2026): what XeSS frame generation is to be told of the frame: the picture without what lies over it,
            // and that by itself.
            let split = if p.intel { crate::xefg::begin() } else { None };
            let (apart, mut panel) = (split.is_some(), None);
            // The picture: the first plane, then the others over it. With
            // planes drawn, a saved frame is read from the picture.
            let drawn = !copied || !over.is_empty() || apart;
            let mut state = D3D12_RESOURCE_STATE_PRESENT;
            let to = |state: &mut D3D12_RESOURCE_STATES, next: D3D12_RESOURCE_STATES| {
                list.ResourceBarrier(&[transition(&back, *state, next)]);
                *state = next;
            };
            if copied {
                to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
                list.CopyResource(&back, texture);
            }
            if drawn {
                to(&mut state, D3D12_RESOURCE_STATE_RENDER_TARGET);
                if !copied {
                    // (Larger than it is: finished at its own size first, then enlarged.)
                    let done = if larger && smooth { crate::planes::finished(self, list, texture, [own.0, own.1], format) } else { None };
                    let how = match (larger, smooth) {
                        (true, _) => crate::planes::How::Fit,
                        (false, true) => crate::planes::How::Smooth,
                        (false, false) => crate::planes::How::Whole,
                    };
                    crate::planes::record(self, list, &back, [width, height], format, done.as_ref().unwrap_or(texture), format, how);
                }
                let planes = |onto: &ID3D12Resource| {
                    for plane in &over {
                        crate::planes::record(self, list, onto, [width, height], format, &plane.0.texture, plane.1, crate::planes::How::Over);
                    }
                };
                match split {
                    Some(split) => panel = split.record(self, copy, &back, [width, height], place, format, planes),
                    None => planes(&back),
                }
            }
            let capture = crate::capture::wanted(frame)
                .then(|| {
                    if drawn {
                        to(&mut state, D3D12_RESOURCE_STATE_COPY_SOURCE);
                        crate::capture::read_back(&self.device, list, &back)
                    } else {
                        crate::capture::read_back(&self.device, list, texture)
                    }
                })
                .flatten();
            if state != D3D12_RESOURCE_STATE_COPY_DEST {
                to(&mut state, D3D12_RESOURCE_STATE_COPY_DEST);
            }
            // The layer's panel over the frame, if one shows. (A copy over a copy: the first is waited for.)
            let overlay = if apart {
                panel
            } else if crate::overlay::shown() {
                let _ = crate::barriers::sync_on(list);
                crate::overlay::record(self, list, &back, format, width, height)
            } else {
                None
            };
            #[cfg(feature = "diagnostics")]
            let probe = if slot.is_some() { None } else { crate::capture::probe(&self.device, list, texture) };
            // Diagnostics: rows for the pass recorder's flash detector.
            #[cfg(feature = "diagnostics")]
            let rows = crate::passrec::rows(list, texture, frame);
            crate::barriers::record_textures(list, &unread);
            list.ResourceBarrier(&[transition(&back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT)]);
            crate::cardzones::layer_close(list);
            copy.close();
            let flown = match slot {
                Some(i) => {
                    let flown = self.execute_own(copy);
                    p.ahead[i].1 = flown;
                    flown
                }
                None => {
                    self.execute(&[copy]);
                    0
                }
            };
            #[cfg(feature = "diagnostics")]
            crate::passrec::rows_sent(rows, flown);
            // (`input_late`: before the hold below, so that a held frame's card work counts in full.)
            if flown != 0 {
                crate::steady::late::sent(flown, &RUNTIME.finished);
            }
            if let Some(panel) = overlay {
                // Until the list that copies from it has run.
                retire(panel);
            }
            if let Some((buffer, footprint)) = capture {
                crate::capture::save_read_back(frame, &buffer, &footprint);
            }
            {
                let _zone = larp_tracy::zone!("swap chain Present");
                crate::onelist::frame();
                crate::steady::hold();
                let called = std::time::Instant::now();
                if p.even {
                    crate::pacer::given(flown, index, &RUNTIME.finished);
                } else if p.intel {
                    crate::xefg::before();
                    presented(p.swap_chain.Present(0, present_flags()));
                    crate::xefg::after_present(called.elapsed());
                } else {
                    presented(p.swap_chain.Present(0, present_flags()));
                }
                if flown != 0 {
                    present_ahead(flown, air, called.elapsed());
                }
                if !p.even {
                    how_shown(&p.swap_chain);
                }
            }
            p.meter.frame(p.hwnd);
            #[cfg(feature = "diagnostics")]
            return Some(probe.is_some_and(|b| crate::capture::black(&b)));
            #[cfg(not(feature = "diagnostics"))]
            Some(false)
        }
    }

    /// `None`: not yet, Intel's library sets itself up first ([`crate::xefg::chain`]).
    fn presenter(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Option<Presenter>> {
        let hwnd = match title_window() {
            Some(hwnd) => hwnd,
            None => window(width, height)?,
        };
        crate::refresh::raise(hwnd);
        self.log_video_memory("right before the swap chain is made");
        crate::cushion::give(pictures_bytes(width, height));
        // SAFETY: plain object creation for our window.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            // Presents that the screen's refresh does not hold, where the
            // system has them ([`TEARING`]).
            let mut tearing = windows::core::BOOL(0);
            let asked = factory.cast::<IDXGIFactory5>().and_then(|f| {
                f.CheckFeatureSupport(
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    std::ptr::from_mut(&mut tearing).cast(),
                    std::mem::size_of::<windows::core::BOOL>() as u32,
                )
            });
            // geneva (12 Dec 2026): `no_tearing=1`: only whole pictures are shown.
            let whole = larp_core::config::active().no_tearing.unwrap_or(false);
            if whole {
                tracing::info!("swap chain: no picture is shown before the one on the screen is done (no_tearing=1)");
            }
            RUNTIME.tearing.store(asked.is_ok() && tearing.as_bool() && !whole, Ordering::Relaxed);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: BUFFERS,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: swap_chain_flags().0 as u32,
                ..Default::default()
            };
            // geneva (31 Dec 2026): Intel's where its frame generation is asked for; it shows the pictures by itself.
            let queue = &self.queues[crate::queues::GRAPHICS];
            let made = match crate::xefg::chain(self, hwnd, &desc, queue, &factory) {
                crate::xefg::Chain::Made(chain, as_made) => Some((chain, as_made)),
                crate::xefg::Chain::Later => return Ok(None),
                crate::xefg::Chain::No => None,
            };
            let intel = made.is_some();
            // (Intel's was begun some presents ago: a size that is another by now is made good right behind this.)
            let (width, height, format) = made.as_ref().map_or((width, height, format), |(_, d)| (d.Width, d.Height, d.Format));
            let shows = if intel { None } else { crate::pacer::queue(&self.device) };
            let even = shows.is_some();
            let swap_chain = match made {
                Some((chain, _)) => chain,
                None => factory
                    .CreateSwapChainForHwnd(shows.as_ref().unwrap_or(queue), hwnd, &desc, None, None)?
                    .cast::<IDXGISwapChain3>()?,
            };
            if even {
                crate::pacer::shows(&swap_chain);
            }
            // DXGI's own Alt+Enter puts the swap chain into its full-screen
            // state, where a flip-model swap chain presents nothing until
            // its buffers are made again for the screen; ours follow the
            // title's picture. The layer takes the key itself
            // ([`alt_enter`]). On the factory the swap chain names as its
            // parent, which is the one whose association counts.
            let associated = swap_chain
                .GetParent::<IDXGIFactory1>()
                .and_then(|parent| parent.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER));
            if let Err(e) = associated {
                tracing::warn!(error = %e, "window: DXGI still handles Alt+Enter (its full-screen state shows nothing)");
            }
            RUNTIME.shown_in.store(hwnd.0 as usize, Ordering::Release);
            covers_from_the_start(hwnd);
            crate::launcher::aside();
            let copy = self.new_list()?;
            copy.close();
            tracing::info!(
                width,
                height,
                format = format.0,
                tearing = RUNTIME.tearing.load(Ordering::Relaxed),
                "swap chain: presenting to a window"
            );
            self.log_video_memory("right after the swap chain is made");
            Ok(Some(Presenter {
                swap_chain,
                width,
                height,
                format,
                copy,
                ahead: Vec::new(),
                hwnd,
                meter: Meter::new(),
                even,
                intel,
            }))
        }
    }
}

