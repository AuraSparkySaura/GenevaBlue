use super::*;

impl State {
    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    pub(crate) fn bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
        let _zone = larp_tracy::zone_fine!("draw: bind (pipeline, roots, tables)");
        // geneva (`crate::slices`): what the command before this one left in the twin of a depth texture of slices.
        if list.twins_due() {
            list.settle_twins();
        }
        // geneva (28 Dec 2026, `crate::slices`): the twin of a stencil plane is given what the plane holds ahead of the first program
        // that may name it.
        if list.stencils_due() && !matches!(&p.stages[..], [stage] if crate::slices::leaves_stencil(&stage.shader.hash)) {
            list.stencils_in();
        }
        // geneva (`clamp_ahead`): from this command on memory may hold other than at the
        // list's start. (A record of its own was looked up before this.)
        if crate::indirect::ahead_on() {
            self.stored_by(list, p, compute);
        }
        // The pass that gave a depth plane what shaders wrote to its twin
        // (`HostList::twin_out`) left the list with state of its own.
        if list.pass_state_left() {
            self.set_again(list);
        }
        #[cfg(feature = "diagnostics")]
        if !compute && crate::host::arc_d3d_audit() && p.arc_rt0 == 24 {
            tracing::info!(cmd=?list.raw().as_raw(), part=self.part, name=%p.name,
                expected=p.arc_rt0, "arc.rtv pso");
        }
        if compute || crate::cardzones::draws_by_pipeline() {
            crate::cardzones::mark(list, p.pso.as_raw() as u64, || crate::cardzones::pipeline(p));
        } else {
            crate::cardzones::mark(list, self.targets_key | 2, || self.targets_name());
        }
        if p.turn != 0 {
            list.is_of(p.turn);
        }
        // geneva (30 Dec 2026): a mesh program may pick a buffer of the heap between several; of any other the table of the
        // strides tells ([`State::heap_buffers`]). (`crate::cardexport` `picks`, of all the title's programs.)
        if p.mesh && p.stages.iter().any(|stage| stage.translated().heap) {
            list.uses_any_fed();
        }
        // (What a mesh draw sets may go behind the mesh pipeline of the draw before it, if that is its own too.)
        let l = if !compute && p.mesh { list.for_mesh(&p.pso) } else { list.list() };
        CAST_USE.with_borrow_mut(CastUse::clear);
        #[cfg(feature = "diagnostics")]
        self.watch_picks(p, compute);
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them.
        if self.host_heaps != self.heaps {
            let (storage, n) = resolve_heaps(self.heaps, |h| {
                crate::descriptor::heap(h as This).host().map(|host| host.heap.clone())
            });
            let heaps = &storage[..n];
            heaps.iter().flatten().for_each(|h| list.keep(h));
            // SAFETY: an open list and shader-visible heaps.
            unsafe { l.SetDescriptorHeaps(heaps) };
            self.host_heaps = self.heaps;
            self.host_roots = [0; 2];
        }
        let root = p.root.as_raw() as usize;
        if self.host_roots[usize::from(compute)] != root {
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
            self.host_roots[usize::from(compute)] = root;
            self.sent.begin(compute);
        }
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        // geneva (Intel port): a mesh pipeline is not bound here but right before its draw, and
        // the rest pipeline right after it (`crate::mesh_rest`): what the draw's preparation
        // records in between goes behind the pipeline bound before.
        // (For `crate::onelist::light`.)
        let light = || !compute && !p.stages.iter().any(|s| s.translated().stores || s.translated().stores_images);
        if !compute && p.mesh && crate::mesh_rest::tight() {
            self.tight_mesh = Some((p.pso.clone(), light()));
            list.used_pipeline(&p.name);
            // The title may release the pipeline before it submits the list.
            list.keep(&p.pso);
            list.keep(&p.root);
        } else if let pso = p.bound()
            && self.host_pipeline != pso.as_raw() as usize
        {
            self.tight_mesh = None;
            // SAFETY: an open list and a live pipeline.
            unsafe { l.SetPipelineState(pso) };
            if light() {
                crate::onelist::light(l);
            }
            self.host_pipeline = pso.as_raw() as usize;
            list.used_pipeline(&p.name);
            // The title may release the pipeline before it submits the list.
            list.keep(pso);
            list.keep(&p.root);
        } else {
            self.tight_mesh = None;
        }
        for stage in &p.stages {
            let t = stage.translated();
            let plan = &stage.plan;
            // geneva (Intel port): with host ray tracing left off, a program with ray queries runs
            // only as a "miss" copy, nothing of the host's ray-tracing side bound to it
            // (`crate::pipeline::host::Rays`, `crate::rt::miss`).
            let misses = match stage.rays {
                crate::pipeline::host::Rays::Runs => false,
                crate::pipeline::host::Rays::Misses => true,
                crate::pipeline::host::Rays::Dropped => {
                    once!("dispatch: dropped, a program with ray queries while host ray tracing is left off");
                    return false;
                }
            };
            // Diagnostics, with the fed heap's check: what the stage's roots
            // and tables ask of the fed heap is this program's.
            #[cfg(feature = "diagnostics")]
            let _fed = crate::heapfeed::Binding::stage(stage.shader.stage, &stage.shader.hash);
            #[cfg(feature = "diagnostics")]
            if plan.memory || plan.structures {
                crate::bvh::walker_bound(&stage.shader.hash);
            }
            if stage.walks_listed {
                crate::rt::walks_bound(&stage.shader.hash);
            }
            // Structures it picks from the view heap: kept for the list, or the dispatch is
            // dropped before the host side is ready.
            if stage.heap_structures && !misses && !crate::rt::heap_structures(list, &stage.shader.hash) {
                return false;
            }
            // A program that reads title memory by address and traces no host structure walks
            // the console's structures, which nothing builds.
            if plan.memory && !plan.structures {
                crate::rt::walks_unbuilt(&stage.shader.hash);
            }
            STORES.set(t.stores);
            #[cfg(feature = "diagnostics")]
            crate::nullviews::begin();
            // A stage that reads a view descriptor through a table reads
            // its view tables through lists (`t<SLOT_LISTS>`, `t<SLOT_TABLES>`).
            let mut made = std::mem::take(&mut self.scratch.made);
            made.clear();
            let list_view = if plan.lists {
                match self.table_lists(list, t, plan, compute, &mut made) {
                    Some(view) => Some(view),
                    None => {
                        made.clear();
                        made.push((0, u32::MAX));
                        None
                    }
                }
            } else {
                #[cfg(feature = "diagnostics")]
                if !plan.table_used.is_empty() {
                    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_NONE, 1);
                }
                self.sampler_tables(list, &plan.table_used, compute);
                None
            };
            #[cfg(feature = "diagnostics")]
            crate::nullviews::end(stage.shader.stage, &stage.shader.hash);
            STORES.set(true);
            if made.iter().any(|m| m.1 == u32::MAX) {
                once!(
                    "draw: dropped, its tables' lists could not be made (a table nothing described, no scratch memory or \
                     no free slot)"
                );
                return false;
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = t.stores;
            // Title memory by address: what the shader finds it by.
            let memory = if plan.memory {
                // A shader that stores only through its views declares no copy of title memory
                // by address written (every one was, each list: GBs a frame compared on the
                // CPU).
                let writes = writes && t.stores_by_address;
                let Some(ready) = self.memory_ready(list, compute, writes) else {
                    once!("draw: dropped, its shader reads title memory by address and no view heap holds its views");
                    return false;
                };
                Some(ready)
            } else {
                None
            };
            if let Some((param, dwords)) = stage.user_data {
                let mut values = std::mem::take(&mut self.scratch.values);
                values.clear();
                values.resize(dwords as usize, 0);
                for u in &t.host.user_data {
                    if u.root == RootType::Other(larp_shader::emit::USER_VIEW_BIAS) {
                        let roots = if compute { &self.compute } else { &self.graphics };
                        values[u.index as usize] = view_bias(roots, &self.upload_blocks, u.slot, |a| {
                            self.memo.find(a, 1, Asker::ViewBias)
                        });
                        continue;
                    }
                    if let RootType::Other(kind) = u.root {
                        values[u.index as usize] =
                            self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                        continue;
                    }
                    let listed = made
                        .iter()
                        .find(|m| m.0 == u.slot && u.root == RootType::Table);
                    values[u.index as usize] = match listed {
                        Some(&(_, offset)) => offset,
                        None => self.user_value(compute, u.slot, u.root, u.dword),
                    };
                }
                // SAFETY: an open list; `values` covers the parameter.
                unsafe { self.sent.constants(list, compute, param, &values) };
                self.scratch.values = values;
            }
            self.scratch.made = made;
            // The instance arrays of the top levels bound to the structure views (`crate::rt`).
            let mut arrays = [None; larp_shader::emit::sites::RTAS_VIEWS as usize];
            for (views, srv) in [(&stage.root_cbvs, false), (&stage.root_srvs, true)] {
                for &(slot, param) in views {
                    if srv && slot == larp_shader::emit::SLOT_MEMORY {
                        // Ours: the directory of title memory by address.
                        if let Some(m) = &memory {
                            // SAFETY: an open list; the directory lives as
                            // long as the process and the list holds it.
                            unsafe { self.sent.set(list, compute, param, Arg::Srv, m.directory) };
                        }
                        continue;
                    }
                    if srv && larp_shader::emit::sites::is_rtas_slot(slot) {
                        // Ours: the host top level of the structure view the shader's
                        // query traces (`crate::rt`).
                        // (geneva, Intel port: a "miss" copy has no query that reads it: the
                        // stand-in, so that no root argument is left unset.)
                        if misses {
                            if let Some(gpu) = crate::rt::stand_in() {
                                // SAFETY: an open list; the stand-in lives as long as the process.
                                unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                            }
                            continue;
                        }
                        let k = u32::from(slot - larp_shader::emit::sites::SLOT_RTAS);
                        let title = plan.structure_user[k as usize]
                            .and_then(|(slot, dword)| self.structure_view_address(compute, slot, dword));
                        let Some((gpu, array)) = crate::rt::structure(list, title, &stage.shader.hash, k) else {
                            return false;
                        };
                        // (its instance array, from the same look-up, for `u<SLOT_INSTANCES + k>`)
                        arrays[k as usize] = Some(array);
                        // SAFETY: an open list; the structure lives while the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_MESH_GROUPS {
                        // Ours (geneva, Intel port): the groups the draw asks for, every group;
                        // an indirect mesh dispatch run as a direct one binds its record after
                        // this (`State::execute_indirect`, `crate::indirect::mesh_direct`).
                        let Some(gpu) = crate::indirect::every_group() else {
                            once!("mesh: dropped, no buffer for the groups record");
                            return false;
                        };
                        // SAFETY: an open list; the buffer lives as long as the process.
                        unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                        continue;
                    }
                    if srv && (slot == larp_shader::emit::SLOT_LISTS || slot == larp_shader::emit::SLOT_TABLES) {
                        // Ours: the stage's table lists, a one-view table of
                        // the scratch chunk that holds them.
                        if let Some(handle) = list_view {
                            // SAFETY: an open list; the slot is in the bound
                            // view heap and the list holds the chunk.
                            unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
                        }
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_STRIDES {
                        // Ours, not the title's: the shader picks buffers
                        // from the view heap by an index it computes.
                        match self.heap_buffers(list) {
                            // SAFETY: an open list; the table lives as long
                            // as the heap the list holds.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => once!("view heap: a shader picks buffers from one that is not set"),
                        }
                        continue;
                    }
                    if srv && slot == larp_shader::emit::SLOT_SHIFTS {
                        // Ours, not the title's: the bytes each raw buffer
                        // view of the bound view heap begins before the
                        // title's view, which the shader adds to its offsets.
                        match self.view_shifts(list) {
                            // SAFETY: an open list; the list holds the table.
                            Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                            None => once!("view heap: a shader reads buffers through one that is not set"),
                        }
                        continue;
                    }
                    let Some(&Root::View(address, size)) = self.roots_ref(compute).get(usize::from(slot))
                    else {
                        once!(slot, "root view: a shader reads one the title did not set");
                        // A root view left unset is undefined: zeros.
                        if srv {
                            if !root_srv_at(&mut self.sent, list, None, param, compute) {
                                return false;
                            }
                        } else if !root_cbv_of_zeros(&mut self.sent, list, param, compute, &stage.shader.hash, slot, 0) {
                            return false;
                        }
                        continue;
                    };
                    if srv {
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::clear();
                        // The shader adds the bytes a raw view begins early by.
                        let gpu = self.root_srv(list, address, size, plan.biased(slot));
                        if !root_srv_at(&mut self.sent, list, gpu, param, compute) {
                            return false;
                        }
                        #[cfg(feature = "diagnostics")]
                        crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
                        continue;
                    }
                    // A constant buffer view inside a block the list handed
                    // out: the block's bytes (on 256 bytes of it only).
                    let block = self
                        .upload_view(list, address)
                        .map(|(_, _, gpu, _)| gpu)
                        .filter(|gpu| gpu % 256 == 0);
                    let Some(gpu) = block.or_else(|| root_view(list, &mut self.memo, address, size)) else {
                        // geneva (24 Dec 2026): it was left as the list had it, in a list just opened as nothing at
                        // all: the card then reads its constants at address 0, and the kernel names just that address
                        // for the losses that had none.
                        if !root_cbv_of_zeros(&mut self.sent, list, param, compute, &stage.shader.hash, slot, address) {
                            return false;
                        }
                        continue;
                    };
                    // SAFETY: an open list; the address is in live memory.
                    unsafe { self.sent.set(list, compute, param, Arg::Cbv, gpu) };
                }
            }
            for &(slot, param) in &stage.root_uavs {
                if crate::rt::is_positions_slot(slot) {
                    // Ours: the positions' pool, or the instance array of the top level bound
                    // to structure view k (`crate::rt`; a replacement that declares positions).
                    // (geneva, Intel port: a "miss" copy looks up no hit: the stand-in.)
                    let gpu = if misses {
                        crate::rt::stand_in()
                    } else {
                        match crate::rt::instances_view(slot) {
                            Some(k) => arrays[k],
                            None => crate::rt::pool(),
                        }
                    };
                    let Some(gpu) = gpu else {
                        once!(slot, "dispatch: dropped, its shader reads positions the host side does not have (or its structure view is not bound)");
                        return false;
                    };
                    // SAFETY: an open list; the pool lives as long as the process, the array
                    // while the list holds it.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::sites::SLOT_RT_COUNTS {
                    // Ours: comparison mode's counters (`crate::rt`).
                    let counters = if misses { crate::rt::stand_in() } else { crate::rt::counters() };
                    let Some(gpu) = counters else { return false };
                    // SAFETY: an open list; the buffer lives as long as the process.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the buffer lives as long as
                        // the process and the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Uav, m.faults) };
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address, _)) => Some(address),
                    _ => {
                        once!(slot, "root view: a shader writes through one the title did not set");
                        None
                    }
                };
                #[cfg(feature = "diagnostics")]
                crate::nullviews::clear();
                if !self.root_uav(list, address, param, compute, writes) {
                    return false;
                }
                #[cfg(feature = "diagnostics")]
                crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
            }
            // geneva (24 Dec 2026): a root view none of the branches above gave an address has none, and in a list just
            // opened that is address 0 to the card.
            for (views, kind) in [(&stage.root_cbvs, Arg::Cbv), (&stage.root_srvs, Arg::Srv), (&stage.root_uavs, Arg::Uav)] {
                if !self.sent.none_left(list, compute, views, kind, &stage.shader.hash) {
                    return false;
                }
            }
        }
        #[cfg(feature = "diagnostics")]
        if CAST_USE.with_borrow(|c| c.both) {
            crate::formatviews::both_ways(&p.name);
        }
        self.touched(list, p, compute);
        if compute {
            self.note_values(list, p);
        } else if p.camera {
            self.note_camera();
        }
        true
    }
}

/// The API allows at most one resource heap and one sampler heap. Keep
/// the source order and pack successful lookups at the front.
pub(super) fn resolve_heaps<T>(slots: [usize; 2], mut resolve: impl FnMut(usize) -> Option<T>) -> ([Option<T>; 2], usize) {
    let mut storage = [None, None];
    let mut count = 0;
    for slot in slots {
        if slot != 0 && let Some(heap) = resolve(slot) {
            storage[count] = Some(heap);
            count += 1;
        }
    }
    (storage, count)
}

#[test]
fn binding_order_matches_the_previous_recorder() {
    for a in 0..4 {
        for b in 0..4 {
            let slots = [a, b];
            // Slot 2 represents a valid guest heap without a host counterpart.
            let lookup = |slot: usize| (slot != 2).then_some(slot * 8);
            let expected: Vec<_> = slots.iter().copied().filter(|h| *h != 0).filter_map(lookup).map(Some).collect();
            let (actual, count) = resolve_heaps(slots, lookup);
            assert_eq!(&actual[..count], expected.as_slice());
            assert!(actual[count..].iter().all(Option::is_none));
        }
    }
}
