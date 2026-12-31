impl Host {
    /// With `d3d12_dred`: the faulting address and the allocations
    /// it lies in (by the names we give them) or the title memory copy just
    /// below it; for each list that did not finish, the command it stopped
    /// at and what the draws and dispatches in flight there run (the whole
    /// command in a diagnostics build, the program in one without; or, in
    /// lists that never started, the pipelines they bind).
    fn removal_data(&self, runs: &[&HostList]) -> String {
        let stood = crate::marks::stood();
        if !stood.is_empty() {
            tracing::error!("{stood}");
        }
        let Ok(dred) = self.device.cast::<ID3D12DeviceRemovedExtendedData1>() else {
            // vkd3d-proton has only the settings, as stubs: no data.
            return if dred_on() { "; no device-removed data from this D3D12".to_owned() } else { String::new() };
        };
        let mut text = String::new();
        let mut fault_va = None;
        // SAFETY: the outputs are the runtime's, valid while the device
        // lives; nodes are walked as linked, histories have their counts.
        unsafe {
            if let Ok(fault) = dred.GetPageFaultAllocationOutput1()
                && fault.PageFaultVA != 0
            {
                let va = fault.PageFaultVA;
                // geneva (Intel port): DRED gives the address in 48 bits (0x8000064ab000) where
                // `GetGPUVirtualAddress` gives it sign-extended (0xffff80040d100000): the look-ups
                // below compare it with the latter, so it is widened the same way first.
                let wide = if va >> 47 == 1 { va | 0xffff_0000_0000_0000 } else { va };
                fault_va = Some(wide);
                text.push_str(&format!("; page fault at {va:#x}"));
                if wide != va {
                    text.push_str(&format!(" (as the host's addresses read: {wide:#x})"));
                }
                for (what, head) in [
                    ("inside", fault.pHeadExistingAllocationNode),
                    ("inside freed", fault.pHeadRecentFreedAllocationNode),
                ] {
                    let mut names = Vec::new();
                    let mut node = head;
                    while let Some(n) = node.as_ref()
                        && names.len() < 8
                    {
                        let name = if n.ObjectNameW.is_null() {
                            "unnamed".to_owned()
                        } else {
                            n.ObjectNameW.to_string().unwrap_or_default()
                        };
                        names.push(format!("{name} (type {})", n.AllocationType.0));
                        node = n.pNext;
                    }
                    if !names.is_empty() {
                        text.push_str(&format!("; {what} {names:?}"));
                    }
                }
                text.push_str(&crate::shadow::near(wide));
                // And among the layer's own buffers (scratch, upload, tables).
                text.push_str(&own_near(wide));
                text.push_str(&picture_near(wide));
                // geneva (2026-12-12): the reserved buffer it lies in, and its chunk there.
                text.push_str(&crate::sparse::place(wide).unwrap_or_else(|| "; in no reserved buffer".to_owned()));
                text.push_str(&crate::descriptor::host::near_heaps(va));
            }
            if fault_va.is_none() {
                text.push_str("; no page fault address");
            }
            // The plain output: the extended one (with marker texts) came
            // back without stopped lists on this host.
            let crumbs = match dred.GetAutoBreadcrumbsOutput() {
                Ok(crumbs) => crumbs,
                Err(e) => {
                    text.push_str(&format!("; no breadcrumbs ({e})"));
                    return text;
                }
            };
            // Every list's progress (done/count), in the runtime's order.
            let mut progress = Vec::new();
            // And the queue each is on: D the drawing's, C the compute's, K the copies'.
            let mut on = String::new();
            let mut node = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = node.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                let ours = p.pCommandList.as_ref().map(|l| l.as_raw());
                let index = runs.iter().position(|r| Some(r.raw().as_raw()) == ours);
                progress.push(format!("{done}/{} {index:?}", p.BreadcrumbCount));
                on.push(match p.pCommandQueue.as_ref().map(|q| q.GetDesc().Type) {
                    Some(D3D12_COMMAND_LIST_TYPE_DIRECT) => 'D',
                    Some(D3D12_COMMAND_LIST_TYPE_COMPUTE) => 'C',
                    Some(D3D12_COMMAND_LIST_TYPE_COPY) => 'K',
                    _ => '?',
                });
                node = p.pNext;
            }
            text.push_str(&format!("; breadcrumbs (done/count, list) {progress:?}; their queues {on}"));
            // geneva (24 Dec 2026): on each queue, what the last lists done and the first not begun hold: with labels
            // alone (`dred_labels_only`) the card may stand behind the last label of a list the count calls done.
            for queue in ['D', 'C', 'K'] {
                let mut nodes = Vec::new();
                let mut node = crumbs.pHeadAutoBreadcrumbNode;
                let mut letters = on.chars();
                while let Some(p) = node.as_ref() {
                    if letters.next() == Some(queue) {
                        nodes.push(p);
                    }
                    node = p.pNext;
                }
                let open = nodes.iter().position(|p| p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0) < p.BreadcrumbCount);
                let edge = open.unwrap_or(nodes.len());
                for (k, p) in nodes.iter().enumerate().take(edge + 1).skip(edge.saturating_sub(2)) {
                    let book = p.pCommandList.as_ref().and_then(|l| note_book(l.as_raw() as usize));
                    let held: Vec<String> = book.map_or_else(Vec::new, |b| {
                        let notes = b.lock().unwrap_or_else(|e| e.into_inner());
                        let few = |n: &Note| n.0.chars().take(120).collect::<String>();
                        match notes.len() {
                            0..=4 => notes.iter().map(few).collect(),
                            n => notes[..2].iter().chain(&notes[n - 2..]).map(few).collect(),
                        }
                    });
                    let which = if k < edge { "done" } else { "not done" };
                    text.push_str(&format!(
                        "; queue {queue}, list {k} of {} ({which}, {} of {} labels): {held:?}",
                        nodes.len(),
                        p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0),
                        p.BreadcrumbCount
                    ));
                }
            }
            let mut plain = crumbs.pHeadAutoBreadcrumbNode;
            while let Some(p) = plain.as_ref() {
                let done = p.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                if done < p.BreadcrumbCount && !p.pCommandHistory.is_null() {
                    let history =
                        std::slice::from_raw_parts(p.pCommandHistory, p.BreadcrumbCount as usize);
                    text.push_str(&format!(
                        "; a list stopped at command {done} of {} (op {})",
                        p.BreadcrumbCount, history[done as usize].0
                    ));
                    let list = p.pCommandList.as_ref().map(|l| l.as_raw());
                    let run = runs.iter().find(|r| Some(r.raw().as_raw()) == list);
                    // geneva: a list not at hand is found by its pointer.
                    let book = run.map(|r| r.notes.clone()).or_else(|| list.and_then(|l| note_book(l as usize)));
                    // The k-th marker command is the k-th note.
                    let markers: Vec<(u32, String)> = book.map_or_else(Vec::new, |book| {
                        let notes = book.lock().unwrap_or_else(|e| e.into_inner());
                        history
                            .iter()
                            .enumerate()
                            .filter(|(_, op)| **op == D3D12_AUTO_BREADCRUMB_OP_SETMARKER)
                            .zip(notes.iter())
                            .map(|((at, _), (note, range))| {
                                let place = fault_va.zip(*range).map(|(va, r)| fault_in(va, r));
                                (at as u32, format!("{note}{}", place.unwrap_or_default()))
                            })
                            .collect()
                    });
                    if done > 0 {
                        let copy = fault_va.and_then(crate::shadow::near_range);
                        text.push_str(&in_flight(history, &markers, done as usize, copy));
                    } else if let Some(r) = run {
                        let pipelines = r.pipelines.lock().unwrap_or_else(|e| e.into_inner());
                        text.push_str(&format!(", its pipelines {pipelines:?}"));
                    }
                }
                plain = p.pNext;
            }
        }
        text
    }

    /// Moves the debug layer's messages into our log; returns the first
    /// error among them.
    pub(crate) fn log_messages(&self) -> Option<String> {
        let Some(queue) = &self.messages else {
            return None;
        };
        let mut first_error = None;
        // SAFETY: each message is read into a buffer of the size the queue
        // reports, then the queue is emptied.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut size = 0;
                if queue.GetMessage(i, None, &mut size).is_err() || size == 0 {
                    continue;
                }
                let mut buffer = vec![0u64; size.div_ceil(8)];
                let message = buffer.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if queue.GetMessage(i, Some(message), &mut size).is_ok() {
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                    let text = String::from_utf8_lossy(text);
                    let text = text.trim_end_matches('\0');
                    if !crate::checker::called()
                        && let Some(times) = crate::checker::times(m.ID.0, text)
                    {
                        tracing::warn!(id = m.ID.0, severity = m.Severity.0, times, "D3D12 debug layer: {text}");
                    }
                    if m.Severity.0 <= D3D12_MESSAGE_SEVERITY_ERROR.0 && first_error.is_none() {
                        first_error = Some(text.to_owned());
                    }
                }
            }
            queue.ClearStoredMessages();
        }
        first_error
    }

    /// This thread's own view heaps ([`TargetViews`]): the start of each,
    /// render target and depth.
    fn target_views(&self) -> (D3D12_CPU_DESCRIPTOR_HANDLE, D3D12_CPU_DESCRIPTOR_HANDLE) {
        TARGET_VIEWS.with(|views| {
            let views = views.get_or_init(|| {
                let heap = |kind, count| {
                    // SAFETY: a plain creation on our device.
                    unsafe {
                        self.device.CreateDescriptorHeap::<ID3D12DescriptorHeap>(&D3D12_DESCRIPTOR_HEAP_DESC {
                            Type: kind,
                            NumDescriptors: count,
                            ..Default::default()
                        })
                    }
                    .unwrap_or_else(|e| fail(format_args!("no heap for a thread's target views ({e})")))
                };
                TargetViews {
                    rtvs: heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, TARGET_SLOTS),
                    dsvs: heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1),
                }
            });
            // SAFETY: plain queries of live heaps.
            unsafe { (views.rtvs.GetCPUDescriptorHandleForHeapStart(), views.dsvs.GetCPUDescriptorHandleForHeapStart()) }
        })
    }

    /// A host render target view of `resource` in this thread's render
    /// target slot `slot` (below [`TARGET_SLOTS`]), valid until it is
    /// recorded or this thread makes another view at that slot
    /// ([`TargetViews`]).
    pub(crate) fn rtv(
        &self,
        slot: u32,
        resource: Option<&ID3D12Resource>,
        desc: Option<&D3D12_RENDER_TARGET_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        debug_assert!(slot < TARGET_SLOTS, "render target slot {slot}");
        // (A list binds no more targets than there are slots.)
        let slot = slot % TARGET_SLOTS;
        // A view of a mip or slice the host texture does not have is a
        // typed null view instead (`descriptor::host::in_texture`: a render
        // target view's description is laid out as an unordered access
        // view's): the host would draw into memory that is not the
        // texture's.
        let resource = match (resource, desc) {
            (Some(texture), Some(d))
                if !crate::descriptor::host::in_texture(
                    texture,
                    &crate::descriptor::host::view_words(d),
                    2,
                    true,
                ) =>
            {
                None
            }
            _ => resource,
        };
        // SAFETY: a slot of this thread's heap and a live resource, or none
        // with a description (a typed null view).
        unsafe {
            let mut handle = self.target_views().0;
            handle.ptr += (slot * self.rtv_size) as usize;
            self.device
                .CreateRenderTargetView(resource, desc.map(|d| d as *const _), handle);
            handle
        }
    }

    /// A host depth view of `resource` in this thread's depth slot, valid
    /// until it is recorded or this thread makes another depth view
    /// ([`TargetViews`]).
    pub(crate) fn dsv(
        &self,
        resource: &ID3D12Resource,
        desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>,
    ) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        // SAFETY: this thread's depth slot and a live resource.
        unsafe {
            let handle = self.target_views().1;
            self.device
                .CreateDepthStencilView(resource, desc.map(|d| d as *const _), handle);
            handle
        }
    }
}

