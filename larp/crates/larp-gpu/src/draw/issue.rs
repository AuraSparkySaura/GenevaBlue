use super::*;

impl State {
    /// The first draws, at debug level: what they bind and read
    /// (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    pub(super) fn trace(&self, kind: &str, count: u32, first: u32) {
        static TRACED: AtomicU64 = AtomicU64::new(0);
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let listed = crate::capture::listed(crate::queue::presented() + 1);
        let logged = listed || TRACED.fetch_add(1, Ordering::Relaxed) < 64;
        let targets: Vec<String> = self
            .targets
            .iter()
            .filter_map(|&t| crate::resource::host_made(t as This))
            .map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
            })
            .collect();
        let v = self.vertex[0];
        let line = format!(
            "{kind} {count} from {first} topology {} pipeline {:#x} targets {targets:?} vb {:#x}+{} stride {} reads {:?}",
            self.topology,
            self.pipeline,
            v.address,
            v.size,
            v.stride,
            self.reads(false)
        );
        if logged {
            tracing::debug!("draw {line}");
        }
        let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
        if frame.len() < 256 {
            frame.push(line);
        }
    }

    /// What a draw's shaders read, one line per used resource (diagnostics
    /// builds).
    #[cfg(feature = "diagnostics")]
    pub(super) fn reads(&self, compute: bool) -> Vec<String> {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return vec!["no host pipeline".into()];
        };
        let mut out = Vec::new();
        for stage in &p.stages {
            let t = stage.translated();
            for u in &t.used {
                let what = match (u.root, self.roots_ref(compute).get(usize::from(u.slot))) {
                    (RootType::Table, Some(Root::Table(table))) => {
                        let handle = table + u64::from(u.table_offset_dwords) * 4;
                        describe(crate::descriptor::view(handle).as_ref())
                    }
                    (root, _) => format!("{root:?}"),
                };
                out.push(format!(
                    "{} {:?} s{}+{}: {what}",
                    stage.shader.hash, u.kind, u.slot, u.table_offset_dwords
                ));
            }
        }
        out
    }

    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        let ready = self.prepare(list, false);
        // A pipeline with the rectangle geometry stage draws the title's
        // vertices as they are; any other gets its rectangles expanded.
        let rects = self.topology == RECTANGLES && !self.completes_rects();
        let ran = ready && (!rects || self.rectangles(list, vertices, first));
        if rects {
            // (the expansion set vertex buffers of its own on the host list)
            self.input_vertex = None;
        }
        if ran {
            // Rectangles were expanded into their own vertex buffers.
            let (count, from) = if rects {
                (vertices / 3 * 6, 0)
            } else {
                (vertices, first)
            };
            self.issue(list, Draw { count, instances, from, first_instance, base: None });
        }
        self.finish_draw(list, ran);
    }

    fn finish_draw(&self, list: &HostList, ran: bool) {
        self.queried(list, ran);
        if !ran {
            TOTALS.dropped.fetch_add(1, Ordering::Relaxed);
            crate::pipeline::note_direct_drop(self.pipeline as This);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    fn issue(&mut self, list: &HostList, draw: Draw) {
        let Draw { count, instances, base, .. } = draw;
        #[cfg(feature = "diagnostics")]
        let Draw { from, first_instance, .. } = draw;
        let kind = if base.is_some() { "indexed" } else { "draw" };
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("{kind} {count}x{instances}"), false));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text(kind));
        #[cfg(feature = "diagnostics")]
        self.draw_bytes(list, None);
        #[cfg(feature = "diagnostics")]
        let cells = self.cells_before(list);
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, false, || match base {
            Some(b) => format!("indexed {count}x{instances} from {from} base {b} instance {first_instance}"),
            None => format!("draw {count}x{instances} from {from} instance {first_instance}"),
        });
        let coarse = if base.is_none() { self.coarse_rate(list, count, instances) } else { None };
        // SAFETY: the caller completed preparation on this open list. Only
        // the direct triangle path can request the temporary rate.
        draw.record(coarse.is_some(), |call| unsafe {
            match call {
                Call::Direct(n, inst, start, first) => list.list().DrawInstanced(n, inst, start, first),
                Call::Indexed(n, inst, start, b, first) => list.list().DrawIndexedInstanced(n, inst, start, b, first),
                Call::Rate(enable) => {
                    if let Some(v) = &coarse {
                        if enable { once!("composite 2x1 requested on direct triangle"); }
                        let rate = if enable { D3D12_SHADING_RATE_2X1 } else { D3D12_SHADING_RATE_1X1 };
                        v.RSSetShadingRate(rate, None);
                    }
                }
            }
        });
        #[cfg(feature = "diagnostics")]
        coverage::issued(list, kind, false);
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.cells_after(list, cells);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, false, None);
        TOTALS.drawn.fetch_add(1, Ordering::Relaxed);
    }

    fn coarse_rate(&self, list: &HostList, count: u32, instances: u32) -> Option<ID3D12GraphicsCommandList5> {
        // A single full-screen triangle only. Leave the upscaler and UI at 1x1.
        static COARSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        static ASKED: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| larp_core::config::active().composite_2x1.unwrap_or(false));
        if count == 3 && instances == 1 && (*ASKED || crate::trial::flag("composite")) && *COARSE.get_or_init(|| {
            let Some(host) = crate::host::host() else { return false };
            let mut opt = D3D12_FEATURE_DATA_D3D12_OPTIONS6::default();
            // SAFETY: matching feature structure and byte count.
            let ok = unsafe { host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS6,
                (&mut opt as *mut D3D12_FEATURE_DATA_D3D12_OPTIONS6).cast(),
                std::mem::size_of_val(&opt) as u32) }.is_ok()
                && opt.VariableShadingRateTier != D3D12_VARIABLE_SHADING_RATE_TIER_NOT_SUPPORTED;
            tracing::info!(ok, "composite 2x1 capability");
            ok
        }) && crate::pipeline::host_pipeline(self.pipeline as This).is_some_and(|p|
            p.stages.iter().any(|s| s.shader.hash.eq_ignore_ascii_case("7c649c422f6208e4"))) {
            use windows::core::Interface;
            list.list().cast::<ID3D12GraphicsCommandList5>().ok()
        } else { None }
    }

    /// A title draw on `list`, recorded on the host if `ran`: the title's
    /// occlusion queries open there note it (`crate::query::drawn`), with
    /// the host pipeline's depth, stencil and blend state and the targets
    /// it drew into (diagnostics).
    pub(crate) fn queried(&self, list: &HostList, ran: bool) {
        if !list.queries().open() {
            return;
        }
        crate::query::drawn(list, ran, || match crate::pipeline::host_pipeline(self.pipeline as This) {
            Some(p) if ran => format!(
                "{}; {} colour targets, depth target {}",
                if p.state.is_empty() { "no state" } else { &p.state },
                self.targets.len(),
                self.depth != 0
            ),
            _ => "not drawn".to_owned(),
        });
    }

    /// Whether the bound pipeline completes rectangles itself, in the
    /// geometry stage rectangle pipelines get (`HostPipeline::rects`).
    pub(super) fn completes_rects(&self) -> bool {
        crate::pipeline::host_pipeline(self.pipeline as This).is_some_and(|p| p.rects)
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    pub(super) fn rectangles(&self, list: &HostList, count: u32, first: u32) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let rects = u64::from(count / 3);
        if rects * 6 > u64::from(u32::MAX) { return false; }
        for &(slot, ref inputs) in p.rectangle_slots() {
            let elements = inputs.clone();
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let Some((from, output_size)) = rectangle_span(v, first, count) else {
                once!(slot, "rectangle vertex range exceeds its buffer or the destination view");
                return false;
            };
            if crate::shadow::find(from, rects * 3 * stride).is_none()
            {
                once!(slot, "rectangles: vertices outside their buffer, not drawn");
                return false;
            }
            // Vertices in memory the GPU owns: title memory there holds
            // nothing (said once, counted).
            if crate::regions::touches_owned(from as usize, (rects * 3 * stride) as usize) {
                crate::regions::refused(crate::regions::Refused::Rects, from as usize, (rects * 3 * stride) as usize);
                return false;
            }
            let Some((gpu, to)) = list.scratch(u64::from(output_size)) else {
                return false;
            };
            // A piece's address is not memory: its system copy is read
            // (`crate::pieces`).
            let address = from;
            let from = crate::pieces::readable(from, rects * 3 * stride, crate::pieces::Reader::Rects);
            // No live piece behind a piece's address: nothing to read.
            if crate::pieces::holds(from, 1) {
                once!(slot, "rectangles: vertices at a piece's address with no piece, not drawn");
                return false;
            }
            // A piece's system copy lies in the streaming allocator's arena,
            // whose blocks' pages are decommitted at their release
            // (`crate::pager`), which nothing orders with the submission
            // that reads them.
            let system_copy = from != address;
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from as *const u8, n * 3 * stride, move || {
                // The vertices are read in place, at submission: no change
                // of mapping under the read (see
                // `crate::watch::title_memory_reading`).
                let _mapped = crate::watch::title_memory_reading(from, n * 3 * stride);
                // SAFETY: the scratch memory is the list's.
                let dst = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride) };
                if system_copy {
                    // A piece's system copy may be gone by now: copied with
                    // a read that fails instead of faulting. Gone, the
                    // vertices are zeros: every vertex the same, triangles
                    // of no area, nothing drawn (but by a vertex shader
                    // that places vertices by `SV_VertexID`).
                    let mut src = vec![0u8; n * 3 * stride];
                    if crate::safecopy::copy_known(from as *const u8, src.as_mut_ptr(), src.len()) {
                        crate::primitive::expand_rects(&src, dst, stride, &elements);
                    } else {
                        dst.fill(0);
                        crate::pieces::rects_gone();
                    }
                    return;
                }
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded).
                let src = unsafe { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) };
                crate::primitive::expand_rects(src, dst, stride, &elements);
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: output_size,
                StrideInBytes: v.stride,
            };
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.list().IASetVertexBuffers(slot, Some(&[view])) };
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // Indexed rectangles are drawn by the rectangle geometry stage
        // alone (nothing expands them on the CPU).
        let lost = self.topology == RECTANGLES && !self.completes_rects();
        if lost {
            once!("rectangles: indexed ones not drawn");
        }
        let ran = !lost && self.prepare(list, true);
        if ran {
            self.issue(list, Draw { count: indices, instances, from: first, first_instance, base: Some(base) });
        }
        self.finish_draw(list, ran);
    }
}

/// A zero base still denotes an indexed operation. Preserve signed bases.
struct Draw {
    count: u32,
    instances: u32,
    from: u32,
    first_instance: u32,
    base: Option<i32>,
}

/// The direct and indexed entry points use the same command sequence in
/// the recorder and on the device. No heap storage crosses this boundary.
#[derive(Debug, PartialEq)]
enum Call {
    Rate(bool),
    Direct(u32, u32, u32, u32),
    Indexed(u32, u32, u32, i32, u32),
}

impl Draw {
    #[inline]
    fn record(&self, coarse: bool, mut send: impl FnMut(Call)) {
        if let Some(base) = self.base {
            send(Call::Indexed(self.count, self.instances, self.from, base, self.first_instance));
            return;
        }
        if coarse { send(Call::Rate(true)); }
        send(Call::Direct(self.count, self.instances, self.from, self.first_instance));
        if coarse { send(Call::Rate(false)); }
    }
}

#[test]
fn recorded_draw_calls_preserve_arguments_and_restore_the_rate() {
    use Call::*;
    let mut calls = Vec::new();
    for (base, rate) in [(None, false), (None, true), (Some(-13), true), (Some(0), false)] {
        Draw { count: 3, instances: 1, from: 27, base, first_instance: 9 }
            .record(rate, |c| calls.push(c));
    }
    assert_eq!(calls, [
        Direct(3, 1, 27, 9), Rate(true), Direct(3, 1, 27, 9), Rate(false),
        Indexed(3, 1, 27, -13, 9), Indexed(3, 1, 27, 0, 9)
    ]);
}

/// Validate the full source range and the expanded host view before
/// recording a deferred read. The view stores its byte length in 32 bits.
fn rectangle_span(v: VertexView, first: u32, count: u32) -> Option<(u64, u32)> {
    if v.address == 0 || v.stride == 0 { return None; }
    let start = first.checked_mul(v.stride)?;
    let length = count.checked_mul(v.stride)?;
    if start.checked_add(length)? > v.size { return None; }
    let from = v.address.checked_add(u64::from(start))?;
    from.checked_add(u64::from(length))?;
    let expanded = (count / 3).checked_mul(6)?.checked_mul(v.stride)?;
    Some((from, expanded))
}

#[test]
fn rectangle_span_checks_source_pointer_and_expansion() {
    let v = VertexView { address: 0x8000, size: 64, stride: 16 };
    assert_eq!(rectangle_span(v, 1, 3), Some((0x8010, 96)));
    assert_eq!(rectangle_span(v, 2, 3), None);
    assert_eq!(rectangle_span(v, u32::MAX, 3), None);
    assert_eq!(rectangle_span(VertexView { address: u64::MAX - 8, ..v }, 0, 3), None);
    assert_eq!(rectangle_span(VertexView { size: u32::MAX, stride: 1, ..v }, 0, u32::MAX), None);
}
