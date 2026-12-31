// How the list's mesh draws follow each other, and the list itself for everything else (part of `host`).

/// Mesh draws recorded since the last report, into depth alone (0) and with colour targets (1): all of them; those with the
/// pipeline of the mesh draw right before; with another one right after a mesh draw; the first after something else; and how
/// many different pipelines each unbroken row of them had. (The card empties its mesh stage whenever the mesh program
/// changes, `crate::mesh_rest`: the third is what a frame pays for, the fifth what it would pay with each row sorted.)
static MESH_ROWS: [[std::sync::atomic::AtomicU64; 5]; 2] = [const { [const { std::sync::atomic::AtomicU64::new(0) }; 5] }; 2];

/// Rest pipelines bound between two mesh programs since the last report ([`HostList::for_mesh`]).
static MESH_BETWEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Where in the layer what ended a row of mesh draws was recorded, and how often, since the last report.
static ROW_ENDS: Mutex<std::collections::BTreeMap<(&'static str, u32), u64>> = Mutex::new(std::collections::BTreeMap::new());

impl HostList {
    /// The host list, for a command of any kind: a mesh pipeline left bound for a next mesh draw
    /// ([`HostList::mesh_drawn`]) is put away first, so nothing else is ever recorded behind one.
    #[track_caller]
    #[inline]
    pub(crate) fn list(&self) -> &ID3D12GraphicsCommandList {
        self.not_a_mesh_draw();
        &self.raw
    }

    /// As [`HostList::list`], for its `Barrier`.
    #[track_caller]
    #[inline]
    pub(crate) fn list7(&self) -> &ID3D12GraphicsCommandList7 {
        self.not_a_mesh_draw();
        &self.raw7
    }

    /// The host list as it is: for the state the next mesh draw is recorded with (root arguments, viewports, topology,
    /// buffers), for that draw, and for what records nothing. Everything else asks [`HostList::list`].
    #[inline]
    pub(crate) fn raw(&self) -> &ID3D12GraphicsCommandList {
        &self.raw
    }

    /// The host list, for what a mesh draw of `pso` sets: another mesh pipeline left bound is put away first.
    ///
    /// geneva (24 Dec 2026): `late` went from one mesh pipeline straight to the next for a day. MaxiMaster3557's
    /// cnf-larp-arc-b580, through larp-battlemage's `mesh_rest`, names that change among the things an Arc loses its
    /// device over behind a mesh draw, with copies, clears, dispatches, barriers and the list's close; here the losses
    /// without an address came twice in 13 minutes with it, once in about 70 before. On the card it costs nothing: the
    /// mesh stage is emptied for the other program either way (`crate::mesh_rest`, the second column).
    #[inline]
    pub(crate) fn for_mesh(&self, pso: &ID3D12PipelineState) -> &ID3D12GraphicsCommandList {
        let last = self.mesh_last.load(Ordering::Relaxed);
        if last != 0 && last != pso.as_raw() as usize && self.mesh_bound.swap(false, Ordering::Relaxed) {
            crate::mesh_rest::after(&self.raw);
            MESH_BETWEEN.fetch_add(1, Ordering::Relaxed);
        }
        &self.raw
    }

    #[track_caller]
    #[inline]
    fn not_a_mesh_draw(&self) {
        if self.mesh_last.load(Ordering::Relaxed) != 0 {
            self.row_ends(std::panic::Location::caller());
        }
    }

    #[cold]
    fn row_ends(&self, by: &'static std::panic::Location<'static>) {
        self.mesh_last.store(0, Ordering::Relaxed);
        if self.mesh_bound.swap(false, Ordering::Relaxed) {
            crate::mesh_rest::after(&self.raw);
        }
        *ROW_ENDS.lock().unwrap_or_else(|e| e.into_inner()).entry((by.file(), by.line())).or_default() += 1;
    }

    /// Binds the mesh pipeline `pso` for the mesh draw recorded next, unless the mesh draw right before left it bound;
    /// `light`: its draws write nothing but their targets (`crate::onelist::light`).
    pub(crate) fn bind_mesh(&self, (pso, light): (&ID3D12PipelineState, bool), depth_alone: bool) {
        let key = pso.as_raw() as usize;
        let last = self.mesh_last.swap(key, Ordering::Relaxed);
        let rows = &MESH_ROWS[usize::from(!depth_alone)];
        rows[0].fetch_add(1, Ordering::Relaxed);
        rows[if last == key { 1 } else if last != 0 { 2 } else { 3 }].fetch_add(1, Ordering::Relaxed);
        if last != key {
            let mut row = self.mesh_row.lock().unwrap_or_else(|e| e.into_inner());
            if last == 0 {
                row.clear();
            }
            if !row.contains(&key) {
                row.push(key);
                rows[4].fetch_add(1, Ordering::Relaxed);
            }
        }
        if last != key || !self.mesh_bound.load(Ordering::Relaxed) {
            // SAFETY: an open list and a live pipeline (the list keeps it).
            unsafe { self.raw.SetPipelineState(pso) };
            if light {
                crate::onelist::light(&self.raw);
            }
        }
    }

    /// The mesh draw [`HostList::bind_mesh`] was for is recorded: the rest pipeline goes in at once, or (`late`) only
    /// once something other than a mesh draw is recorded.
    pub(crate) fn mesh_drawn(&self) {
        if self.mesh_late.load(Ordering::Relaxed) {
            self.mesh_bound.store(true, Ordering::Relaxed);
        } else {
            crate::mesh_rest::after(&self.raw);
        }
    }

    /// For a list opened now.
    fn mesh_opened(&self) {
        self.mesh_last.store(0, Ordering::Relaxed);
        self.mesh_bound.store(false, Ordering::Relaxed);
        self.mesh_late.store(crate::mesh_rest::late(), Ordering::Relaxed);
    }
}

/// Frames since [`mesh_rows`] last took the counts: it is asked at every fifth report or so, not at each.
static MESH_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The counts of [`MESH_ROWS`] a frame, taken; `None` with no mesh draw since the last report.
fn mesh_rows() -> Option<String> {
    let frames = MESH_FRAMES.swap(0, Ordering::Relaxed) as f64;
    let taken: Vec<Vec<f64>> =
        MESH_ROWS.iter().map(|r| r.iter().map(|n| n.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0)).collect()).collect();
    let mut ends: Vec<_> = std::mem::take(&mut *ROW_ENDS.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect();
    if taken.iter().all(|r| r[0] == 0.0) {
        return None;
    }
    ends.sort_by_key(|e| std::cmp::Reverse(e.1));
    let said = |r: &[f64]| {
        format!("{:.0} ({:.0} same program as the one before, {:.0} another, {:.0} after something else; {:.0} if each row were sorted)", r[0], r[1], r[2], r[3], r[4])
    };
    let ends: Vec<String> = ends
        .iter()
        .take(6)
        .map(|((file, line), n)| format!("{}:{line} {:.0}", file.rsplit(['/', '\\']).next().unwrap_or(file), *n as f64 / frames.max(1.0)))
        .collect();
    Some(format!(
        "mesh draws a frame: into depth alone {}, with colour {}; the rest pipeline between two programs {:.0}; rows ended by {}",
        said(&taken[0]),
        said(&taken[1]),
        MESH_BETWEEN.swap(0, Ordering::Relaxed) as f64 / frames.max(1.0),
        ends.join(", ")
    ))
}
