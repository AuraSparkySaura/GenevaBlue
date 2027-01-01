use super::*;

impl HostHeap {
    pub(crate) fn new(sampler: bool, count: u32) -> Option<Self> {
        let host = host()?;
        let kind = if sampler {
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER
        } else {
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV
        };
        let make = |count: u32| -> windows::core::Result<ID3D12DescriptorHeap> {
            // (A view heap's memory is in no pool of the account: the
            // system's figures around its making say what it takes.)
            if !sampler {
                host.log_video_memory(&format!("right before a view heap of {count} is made"));
            }
            // SAFETY: plain heap creation.
            let heap = unsafe {
                host.device
                    .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                        Type: kind,
                        NumDescriptors: count,
                        Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                        NodeMask: 0,
                    })
            };
            if !sampler {
                host.log_video_memory("right after that view heap is made");
            }
            heap
        };
        // A view heap: a null slot, the single slots and the staged views
        // past the title's.
        let extra = if sampler { 0 } else { 1 + SINGLES + STAGED };
        // A view heap ends at the null slot shaders clamp view indices to
        // (`probe_view_limit`), whatever the title's own count: the title's
        // slots, then the lists' ones, then null up to and with that slot.
        if !sampler {
            probe_view_limit();
        }
        let null = if sampler {
            0
        } else {
            larp_shader::emit::view_heap_limit()
        };
        let (heap, count, size) = if sampler {
            // A sampler heap of the most a host takes, whatever the title's
            // count: shaders that pick a sampler by an index they compute
            // clamp it to 2,047 (`larp_shader::emit::Shader::heap_handle`),
            // and an index past a smaller heap read what the host had after
            // it. Under vkd3d-proton that stopped the card (an MMU fault in
            // the draw of PS_DecorationBlend, whose title heap has 128
            // samplers; its breadcrumbs named the draw). The slots past the
            // title's hold a plain sampler.
            let size = count.max(SAMPLERS);
            match make(size) {
                Ok(heap) => {
                    // SAFETY: a live heap; slots inside it.
                    unsafe {
                        let start = heap.GetCPUDescriptorHandleForHeapStart().ptr;
                        let step = host.device.GetDescriptorHandleIncrementSize(kind) as usize;
                        let plain = D3D12_SAMPLER_DESC {
                            Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                            MaxLOD: f32::MAX,
                            MaxAnisotropy: 1,
                            ..Default::default()
                        };
                        for i in count..size {
                            host.device.CreateSampler(
                                &plain,
                                D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start + i as usize * step },
                            );
                        }
                    }
                    (heap, count, size)
                }
                Err(e) => {
                    tracing::warn!(error = %e, count, sampler, "host descriptor heap: not made");
                    return None;
                }
            }
        } else if null == 0 {
            match make(count + extra) {
                Ok(heap) => (heap, count, count + extra),
                Err(e) => {
                    tracing::warn!(error = %e, count, sampler, "host descriptor heap: not made");
                    return None;
                }
            }
        } else {
            let size = null + 1;
            // The title's slots end where the translator was told.
            let end = title_end(size);
            if count > end {
                tracing::warn!(count, end, "host view heap: title slots past {end} read a null slot");
            }
            let fitted = count.min(end);
            match make(size) {
                Ok(heap) => (heap, fitted, size),
                Err(e) => {
                    tracing::warn!(error = %e, count, size, "host view heap: not made");
                    return None;
                }
            }
        };
        // SAFETY: a live heap.
        let (cpu, step) = unsafe {
            (
                heap.GetCPUDescriptorHandleForHeapStart().ptr,
                host.device.GetDescriptorHandleIncrementSize(kind),
            )
        };
        tracing::debug!(count, sampler, "host descriptor heap: made");
        // SAFETY: a live shader-visible heap.
        let gpu = unsafe { heap.GetGPUDescriptorHandleForHeapStart().ptr };
        GPU_RANGES.lock().unwrap_or_else(|e| e.into_inner()).push((
            gpu,
            u64::from(size) * u64::from(step),
            u64::from(step),
            sampler,
        ));
        let table = |what: &'static str| {
            (!sampler)
                .then(|| {
                    let bytes = u64::from(larp_shader::emit::SLOT_STRIDES_COUNT) * 4;
                    // Read by shaders, only written by the CPU: in the card's
                    // memory, as the lists' scratch memory.
                    let made = host.card_mapped_buffer(crate::hostmem::Pool::Bind, bytes);
                    let (buffer, data) = match made {
                        Some(made) => made,
                        None => host.upload_buffer(crate::hostmem::Pool::Bind, bytes)?,
                    };
                    // SAFETY: the buffer's whole mapping; a live buffer.
                    let gpu = unsafe {
                        std::ptr::write_bytes(data, 0, bytes as usize);
                        buffer.GetGPUVirtualAddress()
                    };
                    crate::host::name(&buffer, || what.to_owned());
                    Some((buffer, gpu, data as usize))
                })
                .flatten()
        };
        let strides = table("element strides by view heap slot");
        let shifts = table("raw view shifts by view heap slot")
            .map(|(buffer, gpu, data)| (buffer, gpu, std::sync::Arc::new(Shifts::new(data as *mut u32))));
        // A view heap: [0, count) the title's, `title_null` null, the single
        // slots, the staged views, null to the end.
        let (dynamic, dynamic_base) = if sampler {
            (0, count)
        } else {
            let end = if null == 0 { count } else { title_end(size) };
            (SINGLES, end + 1)
        };
        let slots_end = if sampler { count } else { dynamic_base + SINGLES + STAGED };
        // The dynamic slots that are never handed out.
        let fixed = if cfg!(feature = "diagnostics") && larp_shader::emit::loop_report() { 2 } else { 1 };
        let h = HostHeap {
            heap,
            cpu,
            gpu,
            step,
            count,
            dynamic,
            dynamic_base,
            sampler,
            heap_view: Default::default(),
            made: Mutex::new(vec![0; count as usize]),
            kept: (0..slots_end).map(|_| Mutex::new(None)).collect(),
            // (A view heap's first dynamic slot is the heap view's for good:
            // `HostHeap::heap_view`; with the loop report its second is
            // the report's, `crate::loopreport`.)
            next: Mutex::new((0, (0..dynamic).map(|at| at < fixed).collect())),
            free: std::sync::atomic::AtomicU32::new(dynamic.saturating_sub(fixed)),
            too_long: std::sync::atomic::AtomicU32::new(u32::MAX),
            strides,
            shifts,
            buffers: Mutex::default(),
            changed: Mutex::default(),
            #[cfg(feature = "diagnostics")]
            null_why: (0..if sampler { 0 } else { slots_end })
                .map(|_| std::sync::atomic::AtomicU8::new(0))
                .collect(),
        };
        // A slot never written is undefined: shaders reading one (a slot
        // the title wrote in a way we do not know, or a table entry no
        // used-resource entry names) read a wild address. Every slot starts
        // null instead.
        let started = std::time::Instant::now();
        // (A sampler heap's slots past the title's have their plain sampler already, see above: until 1 Jan 2027 this took it away again, and
        // skin with tattoos and make-up, which reads there, had its textures without smoothing.)
        if let Err(e) = h.fill_null(kind, if sampler { count } else { size }) {
            tracing::warn!(error = %e, "host descriptor heap: its slots not made null");
        }
        tracing::debug!(ms = started.elapsed().as_millis(), "host descriptor heap: its slots made null");
        if !sampler {
            let shifts = h.shifts.as_ref().map(|s| s.2.clone());
            super::super::stage::use_region(&h.heap, h.cpu, h.step, dynamic_base + SINGLES, STAGED, shifts);
            #[cfg(feature = "diagnostics")]
            crate::shows::heap(h.cpu, h.step, [dynamic_base, dynamic_base + SINGLES, slots_end]);
            #[cfg(feature = "diagnostics")]
            crate::loopreport::show(&h, dynamic_base);
        }
        Some(h)
    }

    /// Makes the first `total` slots null: one null slot in a CPU-side heap,
    /// doubled by copies to a block, the block copied over the heap.
    pub(super) fn fill_null(&self, kind: D3D12_DESCRIPTOR_HEAP_TYPE, total: u32) -> windows::core::Result<()> {
        const BLOCK: u32 = 1 << 16;
        let Some(host) = host() else { return Ok(()) };
        // SAFETY: plain heap creation and copies inside live heaps.
        unsafe {
            let block: ID3D12DescriptorHeap =
                host.device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: BLOCK,
                    ..Default::default()
                })?;
            let start = block.GetCPUDescriptorHandleForHeapStart();
            let at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + (i * self.step) as usize,
            };
            if self.sampler {
                null_sampler(start);
            } else {
                null_view(start);
            }
            let mut filled = 1;
            while filled < BLOCK {
                let n = filled.min(BLOCK - filled);
                host.device.CopyDescriptorsSimple(n, at(filled), start, kind);
                filled += n;
            }
            let mut done = 0;
            while done < total {
                let n = BLOCK.min(total - done);
                host.device.CopyDescriptorsSimple(n, self.cpu(done), start, kind);
                done += n;
            }
        }
        Ok(())
    }
}
