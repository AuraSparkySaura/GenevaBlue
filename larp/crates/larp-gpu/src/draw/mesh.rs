use super::bind::resolve_heaps;
use super::pipeline::host_topology;
use super::*;

impl State {
    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        // (geneva, Intel port: the test without mesh work, `crate::mesh_rest::dropped`.)
        if self.masked_out() || crate::mesh_rest::dropped() {
            return;
        }
        // (The API's bound; past it the card is given what the driver makes of it.)
        if x > crate::indirect::PART {
            once!(x, "mesh dispatches: one of more groups than a dimension may have, cut");
        }
        let x = x.min(crate::indirect::PART);
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let plain = self.plain_mesh(list, x);
        let ran = plain == Some(true) || plain.is_none() && self.prepare_for(list, false, true)
            && match list.raw().cast::<ID3D12GraphicsCommandList6>() {
                Ok(l6) => {
                    #[cfg(feature = "diagnostics")]
                    list.note_op(|| self.op_text(format!("mesh {x}"), false));
                    #[cfg(not(feature = "diagnostics"))]
                    list.note_program(|| self.program_text("mesh"));
                    #[cfg(feature = "diagnostics")]
                    self.draw_bytes(list, None);
                    #[cfg(feature = "diagnostics")]
                    let cells = self.cells_before(list);
                    #[cfg(feature = "diagnostics")]
                    let recorded = self.record_before(list, false, || format!("mesh {x}"));
                    // SAFETY: an open list with everything set.
                    // (geneva, Intel port: the mesh pipeline for this draw alone, `crate::mesh_rest`.)
                    if let Some((pso, light)) = &self.tight_mesh {
                        list.bind_mesh((pso, *light), self.targets.is_empty());
                    }
                    unsafe { l6.DispatchMesh(x, 1, 1) };
                    #[cfg(feature = "diagnostics")]
                    coverage::issued(list, "mesh", self.tight_mesh.is_some());
                    if self.tight_mesh.is_some() {
                        list.mesh_drawn();
                        crate::barriers::mesh_flush(list);
                        self.host_pipeline = 0;
                    }
                    #[cfg(feature = "diagnostics")]
                    crate::passrec::after(list, recorded);
                    #[cfg(feature = "diagnostics")]
                    self.cells_after(list, cells);
                    #[cfg(feature = "diagnostics")]
                    self.note_views(list, false, None);
                    TOTALS.drawn.fetch_add(1, Ordering::Relaxed);
                    true
                }
                Err(_) => false,
            };
        self.queried(list, ran);
        if !ran {
            TOTALS.dropped.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_direct_drop(self.pipeline as This);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// The mesh dispatch of `x` groups as an indexed draw, its triangles made ahead of the list
    /// (`crate::plain`): whether it was drawn; none: by the mesh pipeline, as if this had not been asked.
    fn plain_mesh(&mut self, list: &HostList, x: u32) -> Option<bool> {
        use crate::plain::{self, Has, Left, View};
        if !plain::on() || x == 0 || list.is_compute() || crate::pipeline::is_skipped(self.pipeline as This) {
            return None;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This).filter(|p| p.mesh)?;
        let p = self.quad_pipeline(p);
        plain::of_size(x);
        let native = crate::native::on();
        let Some(plain) = p.plain.as_deref().filter(|plain| plain.has_own() || native && plain.model.is_some()) else {
            plain::left(Left::None);
            return None;
        };
        let model = plain.model.as_ref().filter(|_| native);
        if list.reads_its_own(model.is_none() && plain.textures()) {
            plain::left(Left::Stored);
            list.left_behind.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        // (Constants copied on the card in this very list: the dispatch would come before the copy.)
        if list.constants_copied() != 0 {
            plain::left(Left::Copied);
            return None;
        }
        if x > plain::MOST {
            plain::left(Left::Room);
            return None;
        }
        if !self.bind(list, &plain.draw, false) || !self.input_buffers(list, 0, false) {
            return Some(false);
        }
        if list.constants_copied() != 0 {
            plain::left(Left::Copied);
            return None;
        }
        if let Some(model) = model {
            match self.native_numbers(list, model, crate::native::Groups::Known(x), None) {
                Ok(at) => {
                    self.native_drawn(list, at, || format!("mesh {x}, native"));
                    return Some(true);
                }
                Err(why) => crate::native::left(why),
            }
        }
        if !plain.has_own() || list.reads_its_own(plain.textures()) {
            plain::left(Left::None);
            return None;
        }
        let had = &self.sent.had[0];
        let has = |param: u32| match had.get(param as usize) {
            Some(h) if h.kind == Arg::Srv as u8 => Has::View(View::Srv(h.value)),
            Some(h) if h.kind == Arg::Cbv as u8 => Has::View(View::Cbv(h.value)),
            Some(h) if h.kind == Arg::Uav as u8 => Has::View(View::Uav(h.value)),
            Some(h) if h.kind == Arg::Table as u8 => Has::View(View::Table(h.value)),
            Some(h) if h.kind == Arg::Constants as u8 => Has::Words(&h.words),
            _ => Has::Nothing,
        };
        let heaps = || resolve_heaps(self.heaps, |h| crate::descriptor::heap(h as This).host().map(|host| host.heap.clone()));
        let Some(place) = list.plain().add(plain, x, self.heaps, heaps, has) else {
            plain::left(Left::Room);
            return None;
        };
        self.targets_used(list);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("mesh {x}, plain"), false));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("mesh, plain"));
        let indices = D3D12_INDEX_BUFFER_VIEW {
            BufferLocation: place.room,
            SizeInBytes: place.size,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT,
        };
        // SAFETY: an open list with everything set; the indices' memory lives until the list is done with.
        self.triangles_drawn(list, &indices, |l| unsafe { l.DrawIndexedInstanced(x * plain::INDICES, 1, (place.at / 4) as u32, 0, 0) });
        Some(true)
    }

    /// `draw` with triangles of `indices`, everything else set.
    fn triangles_drawn(&mut self, list: &HostList, indices: &D3D12_INDEX_BUFFER_VIEW, draw: impl FnOnce(&ID3D12GraphicsCommandList)) {
        let l = list.list();
        // (the topology that is set, for the title's draws behind)
        let topology = self.topology_set.then(|| host_topology(self.topology));
        // SAFETY: an open list; the indices' memory lives until the list is done with.
        unsafe {
            l.IASetIndexBuffer(Some(indices));
            if topology != Some(4) {
                l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(4));
            }
            draw(l);
            if let Some(t) = topology.filter(|&t| t != 4) {
                l.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(t as i32));
            }
        }
        // (The title's own index buffer is set again before its next draw.)
        self.input_index = None;
        self.input_copies.retain(|c| !c.0);
        TOTALS.drawn.fetch_add(1, Ordering::Relaxed);
    }

    /// geneva (24 Dec 2026, `crate::native`): a draw of `model` with `groups`, bound with its stand-in as the list has
    /// it now, made ready ahead of the list: where its numbers will be. `read`: the title's memory of its record.
    fn native_numbers(
        &self,
        list: &HostList,
        model: &crate::native::Model,
        groups: crate::native::Groups,
        read: Option<(u64, u64)>,
    ) -> Result<u32, crate::native::Left> {
        let had = &self.sent.had[0];
        let words = had.get(model.words as usize).filter(|h| h.kind == Arg::Constants as u8).map(|h| &h.words[..]);
        let table = had.get(model.lists as usize).filter(|h| h.kind == Arg::Table as u8).map(|h| h.value);
        let heap = |h: usize| crate::descriptor::heap(h as This).host();
        let lists = table.and_then(|t| (self.heaps[0] != 0).then(|| heap(self.heaps[0]))??.slot_at(t));
        let (Some(words), Some(lists)) = (words, lists) else {
            return Err(crate::native::Left::Words);
        };
        let heaps = || resolve_heaps(self.heaps, |h| heap(h).map(|host| host.heap.clone()));
        list.plain().natives.add(model, groups, (words, lists), self.heaps, heaps, read)
    }

    /// The draw whose numbers are at byte `at` of the layer's buffer by then (`crate::native`).
    fn native_drawn(&mut self, list: &HostList, at: u32, what: impl FnOnce() -> String) {
        let Some(pool) = crate::native::pool() else {
            return;
        };
        self.targets_used(list);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(what(), false));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text(&what()));
        crate::onelist::pooled(list.list());
        // SAFETY: an open list with everything set; the buffer lives as long as the process.
        self.triangles_drawn(list, &pool.indices(), |l| unsafe {
            l.ExecuteIndirect(&pool.draw, 1, &pool.buffer, u64::from(at), None, 0);
        });
    }

    /// The mesh dispatch of the title's one record at `title`, byte `offset` of the copy `args`, by the layer's own
    /// programs (`crate::native`): whether it was drawn; none: it goes the way of the others.
    pub(super) fn native_record(&mut self, list: &HostList, args: &std::sync::Arc<crate::shadow::Shadow>, title: u64, offset: u64) -> Option<bool> {
        use crate::native::{self, Groups, Left};
        if !native::on() || !crate::plain::on() || list.is_compute() {
            return None;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This).filter(|p| p.mesh)?;
        let p = self.quad_pipeline(p);
        let record = (title, title + 12);
        let why = match p.plain.as_deref() {
            None => Left::None,
            Some(plain) if plain.model.is_none() => Left::Program,
            _ if list.reads_its_own(false) || list.has_changed(record) != 0 => {
                list.left_behind.fetch_add(1, Ordering::Relaxed);
                Left::Changed
            }
            _ if list.constants_copied() != 0 => Left::Copied,
            _ if !offset.is_multiple_of(4) || u32::try_from(offset).is_err() => Left::Words,
            Some(plain) => {
                let model = plain.model.as_ref()?;
                args.refresh(list, title, 12, Ask::sized(Who::Indirect, 12));
                if !self.bind(list, &plain.draw, false) || !self.input_buffers(list, 0, false) {
                    return Some(false);
                }
                if list.constants_copied() != 0 {
                    Left::Copied
                } else {
                    // SAFETY: a live buffer.
                    let buffer = unsafe { args.buffer.GetGPUVirtualAddress() };
                    match self.native_numbers(list, model, Groups::Record { buffer, at: offset as u32 }, Some(record)) {
                        Ok(at) => {
                            self.native_drawn(list, at, || "indirect mesh, native".to_owned());
                            return Some(true);
                        }
                        Err(why) => why,
                    }
                }
            }
        };
        native::left(why);
        None
    }
}
