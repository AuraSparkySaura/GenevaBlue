use super::*;

/// PS_DistantWindowEmissivesDeferred ([`crate::barriers::Wait::DistantWindows`]).
const DISTANT_WINDOWS: &str = "a09dcf112c9345a7";

impl State {
    /// Indirect execution of a one-argument signature of `kind` (PC
    /// numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch) with
    /// records `stride` bytes apart at title address `arguments`, and the
    /// record count at `count` if the title gives one: the GPU reads them
    /// from the buffer's host copy, where earlier dispatches may have
    /// written them. False if it cannot run on the host.
    pub(crate) fn execute_indirect(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
    ) -> bool {
        if kind == DISPATCH {
            self.jobs = self.jobs.wrapping_add(1);
        }
        // Skip before the argument clamp can mutate the indirect buffer.
        if crate::pipeline::is_skipped(self.pipeline as This) {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            crate::pipeline::note_indirect_drop(1, self.pipeline as This);
            return false;
        }
        if crate::pipeline::is_builder(self.pipeline as This) {
            crate::pipeline::note_indirect_drop(2, self.pipeline as This);
            return false;
        }
        const DRAW: u32 = 0;
        const INDEXED: u32 = 1;
        const DISPATCH: u32 = 2;
        const MESH: u32 = 10;
        // (done: nothing of it exists)
        if kind != DISPATCH && self.masked_out() {
            return true;
        }
        // (geneva, Intel port: done, as nothing: the test without mesh work, `crate::mesh_rest::dropped`.)
        if kind == MESH && crate::mesh_rest::dropped() {
            return true;
        }
        #[cfg(feature = "diagnostics")]
        let why = |what: &str| crate::pipeline::note_why(format!("indirect kind {kind}: {what}"));
        #[cfg(not(feature = "diagnostics"))]
        let why = |_: &str| {};
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            crate::pipeline::note_indirect_drop(crate::pipeline::DROP_NO_HOST, self.pipeline as This);
            return false;
        };
        // Indirect rectangles (the title's tiled lighting, 256
        // indirect draws a frame, makes their corners from the vertex
        // number) are completed by the pipeline's geometry stage: the
        // arguments stay the title's, three vertices a rectangle. They
        // cannot be expanded on the CPU, which does not know their count.
        // shortcut: in a pipeline without that stage, a rectangle with no
        // per-vertex inputs is drawn as its first triangle (three vertices,
        // half of it), and one with vertex buffers is not drawn.
        let made_rects = !p.rects
            && kind == DRAW
            && self.topology == RECTANGLES
            && !p.inputs.iter().any(|e| !e.per_instance);
        if made_rects {
            once!("rectangles: indirect ones without vertex inputs drawn as their first triangle");
        }
        let matches_kind = match kind {
            DRAW | INDEXED => {
                (self.topology != RECTANGLES || made_rects || p.rects) && !p.compute && !p.mesh
            }
            MESH => !p.compute && p.mesh,
            DISPATCH => p.compute,
            _ => false,
        };
        if !matches_kind {
            why(&format!(
                "pipeline mismatch (compute {}, mesh {}, topology {})",
                p.compute, p.mesh, self.topology
            ));
            crate::pipeline::note_indirect_drop(6, self.pipeline as This);
            return false;
        }
        let len = u64::from(stride) * u64::from(max.max(1));
        let Some(args) = self.memo.find(arguments, len, Asker::Indirect) else {
            why("arguments outside title buffers");
            crate::pipeline::note_indirect_drop(7, self.pipeline as This);
            return false;
        };
        let counter = match count {
            Some(at) => match self.memo.find(at, 4, Asker::Indirect) {
                Some(s) => Some((s, at)),
                None => {
                    why("count outside title buffers");
                    crate::pipeline::note_indirect_drop(8, self.pipeline as This);
                    return false;
                }
            },
            None => None,
        };
        let Some(signature) = matches!(kind, DRAW | INDEXED | DISPATCH | MESH)
            .then(|| host_signature(kind, stride))
            .flatten()
        else {
            why("no host signature");
            crate::pipeline::note_indirect_drop(9, self.pipeline as This);
            return false;
        };
        let offset = args.offset(arguments);
        // geneva (24 Dec 2026): a model whose groups only the card knows, by the layer's own programs (`crate::native`).
        if kind == MESH
            && max == 1
            && count.is_none()
            && stride >= 12
            && let Some(ran) = self.native_record(list, &args, arguments, offset)
        {
            if !ran {
                why("prepare failed (native)");
                crate::pipeline::note_indirect_drop(11, self.pipeline as This);
            }
            return ran;
        }
        // A dispatch by a program that takes the number of its first group,
        // which may have more groups than the host runs in one dimension:
        // in parts if its program's record can pass that
        // (`crate::indirect::bounded` says no), else as the title made it.
        let based = if kind == DISPATCH && max == 1 && count.is_none() {
            group_base(p)
        } else {
            None
        };
        let exempt = based
            .and(p.stages.first())
            .and_then(|stage| crate::indirect::bounded(stage.shader.hash.as_str()));
        let parts = based.filter(|_| exempt.is_none());
        // The normal one-argument signature already has the required stride
        // for tightly packed dispatches. Reuse that reference when possible.
        let packed = if parts.is_some() && stride != crate::indirect::PART_BYTES as u32 {
            host_signature(DISPATCH, crate::indirect::PART_BYTES as u32)
        } else {
            None
        };
        let parts = parts.filter(|_| stride == crate::indirect::PART_BYTES as u32 || packed.is_some());
        // (geneva, Intel port: the program's tag for the clamp's notes, its hash's first eight digits.)
        let program_tag =
            p.stages.first().and_then(|s| u32::from_str_radix(s.shader.hash.get(..8)?, 16).ok()).unwrap_or(u32::MAX);
        // geneva (Intel port): a mesh dispatch of one record without a count, run as a direct
        // dispatch of a fixed number of groups whose program reads the record itself, unclamped
        // (`crate::indirect::mesh_direct`): the groups, the root parameter the program reads the
        // record at, and the record's place on the card (a root view: on 4 bytes).
        let direct = (kind == MESH && max == 1 && count.is_none())
            .then(crate::indirect::mesh_direct)
            .flatten()
            .and_then(|groups| {
                let param = p
                    .stages
                    .iter()
                    .flat_map(|s| &s.root_srvs)
                    .find(|r| r.0 == larp_shader::emit::SLOT_MESH_GROUPS)?
                    .1;
                // SAFETY: a live buffer.
                let gpu = unsafe { args.buffer.GetGPUVirtualAddress() } + offset;
                // (the list's mesh method, asked here so that a list without it keeps the clamp)
                let l6 = list.raw().cast::<ID3D12GraphicsCommandList6>().ok()?;
                (gpu % 4 == 0).then_some((groups, param, gpu, l6))
            });
        if matches!(kind, DRAW | INDEXED) && p.stages.iter().any(|s| s.shader.hash == DISTANT_WINDOWS) {
            // (Once after each of the title's jobs: a wait ends the block of records clamped together.)
            let at = Some((list.id(), self.jobs));
            if self.windows_waited != at {
                self.windows_waited = at;
                crate::barriers::wait(list, crate::barriers::Wait::DistantWindows);
            }
        }
        let (bounded, at) = {
            args.refresh(list, arguments, len, Ask::sized(Who::Indirect, len));
            if let Some((s, at)) = &counter {
                s.refresh(list, *at, 4, Ask::sized(Who::Indirect, 4));
            }
            // The title's own record is executed where it is, in its host
            // copy: an indirect execution as the title made it. By the
            // title's ordering a record holds what its writer put there when
            // it is executed (its barrier to execute-indirect after the
            // write, passed through, or its wait for the writer's value: a
            // barrier at the start of the host list after it, `crate::list`
            // `cut`), and the title bounds nothing itself;
            // a clamp pass per such
            // record changed the counts of none. The list's budget does not
            // apply to it. Records executed in parts are clamped: a clamp
            // binds a compute pipeline of its own and copies clamped active
            // records into a place of a scratch buffer.
            // geneva (overhead): kinds whose records are executed as made with the clamp on
            // (`crate::indirect::clamp_left_out`, `indirect_clamp_skip`; never a dispatch).
            // (geneva, 2026-12-11: a plain dispatch too when the switch names dispatches; never
            // one of a program with a group base (but for the trial `checks_off`, and then only one whose
            // record cannot pass the limit), in parts, or kept clamped by hash.)
            let skip = parts.is_none()
                && direct.is_none()
                && (kind != DISPATCH
                    || !p.stages.first().is_some_and(|s| crate::indirect::keep_clamped(s.shader.hash.as_str())))
                && crate::indirect::clamp_all()
                && crate::indirect::clamp_left_out(kind, based.is_some(), based.is_some() && exempt.is_none());
            let unclamped = parts.is_none() && (direct.is_some() || !crate::indirect::clamp_all() || skip);
            // geneva (overhead): one record without a count, read from a block of clamped records
            // (`crate::indirect::bound_batched`, `clamp_batch`); `None` for a clamp of its own.
            // (Not from a buffer of streamed pieces: its tiles past the record may be unmapped.)
            let batched = if !unclamped
                && parts.is_none()
                && max == 1
                && counter.is_none()
                && !args.pieces_buffer()
                && crate::indirect::batching()
            {
                let room = args.left(arguments).min(args.host_shape().0.saturating_sub(offset));
                crate::indirect::bound_batched(
                    list,
                    kind,
                    stride,
                    (&args.buffer, offset),
                    (arguments - offset, room),
                    based.is_some(),
                    program_tag,
                )
            } else {
                None
            };
            // (Whether a clamp of ours was recorded: an execution that reads a block clamped
            // before it recorded none, and the list's compute pipeline and root stay.)
            let mut clamped_now = true;
            let bounded = if parts.is_some() {
                crate::indirect::bound_split(list, (&args.buffer, offset), program_tag)
            } else if direct.is_some() {
                // geneva (Intel port): read by the mesh program where it is, not executed.
                Some((args.buffer.clone(), offset))
            } else if skip {
                crate::indirect::SKIPPED.fetch_add(1, Ordering::Relaxed);
                Some((args.buffer.clone(), offset))
            } else if let Some((block, at, made)) = batched {
                clamped_now = made;
                Some((block, at))
            } else if crate::indirect::clamp_all() && based.is_some() {
                // geneva (Intel port): the one record of a program with a group base, with the
                // one-dimensional bound (`crate::indirect::one_d_groups`).
                crate::indirect::bound_based(list, (kind, stride, max.max(1)), (&args.buffer, offset), program_tag)
            } else if crate::indirect::clamp_all() {
                // geneva (Intel port): clamped, as every record was before they were executed as made.
                crate::indirect::bound(
                    list,
                    (kind, stride, max.max(1)),
                    (&args.buffer, offset),
                    counter.as_ref().map(|(s, at)| (&s.buffer, s.offset(*at))),
                )
            } else {
                Some((args.buffer.clone(), offset))
            };
            let Some((bounded, at)) = bounded else {
                why("not bounded (no clamp, or arguments not 4-byte aligned)");
                crate::pipeline::note_indirect_drop(10, self.pipeline as This);
                return false;
            };
            #[cfg(feature = "diagnostics")]
            note_based(exempt, parts.is_some().then_some(p));
            // Diagnostics: whether a record executed as made by its count's
            // bound asks more than the host runs.
            #[cfg(feature = "diagnostics")]
            let checked = exempt.is_some() && crate::indirect::check_on() && {
                let tag = p.stages.first().and_then(|s| u32::from_str_radix(s.shader.hash.get(..8)?, 16).ok());
                crate::indirect::record_check(list, (&bounded, at), tag.unwrap_or(u32::MAX))
            };
            #[cfg(not(feature = "diagnostics"))]
            let checked = false;
            // (A clamp or a check bound its own compute pipeline and root.)
            if (!unclamped && clamped_now) || checked {
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
            }
            // Where the record is in what the execution reads: in the
            // scratch buffer, or in the host copy itself.
            (bounded, at)
        };
        self.touched_record(list, kind == DISPATCH, (arguments, len), counter.as_ref().map(|(_, at)| *at));
        let ran = match kind {
            DRAW | INDEXED => self.prepare(list, kind == INDEXED),
            MESH => self.prepare_for(list, false, true),
            DISPATCH => self.bind(list, p, true),
            _ => false,
        };
        if !ran {
            why("prepare failed");
            crate::pipeline::note_indirect_drop(11, self.pipeline as This);
            return false;
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            let how = if direct.is_some() { " (run direct)" } else { "" };
            self.op_text(format!("indirect kind {kind} max {max} at {arguments:#x}{how}"), kind == DISPATCH)
        });
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("indirect"));
        #[cfg(feature = "diagnostics")]
        self.draw_bytes(
            list,
            Some(crate::capture::ByteView {
                label: "indirect arguments".to_owned(),
                address: arguments,
                len,
                note: format!("kind {kind}, {max} record(s) of {stride} bytes, as the execution reads them"),
                host: if parts.is_some() {
                    Err("clamped into the scratch buffer in parts: not read".to_owned())
                } else {
                    Ok((bounded.clone(), at, format!("copy {} {}", args.id(), args.placement()), len))
                },
            }),
        );
        #[cfg(feature = "diagnostics")]
        let cells = if kind == DISPATCH { None } else { self.cells_before(list) };
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, kind == DISPATCH, || {
            format!("indirect kind {kind} max {max} stride {stride} at {arguments:#x}{}", if parts.is_some() { " in parts" } else { "" })
        });
        if kind == DISPATCH {
            crate::barriers::exposure_wait(list, p);
        }
        // (geneva, Intel port: the mesh pipeline for this execution alone, `crate::mesh_rest`.)
        let tight = kind == MESH && self.tight_mesh.is_some();
        if tight && let Some((pso, light)) = &self.tight_mesh {
            list.bind_mesh((pso, *light), self.targets.is_empty());
        }
        // SAFETY: an open list with everything set; the scratch buffer and
        // host copies are kept alive by the list, and the signature is cached.
        unsafe {
            if let Some((param, dword)) = &parts {
                let signature = packed.as_ref().unwrap_or(&signature);
                let commands = crate::indirect::split_commands(crate::indirect::one_d_groups(), program_tag);
                // A dispatch-only signature cannot change root arguments. If
                // bind already set the base to zero, keep the known root block.
                let reuse = commands == 1 && self.sent.zero_base(*param, *dword);
                for part in 0..commands {
                    if !reuse {
                        list.list().SetComputeRoot32BitConstant(*param, part * crate::indirect::PART, *dword);
                    }
                    let at = at + u64::from(part) * crate::indirect::PART_BYTES;
                    list.list().ExecuteIndirect(signature, 1, &bounded, at, None, 0);
                }
                if commands > 1 {
                    list.list().SetComputeRoot32BitConstant(*param, 0, *dword);
                } else {
                    // The first command already set the base to zero.
                    crate::indirect::OMITTED_TAILS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                if !reuse { self.sent.forget(true, *param); }
            } else if let Some((groups, param, gpu, l6)) = &direct {
                let (groups, param, gpu) = (*groups, *param, *gpu);
                // geneva (Intel port): the title's record where the mesh program reads it, and
                // a direct dispatch whose groups past the record's x end at once.
                self.sent.set(list, false, param, Arg::Srv, gpu);
                l6.DispatchMesh(groups, 1, 1);
            } else {
                let l = if tight { list.raw() } else { list.list() };
                l.ExecuteIndirect(
                    &signature,
                    max,
                    &bounded,
                    at,
                    counter.as_ref().map(|(s, _)| &s.buffer),
                    counter.as_ref().map_or(0, |(s, at)| s.offset(*at)),
                )
            }
        };
        #[cfg(feature = "diagnostics")]
        if kind != DISPATCH {
            coverage::issued(list, if direct.is_some() { "mesh-direct" } else { "indirect" }, tight);
        }
        if tight {
            list.mesh_drawn();
            crate::barriers::mesh_flush(list);
            self.host_pipeline = 0;
        }
        // geneva (`command_times`): a stamp behind it.
        list.stamp_command(|| format!("indirect kind {kind} max {max} {}", p.name));
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.cells_after(list, cells);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, kind == DISPATCH, Some(if parts.is_some() { None } else { Some((arguments, len)) }));
        if kind == DISPATCH {
            TOTALS.dispatched.fetch_add(1, Ordering::Relaxed);
            self.gleam(list, p);
        } else {
            TOTALS.drawn.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}
