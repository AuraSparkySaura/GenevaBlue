use super::*;

impl State {
    /// Runs a dispatch on the host. `threads`: x, y and z count threads
    /// (`DispatchX` with the hardware's `USE_THREAD_DIMENSIONS`), else
    /// thread groups.
    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, threads: bool) {
        self.jobs = self.jobs.wrapping_add(1);
        if crate::pipeline::is_skipped(self.pipeline as This) {
            TOTALS.dropped.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_direct_drop(self.pipeline as This);
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        // The console's structure builder never runs (`crate::bvh`): reached only with its
        // calls not hooked.
        if crate::pipeline::is_builder(self.pipeline as This) {
            TOTALS.dropped.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_direct_drop(self.pipeline as This);
            once!("ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run");
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_why_of(
                self.pipeline as This,
                "a stage of the console's ray-tracing structure builder, which never runs".to_owned(),
            );
            return;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            once!(
                pipeline = format_args!("{:#x}", self.pipeline),
                "dispatch: dropped, no host pipeline"
            );
            TOTALS.dropped.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_direct_drop(self.pipeline as This);
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                self.list_dropped_roots([x, y, z]);
            }
            return;
        };
        if !p.compute {
            once!("dispatch: dropped, with a graphics pipeline");
            return;
        }
        // geneva (`crate::slices`): the title's copy of whole slices of a depth texture.
        let slices = if crate::slices::asked() {
            self.slice_copy(p, if threads { groups_of(p, [x, y, z]) } else { [x, y, z] })
        } else {
            None
        };
        let bound = crate::slices::while_copying(slices.is_some(), || self.bind(list, p, true));
        if !bound {
            TOTALS.dropped.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_direct_drop(self.pipeline as This);
            return;
        }
        if let Some(slices) = &slices {
            list.copy_slices(slices);
            TOTALS.dispatched.fetch_add(1, Ordering::Relaxed);
            return;
        }
        crate::barriers::exposure_wait(list, p);
        // Preserve bind and exposure dependencies, even on a zero-sized grid.
        if (x == 0 || y == 0 || z == 0) && {
            static EMPTY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            *EMPTY.get_or_init(|| larp_core::config::active().empty_dispatch.unwrap_or(false))
        } {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed) + 1;
            if n.is_power_of_two() { tracing::info!(n, "empty dispatch omitted"); }
            return;
        }
        let asked = [x, y, z];
        let groups = if threads { groups_of(p, asked) } else { asked };
        // geneva (24 Dec 2026): what Direct3D runs in one dimension, no more: the driver passes a larger count on as it is
        // (larp-battlemage names that among what hangs its card). The first dimension goes out in parts below where the
        // program can be told its base.
        let most = |n: u32| n.min(crate::indirect::PART);
        let [x, y, z] = [if group_base(p).is_some() { groups[0] } else { most(groups[0]) }, most(groups[1]), most(groups[2])];
        if [x, y, z] != groups {
            once!(pipeline = %p.name, "dispatch: {groups:?} groups are more than Direct3D runs, {x}x{y}x{z} of them do");
        }
        #[cfg(feature = "diagnostics")]
        if threads {
            let all = |n: [u32; 3]| n.iter().map(|n| u64::from(*n)).product();
            crate::list::note_dispatch_x(all(asked), all([x, y, z]));
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("dispatch"));
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, true, || format!("dispatch {x}x{y}x{z}"));
        match group_base(p) {
            Some((param, dword)) if x > crate::indirect::PART => {
                // More than the host runs in one dimension: in parts.
                // SAFETY: an open list with everything set; the parameter
                // and dword are the pipeline's.
                unsafe {
                    let mut base = 0;
                    while base < x {
                        list.list().SetComputeRoot32BitConstant(param, base, dword);
                        list.list().Dispatch((x - base).min(crate::indirect::PART), y, z);
                        base += crate::indirect::PART;
                    }
                    list.list().SetComputeRoot32BitConstant(param, 0, dword);
                }
                self.sent.forget(true, param);
            }
            // SAFETY: an open list with everything set.
            _ => unsafe { list.list().Dispatch(x, y, z) },
        }
        // geneva (28 Dec 2026, `crate::slices::spared`): the picture's depth enlarged to the screen, if this made it.
        if let Some(depth) = self.enlarged(p) {
            list.may_go(depth);
        }
        // geneva (`command_times`): a stamp behind it.
        list.stamp_command(|| format!("dispatch {x}x{y}x{z} {}", p.name));
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, true, None);
        TOTALS.dispatched.fetch_add(1, Ordering::Relaxed);
        // geneva (`crate::cover`): behind the title's first small picture of the whole scene's depth, one of ours.
        if let [stage] = &p.stages[..]
            && crate::cover::from_here(&stage.shader.hash)
            && let Some(depth) = self.scene_depth()
            && crate::cover::reduce(list, depth)
        {
            self.after_foreign(list);
        }
        self.gleam(list, p);
    }

    /// geneva (`crate::gleam`): behind the two steps of the title's that it goes by, ours.
    pub(super) fn gleam(&mut self, list: &HostList, p: &HostPipeline) {
        use crate::gleam::*;
        let [stage] = &p.stages[..] else { return };
        let Some(which) = behind(&stage.shader.hash) else { return };
        let recorded = match which {
            Behind::Kept => match self.picture_at(KEPT_LIGHT) {
                Some(light) => kept(list, light),
                None => return not_known("the light the title keeps"),
            },
            Behind::Missed => {
                match self.compute.get(WHICH) {
                    Some(Root::Constants(c)) if c.first() == Some(&0) => {}
                    Some(Root::Constants(c)) if !c.is_empty() => return,
                    _ => return not_known("the number that says which rays"),
                }
                let Some(look) = self.look_of_pixels(list) else { return not_known("how a pixel looks into the world") };
                let pictures = [DEPTH, RAYS, AWAY, LIGHT].map(|at| self.picture_at(at));
                let [Some(depth), Some(rays), Some(away), Some(light)] = pictures else {
                    return not_known(&format!("one of the four pictures ({:?})", pictures.map(|p| p.is_some())));
                };
                missed(list, &Pictures { depth, rays, away, light, look })
            }
        };
        if recorded {
            self.after_foreign(list);
        }
    }

    /// The picture at a place of the table a job has in a root parameter.
    fn picture_at<'a>(&self, (slot, at): (usize, u64)) -> Option<&'a windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
        use crate::descriptor::View;
        let Some(&Root::Table(table)) = self.compute.get(slot) else { return None };
        let (View::Shader(texture, _) | View::Unordered(texture, ..)) = crate::descriptor::view(table + at)? else { return None };
        crate::resource::host_resource(texture as This)
    }

    /// The scene's depth, where the title's program there has it in its table.
    fn scene_depth<'a>(&self) -> Option<&'a windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
        let (slot, at) = crate::cover::PYRAMID_DEPTH;
        let Some(&Root::Table(table)) = self.compute.get(slot) else { return None };
        let Some(crate::descriptor::View::Shader(texture, _)) = crate::descriptor::view(table + at) else { return None };
        crate::resource::host_resource(texture as This)
    }
}
