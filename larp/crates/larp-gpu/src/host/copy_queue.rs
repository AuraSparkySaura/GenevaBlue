impl Host {
    /// A list of the copy queue's for [`Host::copy_send`], open on one of
    /// this thread's copy allocators: one whose submission has finished, or
    /// a new one. [`keep_copy`] keeps it once it is closed and sent.
    fn copy_list(&self) -> Option<Small> {
        let finished = RUNTIME.finished.load(Ordering::Acquire);
        let kept = {
            let mut pool = RUNTIME.copy_lists.lock().unwrap_or_else(|e| e.into_inner());
            // Those whose submission has finished give their allocators back.
            for (_, lease, _) in pool.iter_mut().filter(|(n, ..)| *n <= finished) {
                *lease = None;
            }
            pool.iter().position(|(n, ..)| *n <= finished).map(|i| pool.swap_remove(i).2)
        };
        let list = match kept {
            Some(list) => list,
            None => self.closed_list(crate::allocators::COPY)?,
        };
        match crate::submitzones::host(|| crate::allocators::open(crate::allocators::COPY, &list)) {
            Ok(lease) => Some((lease, list)),
            Err(e) => {
                tracing::warn!(error = %e, "copy queue: no list");
                None
            }
        }
    }

    /// Ahead of submission `number`'s lists, under the submission lock:
    /// `copies` go to the copy queue in the order given, which is the order
    /// their bytes were taken ([`copy_runs`]: a copy all of whose bytes
    /// later ones write is left out; each run is a list of its own and an
    /// `ExecuteCommandLists` call of its own, in order, its copies writing no
    /// byte another copy of the run writes; a byte two runs write is written
    /// by the later run last, the calls finishing in order on the queue).
    /// The copy queue's fence is signalled behind them where the next host
    /// submission's queue goes behind them ([`Host::behind_copies`]), so
    /// that one submission's sends of every class take one signal. The lists
    /// are used again once submission `number` has finished; what they read
    /// and write (the upload buffers and the destinations) is the caller's
    /// to keep until then.
    pub(crate) fn copy_send(&self, number: u64, copies: &[CopyUp]) {
        let _zone = larp_tracy::zone!("copy_send");
        if copies.is_empty() {
            return;
        }
        let places: Vec<(usize, u64, u64)> = copies.iter().map(|c| (c.to.as_raw() as usize, c.at, c.len)).collect();
        for run in copy_runs(&places) {
            let Some((lease, list)) = self.copy_list() else {
                fail(format_args!("no list for the copy queue"));
            };
            // SAFETY: the list's last submission finished; live buffers (the
            // caller keeps them until this one has).
            let sent = unsafe {
                crate::submitzones::host(|| -> windows::core::Result<()> {
                    label(&list, "copies begin");
                    for copy in run.iter().map(|&i| &copies[i]) {
                        list.CopyBufferRegion(&copy.to, copy.at, &copy.from, copy.offset, copy.len);
                    }
                    label(&list, "copies end");
                    if !crate::queues::copies_apart() {
                        crate::barriers::copied_on(&list)?;
                    }
                    list.Close()?;
                    self.copy_queue.ExecuteCommandLists(&[Some(list.cast()?)]);
                    crate::cardzones::submitted(2, 1);
                    Ok(())
                })
            };
            if let Err(e) = sent {
                fail(format_args!("copies could not be sent on the copy queue ({e})"));
            }
            keep_copy(number, (lease, list));
            for copy in run.iter().map(|&i| &copies[i]) {
                RUNTIME.copy_counts[2 * copy.class as usize].fetch_add(1, Ordering::Relaxed);
                RUNTIME.copy_counts[2 * copy.class as usize + 1].fetch_add(copy.len, Ordering::Relaxed);
            }
            RUNTIME.copy_counts[COPY_LIST_COUNT].fetch_add(1, Ordering::Relaxed);
            RUNTIME.copies_unsignalled.store(true, Ordering::Relaxed);
        }
    }

    /// Host queue `queue` runs nothing sent to it from here on before the
    /// copy queue has run everything sent to it so far ([`Host::copy_send`]):
    /// the copy queue's fence signalled behind what it was sent since its
    /// last signal, and a wait on the queue for that value, unless the
    /// queue was told to wait for that much before or the fence has reached
    /// it. Counted ([`COPY_WAITS`]) where the queue was not behind it yet.
    /// Called under the submission lock, as [`Host::copy_send`] is; taken
    /// under the lock of [`Host::copy_waited`], so that whatever any thread
    /// sends to the queue after it returns is behind the copies.
    fn behind_copies(&self, queue: usize) {
        // (They are ahead of it on the queue itself.)
        if queue == crate::queues::GRAPHICS && !crate::queues::copies_apart() {
            return;
        }
        if RUNTIME.copies_unsignalled.swap(false, Ordering::Relaxed) {
            let value = self.copy_sent.load(Ordering::Acquire) + 1;
            // SAFETY: our queue and its fence.
            if let Err(e) = unsafe { self.copy_queue.Signal(&self.copy_fence, value) } {
                fail(format_args!("the copy queue's fence could not be signalled ({e})"));
            }
            self.copy_sent.store(value, Ordering::Release);
            RUNTIME.copy_counts[COPY_SIGNAL_COUNT].fetch_add(1, Ordering::Relaxed);
        }
        let value = self.copy_sent.load(Ordering::Acquire);
        let mut waited = self.copy_waited.lock().unwrap_or_else(|e| e.into_inner());
        if value <= waited[queue] {
            return;
        }
        waited[queue] = value;
        RUNTIME.copy_waits[0].fetch_add(1, Ordering::Relaxed);
        // SAFETY: a plain query.
        if unsafe { self.copy_fence.GetCompletedValue() } >= value {
            return;
        }
        // SAFETY: our queue and the copy queue's fence, at a value whose
        // signal is on the copy queue.
        if let Err(e) = unsafe { self.queues[queue].Wait(&self.copy_fence, value) } {
            fail(format_args!("a host queue could not be told to wait for the copy queue ({e})"));
        }
        if arc_audit() { tracing::info!(queue, value, "arc.wait copy-fence"); }
        RUNTIME.copy_waits[1].fetch_add(1, Ordering::Relaxed);
        self.clock_stand(queue, value, crate::queues::WHY_COPIES, || None);
        crate::cardzones::behind(queue, crate::cardzones::WAIT_COPY);
    }

    /// The graphics queue's next tile mappings go behind everything sent to the copy queue so far
    /// (`crate::sparse::send`, under the submission lock).
    pub(crate) fn tiles_behind_copies(&self) {
        self.behind_copies(crate::queues::GRAPHICS);
    }

    /// Ahead of submission `number`'s lists and of everything else of it:
    /// the pieces' bytes waiting to go up (`crate::pieces`), on the copy
    /// queue, as the title's pager puts its page mappings on a copy queue of
    /// its own that nothing orders against its other queues. Every host
    /// submission from this one on goes behind them
    /// ([`Host::behind_copies`]).
    ///
    /// A piece's memory is a chunk of a reserved buffer, mapped on the
    /// graphics queue (`crate::sparse`): the mappings of every chunk taken
    /// so far go out first here, which holds those of every copy taken (a
    /// piece takes its chunks before its bytes are queued), and the copy
    /// queue goes behind them ([`Host::copies_behind_tiles`]).
    fn pieces_send(&self, number: u64) {
        let _zone = larp_tracy::zone!("pieces_send");
        let copies = crate::pieces::take();
        if copies.is_empty() {
            return;
        }
        let began = std::time::Instant::now();
        let [mapped, unmapped] = crate::sparse::send(self);
        let mapping = began.elapsed();
        self.copies_behind_tiles();
        self.copy_send(number, &copies);
        let all = began.elapsed();
        // (Now and then 17 to 25 ms, 24 December 2026: which part it was.)
        if all >= std::time::Duration::from_millis(5) {
            tracing::info!(
                "geometry pieces kept a submission for {:.1} ms: {mapped} chunks mapped and {unmapped} unmapped in {:.1}, {} copies \
                 ({:.2} MB) sent in {:.1}",
                all.as_secs_f64() * 1e3,
                mapping.as_secs_f64() * 1e3,
                copies.len(),
                copies.iter().map(|c| c.len).sum::<u64>() as f64 / 1e6,
                (all - mapping).as_secs_f64() * 1e3,
            );
        }
        crate::pieces::sent(&copies);
        // Until this submission has finished (it is counted started), whose
        // queue runs behind the copies: the upload memory, and the buffer
        // written (a piece's own buffer is let go when its piece's release
        // has settled, which can be before the copy has run).
        for c in copies {
            retire(c.from);
            retire(c.to);
        }
    }

    /// Ahead of submission `number`'s lists: what waits in
    /// `crate::texevents`. The slots showing textures whose memory was
    /// released keep them for the lists that may still read them
    /// (`crate::texevents::linger`), and are made null last here, once
    /// those have finished; one list moves the textures filled again to
    /// the copy state, copies every upload, and moves every texture of the
    /// drain to the shader-read state, where they stay; then the slots the
    /// events wrote are made, but those held on what they showed
    /// (`crate::texevents::hold`); then the held slots whose texture's
    /// copy now runs before every list that may read them, or whose texture
    /// left the registry.
    fn texture_send(&self, number: u64) {
        use crate::submitzones::{Place, to};
        let _zone = larp_tracy::zone!("texture_send");
        let (began, before) = (std::time::Instant::now(), crate::texevents::here());
        // The mip handles' first: a handle's slots are made again after its
        // texture's copies, under the same holds.
        let [levels, level_copies, level_lists] = self.mips_send(number);
        let sent = began.elapsed();
        to(Place::TextureRead);
        let drained = crate::texevents::take();
        let read = began.elapsed();
        to(Place::TextureCopy);
        let uploads = drained.as_ref().map_or(0, |d| d.uploads.len());
        if let Some(drained) = drained {
            self.texture_drain(number, drained);
        }
        let copied = began.elapsed();
        to(Place::TextureSlots);
        let due = crate::texevents::due();
        let slots = due.len();
        if !due.is_empty() {
            let began = std::time::Instant::now();
            for handle in due {
                crate::descriptor::mirror_now(handle);
                crate::texevents::tried(handle);
            }
            crate::texevents::flips_took(began.elapsed().as_micros() as u64);
        }
        // Last, so that a slot held on a released texture is flipped
        // first: the slots whose released texture no list reads any more.
        for (handle, hosted) in crate::texevents::lingered(finished()) {
            // (A slot shows only a texture that was made.)
            if let Some(texture) = hosted.made()
                && crate::descriptor::unmake_shown(handle, texture)
            {
                crate::slotfree::nulled(
                    handle,
                    false,
                    || "a released texture of the registry".to_string(),
                    || "by the end of a linger".to_string(),
                );
                crate::texevents::nulled();
            }
        }
        // geneva (26 Dec 2026): a long one says what it was.
        let took = began.elapsed();
        if took >= std::time::Duration::from_millis(20) {
            let now = crate::texevents::here();
            let [made, made_us, read_here, read_us, waited_us] = std::array::from_fn(|i| now[i] - before[i]);
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
            tracing::info!(
                "textures kept a submission for {:.1} ms: {levels} streamed changes ({level_copies} copies in {level_lists} lists) {:.1}; {uploads} uploads taken {:.1}, copied {:.1}; {slots} \
                 slots and the released ones {:.1}. In it: {made} textures made in {:.1}, {read_here} uploads read in {:.1}, {:.1} waited for \
                 a reader",
                ms(took),
                ms(sent),
                ms(read - sent),
                ms(copied - read),
                ms(took - copied),
                made_us as f64 / 1e3,
                read_us as f64 / 1e3,
                waited_us as f64 / 1e3,
            );
        }
    }

    /// [`Host::texture_send`]'s drain of what the events queued.
    fn texture_drain(&self, number: u64, drained: crate::texevents::Drained) {
        // Slots showing a texture whose memory was released keep it for
        // the lists that may still read them (`crate::texevents::linger`).
        for (handle, hosted) in drained.unbind {
            crate::texevents::linger(handle, hosted, number);
        }
        if !drained.uploads.is_empty() {
            // (Its textures are the title's streamed ones, named by views
            // in heaps: not tracked per flight.)
            self.graphics_send(crate::queues::SEND_EVENT_TEXTURES, |_| false);
            // (More than a few: a list whose memory is there already, `crate::allocators::LEVELS_MOST`.)
            let kind = if drained.uploads.len() > 2 { crate::allocators::LEVELS } else { crate::allocators::DIRECT };
            let Some((lease, list)) = self.small_list_of(kind, false) else {
                fail(format_args!("no host list for the texture events' uploads"));
            };
            crate::cardzones::layer(&list, true, "layer: texture uploads");
            // Each texture moves once to the copy state and once out of it,
            // however many uploads of it the drain has.
            let mut seen = std::collections::BTreeSet::new();
            // (Each with its texture, made here if neither the texture
            // thread nor a slot needed it yet; one the host had no memory
            // for has no copy and no state.)
            let textures: Vec<(&crate::texevents::Hosted, &ID3D12Resource)> = drained
                .uploads
                .iter()
                .map(|u| &*u.hosted)
                .filter(|h| seen.insert(std::ptr::from_ref(*h) as usize))
                .filter_map(|h| Some((h, h.texture(crate::texevents::Maker::Drain)?)))
                .collect();
            let to_copy: Vec<D3D12_RESOURCE_BARRIER> = textures
                .iter()
                .filter(|(h, _)| h.state() != D3D12_RESOURCE_STATE_COPY_DEST)
                .map(|(h, texture)| transition(texture, h.state(), D3D12_RESOURCE_STATE_COPY_DEST))
                .collect();
            let to_read: Vec<D3D12_RESOURCE_BARRIER> =
                textures.iter().map(|(h, texture)| transition(texture, D3D12_RESOURCE_STATE_COPY_DEST, h.rest())).collect();
            // SAFETY: the list's last submission finished; live textures and
            // upload buffers (retired below, held by the drain until then),
            // footprints inside them.
            let sent = unsafe {
                (|| -> windows::core::Result<()> {
                    if !to_copy.is_empty() {
                        list.ResourceBarrier(&to_copy);
                    }
                    // (Two into one place of one texture: one after the other, the later bytes last.)
                    let mut filled = std::collections::BTreeSet::new();
                    for upload in &drained.uploads {
                        let Some((buffer, copies)) = upload.copies() else { continue };
                        let Some(texture) = upload.hosted.made() else { continue };
                        for (subresource, footprint) in copies {
                            if !filled.insert((texture.as_raw() as usize, subresource)) {
                                crate::barriers::sync_on(&list)?;
                                filled.clear();
                                filled.insert((texture.as_raw() as usize, subresource));
                            }
                            let to = D3D12_TEXTURE_COPY_LOCATION {
                                pResource: std::mem::transmute_copy(texture),
                                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                            };
                            let from = D3D12_TEXTURE_COPY_LOCATION {
                                pResource: std::mem::transmute_copy(buffer),
                                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                            };
                            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                        }
                    }
                    if !to_read.is_empty() {
                        list.ResourceBarrier(&to_read);
                    }
                    crate::cardzones::layer_close(&list);
                    crate::submitzones::host(|| -> windows::core::Result<()> {
                        list.Close()?;
                        self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&[Some(list.cast()?)]);
                        crate::cardzones::submitted(crate::queues::GRAPHICS, 1);
                        Ok(())
                    })?;
                    Ok(())
                })()
            };
            if let Err(e) = sent {
                fail(format_args!("the texture events' uploads could not be sent ({e})"));
            }
            for (h, _) in &textures {
                h.set_sent(number);
            }
            keep_small(number, (lease, list), Vec::new());
            self.card_sent(crate::queues::GRAPHICS);
        }
        // Until this submission has finished (it is counted started).
        for upload in drained.uploads {
            if let Some(buffer) = upload.buffer() {
                retire(buffer);
            }
        }
        for handle in drained.mirrors {
            crate::descriptor::mirror_now(handle);
        }
    }

    /// [`Host::texture_send`]'s part for the mip handles (`crate::mips`):
    /// their queued uploads and card copies in the order they were queued
    /// ([`Host::mips_list`]). Those of textures the copy queue may use
    /// (`crate::texevents::Hosted::on_copy_queue`) go there, where nothing
    /// waits for them but the submissions from this one on
    /// ([`Host::behind_copies`]): every change of a handle has a texture of
    /// its own, which no list can read before its slots are made below, and
    /// what a card copy reads the lists only read. The others go on the
    /// graphics queue; so does a card copy out of a texture that queue wrote
    /// and may still be writing, behind the copies sent to the copy queue
    /// before it. They too wait for no compute flight, by the same two facts,
    /// where no texture they read leaves the state it rests in
    /// (`crate::texevents::Hosted::copied_as_it_rests`): a wait there stood
    /// between every two of the title's compute submissions with copies of
    /// their own, each queue in turn waiting for the other, 1.5 ms of a
    /// street's frame (24 Dec 2026; test flag `mips_wide`: as before). Test
    /// flag `mips_drawn`: all of them on the graphics queue. More copies than a
    /// list's memory is grown for go into more lists, each sent by itself
    /// (`crate::allocators::LEVELS_MOST`; test flag `mips_whole`: as before).
    /// A texture that
    /// became a handle's
    /// is recorded as copied ahead of this submission, becomes the handle's
    /// entry if it waited behind it (`crate::texevents::handle_shows`:
    /// exchanged while no drain had sent it), and the slots
    /// showing the handle are made again ([`crate::texevents::hold`] keeps
    /// each on its old texture until the new one's copies run before every
    /// list that can read it). The changes, their copies and the lists they
    /// went in.
    fn mips_send(&self, number: u64) -> [usize; 3] {
        use crate::mips::Op;
        // The kept textures' look at the card's memory, once a submission.
        crate::mips::submission();
        let ops = crate::mips::take();
        if ops.is_empty() {
            return [0; 3];
        }
        let _zone = larp_tracy::zone!("mips: the handles' copies");
        let drawn = crate::trial::flag("mips_drawn");
        let (mut ahead, mut here, mut shows) = (Vec::new(), Vec::new(), Vec::new());
        for op in ops {
            let (reaches, into) = match &op {
                Op::Upload { into, .. } => (into.copy_queue_reads(), Some(into)),
                Op::Copy { from, into, .. } => (from.copy_queue_reads() && into.copy_queue_reads(), Some(into)),
                Op::Shows { handle, hosted } => {
                    shows.push((*handle, hosted.clone()));
                    (hosted.on_copy_queue(), None)
                }
            };
            if reaches && !drawn && crate::queues::copies_apart() {
                ahead.push(op);
            } else {
                if let Some(into) = into {
                    into.drawn_by(number);
                }
                here.push(op);
            }
        }
        static WHOLE: crate::trial::Quick = crate::trial::Quick::new("mips_whole");
        let whole = WHOLE.on();
        let most = if whole { usize::MAX } else { crate::allocators::LEVELS_MOST };
        let mut copies = 0;
        let mut lists = 0;
        for (ops, copy) in [(ahead, true), (here, false)] {
            copies += ops.iter().map(crate::mips::Op::copies).sum::<usize>();
            // (A texture of two parts: the first leaves it in the state it rests in, and says so, `Hosted::state`.)
            for part in crate::mips::cut(ops, most, crate::mips::Op::copies) {
                lists += 1;
                self.mips_list(number, part, copy, whole);
            }
        }
        for (handle, hosted) in &shows {
            hosted.set_sent(number);
            // One exchanged with no drain's copies behind it waited behind
            // the handle's entry: it is the entry from here on, before the
            // handle's slots are made again below.
            crate::texevents::handle_sent(*handle, hosted);
            // A loaded handle's upload is on the queue ahead of anything
            // sent from here on (`crate::mips::level_image`).
            crate::mips::sent(*handle);
        }
        let changes = shows.len();
        for (handle, _) in shows {
            let slots = crate::texevents::slots_showing(handle);
            crate::mips::remade(slots.len() as u64);
            for slot in slots {
                crate::descriptor::remake(slot, crate::descriptor::host::By::Drain);
            }
        }
        [changes, copies, lists]
    }

    /// The queued work `ops` of [`Host::mips_send`] in one list, sent to the
    /// copy queue (`copy`) or the graphics queue, each texture moved to the
    /// copy state it needs (destination, or source for a card copy) from the
    /// state the last op left it in (`crate::texevents::Hosted::state`
    /// before the first). On the graphics queue every texture of the list
    /// goes to its resting state at the end. On the copy queue a texture in
    /// the common state takes the state of its first copy by itself and is
    /// back in the common state when the list has run, so that only a card
    /// copy out of a texture the same list filled is a barrier (to the common
    /// state, the one layout a copy list may name); a list with nothing to
    /// copy is not made. `whole`: on a common allocator, however long.
    fn mips_list(&self, number: u64, ops: Vec<crate::mips::Op>, copy: bool, whole: bool) {
        use crate::mips::Op;
        use crate::texevents::Hosted;
        struct Seen {
            hosted: std::sync::Arc<Hosted>,
            texture: ID3D12Resource,
            state: D3D12_RESOURCE_STATES,
        }
        // (A texture the host had no memory for has no copy and no state.)
        fn find(seen: &mut Vec<Seen>, hosted: &std::sync::Arc<Hosted>) -> Option<usize> {
            if let Some(i) = seen.iter().position(|s| std::sync::Arc::ptr_eq(&s.hosted, hosted)) {
                return Some(i);
            }
            let texture = hosted.texture(crate::texevents::Maker::Drain)?.clone();
            seen.push(Seen { hosted: hosted.clone(), texture, state: hosted.state() });
            Some(seen.len() - 1)
        }
        let move_to = |seen: &mut [Seen], i: usize, state: D3D12_RESOURCE_STATES, barriers: &mut Vec<D3D12_RESOURCE_BARRIER>| {
            // (A copy's read out of one that rests in a state holding it: there already, or moved there
            // to stay.)
            let state = if state == D3D12_RESOURCE_STATE_COPY_SOURCE && seen[i].hosted.copied_as_it_rests() {
                seen[i].hosted.rest()
            } else {
                state
            };
            let was = std::mem::replace(&mut seen[i].state, state);
            if was != state && !(copy && was == D3D12_RESOURCE_STATE_COMMON) {
                barriers.push(transition(&seen[i].texture, was, if copy { D3D12_RESOURCE_STATE_COMMON } else { state }));
            }
        };
        let mut seen: Vec<Seen> = Vec::new();
        if copy && ops.iter().all(|op| matches!(op, Op::Shows { .. })) {
            for op in &ops {
                if let Op::Shows { hosted, .. } = op
                    && find(&mut seen, hosted).is_some()
                {
                    hosted.drained();
                }
            }
            return;
        }
        static WIDE: crate::trial::Quick = crate::trial::Quick::new("mips_wide");
        let small = if copy {
            self.copy_list()
        } else {
            // (What is written is a texture no list can read yet; what is read stays as it rests.)
            let quiet = !WIDE.on() && ops.iter().all(|op| !matches!(op, Op::Copy { from, .. } if !from.copied_as_it_rests()));
            if quiet {
                self.sends_made.store(true, Ordering::Relaxed);
            } else {
                self.graphics_send(crate::queues::SEND_MIP_HANDLES, |_| false);
            }
            // (A card copy may read what the copy queue wrote.)
            self.behind_copies(crate::queues::GRAPHICS);
            // (Two or three copies go where every small list goes.)
            let few = whole || ops.iter().map(Op::copies).sum::<usize>() <= 16;
            self.small_list_of(if few { crate::allocators::DIRECT } else { crate::allocators::LEVELS }, false)
        };
        let Some((lease, list)) = small else {
            fail(format_args!("no host list for the mip handles' copies"));
        };
        if copy {
            label(&list, "mip handles' copies");
        } else {
            crate::cardzones::layer(&list, true, "layer: mip handles' copies");
        }
        let mut buffers = Vec::new();
        // SAFETY: the list's last submission finished; live textures and
        // upload buffers (retired below, held until then), footprints and
        // subresources inside them.
        let sent = unsafe {
            (|| -> windows::core::Result<()> {
                let mut barriers = Vec::new();
                for op in &ops {
                    match op {
                        Op::Upload { into, buffer, copies } => {
                            buffers.push(buffer.clone());
                            let Some(i) = find(&mut seen, into) else { continue };
                            move_to(&mut seen, i, D3D12_RESOURCE_STATE_COPY_DEST, &mut barriers);
                            if !barriers.is_empty() {
                                list.ResourceBarrier(&std::mem::take(&mut barriers));
                            }
                            for &(subresource, footprint) in copies {
                                let to = D3D12_TEXTURE_COPY_LOCATION {
                                    pResource: std::mem::transmute_copy(&seen[i].texture),
                                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                                };
                                let from = D3D12_TEXTURE_COPY_LOCATION {
                                    pResource: std::mem::transmute_copy(buffer),
                                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                                };
                                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                            }
                        }
                        Op::Copy { from, into, subresources } => {
                            let (Some(f), Some(i)) = (find(&mut seen, from), find(&mut seen, into)) else {
                                continue;
                            };
                            move_to(&mut seen, f, D3D12_RESOURCE_STATE_COPY_SOURCE, &mut barriers);
                            move_to(&mut seen, i, D3D12_RESOURCE_STATE_COPY_DEST, &mut barriers);
                            if !barriers.is_empty() {
                                list.ResourceBarrier(&std::mem::take(&mut barriers));
                            }
                            for &(source, destination) in subresources {
                                let to = D3D12_TEXTURE_COPY_LOCATION {
                                    pResource: std::mem::transmute_copy(&seen[i].texture),
                                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: destination },
                                };
                                let from = D3D12_TEXTURE_COPY_LOCATION {
                                    pResource: std::mem::transmute_copy(&seen[f].texture),
                                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: source },
                                };
                                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                            }
                        }
                        Op::Shows { hosted, .. } => drop(find(&mut seen, hosted)),
                    }
                }
                if !copy {
                    for i in 0..seen.len() {
                        let rest = seen[i].hosted.rest();
                        move_to(&mut seen, i, rest, &mut barriers);
                    }
                    if !barriers.is_empty() {
                        list.ResourceBarrier(&barriers);
                    }
                    crate::cardzones::layer_close(&list);
                }
                crate::submitzones::host(|| -> windows::core::Result<()> {
                    list.Close()?;
                    let lists = [Some(list.cast()?)];
                    if copy {
                        self.copy_queue.ExecuteCommandLists(&lists);
                        crate::cardzones::submitted(2, 1);
                    } else {
                        self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&lists);
                        crate::cardzones::submitted(crate::queues::GRAPHICS, 1);
                    }
                    Ok(())
                })
            })()
        };
        if let Err(e) = sent {
            fail(format_args!("the mip handles' copies could not be sent ({e})"));
        }
        for s in &seen {
            s.hosted.drained();
        }
        if copy {
            keep_copy(number, (lease, list));
            RUNTIME.copy_counts[COPY_LIST_COUNT].fetch_add(1, Ordering::Relaxed);
            RUNTIME.copies_unsignalled.store(true, Ordering::Relaxed);
        } else {
            keep_small(number, (lease, list), Vec::new());
            self.card_sent(crate::queues::GRAPHICS);
        }
        // Until this submission has finished (it is counted started), whose
        // queue runs behind the copies.
        for buffer in buffers {
            retire(buffer);
        }
    }

    /// Ahead of submission `number`'s lists: the uploads of
    /// `crate::texevents` into title texture objects' host copies (the
    /// video planes). One list takes each texture from the layouts the
    /// lists submitted so far left it in to the copy destination layout
    /// where those do not hold a copy's write (`crate::barriers::bracket`),
    /// copies every upload in event order, and takes it back.
    fn object_send(&self, number: u64) {
        let _zone = larp_tracy::zone!("object_send");
        let uploads = crate::texevents::take_objects();
        if uploads.is_empty() {
            return;
        }
        self.graphics_send(crate::queues::SEND_OBJECT_TEXTURES, |t| uploads.iter().any(|u| t.textures.contains_key(&(std::sync::Arc::as_ptr(&u.host) as usize))));
        // Each texture is taken once to the copy layout and once out of it.
        let mut seen = std::collections::BTreeSet::new();
        let mut to_copy = Vec::new();
        let mut back = Vec::new();
        for u in &uploads {
            if !seen.insert(std::sync::Arc::as_ptr(&u.host) as usize) {
                continue;
            }
            let (there, from) = crate::barriers::bracket(&u.host, crate::barriers::ACCESS_COPY_DEST);
            to_copy.extend(there);
            back.extend(from);
        }
        let Some((lease, list)) = self.small_list() else {
            fail(format_args!("no host list for the texture events' uploads into texture objects"));
        };
        crate::cardzones::layer(&list, true, "layer: uploads into texture objects");
        // SAFETY: the list's last submission finished; live textures and
        // upload buffers (retired below, held until then), footprints
        // inside them.
        let sent = unsafe {
            (|| -> windows::core::Result<()> {
                crate::barriers::record_textures(&list, &to_copy);
                // (Two into one place of one texture: one after the other, the later bytes last.)
                let mut filled = std::collections::BTreeSet::new();
                for u in &uploads {
                    for &(subresource, footprint) in &u.copies {
                        if !filled.insert((u.host.texture.as_raw() as usize, subresource)) {
                            crate::barriers::sync_on(&list)?;
                            filled.clear();
                            filled.insert((u.host.texture.as_raw() as usize, subresource));
                        }
                        let to = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&u.host.texture),
                            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
                        };
                        let from = D3D12_TEXTURE_COPY_LOCATION {
                            pResource: std::mem::transmute_copy(&u.buffer),
                            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
                        };
                        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
                    }
                }
                crate::barriers::record_textures(&list, &back);
                crate::cardzones::layer_close(&list);
                crate::submitzones::host(|| -> windows::core::Result<()> {
                    list.Close()?;
                    self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&[Some(list.cast()?)]);
                    crate::cardzones::submitted(crate::queues::GRAPHICS, 1);
                    Ok(())
                })?;
                Ok(())
            })()
        };
        if let Err(e) = sent {
            fail(format_args!("the texture events' uploads into texture objects could not be sent ({e})"));
        }
        keep_small(number, (lease, list), Vec::new());
        self.card_sent(crate::queues::GRAPHICS);
        // Until this submission has finished (it is counted started).
        for u in uploads {
            retire(u.buffer);
            retire(u.host);
        }
    }

}
