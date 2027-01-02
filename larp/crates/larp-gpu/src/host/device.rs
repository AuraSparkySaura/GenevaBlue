/// `VKD3D_CONFIG`, if it asks vkd3d-proton for its fault report or its
/// breadcrumbs (`fault`, `breadcrumbs`, `breadcrumbs_sync`,
/// `breadcrumbs_trace`: whole names between commas or semicolons, as it
/// reads them).
fn vkd3d_reports_faults() -> Option<String> {
    let config = std::env::var("VKD3D_CONFIG").ok()?;
    config
        .split([',', ';'])
        .any(|o| o == "fault" || o == "breadcrumbs" || o == "breadcrumbs_sync" || o == "breadcrumbs_trace")
        .then_some(config)
}

/// The host GPU, created on first use; `None` without one (a run then
/// behaves as before: nothing executes).
pub(crate) fn host() -> Option<&'static Host> {
    RUNTIME.host.get_or_init(|| match create() {
        Ok(host) => Some(host),
        Err(e) => {
            tracing::error!(error = %e, "host device: no D3D12 device; command lists will not run");
            None
        }
    })
    .as_ref()
}

fn create() -> windows::core::Result<Host> {
    // Before the device: vkd3d-proton reads its options when it is made.
    crate::pipeline::prepare_host();
    // And PIX's capture libraries hook its making.
    crate::pix::load();
    // And NVIDIA's Aftermath takes no device made before it was enabled.
    #[cfg(feature = "aftermath")]
    crate::aftermath::enable();
    // SAFETY: plain D3D12 object creation with valid descriptions.
    unsafe {
        // The debug layer under its switch, in every build: a fault that
        // shows only at a release build's frame times is looked for there.
        let debug = larp_core::config::active().d3d12_debug.unwrap_or(false);
        if debug {
            let mut layer: Option<ID3D12Debug> = None;
            match D3D12GetDebugInterface(&mut layer) {
                Ok(()) => layer.iter().for_each(|l| l.EnableDebugLayer()),
                Err(e) => tracing::warn!(error = %e, "D3D12 debug layer: not available (d3d12_debug)"),
            }
            // GPU-based validation (`d3d12_gbv`): out-of-range
            // descriptor heap indices and the like become messages naming
            // the command instead of page faults. Without state tracking
            // (directly indexed textures are not transitioned).
            if larp_core::config::active().d3d12_gbv.unwrap_or(false)
                && let Some(l) = &layer
            {
                if let Ok(d1) = l.cast::<ID3D12Debug1>() {
                    d1.SetEnableGPUBasedValidation(true);
                }
                if let Ok(d2) = l.cast::<ID3D12Debug2>() {
                    d2.SetGPUBasedValidationFlags(
                        D3D12_GPU_BASED_VALIDATION_FLAGS_DISABLE_STATE_TRACKING,
                    );
                }
                tracing::debug!("D3D12 debug layer: GPU-based validation on (d3d12_gbv)");
            }
        }
        // Device-removed data (the command that faulted, the faulting
        // address), read when the device is removed.
        if dred_on() {
            let mut dred: Option<ID3D12DeviceRemovedExtendedDataSettings> = None;
            if D3D12GetDebugInterface(&mut dred).is_ok()
                && let Some(dred) = dred
            {
                dred.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                dred.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                if dred_labels_only() {
                    match dred.cast::<ID3D12DeviceRemovedExtendedDataSettings2>() {
                        Ok(dred) => {
                            dred.UseMarkersOnlyAutoBreadcrumbs(true);
                            tracing::info!("device-removed data: the card writes where it is at our labels only (dred_labels_only)");
                        }
                        Err(e) => tracing::warn!(error = %e, "device-removed data: this D3D12 knows no labels only (dred_labels_only)"),
                    }
                }
            }
        }
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device = device.ok_or_else(windows::core::Error::empty)?;
        #[cfg(feature = "aftermath")]
        crate::aftermath::initialize(&device);
        enhanced_barriers(&device)?;
        // The runtime's background work (the driver compiling shaders again
        // on the "D3D Background Thread"s, for minutes after pipelines were
        // made or loaded) is left as it is: while those threads ran, the
        // same shot took 1,000-1,200 ms a frame, and 830-950 ms from the
        // moment they stopped (one run), but whether
        // the card is slower with the shaders it then keeps is not known.
        // geneva (10 Dec 2026): `background_work=off` asks the runtime and the driver for
        // none (`ID3D12Device6::SetBackgroundProcessingMode`). In one run all eight of those
        // threads were in the driver's shader compiler at every stack sample from the first
        // seconds of 3D on, and in the slow stretch they were the threads inside the process
        // heap at the lowest priority while the submitting thread waited in `RtlFreeHeap` /
        // `RtlAllocateHeap` for the heap's lock.
        background_work(&device);
        tracing::info!(
            private = crate::privheap::on(),
            "host: the layer's own memory comes from a heap of its own or the process heap"
        );
        // the widest wave the GPU runs: 32 (NVIDIA) gets console wave64 compute programs whose
        // cross-lane code stays in 32-lane halves translated for waves of 32
        let mut o1 = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut o1).cast(), size_of_val(&o1) as u32)
            .is_ok()
        {
            tracing::info!(min = o1.WaveLaneCountMin, max = o1.WaveLaneCountMax, "host device: wave lanes");
            larp_shader::emit::set_host_max_wave(o1.WaveLaneCountMax);
            crate::pipeline::least_lanes(o1.WaveLaneCountMin);
        }
        // geneva (Intel port, 2026-12-05): what the translator must do without on this host. An
        // Intel Arc 140T has neither barycentrics nor 64-bit atomics on typed resources; with them
        // missing, every pipeline whose program asks for one is refused.
        let mut o3 = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, (&raw mut o3).cast(), size_of_val(&o3) as u32)
            .is_ok()
        {
            larp_shader::emit::set_host_barycentrics(o3.BarycentricsSupported.as_bool());
            tracing::info!(barycentrics = o3.BarycentricsSupported.as_bool(), "host device: barycentrics (read as zero without them)");
        }
        let mut o9 = D3D12_FEATURE_DATA_D3D12_OPTIONS9::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS9, (&raw mut o9).cast(), size_of_val(&o9) as u32)
            .is_ok()
        {
            larp_shader::emit::set_host_atomic64_typed(o9.AtomicInt64OnTypedResourceSupported.as_bool());
            tracing::info!(
                typed = o9.AtomicInt64OnTypedResourceSupported.as_bool(),
                "host device: 64-bit atomics on typed resources (taken apart without them)"
            );
        }
        // And an Intel card: no `IsHelperLane` in pixel programs (its compiler ends the process or
        // the device at a mesh pipeline whose pixel program asks it; `HOST_HELPER_LANES`).
        {
            use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4};
            let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
                .and_then(|f| f.EnumAdapterByLuid::<IDXGIAdapter1>(device.GetAdapterLuid()));
            let card = adapter.as_ref().map_err(Clone::clone).and_then(|a| a.GetDesc1());
            if let Ok(adapter) = &adapter {
                crate::thispc::seen(adapter);
            }
            let (vendor, number) = card.as_ref().map_or((0, 0), |d| (d.VendorId, d.DeviceId));
            // Memory of its own, or the PC's (`cardmem/shared.rs`).
            let mut memory = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
            let apart = device
                .CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut memory).cast(), size_of_val(&memory) as u32)
                .is_ok()
                && !memory.UMA.as_bool();
            crate::cardmem::shared::card_apart(apart);
            if let Ok(d) = &card {
                let name = String::from_utf16_lossy(&d.Description);
                tracing::info!(
                    card = name.trim_end_matches('\0'),
                    number = format_args!("{vendor:04x}:{number:04x}"),
                    own_memory_mb = d.DedicatedVideoMemory >> 20,
                    "host device: the card has {}",
                    if apart { "memory of its own" } else { "the PC's memory" }
                );
            }
            tracing::info!("this PC: {}", crate::thispc::said());
            let intel = vendor == 0x8086;
            larp_shader::emit::set_host_helper_lanes(!intel);
            // Nor a limit on offsets through its views (`HOST_BOUNDS`).
            larp_shader::emit::set_host_bounds(intel);
            // And whether two waves of 32 that make a group go in step (`HOST_IN_STEP`).
            larp_shader::emit::set_host_in_step(vendor, number);
            // And whether no ray is traced (`crate::rt::off`, `crate::rt::miss`; an Intel card by default).
            let settings = larp_core::config::active();
            larp_shader::emit::sites::set_no_rays(!settings.rt.unwrap_or(!intel) && settings.rt_miss.unwrap_or(true));
            tracing::info!(intel, "host device: pixel programs ask for helper lanes (not on an Intel card)");
        }
        let messages = debug
            .then(|| device.cast::<ID3D12InfoQueue>().ok())
            .flatten();
        if debug {
            crate::checker::listen(&device);
        }
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let compute: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: crate::queues::compute_type(),
            ..Default::default()
        })?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let compute_fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let copy_queue: ID3D12CommandQueue = if crate::queues::copies_apart() {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_COPY, ..Default::default() })?
        } else {
            queue.clone()
        };
        let copy_fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let tiles_fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let event = CreateEventW(None, false, false, None)?;
        let rtv_size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
        let adapter = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter3>(device.GetAdapterLuid()))
            .ok();
        tracing::info!("host device: D3D12 device made");
        // geneva (28 Dec 2026): whole pieces of the PC's memory kept for the card's memory to come.
        crate::cushion::fill(&device, crate::cardmem::shared::apart());
        crate::allocators::ahead::start(&device);
        Ok(Host {
            device,
            queues: [queue, compute],
            fences: [fence, compute_fence],
            submitted: Mutex::new([0; 2]),
            signalled: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
            waited: Mutex::new([0; 2]),
            ordered: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
            sends_made: std::sync::atomic::AtomicBool::new(false),
            sends_at: std::sync::atomic::AtomicU64::new(0),
            copy_queue,
            copy_fence,
            copy_sent: std::sync::atomic::AtomicU64::new(0),
            copy_waited: Mutex::new([0; 2]),
            tiles_fence,
            tiles_sent: std::sync::atomic::AtomicU64::new(0),
            tiles_waited: std::sync::atomic::AtomicU64::new(0),
            event,
            rtv_size,
            messages,
            presenter: Mutex::new(None),
            adapter,
        })
    }
}

/// What the host device must have for the layer's barriers: D3D12 enhanced
/// barriers (`D3D12_OPTIONS12.EnhancedBarriersSupported`), and its lists as
/// `ID3D12GraphicsCommandList7`, whose `Barrier` records them. The title's
/// barrier groups and the layer's own waits go to the host as enhanced
/// barriers (`crate::barriers`), and a title texture's host texture is
/// made in the layout the title names, which `ID3D12Device10` takes. The
/// error names the missing one; a device without it is no host device.
/// geneva: `background_work=off` (or `0`): the runtime's and the driver's background work
/// (shader recompiles on the "D3D Background Thread"s) is turned off with
/// `ID3D12Device6::SetBackgroundProcessingMode(DISABLE_BACKGROUND_WORK)`; anything else, or
/// unset, leaves it as the runtime has it. Whether the driver honours the mode is its own
/// choice: the log line says what was asked and what the call returned.
fn background_work(device: &ID3D12Device) {
    let off = larp_core::config::active().background_work.as_deref().is_some_and(|v| matches!(v.trim(), "off" | "0"));
    if !off {
        return;
    }
    let Ok(device6) = device.cast::<ID3D12Device6>() else {
        tracing::warn!("host device: background work left on: no ID3D12Device6 (background_work=off)");
        return;
    };
    // SAFETY: a live device; no event and no answer pointer.
    let result = unsafe {
        device6.SetBackgroundProcessingMode(
            D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
            D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
            None,
            None,
        )
    };
    match &result {
        Ok(()) => tracing::info!("host device: background work off (background_work=off: SetBackgroundProcessingMode)"),
        // (The runtime's own words: "DISABLE_BACKGROUND_WORK [..] require developer mode".)
        Err(e) => tracing::warn!(
            error = %e,
            "host device: background work left on: refused, as it is where Windows' developer mode is off. The driver then builds every \
             program quickly first and in full beside the title: geneva was not played so"
        ),
    }
    crate::thispc::builds(result.is_ok());
}

fn enhanced_barriers(device: &ID3D12Device) -> windows::core::Result<()> {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    // SAFETY: writes `options` of the given size.
    let ok = unsafe {
        device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS12, (&raw mut options).cast(), size_of_val(&options) as u32)
            .is_ok()
    };
    if !ok || !options.EnhancedBarriersSupported.as_bool() {
        return Err(windows::core::Error::new(
            DXGI_ERROR_UNSUPPORTED,
            "the host device has no D3D12 enhanced barriers (D3D12_OPTIONS12.EnhancedBarriersSupported), which \
             the layer requires",
        ));
    }
    device.cast::<ID3D12Device10>().map_err(|e| {
        windows::core::Error::new(
            e.code(),
            "the host device is no ID3D12Device10 (D3D12 enhanced barriers: a texture made in a layout), which the \
             layer requires",
        )
    })?;
    crate::allocators::closed_list(crate::allocators::DIRECT, device)?
        .cast::<ID3D12GraphicsCommandList7>()
        .map(drop)
        .map_err(|e| {
            windows::core::Error::new(
                e.code(),
                "the host device's command lists are no ID3D12GraphicsCommandList7 (D3D12 enhanced barriers), \
                 which the layer requires",
            )
        })
}

/// Places of a list's `held_lately`.
const HELD_LATELY: usize = 8;

