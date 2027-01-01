use super::*;

impl State {
    pub(crate) fn reset(&mut self, pipeline: This) {
        self.clear();
        self.pipeline = pipeline as usize;
    }

    /// What dropping it and taking `State::default()` did, keeping the
    /// containers' capacity (`crate::host::Reuse`): the dynamic slots given
    /// back first, as [`Drop`] does, then each field in the order of its
    /// declaration, the order they were dropped in (what the slots showed,
    /// `held`, the state's place in the order of lists and the root slots'
    /// copies, goes after the slots).
    pub(crate) fn clear(&mut self) {
        use crate::host::Reuse;
        let State {
            pipeline,
            heaps,
            graphics,
            compute,
            vertex,
            index,
            targets,
            depth,
            targets_key,
            depth_state,
            targets_noted,
            topology,
            topology_set,
            target_handles,
            depth_handle,
            targets_set,
            target_views,
            depth_view,
            viewports,
            scissors,
            blend,
            stencil,
            depth_bounds,
            quad_mask,
            quad_classed,
            quad_bits,
            #[cfg(feature = "diagnostics")]
            quad_unused,
            #[cfg(feature = "diagnostics")]
            views,
            host_pipeline,
            tight_mesh,
            host_roots,
            sent: _,
            host_heaps,
            heap_tables,
            dynamic,
            held,
            live,
            seen,
            root_uav_slots,
            table_slots,
            persistent,
            lent: _,
            singles,
            list_views,
            tables_gone,
            upload_blocks,
            part,
            jobs,
            windows_waited,
            scratch,
            memo,
            input_vertex,
            input_index,
            input_copies,
        } = self;
        for &(heap, first, n) in dynamic.iter() {
            crate::descriptor::release_dynamic(heap, first, n);
        }
        *pipeline = 0;
        *heaps = [0; 2];
        graphics.reuse();
        compute.reuse();
        *vertex = [VertexView::default(); 32];
        *index = IndexView::default();
        targets.reuse();
        *depth = 0;
        *targets_key = 0;
        *depth_state = 0;
        *targets_noted = None;
        *topology = 0;
        *topology_set = false;
        target_handles.reuse();
        *depth_handle = 0;
        *targets_set = false;
        target_views.reuse();
        *depth_view = None;
        viewports.reuse();
        scissors.reuse();
        *blend = None;
        *stencil = None;
        *depth_bounds = None;
        *quad_mask = None;
        *quad_classed = None;
        *quad_bits = 0;
        #[cfg(feature = "diagnostics")]
        {
            *quad_unused = false;
        }
        #[cfg(feature = "diagnostics")]
        views.reuse();
        *host_pipeline = 0;
        *tight_mesh = None;
        *host_roots = [0; 2];
        *host_heaps = [0; 2];
        *heap_tables = [(0, 0); 2];
        dynamic.reuse();
        held.reuse();
        live.end();
        seen.clear();
        root_uav_slots.reuse();
        // (Kept with their vectors' room: a list reset forgets them.)
        table_slots.iter_mut().flatten().for_each(SlotTable::forget);
        persistent.iter_mut().for_each(|b| b.made = false);
        // geneva (`trimlists`): each state keeps a list for every persistent table it ever bound, and one for each
        // root slot, with their vectors: past this much they go, and the next bind makes the ones it needs. (The
        // words the card reads were copied to the host list's scratch memory.)
        if crate::host::trim_lists() {
            let room = |b: &Built| {
                b.at.capacity() * 2
                    + (b.words.capacity() + b.entries.capacity() + b.bytes.capacity() + b.before.capacity()) * 4
                    + b.records.capacity() * 40
            };
            if persistent.iter().map(|b| room(b)).sum::<usize>() > 32 << 10 {
                persistent.iter_mut().for_each(|b| **b = Default::default());
            }
            for slot in table_slots.iter_mut().flatten() {
                if room(&slot.built) > 8 << 10 {
                    slot.built = Default::default();
                }
            }
        }
        singles.0 = 0;
        singles.1.reuse();
        list_views.reuse();
        *tables_gone = false;
        upload_blocks.reuse();
        *part = 0;
        (*jobs, *windows_waited) = (0, None);
        scratch.clear();
        memo.clear();
        *input_vertex = None;
        *input_index = None;
        input_copies.clear();
    }

    /// The list handed `[at, at + len)` out to the title (`list.rs`,
    /// `allocate_upload`).
    pub(crate) fn upload_block(&mut self, at: u64, len: u64) {
        if len > 0 {
            self.upload_blocks.push(UploadBlock { start: at, len, copy: None });
        }
    }

    /// Whether `address` lies in a block the list handed out.
    pub(super) fn in_upload_block(&self, address: u64) -> bool {
        self.upload_blocks.iter().any(|b| b.start <= address && address - b.start < b.len)
    }

    /// For a root view at `address` inside a block the list handed out:
    /// the buffer of `list`'s upload memory that holds the block's bytes,
    /// the offset of `address` there, its host GPU address and the bytes
    /// of the block from there on. The bytes are filled when the list is
    /// submitted, once per block and host list.
    pub(super) fn upload_view(&mut self, list: &HostList, address: u64) -> Option<(ID3D12Resource, u64, u64, u64)> {
        let block = self.upload_blocks.iter_mut().find(|b| b.start <= address && address - b.start < b.len)?;
        if block.copy.is_none() {
            let (buffer, offset, gpu, to) = list.scratch_view(block.len)?;
            list.defer_fill(to, block.start as *const u8, block.len as usize, crate::host::StepFrom::FillUpload);
            block.copy = Some((buffer.to_owned(), offset, gpu));
        }
        let (buffer, offset, gpu) = block.copy.as_ref()?;
        let into = address - block.start;
        #[cfg(feature = "diagnostics")]
        {
            UPLOAD_VIEWS[0].fetch_add(1, Ordering::Relaxed);
            UPLOAD_VIEWS[1].fetch_add(block.len - into, Ordering::Relaxed);
        }
        Some((buffer.clone(), offset + into, gpu + into, block.len - into))
    }
}
