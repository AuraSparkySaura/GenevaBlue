/// A depth texture whose twin a program of the list was given, and which is given back what that left there
/// ([`crate::slices`]).
pub(crate) struct TwinDue {
    depth: std::sync::Arc<crate::resource::HostTexture>,
    twin: std::sync::Arc<crate::resource::Twin>,
}

/// geneva (28 Dec 2026, [`crate::slices::spared`]): a depth texture a program of the list makes anew, which may be taken out
/// of the recording as it is sent; where its dispatch ends there, and the copy out of its twin begins and ends.
struct SpareDepth {
    depth: std::sync::Arc<crate::resource::HostTexture>,
    program: usize,
    copy: Option<(usize, usize)>,
}

/// Of the lists `runs` of a submission, in their order, the making of a depth texture that nothing behind it names is taken
/// out before they are sent ([`crate::slices::spared`]). (Under the submission lock; the lists are closed.)
fn leave_out_spares(runs: &[&HostList]) {
    use crate::slices::SPARED_LAST;
    const UNORDERED_ACCESS: u32 = 0x8;
    // The list's last use of a texture it names; 0: only waits name it.
    let last_use = |list: &HostList, key: usize| list.named.lock().unwrap_or_else(|e| e.into_inner()).get(&key).map(|n| n.last);
    for (i, list) in runs.iter().enumerate() {
        if !list.any_spare.swap(false, Ordering::Relaxed) {
            // (A wait alone does not need it: the title's next frame begins with one that gives up what it holds.)
            let gone = SPARED_LAST.load(Ordering::Relaxed);
            if gone != 0 && last_use(list, gone).is_some_and(|used| used != 0) {
                SPARED_LAST.store(0, Ordering::Relaxed);
                crate::slices::spared_wrongly();
            }
            continue;
        }
        let spares = std::mem::take(&mut *list.spares.lock().unwrap_or_else(|e| e.into_inner()));
        for spare in spares {
            let key = std::sync::Arc::as_ptr(&spare.depth) as usize;
            // (Used by its own list after its program, or named in any way by one behind it.)
            let needed = !crate::slices::spared()
                || last_use(list, key) != Some(UNORDERED_ACCESS)
                || runs[i + 1..].iter().any(|behind| last_use(behind, key).is_some());
            let gone = !needed && crate::onelist::leave_out(list.raw(), spare.program, spare.copy);
            SPARED_LAST.store(if gone { key } else { 0 }, Ordering::Relaxed);
            if gone {
                crate::slices::spared_one();
            }
        }
    }
}

/// The title's copy of whole slices, as copies of them (from, to).
pub(crate) struct SliceCopy {
    pub(crate) source: std::sync::Arc<crate::resource::HostTexture>,
    pub(crate) depth: std::sync::Arc<crate::resource::HostTexture>,
    pub(crate) pairs: Vec<(u32, u32)>,
}

/// Every subresource of a texture, in what a list copied into ([`HostList::copy_slices`]).
const ALL_OF_IT: u32 = u32::MAX;

impl HostList {
    /// Whether a depth texture is owed what a program left in its twin.
    #[inline(always)]
    pub(crate) fn twins_due(&self) -> bool {
        self.any_due.load(Ordering::Relaxed)
    }

    /// A command being recorded names the twin of `depth` by unordered access: held until the list is reset, whatever
    /// the title releases. The twin of a texture of several slices ([`crate::slices::alone`]) holds nothing between
    /// two commands: it is given what the texture holds ahead of this one, and the texture what it leaves there behind
    /// it ([`HostList::settle_twins`]).
    pub(crate) fn names_twin(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &std::sync::Arc<crate::resource::Twin>,
    ) {
        self.holds_twin(twin);
        self.must_stay(depth);
        if !crate::slices::alone(depth, twin) || crate::slices::copying() {
            return;
        }
        let mut due = self.twins_owed.lock().unwrap_or_else(|e| e.into_inner());
        // (Named twice by one program.)
        if due.iter().any(|d| std::sync::Arc::ptr_eq(&d.twin, twin)) {
            return;
        }
        crate::barriers::copies_wait(self);
        self.twin_in(depth, twin, crate::barriers::WHOLE);
        due.push(TwinDue { depth: depth.clone(), twin: twin.clone() });
        self.any_due.store(true, Ordering::Relaxed);
        crate::slices::add(crate::slices::GIVEN, 1);
    }

    /// The depth textures are given what the command before this one left in their twins: ahead of whatever the list
    /// records next that may name either (the next command that binds anything, a wait of the title's, its end).
    pub(crate) fn settle_twins(&self) {
        self.any_due.store(false, Ordering::Relaxed);
        let due = std::mem::take(&mut *self.twins_owed.lock().unwrap_or_else(|e| e.into_inner()));
        for TwinDue { depth, twin } in due {
            self.twin_out(&depth, &twin, crate::barriers::WHOLE);
            self.copied().push((std::sync::Arc::as_ptr(&depth) as usize, ALL_OF_IT));
        }
    }

    /// What the list copied into depth textures, by texture and subresource, since the last wait of ours for it.
    fn copied(&self) -> std::sync::MutexGuard<'_, Vec<(usize, u32)>> {
        self.slices_copied.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// geneva (28 Dec 2026): whether the twin of a stencil plane is still to be given what the plane holds.
    #[inline(always)]
    pub(crate) fn stencils_due(&self) -> bool {
        self.any_stencil.load(Ordering::Relaxed)
    }

    /// A wait of the title's takes `depth` into the unordered layout: whether the twin of its stencil plane is given what the plane
    /// holds only ahead of the first program of the list that may name it ([`crate::slices::leaves_stencil`]), or at the list's
    /// end, so that nothing hangs on the lists behind it. The wait lets copies read the texture from here on, and nothing of the
    /// title's writes it but through the twins.
    fn stencil_later(
        &self,
        depth: &std::sync::Arc<crate::resource::HostTexture>,
        twin: &std::sync::Arc<crate::resource::Twin>,
        sub: [u32; 6],
    ) -> bool {
        if twin.through.is_none() || sub != crate::barriers::WHOLE || !crate::slices::stencils_late() {
            return false;
        }
        self.holds_twin(twin);
        let mut owed = self.stencils_owed.lock().unwrap_or_else(|e| e.into_inner());
        if !owed.iter().any(|d| std::sync::Arc::ptr_eq(&d.twin, twin)) {
            owed.push(TwinDue { depth: depth.clone(), twin: twin.clone() });
        }
        self.any_stencil.store(true, Ordering::Relaxed);
        true
    }

    /// They are given it now.
    pub(crate) fn stencils_in(&self) {
        self.any_stencil.store(false, Ordering::Relaxed);
        let owed = std::mem::take(&mut *self.stencils_owed.lock().unwrap_or_else(|e| e.into_inner()));
        for TwinDue { depth, twin } in owed {
            self.twin_copy(&depth, &twin, crate::barriers::WHOLE, true);
        }
    }

    /// A wait takes the texture out of that layout again: whether no program since it went in may have named the twin of its stencil
    /// plane. Then that plane holds everything, and nothing goes back into it.
    fn stencil_untouched(&self, twin: &std::sync::Arc<crate::resource::Twin>, sub: [u32; 6]) -> bool {
        if !self.stencils_due() || sub != crate::barriers::WHOLE {
            return false;
        }
        let mut owed = self.stencils_owed.lock().unwrap_or_else(|e| e.into_inner());
        let Some(at) = owed.iter().position(|d| std::sync::Arc::ptr_eq(&d.twin, twin)) else { return false };
        owed.remove(at);
        self.any_stencil.store(!owed.is_empty(), Ordering::Relaxed);
        crate::slices::add(crate::slices::STENCILS, 1);
        true
    }

    /// geneva (28 Dec 2026, [`crate::slices::spared`]): the dispatch just recorded makes `depth` anew and does nothing else.
    pub(crate) fn may_go(&self, depth: std::sync::Arc<crate::resource::HostTexture>) {
        // (None where the list is one of Direct3D's: what is in that stays.)
        let Some(program) = crate::onelist::place(self.raw()) else { return };
        self.spares.lock().unwrap_or_else(|e| e.into_inner()).push(SpareDepth { depth, program, copy: None });
        self.any_spare.store(true, Ordering::Relaxed);
    }

    /// A command about to be recorded names the twin of `depth`: what the list made there before stays.
    fn must_stay(&self, depth: &std::sync::Arc<crate::resource::HostTexture>) {
        if self.any_spare.load(Ordering::Relaxed) {
            let mut spares = self.spares.lock().unwrap_or_else(|e| e.into_inner());
            spares.retain(|s| !std::sync::Arc::ptr_eq(&s.depth, depth));
            self.any_spare.store(!spares.is_empty(), Ordering::Relaxed);
        }
    }

    /// Ahead of the copy of `depth` out of its twin: where it begins, if it may go with the program that wrote that.
    fn spare_place(&self, depth: &std::sync::Arc<crate::resource::HostTexture>) -> Option<usize> {
        if !self.any_spare.load(Ordering::Relaxed) {
            return None;
        }
        let spares = self.spares.lock().unwrap_or_else(|e| e.into_inner());
        spares.iter().any(|s| std::sync::Arc::ptr_eq(&s.depth, depth)).then(|| crate::onelist::place(self.raw())).flatten()
    }

    /// Behind that copy, which began at `from`.
    fn spare_copied(&self, depth: &std::sync::Arc<crate::resource::HostTexture>, from: Option<usize>) {
        let (Some(from), Some(to)) = (from, crate::onelist::place(self.raw())) else { return };
        let mut spares = self.spares.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(spare) = spares.iter_mut().find(|s| std::sync::Arc::ptr_eq(&s.depth, depth)) {
            spare.copy = Some((from, to));
        }
    }

    /// Nothing of the list's last recording is owed or waited for.
    fn forget_slices(&self) {
        self.any_due.store(false, Ordering::Relaxed);
        self.any_stencil.store(false, Ordering::Relaxed);
        self.stencils_owed.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.twins_owed.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.any_spare.store(false, Ordering::Relaxed);
        self.spares.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.copied().clear();
    }

    /// The title's copy, recorded: the depth texture in the common layout, as where its twin is copied into it, the
    /// source in one that is read (the title's program reads it there; `crate::barriers` lets copies read where
    /// shaders do).
    pub(crate) fn copy_slices(&self, copy: &SliceCopy) {
        let [source, depth] = [&copy.source, &copy.depth].map(|t| std::sync::Arc::as_ptr(t) as usize);
        let again = {
            // (A wait of the title's between two of its programs is none between two copies.)
            let mut copied = self.copied();
            let there = |texture: usize, sub: u32| copied.iter().any(|&(t, s)| t == texture && (s == sub || s == ALL_OF_IT));
            let again = copy.pairs.iter().any(|&(from, to)| there(source, from) || there(depth, to));
            if again {
                copied.clear();
            }
            copied.extend(copy.pairs.iter().map(|p| (depth, p.1)));
            again
        };
        if again {
            crate::barriers::copies_wait(self);
        }
        {
            let mut named = self.named.lock().unwrap_or_else(|e| e.into_inner());
            named.entry(source).or_insert_with(|| Named::of(&copy.source));
            named.entry(depth).or_insert_with(|| Named::of(&copy.depth)).write = true;
        }
        record_slices(self.list7(), &copy.source.texture, (&copy.depth.texture, copy.depth.short_depth()), &copy.pairs);
        crate::slices::add(crate::slices::COPIES, 1);
        crate::slices::add(crate::slices::SLICES, copy.pairs.len());
    }
}

/// The copies of whole subresources (from, to) of `source` into `target`; `short`: a depth texture of 16 bits in the
/// title's unordered layout (`crate::barriers::short_side`).
pub(crate) fn record_slices(
    list: &ID3D12GraphicsCommandList7,
    source: &ID3D12Resource,
    (target, short): (&ID3D12Resource, bool),
    pairs: &[(u32, u32)],
) {
    let into: Vec<u32> = if short { pairs.iter().map(|p| p.1).collect() } else { Vec::new() };
    if short {
        crate::barriers::copied_into(list, target, &into, true);
    }
    let place = |texture: &ID3D12Resource, index: u32| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: index },
    };
    for &(from, to) in pairs {
        // SAFETY: an open list and two live textures with those subresources, of one size and family.
        unsafe { list.CopyTextureRegion(&place(target, to), 0, 0, 0, &place(source, from), None) };
    }
    if short {
        crate::barriers::copied_into(list, target, &into, false);
    }
}
