use super::*;

/// The host's topology for the title's.
pub(super) fn host_topology(topology: u32) -> u32 {
    match topology {
        RECTANGLES => 4,
        TRIANGLE_FAN | LINE_LOOP | QUADS | QUAD_STRIP => {
            once!(topology, "topology: a console topology is drawn as a triangle list");
            4
        }
        t => t,
    }
}

impl State {
    /// The title's topology; console-only ones become host lists (see
    /// [`crate::primitive`]).
    pub(crate) fn set_topology(&mut self, list: &HostList, topology: u32) {
        self.topology = topology;
        self.topology_set = true;
        // (geneva: a compute list takes no graphics state, `HostList::is_compute`.)
        if list.is_compute() {
            return;
        }
        let host = host_topology(topology);
        // SAFETY: an open list.
        unsafe {
            list.raw()
                .IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(host as i32))
        };
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: This) {
        self.pipeline = pipeline as usize;
        // A pipeline set puts its own sample mask back on the four pixels of
        // the quad.
        #[cfg(feature = "diagnostics")]
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::ResetUnused, 1);
        }
        self.quad_mask = None;
        self.quad_classed = None;
    }

    /// The title's quad sample mask (slot 142, vt+0x470): sixteen bits of
    /// sample enables for each pixel of a 2 x 2 quad, from the low bits up the
    /// pixels at (x even, y even), (x odd, y even), (x even, y odd) and (x odd,
    /// y odd) of the window. In place of the pipeline's sample mask until the
    /// next pipeline set. (The order of the four is inferred from the
    /// hardware's layout of these masks, not read in code.)
    pub(crate) fn set_quad_mask(&mut self, mask: u64) {
        self.quad_mask = Some(mask);
        self.quad_classed = None;
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Set, 1);
            if mask != u64::MAX {
                quad_count(QuadN::SetOther, 1);
                self.quad_unused = true;
            }
            quad_value_seen(mask);
        }
    }

    /// What the quad sample mask does to a draw with `p`.
    pub(super) fn quad_class(&mut self, p: &HostPipeline) -> Quad {
        let Some(mask) = self.quad_mask else {
            return Quad::Whole;
        };
        // The mask and the pipeline's samples and sample mask say it all: kept
        // until the title sets either.
        let key = std::ptr::from_ref(p) as usize;
        if let Some((k, class)) = self.quad_classed
            && k == key
        {
            return class;
        }
        let class = Self::quad_class_of(mask, p);
        self.quad_classed = Some((key, class));
        class
    }

    pub(super) fn quad_class_of(mask: u64, p: &HostPipeline) -> Quad {
        // Only the target's samples count: bit 0 alone for one sample.
        let all = if p.samples >= 16 { 0xffff } else { (1u32 << p.samples) - 1 };
        let fields = [0, 1, 2, 3].map(|i| (mask >> (16 * i)) as u32 & all);
        if fields.iter().all(|&f| f == p.sample_mask & all) {
            return Quad::Whole;
        }
        let pixels = fields.iter().enumerate().fold(0, |b, (i, &f)| b | u32::from(f != 0) << i);
        Quad::Pixels(pixels, fields.iter().any(|&f| f != 0 && f != all))
    }

    /// Whether the bound targets are the scene's pictures, which every frame draws anew: those the title draws its
    /// geometry to, three or more at once and sixteen to nine, and any of their size. What a draw writes into another
    /// picture may be kept (a virtual texture's page, a baked skin, a far tree's likeness).
    ///
    /// And the sun's shadow maps (phases 22 to 26), drawn anew each frame. A shadow that comes a moment late is not seen;
    /// the title stood still for 2 s twice while such a draw's program was compiled (burning leaves, 25 Dec 2026). Not a
    /// lamp's (21): what does not move is kept in one for as long as the lamp is near, and what was left out with it.
    fn on_the_scene(&self) -> bool {
        static SCENE: AtomicU64 = AtomicU64::new(0);
        if self.depth != 0
            && self.targets.iter().all(|&t| t == 0)
            && crate::cardzones::recorded_phase().is_some_and(|phase| (22..=26).contains(&phase))
        {
            return true;
        }
        let Some(target) = self.targets.iter().copied().chain([self.depth]).find(|&t| t != 0) else { return false };
        let Some(texture) = crate::resource::host_made(target as This) else { return false };
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let size = desc.Width << 32 | u64::from(desc.Height);
        let across = (desc.Width * 9).abs_diff(u64::from(desc.Height) * 16) * 40 < desc.Width * 9;
        if self.targets.iter().filter(|&&t| t != 0).count() >= 3 && across && desc.Width >= 640 {
            SCENE.store(size, Ordering::Relaxed);
            return true;
        }
        size == SCENE.load(Ordering::Relaxed)
    }

    /// A draw with the bound pipeline whose quad sample mask enables no pixel
    /// and whose first stage stores nothing: it is not recorded (no pixel of
    /// it exists, and its vertices leave nothing behind).
    pub(super) fn masked_out(&mut self) -> bool {
        if crate::pipeline::left_for_now(self.pipeline as This, || self.on_the_scene()) {
            return true;
        }
        if self.quad_mask.is_none() {
            return false;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let out = matches!(self.quad_class(p), Quad::Pixels(0, _))
            && !p.stages.first().is_some_and(|s| s.translated().stores || s.translated().stores_images);
        #[cfg(feature = "diagnostics")]
        if out {
            quad_count(QuadN::Skipped, 1);
            self.quad_used();
        }
        out
    }

    /// The host pipeline a draw with `p`, the bound pipeline's, runs with:
    /// its quad mask variant (`crate::pipeline::quad_pipeline`) when the quad
    /// sample mask leaves out pixels of the quad, with their bits for its
    /// pixel stage; `p` itself otherwise, and while the variant is being made
    /// or when it cannot be (drawn whole, as without the mask).
    pub(super) fn quad_pipeline<'p>(&mut self, p: &'p HostPipeline) -> &'p HostPipeline {
        #[cfg(feature = "diagnostics")]
        if self.quad_mask.is_some() {
            self.quad_used();
        }
        let Quad::Pixels(pixels, _partial) = self.quad_class(p) else {
            return p;
        };
        fade::count(pixels);
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Pixels0 as usize + pixels.count_ones() as usize, 1);
            if _partial {
                quad_count(QuadN::Partial, 1);
            }
        }
        // geneva (20 Dec 2026): `fade` (the dots as set, none, or moved on each frame).
        let Some(pixels) = fade::drawn(fade::mode(), pixels, crate::frame::current()) else {
            return p;
        };
        match crate::pipeline::quad_pipeline(self.pipeline as This) {
            // (the same geometry stage, or none, as the draw was checked for)
            Some(v) if v.rects == p.rects && v.mesh == p.mesh => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Variant, 1);
                self.quad_bits = pixels;
                v
            }
            _ => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Whole, 1);
                p
            }
        }
    }

    /// Diagnostics: a draw used the quad sample mask set last.
    #[cfg(feature = "diagnostics")]
    pub(super) fn quad_used(&mut self) {
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::UsedSets, 1);
        }
    }
}
