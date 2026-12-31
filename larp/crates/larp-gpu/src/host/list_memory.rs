impl HostList {
    /// A mapped upload buffer of `size` bytes, alive until the list is
    /// reset.
    ///
    /// shortcut: one buffer per copy; pool them once uploads are frequent.
    pub(crate) fn upload(&self, host: &Host, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        let (buffer, data) = host.upload_buffer(Pool::Upload, size)?;
        name(&buffer, || format!("list upload {size:#x}"));
        self.deferred().hold_upload(buffer.clone(), size);
        Some((buffer, data))
    }

    /// `len` bytes of upload memory (256-byte aligned) until the list is
    /// reset: the host GPU address and the CPU pointer.
    pub(crate) fn scratch(&self, len: u64) -> Option<(u64, *mut u8)> {
        self.scratch_at(len, false).map(|(_, gpu, data)| (gpu, data))
    }

    /// As [`Self::scratch`], for a view of the bytes: the buffer they are
    /// in and their offset there, the host GPU address and the CPU pointer.
    ///
    /// The buffer is lent, not counted (no AddRef, and no Release when the
    /// caller is done: a count every recording thread's binds changed
    /// under vkd3d-proton). The list holds it until it is reset or released
    /// (`HostList::clear`: its chunks given back, its uploads let go), and
    /// that is done only with the list closed after its submissions ran,
    /// never while a recording call holds the list: within the caller's
    /// recording call the buffer lives. A caller that keeps it past that
    /// takes a count of its own (`InterfaceRef::to_owned`).
    #[allow(clippy::type_complexity)]
    pub(crate) fn scratch_view(&self, len: u64) -> Option<(windows::core::InterfaceRef<'_, ID3D12Resource>, u64, u64, *mut u8)> {
        let (place, gpu, data) = self.scratch_at(len, true)?;
        let (buffer, offset) = place?;
        Some((buffer, offset, gpu, data))
    }

    /// [`Self::scratch`]; with `place`, also the buffer, lent as
    /// [`Self::scratch_view`] says, and the offset in it.
    #[allow(clippy::type_complexity)]
    fn scratch_at(&self, len: u64, place: bool) -> Option<(Option<(windows::core::InterfaceRef<'_, ID3D12Resource>, u64)>, u64, *mut u8)> {
        // SAFETY: a buffer the list holds until its reset or release, which
        // a recording call that borrows the list does not see happen
        // ([`Self::scratch_view`]).
        let lent = |buffer: &ID3D12Resource| unsafe {
            windows::core::InterfaceRef::from_raw(std::ptr::NonNull::new_unchecked(buffer.as_raw()))
        };
        let host = host()?;
        let mut s = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        let len = len.max(1).next_multiple_of(256);
        if len > SCRATCH_CHUNK {
            let (buffer, data) = scratch_buffer(host, len)?;
            name(&buffer, || format!("list scratch {len:#x}"));
            // SAFETY: a live buffer.
            let gpu = unsafe { buffer.GetGPUVirtualAddress() };
            let place = place.then(|| (lent(&buffer), 0));
            self.deferred().hold_upload(buffer, len);
            return Some((place, gpu, data));
        }
        // The chunk in use while `len` fits in what is left of it, else the
        // next one (a list's first chunk may be a small one).
        while s.current < s.chunks.len() && s.used + len > s.chunks[s.current].1 {
            (s.current, s.used) = (s.current + 1, 0);
        }
        if s.current == s.chunks.len() {
            let held = s.chunks.first().map_or(0, |c| c.1);
            let size = next_chunk(len, s.chunks.len(), held, first_size());
            let chunk = take_chunk(host, size)?;
            s.chunks.push((chunk, size));
            s.used = 0;
        }
        let (data, gpu) = (s.chunks[s.current].0.data, s.chunks[s.current].0.gpu);
        let at = s.used;
        s.used += len;
        let place = place.then(|| (lent(&s.chunks[s.current].0.buffer), at));
        Some((place, gpu + at, (data + at as usize) as *mut u8))
    }

    /// The bytes of scratch chunks the list holds now (after a reset:
    /// none).
    pub(crate) fn scratch_kept(&self) -> u64 {
        let scratch = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        scratch.chunks.iter().map(|c| c.1).sum()
    }

    /// The host address of the list's indirect-work budget, zeroed at each
    /// submission of the list from the first use after a reset on.
    pub(crate) fn budget(&self) -> Option<u64> {
        let (buffer, data, from) = self.budget.get_or_init(budget_words).as_ref()?;
        // geneva (28 Dec 2026): the card's copy is made for a recording that charges it, and for no other. With
        // `clamp_budget = mapped` none does, and every list had 64 KiB of the card's memory for it all the same, an
        // allocation of the graphics kernel's each (1,070 lists four minutes into a run, 1,440 after three hours).
        let mapped = {
            let deferred = self.deferred();
            if deferred.budget_zeroed { deferred.budget_mapped } else { budget_mapped() }
        };
        let card = if mapped { None } else { self.card_budget.get_or_init(|| self.make_card_budget()).as_ref() };
        let mut deferred = self.deferred();
        if !deferred.budget_zeroed {
            deferred.budget_zeroed = true;
            deferred.budget_mapped = mapped;
            let at = *data;
            // SAFETY: the list's own mapped words, written before it runs.
            // The words after the budget hold what the clamp noted about the
            // list's last run (mesh dispatches: the largest group count
            // asked for, the groups asked in all; with the card's copy, as
            // the list's end copied them here): taken, then zeroed.
            deferred.copies.push(Step::Host(Box::new(move || unsafe {
                let words = at as *mut u32;
                let (largest, all) = (words.add(1).read_volatile(), words.add(2).read_volatile());
                RUNTIME.mesh_groups[0].fetch_max(u64::from(largest), Ordering::Relaxed);
                RUNTIME.mesh_groups[1].fetch_add(u64::from(all), Ordering::Relaxed);
                // Word 0: the budget the last run spent (with the card's
                // copy, as the list's end copied it here).
                let spent = u64::from(words.read_volatile());
                RUNTIME.budget_spent[0].fetch_max(spent, Ordering::Relaxed);
                if spent >= u64::from(crate::indirect::list_budget()) {
                    RUNTIME.budget_spent[1].fetch_add(1, Ordering::Relaxed);
                }
                for (k, note) in RUNTIME.clamp_notes.iter().enumerate() {
                    note.fetch_add(u64::from(words.add(5 + k).read_volatile()), Ordering::Relaxed);
                }
                // Words 7 and 8: the check of records executed as made
                // (`crate::indirect::record_check`).
                #[cfg(feature = "diagnostics")]
                {
                    let asked = &crate::indirect::EXEMPT_ASKED;
                    asked[0].fetch_add(u64::from(words.add(7).read_volatile()), Ordering::Relaxed);
                    asked[1].fetch_max(u64::from(words.add(8).read_volatile()), Ordering::Relaxed);
                    asked[2].fetch_max(u64::from(words.add(9).read_volatile()), Ordering::Relaxed);
                }
                // (geneva, Intel port) Words 10 to 12: the one-dimensional dispatches run empty
                // (`crate::indirect::one_d_cut`).
                // Words 3 and 4 count only the requested records with the GatherCopy tag.
                crate::indirect::gather_cuts(words.add(3).read_volatile(), words.add(4).read_volatile());
                crate::indirect::one_d_cut(
                    words.add(10).read_volatile(),
                    words.add(11).read_volatile(),
                    words.add(12).read_volatile(),
                );
                // Words 13 to 15: what the clamp's bounds ran empty (`crate::indirect::bounds_cut`).
                crate::indirect::bounds_cut(
                    words.add(13).read_volatile(),
                    words.add(14).read_volatile(),
                    words.add(15).read_volatile(),
                );
                for k in 0..crate::indirect::NOTE_WORDS {
                    words.add(k).write_volatile(0);
                }
            })));
            drop(deferred);
            if let Some(card) = card {
                self.zero_card_budget(card);
            }
        }
        // SAFETY: live buffers; the list's words begin at byte `from` of the mapped one.
        Some(match card {
            Some(card) => unsafe { card.GetGPUVirtualAddress() },
            None => from + unsafe { buffer.GetGPUVirtualAddress() },
        })
    }

    /// The budget's words in the card's own memory, if the list can zero
    /// them itself (`WriteBufferImmediate`). The clamp charges them with
    /// atomics, at least two in a row for every clamp; in mapped memory on
    /// a card of its own each of them crosses the bus.
    fn make_card_budget(&self) -> Option<ID3D12Resource> {
        self.list().cast::<ID3D12GraphicsCommandList2>().ok()?;
        let buffer = host()?.uav_buffer(Pool::Bind, 256)?;
        name(&buffer, || "indirect budget".to_owned());
        Some(buffer)
    }

    /// Records, before the list's first clamp, the zeroing of the card's
    /// copy of the budget: common, written as a copy, then left for
    /// unordered access until the list closes ([`HostList::card_budget_out`]).
    fn zero_card_budget(&self, card: &ID3D12Resource) {
        let Ok(list2) = self.list().cast::<ID3D12GraphicsCommandList2>() else {
            return;
        };
        // SAFETY: a live buffer.
        let at = unsafe { card.GetGPUVirtualAddress() };
        let zeros = std::array::from_fn::<_, { crate::indirect::NOTE_WORDS }, _>(|word| D3D12_WRITEBUFFERIMMEDIATE_PARAMETER {
            Dest: at + word as u64 * 4,
            Value: 0,
        });
        // SAFETY: an open list; the buffer is the list's own and in the
        // common state at the start of every recording.
        unsafe {
            self.list().ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COMMON,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            list2.WriteBufferImmediate(zeros.len() as u32, zeros.as_ptr(), None);
            self.list().ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )]);
        }
    }

    /// Before the list closes, if this recording charged the card's copy
    /// of the budget: its notes on mesh records go to the mapped words
    /// (read at the next submission), and it goes back to common.
    fn card_budget_out(&self) {
        {
            let deferred = self.deferred();
            if !deferred.budget_zeroed || deferred.budget_mapped {
                return;
            }
        }
        let (Some(Some(card)), Some(Some((mapped, _, from)))) =
            (self.card_budget.get(), self.budget.get())
        else {
            return;
        };
        // SAFETY: an open list; both buffers are the list's own. The
        // mapped one is promoted from common to the copy destination.
        unsafe {
            self.list().ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            // The budget spent too, for the frame line (`BUDGET_SPENT`).
            self.list().CopyBufferRegion(mapped, *from, card, 0, crate::indirect::NOTE_WORDS as u64 * 4);
            self.list().ResourceBarrier(&[transition(
                card,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                D3D12_RESOURCE_STATE_COMMON,
            )]);
        }
    }

    /// A device-local unordered-access buffer of at least `size` bytes for
    /// clamped indirect arguments, reused across executions and resets of the
    /// list. Smaller buffers replaced mid-list stay alive until
    /// [`HostList::reset`].
    pub(crate) fn indirect_scratch(&self, size: u64) -> Option<ID3D12Resource> {
        let needed = size.max(64 << 10);
        let mut slot = self.indirect_args.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((buffer, cap)) = &*slot
            && *cap >= needed
        {
            return Some(buffer.clone());
        }
        let prev = slot.as_ref().map_or(0, |(_, cap)| *cap);
        let alloc = prev
            .saturating_mul(2)
            .max(needed)
            .next_multiple_of(64 << 10);
        // A piece of a heap of ours (`crate::heaps`): a clamp writes a place
        // of it before the execution it is for fetches there.
        let host = host()?;
        let buffer = crate::heaps::buffer(
            &host.device,
            crate::heaps::Kind::Card,
            Pool::Bind,
            alloc,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        )
        .or_else(|| host.uav_buffer(Pool::Bind, alloc))?;
        name(&buffer, || format!("indirect arguments {alloc:#x}"));
        let old = slot.replace((buffer.clone(), alloc));
        drop(slot);
        if let Some((old_buf, _)) = old {
            self.keep(&old_buf);
        }
        Some(buffer)
    }

    /// A place of `size` bytes in the list's indirect scratch buffer
    /// ([`HostList::indirect_scratch`]) that no earlier clamp of this
    /// recording wrote: from where the last one's ended, in a bigger buffer
    /// when the one in use is full (nothing of this recording read that
    /// one). A clamp's write is ordered after nothing, so it must not land
    /// where an earlier execution of the list fetches. The buffer and the
    /// offset.
    pub(crate) fn indirect_slot(&self, size: u64) -> Option<(ID3D12Resource, u64)> {
        let at = self.deferred().indirect_used;
        let buffer = self.indirect_scratch(at.checked_add(size)?)?;
        self.deferred().indirect_used = at + size;
        Some((buffer, at))
    }

    /// geneva (overhead, `clamp_batch`): where a block of clamped records the list may still
    /// read holds the record at `offset` of host buffer `buffer` (its raw pointer) of `kind` with
    /// the clamp's bits `how` (`crate::indirect::Block::holds`).
    pub(crate) fn clamp_block_find(&self, buffer: usize, kind: u32, how: u32, offset: u64) -> Option<(ID3D12Resource, u64)> {
        self.deferred().clamp_blocks.iter().rev().find_map(|b| b.holds(buffer, kind, how, offset))
    }

    /// A block of clamped records recorded into the list, readable until its next barrier.
    pub(crate) fn clamp_block_keep(&self, block: crate::indirect::Block) {
        self.deferred().clamp_blocks.push(block);
    }

    /// Whether the list's blocks may take `bytes` more of its indirect scratch buffer
    /// (`crate::indirect::list_block_bytes`); taken if so.
    pub(crate) fn clamp_block_room(&self, bytes: u64) -> bool {
        let mut deferred = self.deferred();
        let after = deferred.clamp_block_bytes.saturating_add(bytes);
        if after > crate::indirect::list_block_bytes() {
            return false;
        }
        deferred.clamp_block_bytes = after;
        true
    }

    /// The record at `offset` of host buffer `buffer` and `kind` is executed: the step forward
    /// from the last one executed on the same buffer and kind in this recording, if it is one.
    pub(crate) fn clamp_follow(&self, buffer: usize, kind: u32, offset: u64) -> Option<u64> {
        let mut deferred = self.deferred();
        let last = &mut deferred.clamp_last;
        if let Some(seen) = last.iter_mut().find(|l| l.0 == buffer && l.1 == kind) {
            let step = offset.checked_sub(seen.2).filter(|&s| s > 0);
            seen.2 = offset;
            return step;
        }
        if last.len() >= 16 {
            last.remove(0);
        }
        last.push((buffer, kind, offset));
        None
    }

    /// geneva (overhead, `clamp_batch`): a barrier is recorded into the list (or something
    /// that may write what a block read): no execution after it reads a block clamped before it.
    /// Nothing when the blocks are off.
    pub(crate) fn clamp_blocks_end(&self) {
        self.waited();
        self.barriered.store(true, Ordering::Relaxed);
        if !crate::indirect::batching() {
            return;
        }
        self.deferred().clamp_blocks.clear();
    }

    /// geneva (`clamp_ahead`): a command about to be recorded, or just recorded, may write
    /// memory that an indirect execution reads. `why`: for the count of what is not clamped ahead.
    pub(crate) fn stored(&self, why: crate::indirect::Stored) {
        // (Of a program that picks its views the places in its tables are known ([`HostList::stored_in`]): anything else
        // is said over it.)
        const PICKED: u8 = crate::indirect::Stored::Picked as u8;
        let why = why as u8;
        let over = |now: u8| (now == 0 || now == PICKED && why != PICKED).then_some(why);
        let _ = self.stored.fetch_update(Ordering::Relaxed, Ordering::Relaxed, over);
    }

    /// As [`HostList::stored`], for title memory `from..to` alone.
    pub(crate) fn stored_in(&self, from: u64, to: u64) {
        // (More ranges than this: everything.)
        const MOST: usize = 256;
        const PICKED: u8 = crate::indirect::Stored::Picked as u8;
        if !crate::indirect::ahead_on() {
            return;
        }
        let at = match self.stored.load(Ordering::Relaxed) {
            0 => &self.stored_at,
            PICKED => &self.stored_late,
            _ => return,
        };
        let mut at = at.lock().unwrap_or_else(|e| e.into_inner());
        if !crate::indirect::add_range(&mut at, (from, to), MOST) {
            drop(at);
            self.stored(crate::indirect::Stored::Many);
        }
    }

    /// geneva (29 Dec 2026): a view's counter in title memory `from..to` may be written too: for the order of lists alone
    /// (`Stores`).
    pub(crate) fn stored_beside(&self, from: u64, to: u64) {
        const MOST: usize = 256;
        let mut at = self.stored_late.lock().unwrap_or_else(|e| e.into_inner());
        if !crate::indirect::add_range(&mut at, (from, to), MOST) {
            drop(at);
            self.stored(crate::indirect::Stored::Many);
        }
    }

    /// Whether a command recorded since the list was cleared may have written title memory
    /// `from..to` ([`HostList::stored`], [`HostList::stored_in`]): 0, not; else the [`crate::indirect::Stored`].
    pub(crate) fn has_stored(&self, (from, to): (u64, u64)) -> u8 {
        match self.stored.load(Ordering::Relaxed) {
            0 if self.stored_at.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|&(a, b)| a < to && from < b) => {
                crate::indirect::Stored::Range as u8
            }
            why => why,
        }
    }

    /// Work of the title's step `bit` (`crate::turns::step`) is recorded into the list.
    #[inline(always)]
    pub(crate) fn is_of(&self, bit: u8) {
        // (Asked at every draw: written once.)
        if self.of_steps.load(Ordering::Relaxed) & bit != bit {
            self.of_steps.fetch_or(bit, Ordering::Relaxed);
        }
    }

    /// The steps the list holds work of; 0: none of the title's.
    fn steps(&self) -> u8 {
        self.of_steps.load(Ordering::Relaxed)
    }

    /// geneva (28 Dec 2026, `crate::turns`): why the list keeps its place whatever it uses, if it does: the title's wait
    /// for earlier work stands in it, or it was sent before.
    fn keeps_place(&self) -> Option<&'static str> {
        let repeat = self.repeat();
        if repeat.syncs {
            Some("a wait for earlier work")
        } else if repeat.again || self.released() {
            Some("a list sent before")
        } else {
            None
        }
    }

    /// The textures (their host copies) the title's barriers in the list take to a layout.
    fn turned(&self) -> Vec<usize> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.iter().map(|e| std::sync::Arc::as_ptr(&e.0) as usize).collect()
    }

    /// geneva (30 Dec 2026, `crate::turns::in_line`): whether the drawing queue can run the list, whatever it was recorded for.
    pub(crate) fn movable(&self) -> bool {
        crate::onelist::movable(&self.raw)
    }

    /// Whether the list holds work of one of the steps `bits`.
    pub(crate) fn holds_of(&self, bits: u8) -> bool {
        self.of_steps.load(Ordering::Relaxed) & bits != 0
    }

    /// geneva (28 Dec 2026, `crate::turns`): whether the list stores a value behind its work that meets `wait`.
    pub(crate) fn meets(&self, wait: &crate::list::ValueWait) -> bool {
        let (address, bytes) = wait.place();
        self.deferred().writes.iter().any(|&(at, what, n)| {
            at == address && n >= bytes && matches!(what, crate::queue::Written::Value(v) if wait.holds_for(v))
        })
    }

    /// Whether both lists store something behind their work into one place.
    pub(crate) fn writes_with(&self, other: &HostList) -> bool {
        let mine: Vec<(usize, usize)> = self.deferred().writes.iter().map(|&(at, _, n)| (at, at + n)).collect();
        other.deferred().writes.iter().any(|&(at, _, n)| mine.iter().any(|&(from, to)| at < to && from < at + n))
    }

    /// geneva (`crate::plain`): a wait of the title's, or one of ours around a copy, is recorded or would be:
    /// what comes behind it may read what the list stored before it.
    pub(crate) fn waited(&self) {
        if !crate::plain::asked() && !crate::indirect::ahead_on() {
            return;
        }
        let unknown = self.stored.load(Ordering::Relaxed) != 0;
        let stored = unknown || !self.stored_at.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
        self.waits.fetch_or(1 | u8::from(stored) << 1 | u8::from(unknown) << 2, Ordering::Relaxed);
    }

    /// Whether title memory `from..to` may be other for a command recorded now than it was at the list's start, as
    /// [`HostList::has_stored`] says it: with the records of a row clamped together (`crate::indirect::together`)
    /// what the list may have written somewhere counts only once a wait stands behind it.
    pub(crate) fn has_changed(&self, range: (u64, u64)) -> u8 {
        let why = self.has_stored(range);
        if why == 0 || why == crate::indirect::Stored::Range as u8 || !crate::indirect::together() {
            return why;
        }
        let (from, to) = range;
        if self.waits.load(Ordering::Relaxed) & 4 != 0 {
            why
        } else if self.stored_at.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|&(a, b)| a < to && from < b) {
            crate::indirect::Stored::Range as u8
        } else {
            0
        }
    }

    /// At submission: what of it matters to where its records are clamped (`crate::indirect::rows`); `led`: a list
    /// of ours runs just ahead of it.
    fn asks(&self, led: bool) -> crate::indirect::Asks {
        let reads = {
            let ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
            if ahead.1.is_empty() { Vec::new() } else { ahead.0.iter().map(|b| b.title()).collect() }
        };
        let waits = self.waits.load(Ordering::Relaxed);
        crate::indirect::Asks {
            reads,
            led,
            stores: self.stored.load(Ordering::Relaxed) != 0,
            stored: self.stored_at.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            waits: waits != 0,
            waits_behind: waits & 4 != 0,
        }
    }

    /// The clamps left to the submission: where their budget is, and their passes.
    fn records(&self) -> (u64, Vec<crate::indirect::Pass>) {
        let ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        (ahead.2, ahead.1.clone())
    }

    /// Whether what a draw recorded now reads may be other than it was at the list's start: by a store of
    /// the list's the title waited for (one it did not wait for it cannot count on either), and with
    /// `textures` by a layout one of its waits changed.
    pub(crate) fn reads_its_own(&self, textures: bool) -> bool {
        self.waits.load(Ordering::Relaxed) & (2 | u8::from(textures)) != 0
    }

    /// How often constants were copied on the card in the list ([`HostList::card_constants_at`]).
    pub(crate) fn constants_copied(&self) -> u32 {
        self.constants_copied.load(Ordering::Relaxed)
    }

    /// The triangles to be made ahead of the list.
    pub(crate) fn plain(&self) -> std::sync::MutexGuard<'_, crate::plain::Passes> {
        self.plain.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where a block of records clamped ahead of the list holds the record at `offset` of host
    /// buffer `buffer` (`crate::indirect::Block::holds`).
    pub(crate) fn ahead_find(&self, buffer: usize, kind: u32, how: u32, offset: u64) -> Option<(ID3D12Resource, u64)> {
        let ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        ahead.0.iter().rev().find_map(|b| b.holds(buffer, kind, how, offset))
    }

    /// A block of records to clamp ahead of the list, and its pass.
    pub(crate) fn ahead_keep(&self, block: crate::indirect::Block, pass: crate::indirect::Pass) {
        let mut ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        ahead.0.push(block);
        ahead.1.push(pass);
    }

    /// The list was closed: what is clamped ahead of it, and the triangles made ahead of it, go into a list
    /// of their own.
    fn ahead_close(&self) {
        let (together, joined) = (crate::indirect::together(), crate::plain::joined());
        let passes = {
            let mut ahead = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
            if together { ahead.1.clone() } else { std::mem::take(&mut ahead.1) }
        };
        // (The clamps' notes and budget: 64 bytes of the list's indirect scratch.)
        let budget = if passes.is_empty() {
            0
        } else {
            let Some((words, at)) = self.indirect_slot(64) else {
                fail(format_args!("no card memory for the records clamped ahead of a list"));
            };
            // SAFETY: a live buffer.
            let words = unsafe { words.GetGPUVirtualAddress() };
            words + at
        };
        let checks = passes.iter().filter(|pass| pass.4 != 0).count() as u64;
        // (Clamped at the submission, with those of the lists beside it: [`HostList::asks`].)
        let passes = if together {
            self.ahead.lock().unwrap_or_else(|e| e.into_inner()).2 = budget;
            if checks != 0 {
                crate::cardzones::validated(self, checks);
            }
            Vec::new()
        } else {
            passes
        };
        let triangles = self.plain();
        // (Triangles alone are made at the submission, with those of the lists beside it: [`HostList::says`]; those of
        // `crate::native` always.)
        if passes.is_empty() && (triangles.is_empty() || joined) {
            return;
        }
        let Some(list) = self.ahead_list.get_or_init(|| host().and_then(|h| h.prelude_list(self.kind))).as_ref() else {
            fail(format_args!("no host list for the records clamped ahead of one"));
        };
        let recorded = self.open_side(LEASE_AHEAD, list).and_then(|()| {
            let what = match (passes.is_empty(), triangles.is_empty()) {
                (false, true) => "layer: indirect records clamped ahead of a list",
                (true, _) => "layer: triangles made ahead of a list",
                _ => "layer: indirect records clamped and triangles made ahead of a list",
            };
            crate::cardzones::layer(list, false, what);
            crate::indirect::record_ahead(list, &passes, budget, &triangles)?;
            crate::cardzones::validated(self, checks);
            crate::cardzones::layer_close(list);
            // SAFETY: an open list of ours.
            unsafe { list.Close() }
        });
        if let Err(e) = recorded {
            fail(format_args!("the records clamped ahead of a host list did not record ({e})"));
        }
        let zone = crate::cardzones::layer_taken(list);
        let unsent = std::mem::replace(&mut *self.ahead_zone.lock().unwrap_or_else(|e| e.into_inner()), zone);
        if let Some(unsent) = unsent {
            crate::cardzones::layer_back(unsent);
        }
        self.closed_side(LEASE_AHEAD);
        self.ahead_runs.store(true, Ordering::Relaxed);
    }

    /// At submission: what of it matters to where its triangles are made (`crate::plain::rows`); `led`: a prelude
    /// runs just ahead of it.
    fn says(&self, led: bool) -> crate::plain::Says {
        let waits = self.waits.load(Ordering::Relaxed);
        let triangles = self.plain();
        let own = !triangles.is_empty() && !self.ahead_runs.load(Ordering::Relaxed);
        let has = own || !triangles.natives.is_empty();
        crate::plain::Says {
            has,
            textures: own && triangles.textures(),
            led,
            stores: self.stored.load(Ordering::Relaxed) != 0
                || !self.stored_at.lock().unwrap_or_else(|e| e.into_inner()).is_empty(),
            waits: waits != 0,
            waits_behind: waits & 2 != 0,
            models: !triangles.natives.is_empty(),
            heap: triangles.natives.heap(),
            room: triangles.natives.room_asked(),
        }
    }

    /// At submission as list `run` on host queue `queue`: the list of the records clamped ahead of this
    /// one, if it has any; again at every submission of the same recording (timed at the first).
    fn ahead(&self, run: usize, queue: usize) -> Option<ID3D12CommandList> {
        if !self.ahead_runs.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(zone) = self.ahead_zone.lock().unwrap_or_else(|e| e.into_inner()).take() {
            crate::cardzones::layer_at(zone, run, queue);
        }
        self.ahead_list.get()?.as_ref()?.cast().ok()
    }

    /// geneva (`clamp_keep`, `crate::indirect::keep_mode`): a barrier of the title's is
    /// recorded into the list: the blocks of clamped records that it may make old end: all of
    /// them (`all`), or those read from one of the title's ranges `named`.
    pub(crate) fn clamp_blocks_barrier(&self, all: bool, named: &[(u64, u64)]) {
        if all || crate::indirect::keep_mode() == 0 {
            self.clamp_blocks_end();
            return;
        }
        self.waited();
        self.barriered.store(true, Ordering::Relaxed);
        if !crate::indirect::batching() {
            return;
        }
        let mut deferred = self.deferred();
        let had = deferred.clamp_blocks.len();
        if had == 0 {
            return;
        }
        deferred.clamp_blocks.retain(|b| !named.iter().any(|&n| b.meets(n)));
        let left = deferred.clamp_blocks.len();
        drop(deferred);
        if left > 0 {
            crate::indirect::BATCH[3].fetch_add(1, Ordering::Relaxed);
        }
        if left < had {
            crate::indirect::BATCH[4].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The list uses the buffer object `object` (`crate::bufobj`) while a
    /// write lock on it is open: noted once per object, and counted.
    /// Whether this was the list's first such use of it.
    pub(crate) fn note_open_use(&self, object: &std::sync::Arc<crate::bufobj::Object>) -> bool {
        let mut d = self.deferred();
        if d.open_uses.iter().any(|o| std::sync::Arc::ptr_eq(o, object)) {
            return false;
        }
        d.open_uses.push(object.clone());
        drop(d);
        #[cfg(feature = "diagnostics")]
        crate::bufobj::used_open(object);
        true
    }

    /// Diagnostics (the repeat check): whether the list noted a use of
    /// `object` under an open write lock ([`HostList::note_open_use`]) not
    /// yet taken.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn noted_open_use(&self, object: &std::sync::Arc<crate::bufobj::Object>) -> bool {
        self.deferred().open_uses.iter().any(|o| std::sync::Arc::ptr_eq(o, object))
    }

    /// The buffer objects noted by [`HostList::note_open_use`] since the
    /// reset, taken (at the list's submission).
    pub(crate) fn take_open_uses(&self) -> Vec<std::sync::Arc<crate::bufobj::Object>> {
        std::mem::take(&mut self.deferred().open_uses)
    }

    /// What the list's refreshes are at: its number and how often
    /// `refreshed` was emptied since. While the key is the same, a refresh
    /// the list asked for is in `refreshed`.
    pub(crate) fn refresh_key(&self) -> (u64, u64) {
        (self.id(), self.refresh_epoch.load(Ordering::Relaxed))
    }

    /// Diagnostics (the repeat check): whether the list asked a refresh of
    /// `len` bytes at `address` of `shadow` since `refreshed` was last
    /// emptied.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn refresh_asked(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: usize, len: usize) -> bool {
        self.deferred().refreshed.contains(&(std::sync::Arc::as_ptr(shadow) as usize, address, len))
    }

    /// Holds host copy `shadow` (one whose card buffer is the layer's,
    /// `crate::shadow::Shadow::only_held`) until the list is reset, once
    /// however often it is asked: the copy holds its buffer, and the
    /// submission's plan counts it as read by the list. Whether this was
    /// the list's first hold of it. A copy asked again while it is at its
    /// place in `held_lately` takes no lock (a table's entries ask once per
    /// list and view, `crate::draw`'s `Seen`; root views, vertex buffers
    /// and the heap pass ask at their every use).
    /// `(address, len)`: the bytes of it a command uses, noted of the fed
    /// heap ([`HostList::uses_fed`]).
    pub(crate) fn hold_copy(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>, (address, len): (u64, u64)) -> bool {
        if shadow.fed() {
            self.uses_fed(address, len);
        }
        let copy = std::sync::Arc::as_ptr(shadow) as usize;
        // (A copy is its own line of memory at least: the bits above 6.)
        let lately = &self.held_lately[(copy >> 6) % HELD_LATELY];
        let first = if lately.load(Ordering::Relaxed) == copy {
            false
        } else {
            let mut deferred = self.deferred();
            let first = match deferred.copies_held.entry(copy) {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(shadow.clone());
                    true
                }
                std::collections::hash_map::Entry::Occupied(_) => false,
            };
            lately.store(copy, Ordering::Relaxed);
            first
        };
        #[cfg(feature = "diagnostics")]
        {
            use crate::descriptor::host::drawstat;
            drawstat::add(if first { drawstat::COPIES_HELD } else { drawstat::COPIES_HELD_AGAIN }, 1);
        }
        first
    }

    /// geneva (29 Dec 2026): a command of the list uses `len` bytes at `address` of the fed heap ([`FedUses`]). Noted where that
    /// is asked for: in the lists of the compute queues, and in the drawing queue's phase of the light under water, which may
    /// go ahead of the wind (`crate::turns`). Elsewhere the list counts as using any of it.
    pub(crate) fn uses_fed(&self, address: u64, len: u64) {
        if self.notes_fed() {
            self.fed.note(address, address.saturating_add(len.max(1)));
        } else {
            self.fed.all();
        }
    }

    /// Whether [`HostList::uses_fed`] notes what is used.
    pub(crate) fn notes_fed(&self) -> bool {
        !self.fed.any.load(Ordering::Relaxed)
            && (self.is_compute() || crate::turns::step() == crate::turns::LIT)
            && crate::turns::sorted()
    }

    /// A command of the list may use any of the fed heap, whether the list holds it or not: its program picks buffers by an
    /// index, or reads the title's memory by address.
    pub(crate) fn uses_any_fed(&self) {
        self.fed.all();
    }

    /// Diagnostics (the repeat check): whether the list holds `shadow`.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn holds_copy(&self, shadow: &std::sync::Arc<crate::shadow::Shadow>) -> bool {
        self.deferred().copies_held.contains_key(&(std::sync::Arc::as_ptr(shadow) as usize))
    }

    /// Keeps `object` alive until the list is reset.
    pub(crate) fn keep(&self, object: &impl Interface) {
        let mut deferred = self.deferred();
        // Once per list: a pipeline and its root signature are named at
        // every change of pipeline, and one hold keeps them.
        if deferred.kept_ids.insert(object.as_raw() as usize)
            && let Ok(object) = object.cast::<windows::core::IUnknown>()
        {
            deferred.kept.push(object);
        }
    }

    /// Whether this is the list's first sight of `id` since its reset: the
    /// address of a thing alive that the list then holds as one
    /// ([`HostList::hold`]), among the objects' own ([`HostList::keep`]).
    pub(crate) fn first(&self, id: usize) -> bool {
        self.deferred().kept_ids.insert(id)
    }

    /// Keeps `thing` until the list is reset (after it has run, or without
    /// running).
    pub(crate) fn hold(&self, thing: Box<dyn std::any::Any + Send>) {
        self.deferred().held.push(thing);
    }

    /// The title's occlusion queries on the list (`crate::query`).
    pub(crate) fn queries(&self) -> &crate::query::OnList {
        &self.queries
    }

    /// The list's number since its last reset ([`HostList::id`]).
    pub(crate) fn id(&self) -> u64 {
        self.id.load(Ordering::Relaxed)
    }

    /// What `crate::barriers` keeps of the list's draws and barrier calls.
    #[cfg(feature = "diagnostics")]
    pub(crate) fn barrier_marks(&self) -> std::sync::MutexGuard<'_, crate::barriers::Marks> {
        self.barrier_marks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether this is the first time since the reset that the list asks
    /// about `key` (a texture to bring up to date).
    pub(crate) fn first_use(&self, key: usize) -> bool {
        self.deferred().textures.insert(key)
    }

    /// Runs `work` when the list is submitted, in order with its copies.
    /// `work` may write title memory (refreshes after it copy again).
    pub(crate) fn defer(&self, work: impl Fn() + Send + 'static) {
        let mut deferred = self.deferred();
        deferred.copies.push(Step::Run(Box::new(work)));
        deferred.refreshed.clear();
        self.refresh_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// As [`HostList::defer`], for work that writes only host memory.
    pub(crate) fn defer_host(&self, work: impl Fn() + Send + 'static) {
        self.deferred().copies.push(Step::Host(Box::new(work)));
    }

    /// As [`HostList::defer_host`], recording the title-memory range
    /// `[src, src + len)` read by `work` so late-wait / relay waits for
    /// in-flight writes to that range.
    pub(crate) fn defer_host_read(&self, src: *const u8, len: usize, work: impl Fn() + Send + 'static) {
        self.deferred()
            .copies
            .push(Step::HostRead(src as usize, len, Box::new(work)));
    }

}

/// geneva (25 Dec 2026): `clamp_budget = mapped`: a list's budget and notes are charged where the processor zeroes
/// and reads them, in place of a copy in the card's own memory that the list zeroes before its first clamp and
/// copies out at its end. That copy saves a card of its own the way over the bus; one that shares the processor's
/// memory has no such way, and paid four waits a list for it (164 a frame in a street). The test flag
/// `budget_on_card` has the copy back.
fn budget_mapped() -> bool {
    static MAPPED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| larp_core::config::active().clamp_budget.as_deref() == Some("mapped"));
    static ON_CARD: crate::trial::Quick = crate::trial::Quick::new("budget_on_card");
    *MAPPED && !ON_CARD.on()
}

/// geneva (28 Dec 2026): the bytes a list has for its budget's words, and those of the mapped buffer that holds them for
/// as many lists as fit. A buffer of its own is 64 KiB and an allocation of the graphics kernel's, for 64 bytes.
const BUDGET_ROOM: u64 = 256;
const BUDGETS_SIZE: u64 = 64 << 10;

/// The newest of those buffers, where it is mapped, and the bytes of it given out.
static BUDGETS: Mutex<Option<(ID3D12Resource, usize, u64)>> = Mutex::new(None);

/// Where the next list's words begin behind `used` bytes given out: `None` in a buffer that is full.
fn next_words(used: u64) -> Option<u64> {
    (used + BUDGET_ROOM <= BUDGETS_SIZE).then_some(used)
}

/// The words of a new list: the buffer, where they are mapped, and from which byte of the buffer on. They are nobody's
/// again when the list goes, so what a list finds in them at first is zero; the buffer goes with the last of its lists.
/// The test flag `own_budgets`: a buffer for every list made from then on, as before.
fn budget_words() -> Option<(ID3D12Resource, usize, u64)> {
    static OWN: crate::trial::Quick = crate::trial::Quick::new("own_budgets");
    if OWN.on() {
        let (buffer, data) = host()?.shared_buffer(Pool::Bind, BUDGET_ROOM)?;
        return Some((buffer, data as usize, 0));
    }
    if let Some((buffer, data, used)) = &mut *BUDGETS.lock().unwrap_or_else(|e| e.into_inner())
        && let Some(from) = next_words(*used)
    {
        *used = from + BUDGET_ROOM;
        return Some((buffer.clone(), *data + from as usize, from));
    }
    // (Made with nothing locked: it may wait for memory. Of two threads here at once the later one's buffer stays.)
    let (buffer, data) = host()?.shared_buffer(Pool::Bind, BUDGETS_SIZE)?;
    *BUDGETS.lock().unwrap_or_else(|e| e.into_inner()) = Some((buffer.clone(), data as usize, BUDGET_ROOM));
    Some((buffer, data as usize, 0))
}

#[cfg(test)]
mod budget_words_tests {
    use super::{BUDGET_ROOM, BUDGETS_SIZE, next_words};

    #[test]
    fn a_buffer_holds_the_words_of_256_lists_and_none_reach_into_the_next() {
        let (mut used, mut begin) = (0, Vec::new());
        while let Some(from) = next_words(used) {
            begin.push(from);
            used = from + BUDGET_ROOM;
        }
        assert_eq!((begin.len(), used), (256, BUDGETS_SIZE));
        assert!(begin.windows(2).all(|w| w[1] - w[0] == BUDGET_ROOM));
        // What the clamps and the list's end write of it.
        assert!(crate::indirect::NOTE_WORDS as u64 * 4 <= BUDGET_ROOM);
    }
}
