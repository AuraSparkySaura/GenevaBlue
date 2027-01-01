impl Host {
    /// Whether the host runs mesh shaders at shader model 6.6 (translated
    /// mesh shaders need both); logged once.
    pub(crate) fn mesh_shaders(&self) -> bool {
        static MESH: OnceLock<bool> = OnceLock::new();
        *MESH.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
            let mut model = D3D12_FEATURE_DATA_SHADER_MODEL {
                HighestShaderModel: D3D_SHADER_MODEL_6_6,
            };
            // SAFETY: each query writes its own structure of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS7,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
                    && self
                        .device
                        .CheckFeatureSupport(
                            D3D12_FEATURE_SHADER_MODEL,
                            (&raw mut model).cast(),
                            size_of_val(&model) as u32,
                        )
                        .is_ok()
            };
            let mesh = ok
                && options.MeshShaderTier != D3D12_MESH_SHADER_TIER_NOT_SUPPORTED
                && model.HighestShaderModel.0 >= D3D_SHADER_MODEL_6_6.0;
            tracing::info!(supported = mesh, "host device: mesh shaders");
            mesh
        })
    }

    /// The host device as `ID3D12Device10` if it reports relaxed format
    /// casting (`D3D12_OPTIONS12.RelaxedFormatCastingSupported`): what makes
    /// a texture castable to formats outside its family
    /// (`crate::formatviews`); with the answer and whether the device has
    /// that interface. Asked once.
    pub(crate) fn format_casting(&self) -> (Option<&'static ID3D12Device10>, bool, bool) {
        static CASTING: OnceLock<(Option<ID3D12Device10>, bool, bool)> = OnceLock::new();
        let (device, relaxed, device10) = CASTING.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
            // SAFETY: writes `options` of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS12,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
            };
            let relaxed = ok && options.RelaxedFormatCastingSupported.as_bool();
            let device = self.device.cast::<ID3D12Device10>().ok();
            let device10 = device.is_some();
            (device.filter(|_| relaxed), relaxed, device10)
        });
        (device.as_ref(), *relaxed, *device10)
    }

    /// The host device as `ID3D12Device10`, whose creation calls take a
    /// texture's first layout (`crate::resource` `host_texture`).
    pub(crate) fn device10(&self) -> Option<&'static ID3D12Device10> {
        static DEVICE: OnceLock<Option<ID3D12Device10>> = OnceLock::new();
        DEVICE.get_or_init(|| self.device.cast().ok()).as_ref()
    }

    /// Whether the host GPU supports the depth bounds test; logged once.
    pub(crate) fn depth_bounds(&self) -> bool {
        static BOUNDS: OnceLock<bool> = OnceLock::new();
        *BOUNDS.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS2::default();
            // SAFETY: writes `options` of the given size.
            let ok = unsafe {
                self.device
                    .CheckFeatureSupport(
                        D3D12_FEATURE_D3D12_OPTIONS2,
                        (&raw mut options).cast(),
                        size_of_val(&options) as u32,
                    )
                    .is_ok()
            };
            let supported = ok && options.DepthBoundsTestSupported.as_bool();
            tracing::info!(supported, "host device: depth bounds test");
            supported
        })
    }

    /// A new list, open for recording on one of this thread's allocators.
    #[track_caller]
    pub(crate) fn new_list(&self) -> windows::core::Result<HostList> {
        self.counted_list(true, crate::allocators::DIRECT)
    }

    /// [`Host::new_list`] of `kind` (`crate::allocators`).
    #[track_caller]
    pub(crate) fn new_list_of(&self, kind: usize) -> windows::core::Result<HostList> {
        self.counted_list(true, kind)
    }

    /// A new list, closed and on no allocator, as one given back is
    /// ([`HostList::release`]): [`HostList::reset`] opens it.
    #[track_caller]
    pub(crate) fn new_closed_list(&self, kind: usize) -> windows::core::Result<HostList> {
        self.counted_list(false, kind)
    }

    #[track_caller]
    fn counted_list(&self, open: bool, kind: usize) -> windows::core::Result<HostList> {
        crate::made::at("host list", 0);
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let before = private_bytes();
        let list = self.make_list(open, kind);
        RUNTIME.lists[0].fetch_add(1, Ordering::Relaxed);
        // (May shrink while a list is made, on another thread's account:
        // added as it is, the sum is what counts.)
        #[cfg(feature = "diagnostics")]
        RUNTIME.lists[2].fetch_add(private_bytes().wrapping_sub(before), Ordering::Relaxed);
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::HostLists, 1);
            add(C::HostListNs, started.elapsed().as_nanos() as u64);
        }
        list
    }

    /// An allocator and a closed list of their own, for the card copies'
    /// lists ([`CardWork`], [`RelayFetch`]): sent and waited for on threads
    /// of their own, they keep their allocators.
    #[track_caller]
    fn own_pair(&self) -> Option<Prelude> {
        self.own_pair_of(D3D12_COMMAND_LIST_TYPE_DIRECT)
    }

    /// [`Host::own_pair`] of the type `kind`.
    #[track_caller]
    fn own_pair_of(&self, kind: D3D12_COMMAND_LIST_TYPE) -> Option<Prelude> {
        crate::made::at("allocator and list", 0);
        // SAFETY: plain object creation.
        let made: windows::core::Result<Prelude> = unsafe {
            (|| {
                let allocator: ID3D12CommandAllocator =
                    self.device.CreateCommandAllocator(kind)?;
                let list: ID3D12GraphicsCommandList =
                    self.device
                        .CreateCommandList(0, kind, &allocator, None)?;
                list.Close()?;
                Ok((allocator, list))
            })()
        };
        match made {
            Ok(pair) => Some(pair),
            Err(e) => {
                tracing::warn!(error = %e, "copies in the card's memory: no allocator and list");
                None
            }
        }
    }

    /// A closed list of `kind` (`crate::allocators`) on no allocator, for a
    /// list of ours opened on the allocators of the thread that records it
    /// (preludes, lists behind, the sends ahead of a submission).
    #[track_caller]
    fn closed_list(&self, kind: usize) -> Option<ID3D12GraphicsCommandList> {
        crate::made::at(if kind == crate::allocators::COPY { "copy list" } else { "list" }, 0);
        match crate::allocators::closed_list(kind, &self.device) {
            Ok(list) => Some(list),
            Err(e) => {
                tracing::warn!(error = %e, "host lists: no list of our own");
                None
            }
        }
    }

    /// [`Host::closed_list`] for a list of ours that is sent among the title's
    /// (`crate::allocators::title_list`).
    #[track_caller]
    fn among_list(&self, kind: usize) -> Option<ID3D12GraphicsCommandList> {
        crate::made::at("list among the title's", 0);
        crate::allocators::title_list(kind, &self.device)
            .inspect_err(|e| tracing::warn!(error = %e, "host lists: no list of our own"))
            .ok()
    }

    /// [`Host::closed_list`] for a host list's prelude or list behind,
    /// counted as a prelude ([`LISTS`]).
    #[track_caller]
    fn prelude_list(&self, kind: usize) -> Option<ID3D12GraphicsCommandList> {
        RUNTIME.lists[1].fetch_add(1, Ordering::Relaxed);
        self.among_list(kind)
    }

    /// A host list, open on one of this thread's allocators or closed on
    /// none.
    fn make_list(&self, open: bool, kind: usize) -> windows::core::Result<HostList> {
        let _zone = larp_tracy::zone!("host list made");
        let (lease, list) = if open {
            let (lease, list) = crate::allocators::create(kind, &self.device)?;
            (Some(lease), list)
        } else {
            (None, crate::allocators::title_list(kind, &self.device)?)
        };
        {
            let prelude = OnceLock::new();
            #[cfg(feature = "diagnostics")]
            if !crate::onelist::is(&list) {
                crate::passes::watch(&list);
            }
            let list7 = list.cast::<ID3D12GraphicsCommandList7>()?;
            let notes: std::sync::Arc<Mutex<Vec<Note>>> = std::sync::Arc::default();
            if dred_on() {
                let mut books = RUNTIME.note_books.lock().unwrap_or_else(|e| e.into_inner());
                books.retain(|(_, book)| book.strong_count() > 0);
                books.push((list.as_raw() as usize, std::sync::Arc::downgrade(&notes)));
            }
            Ok(HostList {
                raw: list,
                raw7: list7,
                mesh_last: Default::default(),
                mesh_bound: Default::default(),
                mesh_late: Default::default(),
                mesh_row: Mutex::default(),
                deferred: Mutex::default(),
                held_lately: Default::default(),
                scratch: Mutex::default(),
                named: Mutex::default(),
                entries: Mutex::default(),
                away: Mutex::default(),
                twins: Mutex::default(),
                pass_state: std::sync::atomic::AtomicBool::new(false),
                barriered: std::sync::atomic::AtomicBool::new(false),
                of_steps: std::sync::atomic::AtomicU8::new(0),
                twins_owed: std::sync::Mutex::default(),
                any_due: std::sync::atomic::AtomicBool::new(false),
                spares: std::sync::Mutex::default(),
                any_spare: std::sync::atomic::AtomicBool::new(false),
                slices_copied: std::sync::Mutex::default(),
                stencils_owed: std::sync::Mutex::default(),
                any_stencil: std::sync::atomic::AtomicBool::new(false),
                kind,
                stored: std::sync::atomic::AtomicU8::new(0),
                stored_at: Mutex::default(),
                stored_late: Mutex::default(),
                fed: FedUses::default(),
                ahead: Mutex::default(),
                ahead_list: OnceLock::new(),
                ahead_zone: Mutex::default(),
                ahead_runs: std::sync::atomic::AtomicBool::new(false),
                waits: Default::default(),
                constants_copied: Default::default(),
                plain: Mutex::default(),
                uses_changed: std::sync::atomic::AtomicU64::new(0),
                texture_writes: std::sync::atomic::AtomicU64::new(0),
                prelude,
                behind: OnceLock::new(),
                leases: Mutex::new([lease, None, None, None]),
                pipelines: Mutex::default(),
                budget: OnceLock::new(),
                card_budget: OnceLock::new(),
                indirect_args: Mutex::default(),
                card_constants: Mutex::default(),
                card_reads: Mutex::default(),
                repeat: std::sync::atomic::AtomicU8::new(0),
                card_fills: Mutex::default(),
                card_declared: Mutex::default(),
                card_closed: Mutex::default(),
                id: std::sync::atomic::AtomicU64::new(fresh_id()),
                mark: std::sync::atomic::AtomicU32::new(0),
                refresh_epoch: std::sync::atomic::AtomicU64::new(0),
                _alive: Counted::new(),
                queries: crate::query::OnList::default(),
                zones: crate::cardzones::OnList::default(),
                stats: crate::pipestats::OnList::default(),
                notes,
                labelled: AtomicU32::new(0),
                left_behind: AtomicU32::new(0),
                #[cfg(feature = "diagnostics")]
                stamps: OnceLock::new(),
                #[cfg(feature = "diagnostics")]
                barrier_marks: Mutex::default(),
                end_stamp: OnceLock::new(),
                cmd_stamps: Mutex::default(),
            })
        }
    }

    /// geneva (2026-12-12): `bytes` of address range that reads as zeros: a reserved buffer whose
    /// every 64 KiB tile maps the one tile of a zeroed heap (`D3D12_TILE_RANGE_FLAG_REUSE_SINGLE_TILE`),
    /// mapped on both host queues and waited for. What root views at a null, unknown or misaligned
    /// address read (`crate::shadow::zeros`): a root view has no size, and a shader that indexes past
    /// the 64 KiB buffer of zeros it had read unmapped memory. Four runs of 11 December 2026: page
    /// faults 158 to 229 MB past the start of the card's address range, in meshlet-culled mesh draws,
    /// with no allocation there or recently freed there. `None` where the host cannot.
    pub(crate) fn zeros_reserved(&self, bytes: u64) -> Option<(ID3D12Resource, ID3D12Heap, u64)> {
        const TILE: u64 = 64 << 10;
        let tiles = u32::try_from(bytes / TILE).ok().filter(|&t| t > 0)?;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(tiles) * TILE,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let heap_desc = D3D12_HEAP_DESC {
            SizeInBytes: TILE,
            Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut resource: Option<ID3D12Resource> = None;
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain object creation; the mapping's arrays are one entry each and name the
        // buffer's whole range and the heap's one tile; the fence wait blocks this thread only.
        unsafe {
            self.device.CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut resource).ok()?;
            self.device.CreateHeap(&heap_desc, &mut heap).ok()?;
            let (resource, heap) = (resource?, heap?);
            let coord = D3D12_TILED_RESOURCE_COORDINATE { X: 0, Y: 0, Z: 0, Subresource: 0 };
            let size = D3D12_TILE_REGION_SIZE { NumTiles: tiles, UseBox: false.into(), ..Default::default() };
            let flag = D3D12_TILE_RANGE_FLAG_REUSE_SINGLE_TILE;
            let offset = 0u32;
            let count = tiles;
            let fence: ID3D12Fence = self.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            for (i, queue) in self.queues.iter().enumerate() {
                queue.UpdateTileMappings(
                    &resource,
                    1,
                    Some(&raw const coord),
                    Some(&raw const size),
                    &heap,
                    1,
                    Some(&raw const flag),
                    Some(&raw const offset),
                    Some(&raw const count),
                    D3D12_TILE_MAPPING_FLAG_NONE,
                );
                queue.Signal(&fence, i as u64 + 1).ok()?;
                // (A null event: the call returns once the fence has the value. geneva (1 Jan 2027): before the next queue is given
                // its signal. Both at once, a drawing queue with much to do put the fence back from 2 to 1, and this waited for ever.)
                fence.SetEventOnCompletion(i as u64 + 1, HANDLE::default()).ok()?;
            }
            name(&resource, || format!("zeros for views at a null or unknown address ({} MB)", bytes >> 20));
            let gpu = resource.GetGPUVirtualAddress();
            tracing::info!(mb = bytes >> 20, gpu = format_args!("{gpu:#x}"), "views at a null or unknown address read a reserved range of zeros");
            Some((resource, heap, gpu))
        }
    }

    /// The card's clock ([`CARD_CLOCK_US`]), made at the first send.
    fn card_clock(&self) -> Option<&'static CardClock> {
        static CLOCK: OnceLock<Option<CardClock>> = OnceLock::new();
        static WATCH: std::sync::Once = std::sync::Once::new();
        let clock = CLOCK
            .get_or_init(|| {
                // SAFETY: plain fences on our device.
                let fence = || unsafe { self.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }.ok();
                let now = std::time::Instant::now();
                Some(CardClock {
                    fences: [fence()?, fence()?],
                    host: self.fences.clone(),
                    copies: self.copy_fence.clone(),
                    state: Mutex::new(ClockState {
                        sent: [0; 2],
                        idle: [Some(now); 2],
                        none: None,
                        waits: Default::default(),
                        held: [None; 2],
                        both: None,
                    }),
                    sent: [std::sync::Condvar::new(), std::sync::Condvar::new()],
                    waits: [std::sync::Condvar::new(), std::sync::Condvar::new()],
                })
            })
            .as_ref()?;
        WATCH.call_once(|| {
            for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
                let name = format!("larp-card-clock-{}", crate::queues::name(queue));
                if let Err(e) = std::thread::Builder::new().name(name).spawn(move || card_clock_watch(clock, queue)) {
                    tracing::warn!(error = %e, "card's clock: no thread; its idle times stay 0");
                }
                let name = format!("larp-card-clock-{}-held", crate::queues::name(queue));
                if let Err(e) = std::thread::Builder::new().name(name).spawn(move || card_clock_held(clock, queue)) {
                    tracing::warn!(error = %e, "card's clock: no thread; its held times stay 0");
                }
            }
        });
        Some(clock)
    }

}
