impl Host {
    /// After a submission ran, for copies in the card's memory: the pieces
    /// of the declared ranges that the compare found differing (all of a
    /// range it did not compare) are fetched, with one more wait for the
    /// card, and what shaders wrote in them goes into title memory.
    /// `submitted` holds the last values signalled on the queues' fences
    /// (the fetch goes to the graphics queue). `seen` holds the pieces
    /// fetched already since the card was last waited for (several
    /// submissions settled together name the same ones).
    fn card_back(
        &self,
        plan: &CardPlan,
        submitted: &mut [u64; 2],
        seen: &mut std::collections::HashSet<(usize, usize, usize)>,
    ) {
        let _zone = larp_tracy::zone!("card copies back");
        if plan.ranges.is_empty() {
            return;
        }
        let mut work = RUNTIME.card_work.lock().unwrap_or_else(|e| e.into_inner());
        let Some(work) = work.as_mut() else {
            return;
        };
        // SAFETY: the mapping of the results, which the compare (it has
        // run) wrote.
        let differs = unsafe { std::slice::from_raw_parts(work.differs.1 as *const u32, (work.differs.2 / 4) as usize) };
        // The pieces to fetch: the range, the offsets in its copy, and
        // where the bytes come down.
        let mut pieces: Vec<(usize, usize, usize, u64)> = Vec::new();
        let mut total = 0u64;
        for (i, r) in plan.ranges.iter().enumerate() {
            for p in 0..r.span.pieces {
                if r.compared && differs[(r.at + p) as usize] == 0 {
                    continue;
                }
                let (lo, hi) = r.shadow.card_piece(&r.span, p);
                if lo < hi && seen.insert((std::sync::Arc::as_ptr(&r.shadow) as usize, lo, hi)) {
                    pieces.push((i, lo, hi, total));
                    total += (hi - lo) as u64;
                }
            }
            crate::shadow::CARD_STATS[2].fetch_add(u64::from(r.span.pieces), Ordering::Relaxed);
        }
        let mut written = vec![0usize; plan.ranges.len()];
        if !pieces.is_empty() {
            if work.fetched.as_ref().is_none_or(|f| f.2 < total) {
                let size = total.next_multiple_of(16 << 20);
                work.fetched =
                    self.shared_buffer(Pool::ReadBack, size).map(|(buffer, data)| (buffer, data as usize, size));
            }
            let Some((fetched, data, _)) = &work.fetched else {
                fail(format_args!("no memory to fetch what shaders wrote to the card's memory ({total} bytes)"));
            };
            let waiting = std::time::Instant::now();
            let (allocator, list) = &work.fetch;
            // SAFETY: the list's last run was waited for; live buffers; the
            // fence and event are ours, under the submission lock.
            let ran = unsafe {
                (|| -> windows::core::Result<()> {
                    allocator.Reset()?;
                    list.Reset(allocator, None)?;
                    for &(i, lo, hi, at) in &pieces {
                        list.CopyBufferRegion(fetched, at, &plan.ranges[i].shadow.buffer, lo as u64, (hi - lo) as u64);
                    }
                    list.Close()?;
                    self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&[Some(list.cast()?)]);
                    crate::cardzones::submitted(crate::queues::GRAPHICS, 1);
                    self.card_sent(crate::queues::GRAPHICS);
                    let value = self.signal(submitted, crate::queues::GRAPHICS)?;
                    self.fences[crate::queues::GRAPHICS].SetEventOnCompletion(value, self.event)?;
                    let was_working = working(false);
                    wait_card(self.event, "a submission waited for at once");
                    stood(waiting);
                    working(was_working);
                    Ok(())
                })()
            };
            if let Err(e) = ran {
                fail(format_args!("what shaders wrote to the card's memory could not be fetched ({e})"));
            }
            {
                use crate::shadow::CARD_STATS;
                CARD_STATS[3].fetch_add(pieces.len() as u64, Ordering::Relaxed);
                CARD_STATS[4].fetch_add(total, Ordering::Relaxed);
                CARD_STATS[5].fetch_add(1, Ordering::Relaxed);
                CARD_STATS[6].fetch_add(waiting.elapsed().as_micros() as u64, Ordering::Relaxed);
            }
            // The pieces' guards opened together, copy by copy, before
            // any is put back.
            for chunk in pieces.chunk_by(|a, b| a.0 == b.0) {
                plan.ranges[chunk[0].0].shadow.opening(chunk.iter().map(|&(_, lo, hi, _)| (lo, hi - lo)));
            }
            let mut title = Vec::new();
            for &(i, lo, hi, at) in &pieces {
                // SAFETY: the mapping of the fetched bytes, `total` of
                // them; the copy into it has run.
                let gpu = unsafe { std::slice::from_raw_parts((*data + at as usize) as *const u8, hi - lo) };
                let merged = plan.ranges[i].shadow.card_merge(lo, gpu, &mut title);
                written[i] += merged;
            }
        }
        for (r, written) in plan.ranges.iter().zip(written) {
            RUNTIME.copy_back[1].fetch_add(written as u64, Ordering::Relaxed);
            let (from, to) = r.declared;
            #[cfg(feature = "diagnostics")]
            crate::copystat::compared(from, to - from, written);
            let _ = (from, to);
        }
    }

    /// Runs closed lists and waits for them, and with [`late`] for
    /// everything sent to the card before them, which is settled first.
    pub(crate) fn execute(&self, runs: &[&HostList]) {
        let _ = self.submit(runs, false, false, crate::queues::GRAPHICS, [0; 2]);
    }

    /// Host queue `queue` runs nothing sent to it from here on before the
    /// other queue has run what is signalled on its fence up to `value` (a
    /// value signalled already): a wait on the queue, unless it was told
    /// to wait for that much before. Counted for `why` (a `WHY_` place of
    /// `crate::queues`) if a wait was put on the queue. Taken under the
    /// lock of [`Host::waited`], so that whatever any thread sends to the
    /// queue after it returns is behind the wait.
    fn order(&self, queue: usize, value: u64, why: usize) -> bool {
        self.order_for(queue, value, why, || None)
    }

    /// [`Host::order`], with what the wait is for in words, asked for where one was put on the queue: a long stand at it
    /// says so in the log (`long_stand`).
    fn order_for(&self, queue: usize, value: u64, why: usize, says: impl FnOnce() -> Option<Box<str>>) -> bool {
        let mut waited = self.waited.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a plain query.
        if value <= waited[queue] || fence_value(&self.fences[crate::queues::other(queue)]) >= value {
            return false;
        }
        // SAFETY: our queue and the other queue's fence, at a value whose
        // signal is on that queue.
        if let Err(e) = unsafe { self.queues[queue].Wait(&self.fences[crate::queues::other(queue)], value) } {
            fail(format_args!("a host queue could not be told to wait for the other ({e})"));
        }
        waited[queue] = value;
        arc_wait(queue, value, why);
        crate::queues::waited(queue, why);
        crate::cardzones::behind(queue, crate::cardzones::WAIT_OTHER);
        self.clock_stand(queue, value, why, says);
        true
    }

    /// For the card's clock: host queue `queue` stands at a wait put on it now, once what was sent to
    /// it so far has run, until the other queue (or for `WHY_COPIES` the copy queue) reaches `value`.
    fn clock_stand(&self, queue: usize, value: u64, why: usize, says: impl FnOnce() -> Option<Box<str>>) {
        let Some(clock) = self.card_clock() else { return };
        let says = says();
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        let before = state.sent[queue];
        state.waits[queue].push_back(Stand { before, value, why, says });
        drop(state);
        clock.waits[queue].notify_one();
    }

    /// What host queue `queue`'s clock reads now, the clock its lists'
    /// timestamps are taken from, and its ticks a second.
    pub(crate) fn queue_clock(&self, queue: usize) -> Option<(u64, u64)> {
        let (mut card, mut ours) = (0, 0);
        // SAFETY: plain queries of our queue.
        unsafe {
            self.queues[queue].GetClockCalibration(&mut card, &mut ours).ok()?;
            Some((card, self.queues[queue].GetTimestampFrequency().ok()?))
        }
    }

    /// Signals host queue `queue`'s fence behind what was sent to it: the
    /// value (`submitted` is the submission lock's).
    fn signal(&self, submitted: &mut [u64; 2], queue: usize) -> windows::core::Result<u64> {
        submitted[queue] += 1;
        let value = submitted[queue];
        // SAFETY: our queue and its fence.
        unsafe { self.queues[queue].Signal(&self.fences[queue], value) }?;
        self.signalled[queue].store(value, Ordering::Release);
        Ok(value)
    }

    /// Sends a submission's `lists` to host queue `queue` and signals its
    /// fence behind them: the value. Counted as sent beside the other
    /// queue's work where that queue has work the card may still run that
    /// this one was not told to wait for (diagnostics).
    fn send_lists(
        &self,
        submitted: &mut [u64; 2],
        queue: usize,
        lists: &[Option<ID3D12CommandList>],
    ) -> windows::core::Result<u64> {
        // (None where every list of the submission was left out: then only
        // the signal is sent.)
        if !lists.is_empty() {
            crate::cardzones::sending(self, queue);
            self.arc_execute(queue, lists);
        }
        #[cfg(feature = "diagnostics")]
        {
            let other = crate::queues::other(queue);
            let waited = self.waited.lock().unwrap_or_else(|e| e.into_inner())[queue];
            // SAFETY: a plain query.
            let done = fence_value(&self.fences[other]);
            crate::queues::sent(queue, self.signalled[other].load(Ordering::Acquire) > waited.max(done));
        }
        #[cfg(not(feature = "diagnostics"))]
        crate::queues::sent(queue, false);
        self.signal(submitted, queue)
    }

    /// [`Host::send_lists`] in groups: `lists` up to each of `ends` (places
    /// in `lists`, rising, each below its length) go to the queue with the
    /// fence signalled behind them, then the rest as `send_lists` sends
    /// them. The fence values behind the groups that `ends` closes, in
    /// order, and the value behind the last. A group's signal is reached
    /// once the card has run everything sent to the queue up to it: the
    /// mark from which a bottom-of-pipe write at the end of its last list
    /// counts ([`late_met`]).
    fn send_groups(
        &self,
        submitted: &mut [u64; 2],
        queue: usize,
        lists: &[Option<ID3D12CommandList>],
        ends: &[usize],
        cuts: &[usize],
    ) -> windows::core::Result<(Vec<u64>, u64)> {
        let mut marks = Vec::with_capacity(ends.len());
        let mut start = 0;
        for &end in ends {
            crate::cardzones::sending(self, queue);
            for group in crate::barriers::pieces(lists, start, end, cuts) {
                self.arc_execute(queue, group);
            }
            crate::queues::SENDS[queue][2].fetch_add(1, Ordering::Relaxed);
            marks.push(self.signal(submitted, queue)?);
            crate::queues::marked(queue);
            start = end;
        }
        // Keep the same signal count. Only the final piece closes the group.
        let mut tail = &lists[start..];
        for piece in crate::barriers::pieces(lists, start, lists.len(), cuts) {
            if piece.len() < tail.len() {
                crate::cardzones::sending(self, queue);
                self.arc_execute(queue, piece);
                tail = &tail[piece.len()..];
            }
        }
        let last = self.send_lists(submitted, queue, tail)?;
        Ok((marks, last))
    }

    // Diagnostic separation only. Keep every fence, group and queue order.
    // Separating execution scopes can change implicit promotion/decay and overlap.
    fn arc_execute(&self, queue: usize, lists: &[Option<ID3D12CommandList>]) {
        if queue == crate::queues::COMPUTE && crate::queues::true_compute() {
            self.fresh_addresses();
        }
        static ON: OnceLock<bool> = OnceLock::new();
        let separate = *ON.get_or_init(|| larp_core::config::active().arc_exec_boundaries.unwrap_or(false));
        if separate && lists.len() > 1 {
            static FIRST: std::sync::Once = std::sync::Once::new();
            FIRST.call_once(|| tracing::info!(queue, lists=lists.len(), "arc.exec separated"));
        }
        // Recorded lists are played into lists of the card's here. (Every signal of a queue is made under the submission
        // lock, which the caller holds: the next one is behind this send.)
        let now = (fence_value(&self.fences[queue]), self.signalled[queue].load(Ordering::Acquire) + 1);
        let joined = crate::onelist::join(&self.device, queue, lists, now);
        let lists = joined.as_deref().unwrap_or(lists);
        for group in lists.chunks(if separate { 1 } else { lists.len().max(1) }) {
            if arc_d3d_audit() {
                let cmds: Vec<_> = group.iter().flatten().map(|l| l.as_raw()).collect();
                tracing::info!(queue, ?cmds, separate, "arc.exec group");
            }
            // SAFETY: same closed lists on their original queue as send_lists.
            unsafe { self.queues[queue].ExecuteCommandLists(group) };
            crate::queues::SENDS[queue][1].fetch_add(1, Ordering::Relaxed);
            crate::cardzones::submitted(queue, group.len());
        }
    }

    /// geneva (2026-12-23, `compute_fresh`, on unless `0`): ahead of every send to a true
    /// compute queue, one page of a small buffer of ours is mapped anew on that queue.
    ///
    /// On the Arc 140T (driver 32.0.101.9261) a compute queue that stays busy goes on using where
    /// it last found an address, also after other memory was mapped there: by the graphics queue
    /// (`UpdateTileMappings`, other tiles of the same buffer), or by a buffer freed and another made
    /// at its address. Its next lists then read, and write, memory that is no longer theirs. Our
    /// own test: up to 473 million of its reads wrong in 7 s, none on a direct
    /// queue in its place, none with the queues in strict turns, none with this. It ended the card too:
    /// a compute list's command memory freed and made again stopped the card after 7 rounds, and
    /// not in 2,629 with this. A mapping asked of the queue itself has the driver look addresses up
    /// again there; it is ordered with the queue's lists and waits, so it runs behind the waits
    /// for what was mapped. About 20 us of the sending thread each.
    fn fresh_addresses(&self) {
        static PAGE: OnceLock<Option<(ID3D12Resource, ID3D12Heap)>> = OnceLock::new();
        static TURN: AtomicU64 = AtomicU64::new(0);
        const TILE: u64 = 64 << 10;
        let page = PAGE.get_or_init(|| {
            if larp_core::config::active().compute_fresh == Some(false) {
                tracing::info!("host queues: the compute queue's addresses are left as the driver keeps them (compute_fresh=0)");
                return None;
            }
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: TILE,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                ..Default::default()
            };
            let heap_desc = D3D12_HEAP_DESC {
                SizeInBytes: 2 * TILE,
                Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                Alignment: 0,
                Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
            };
            let mut resource: Option<ID3D12Resource> = None;
            let mut heap: Option<ID3D12Heap> = None;
            // SAFETY: plain object creation.
            let made = unsafe {
                self.device
                    .CreateReservedResource(&desc, D3D12_RESOURCE_STATE_COMMON, None, &mut resource)
                    .and_then(|()| self.device.CreateHeap(&heap_desc, &mut heap))
            };
            if let Err(e) = made {
                tracing::warn!("host queues: no page to map anew on the compute queue ({e}); it may use addresses the driver has moved");
                return None;
            }
            tracing::info!("host queues: one page is mapped anew on the compute queue ahead of each of its sends (compute_fresh)");
            let resource = resource?;
            name(&resource, || "the page mapped anew on the compute queue".to_owned());
            Some((resource, heap?))
        });
        let Some((resource, heap)) = page else { return };
        let coord = D3D12_TILED_RESOURCE_COORDINATE { X: 0, Y: 0, Z: 0, Subresource: 0 };
        let size = D3D12_TILE_REGION_SIZE { NumTiles: 1, UseBox: false.into(), ..Default::default() };
        let flag = D3D12_TILE_RANGE_FLAG_NONE;
        // (The heap's two tiles in turn: a mapping that changes nothing might be left out.)
        let offset = (TURN.fetch_add(1, Ordering::Relaxed) & 1) as u32;
        let count = 1u32;
        // SAFETY: our queue, a live reserved buffer of one tile and a heap of two; the arrays are
        // one entry each. Nothing reads or writes the buffer.
        unsafe {
            self.queues[crate::queues::COMPUTE].UpdateTileMappings(
                resource,
                1,
                Some(&raw const coord),
                Some(&raw const size),
                heap,
                1,
                Some(&raw const flag),
                Some(&raw const offset),
                Some(&raw const count),
                D3D12_TILE_MAPPING_FLAG_NONE,
            );
        }
        self.behind_the_page();
    }

    /// The flights of host queue `of` the card may still be running whose
    /// fence value is above `floor`, oldest first, by their parts ([`parts_above`]), each with what it
    /// touches (`None`: not known), given to `f` under the line's lock,
    /// with the value of `of`'s fence the other queue was told to wait for
    /// so far ([`Host::order`]). `None` if there are none.
    fn flights<R>(&self, of: usize, floor: u64, f: impl FnOnce(&[(u64, Option<&Touch>)], u64) -> R) -> Option<R> {
        let latest = self.signalled[of].load(Ordering::Acquire);
        let waited = self.waited.lock().unwrap_or_else(|e| e.into_inner())[crate::queues::other(of)];
        let done = fence_value(&self.fences[of]);
        let floor = floor.max(done);
        if latest <= floor {
            return None;
        }
        let line = line();
        let flights: Vec<(u64, Option<&Touch>)> = line
            .line
            .iter()
            .filter_map(|item| match item {
                Late::Run(flight) if flight.queue == of && flight.fence > floor => Some(flight),
                _ => None,
            })
            .flat_map(|flight| parts_above(flight.fence, flight.touch.as_deref(), floor))
            .collect();
        if flights.is_empty() {
            return None;
        }
        Some(f(&flights, waited))
    }

    /// Before a send of the layer's to the graphics queue (title bytes,
    /// textures, tile mappings, copies on the card): behind every compute
    /// flight in the air, as what the title's shaders read through views
    /// picked from a heap is not tracked. Counted as a send if `touches`
    /// says a flight names what it writes, else as could not tell, by the
    /// send's `kind` (a `SEND_` place of `crate::queues`). The send is
    /// marked for the compute queue's lists ([`Host::sends_signal`]).
    ///
    /// For the video planes (`SEND_OBJECT_TEXTURES`, textures with a resource object: what a flight does with one is
    /// tracked) only behind the last flight that names one, or whose uses are not known; test flag `planes_wide`: as the
    /// others. (24 Dec 2026: it had been in six versions that lost the card, and was taken out as a suspect;
    /// the next one lost it too without it. What did it was a table entry the card read half written,
    /// `crate::descriptor::host::aside`.)
    ///
    /// The bytes of a read-back object (`SEND_READBACK`) too (25 Dec 2026; test flag `sends_wide`: as the others): what
    /// writes one is a command or a declared range of a list, which names it, and what the title writes into one while a
    /// shader still reads it is a race on the console as well. The layer's own copy out of one behind the lists names it too.
    fn graphics_send(&self, kind: usize, touches: impl Fn(&Touch) -> bool) {
        self.sends_made.store(true, Ordering::Relaxed);
        let narrow = match kind {
            crate::queues::SEND_OBJECT_TEXTURES => !crate::trial::flag("planes_wide"),
            crate::queues::SEND_READBACK => !crate::trial::flag("sends_wide"),
            _ => false,
        };
        let decided = self.flights(crate::queues::COMPUTE, 0, |flights, waited| {
            let live: Vec<_> = flights.iter().filter(|f| f.0 > waited).collect();
            let named = live.iter().rev().find(|(_, t)| t.is_none_or(&touches)).map(|f| f.0);
            let latest = if narrow { named? } else { live.last()?.0 };
            Some((latest, named.is_some()))
        });
        if let Some(Some((latest, named))) = decided {
            let why = if named { crate::queues::WHY_SEND } else { crate::queues::WHY_UNTOLD };
            if arc_audit() { tracing::info!(kind, latest, named, "arc.send"); }
            if self.order_for(crate::queues::GRAPHICS, latest, why, || Some(format!("a send of ours of kind {kind}").into())) && !named {
                crate::queues::untold_send(kind);
            }
        }
    }

    /// After a submission's sends to the graphics queue (if it made any):
    /// the graphics queue's fence is signalled behind them, and the value is
    /// what every compute queue submission from here on goes behind
    /// ([`Host::compute_lists`]), whatever ran on the graphics queue after
    /// it.
    fn sends_signal(&self, submitted: &mut [u64; 2], late: bool) {
        if !self.sends_made.swap(false, Ordering::Relaxed) || !late {
            return;
        }
        match self.signal(submitted, crate::queues::GRAPHICS) {
            Ok(value) => self.sends_at.store(value, Ordering::Release),
            Err(e) => fail(format_args!("the sends to the graphics queue could not be followed by a signal ({e})")),
        }
    }

    /// Tile mappings of reserved buffers (`crate::sparse`) go to the
    /// graphics queue ahead of the submission's lists: `send` puts them on
    /// the queue it is given. With `unmaps` (mappings taken out) the queue
    /// goes behind every compute flight in the air first
    /// ([`Host::graphics_send`]): a list that holds nothing of the tiles
    /// may still run there. New mappings need no wait: nothing sent before
    /// them reaches their tiles. Either way the send is marked, so that every
    /// compute submission from here on goes behind it ([`Host::sends_signal`]).
    pub(crate) fn tiles_send(&self, unmaps: bool, send: impl FnOnce(&ID3D12CommandQueue)) {
        if unmaps {
            // Adapted from vanya890, LarpCity #2378 (bf9a1d7619). Copy->graphics
            // ordering is distinct from copies_behind_tiles in the reverse direction.
            static ON: OnceLock<bool> = OnceLock::new();
            if *ON.get_or_init(|| larp_core::config::active().arc_unmap_wait.unwrap_or(false)) {
                self.behind_copies(crate::queues::GRAPHICS);
                static FIRST: std::sync::Once = std::sync::Once::new();
                FIRST.call_once(|| tracing::info!(copy_fence = self.copy_sent.load(Ordering::Acquire), "arc.unmap ordered"));
            }
            self.graphics_send(crate::queues::SEND_TILES, |_| false);
        } else {
            self.sends_made.store(true, Ordering::Relaxed);
        }
        crate::submitzones::host(|| send(&self.queues[crate::queues::GRAPHICS]));
    }

    /// A send mapped chunks of the pieces' buffers on the graphics queue
    /// (`crate::sparse::send`, under the submission lock): a fence of
    /// their own is signalled behind them there, for the copy queue
    /// ([`Host::copies_behind_tiles`]). The queues' own fences are left to
    /// the submissions.
    pub(crate) fn geometry_tiles_sent(&self) {
        let value = self.tiles_sent.load(Ordering::Relaxed) + 1;
        // SAFETY: our queue and a fence of ours.
        if let Err(e) = unsafe { self.queues[crate::queues::GRAPHICS].Signal(&self.tiles_fence, value) } {
            fail(format_args!("the tile mappings' fence could not be signalled on the graphics queue ({e})"));
        }
        self.tiles_sent.store(value, Ordering::Relaxed);
    }

    /// The copy queue runs nothing sent to it from here on before the
    /// graphics queue has mapped every chunk of the pieces' buffers whose
    /// mapping was sent to it so far: a wait on the copy queue for the mappings' fence,
    /// unless it waits for that much already or the fence has reached it.
    /// Under the submission lock, as the sends are. No queue waits for
    /// what is sent after its own wait: the fence's signal is on the
    /// graphics queue before this wait is on the copy queue, and a host
    /// queue's wait for the copy queue ([`Host::behind_copies`]) is for a
    /// signal the copy queue got before or gets behind this.
    fn copies_behind_tiles(&self) {
        // (The mappings are ahead of them on their queue.)
        if !crate::queues::copies_apart() {
            return;
        }
        let value = self.tiles_sent.load(Ordering::Relaxed);
        if value <= self.tiles_waited.load(Ordering::Relaxed) {
            return;
        }
        self.tiles_waited.store(value, Ordering::Relaxed);
        // SAFETY: a plain query.
        if unsafe { self.tiles_fence.GetCompletedValue() } >= value {
            return;
        }
        // SAFETY: our queue and a fence of ours, at a value whose signal is
        // on the graphics queue.
        if let Err(e) = unsafe { self.copy_queue.Wait(&self.tiles_fence, value) } {
            fail(format_args!("the copy queue could not be told to wait for the tile mappings ({e})"));
        }
        if arc_audit() { tracing::info!(value, "arc.wait copy-behind-tiles"); }
        crate::pieces::copies_waited();
    }

    /// The title's waits put a submission to host queue `queue` behind the
    /// flights `after` names (per host queue, [`Host::execute_late`]): the
    /// other queue's fence value its work is behind by the title's waits,
    /// this one's or an earlier one's on the same queue. What is above it
    /// on the other queue the title left unordered against this submission.
    fn title_ordered(&self, queue: usize, after: [u64; 2]) -> u64 {
        let other = after[crate::queues::other(queue)];
        self.ordered[queue].fetch_max(other, Ordering::AcqRel).max(other)
    }

    /// Before a graphics queue submission's lists (what they touch `g`) go
    /// to the card: behind each compute flight in the air they share
    /// something with ([`meet`]), behind every compute flight if the
    /// layer takes a texture a flight may read through a view picked from
    /// a heap to a copy layout ([`untold`]), and behind a compute flight
    /// whose copy back takes a texture to a copy layout that the lists may
    /// reach so ([`bracketed`]). `floor` is the compute queue's fence value
    /// the title's waits put them behind ([`Host::title_ordered`]); `runs`, the lists, for the log.
    fn graphics_lists(&self, g: &Touch, floor: u64, runs: &[&HostList]) {
        use crate::queues::{COMPUTE, GRAPHICS};
        let Some((shared, untold, what)) =
            self.flights(COMPUTE, floor, |flights, waited| across(GRAPHICS, g, flights, waited, floor))
        else {
            return;
        };
        self.order_for(GRAPHICS, shared, crate::queues::WHY_SHARED, || what.map(|what| what.said(runs)));
        if let Some((latest, found)) = untold {
            let waited = self.order(GRAPHICS, latest, crate::queues::WHY_UNTOLD);
            crate::queues::untold_textures(GRAPHICS, found, waited);
        }
    }

    /// Before a compute queue submission's lists (what they touch `c`) go
    /// to the card: behind what they need of the graphics queue, and no
    /// more. One wait, for the furthest of
    /// - `title`, the graphics queue's fence value behind the list that
    ///   ends at the bottom-of-pipe write that met the title's value waits
    ///   before them (the flight's own if the write did not end its list);
    /// - with `setup` (a title list with a wait for earlier work), all sent
    ///   to the graphics queue so far;
    /// - the layer's last sends ([`Host::sends_signal`]): its own, or an
    ///   earlier submission's;
    /// - each graphics flight in the air they share something with
    ///   ([`meet`]), every one if the layer takes a texture a flight may
    ///   read through a view picked from a heap to a copy layout
    ///   ([`untold`]), and one whose copy back takes a texture to a copy
    ///   layout that the lists may reach so ([`bracketed`]);
    ///
    /// counted for the reason that asked the furthest (the title's first on
    /// a tie, then a setup list's, the sends', what both touch). `floor` is
    /// the graphics queue's fence value the title's waits put them behind
    /// ([`Host::title_ordered`]); `runs`, the lists, for the log.
    fn compute_lists(&self, c: &Touch, title: u64, floor: u64, setup: bool, runs: &[&HostList]) {
        use crate::queues::{COMPUTE, GRAPHICS};
        let mut need = (title, crate::queues::WHY_TITLE);
        let mut raise = |value: u64, why: usize| {
            if value > need.0 {
                need = (value, why);
            }
        };
        if setup {
            raise(self.signalled[GRAPHICS].load(Ordering::Acquire), crate::queues::WHY_SETUP);
        }
        raise(self.sends_at.load(Ordering::Acquire), crate::queues::WHY_SEND);
        let (mut found, mut what) = ([0; 2], None);
        if let Some((shared, untold, first)) = self.flights(GRAPHICS, floor, |flights, waited| across(COMPUTE, c, flights, waited, floor)) {
            raise(shared, crate::queues::WHY_SHARED);
            what = first;
            if let Some((latest, textures)) = untold {
                raise(latest, crate::queues::WHY_UNTOLD);
                found = textures;
            }
        }
        let (value, why) = need;
        if arc_audit() && value > 0 {
            tracing::info!(title, setup, floor, value, why, untold = found[0], bracketed = found[1], "arc.compute");
        }
        let says = || what.filter(|_| why == crate::queues::WHY_SHARED).map(|what| what.said(runs));
        let waited = self.order_for(COMPUTE, value, why, says) && why == crate::queues::WHY_UNTOLD;
        if found != [0; 2] {
            crate::queues::untold_textures(COMPUTE, found, waited);
        }
    }

    /// A compute queue submission's lists go behind the relay's last fetch
    /// of card copies' pieces on the graphics queue ([`RELAY_FETCH`]), if
    /// the card has not run it: a wait on the relay's own fence. Called
    /// with [`QUEUE_ORDER`] held up to the lists' `ExecuteCommandLists`, so
    /// that a fetch is either behind them (it waits for every compute flight
    /// sent before it) or ahead of them. (Not in the card's clock's waits:
    /// the compute queue counts as running while it stands there.)
    fn behind_fetch(&self) {
        let mark = {
            let mut mark = RUNTIME.relay_fetch.lock().unwrap_or_else(|e| e.into_inner());
            match mark.as_mut() {
                Some(m) if m.told < m.value => {
                    m.told = m.value;
                    Some((m.fence.clone(), m.value))
                }
                _ => None,
            }
        };
        let Some((fence, value)) = mark else { return };
        // SAFETY: a plain query.
        if fence_value(&fence) >= value {
            return;
        }
        // SAFETY: our queue and the relay's fence, at a value whose signal
        // is on the graphics queue.
        if let Err(e) = unsafe { self.queues[crate::queues::COMPUTE].Wait(&fence, value) } {
            fail(format_args!("the compute queue could not be told to wait for the relay's fetch ({e})"));
        }
        arc_wait(crate::queues::COMPUTE, value, crate::queues::WHY_FETCH);
        crate::queues::waited(crate::queues::COMPUTE, crate::queues::WHY_FETCH);
        crate::cardzones::behind(crate::queues::COMPUTE, crate::cardzones::WAIT_FETCH);
    }

    /// geneva (28 Dec 2026, `crate::turns::apart`): `runs`, a submission to the graphics queue that the title has behind the
    /// compute queue's fence value `upto`, begins with the few lists that read the water: how many those are, how far the
    /// lists behind them may go ahead of them, and the compute queue's value that is enough for those. None: as the title
    /// has it.
    ///
    /// What goes ahead uses nothing the lists it passes write, and nothing the water writes, as far as the layer tracks
    /// it; nor may either turn a texture's layout that the other names ([`Uses::tie`]). A list that stores a value stays, with
    /// all behind it, and one that waits for earlier work.
    pub(crate) fn apart(&self, runs: &[&HostList], upto: u64) -> Option<(usize, usize, u64)> {
        use crate::queues::COMPUTE;
        use crate::turns::{self, Went};
        let of = |i: usize| runs[i].steps();
        // (Asked for every submission: most do not begin so.)
        let (head, _) = turns::apart(runs.len(), of, |_| false)?;
        if upto == 0 || fence_value(&self.fences[COMPUTE]) >= upto {
            turns::went(Went::NoWater);
            return None;
        }
        // The compute flights up to there by their parts, oldest first: all goes behind what stands before the first of the
        // water, and behind the last that holds any other work, as the title has it; what the others use is not to be written
        // ahead of them, nor read where they write it. (The shadows' culling is such other work: it has mostly run when the
        // drawing queue gets here. In 249 timed frames of a street the stand of 2.65 ms a frame is 2.34 shorter so,
        // and would be gone without the wait for the culling.)
        let (mut behind, mut water, mut whole) = (0, Uses::default(), false);
        {
            let line = line();
            for item in &line.line {
                let Late::Run(f) = item else { continue };
                if f.queue != COMPUTE {
                    continue;
                }
                let parts = f.touch.as_deref().unwrap_or_default();
                if parts.is_empty() || f.order.is_empty() {
                    // (Not known.)
                    (behind, water, whole) = (f.fence, Uses::default(), false);
                    continue;
                }
                let mut held = parts.iter().map(|_| (0u8, Uses::default())).collect::<Vec<_>>();
                let mut part = 0;
                for list in f.order.iter().map(|&i| f.lists[i].host()) {
                    let (steps, uses) = &mut held[part.min(parts.len() - 1)];
                    *steps |= list.steps();
                    uses.turned.extend(list.turned());
                    uses.stores.add(list);
                    part += usize::from(list.ends_at_write());
                }
                let mut from = parts[0].1.from;
                for ((mark, touch), (steps, uses)) in parts.iter().zip(held) {
                    if from >= upto {
                        break;
                    }
                    from = *mark;
                    whole |= steps & turns::WATER != 0;
                    if !whole || steps & !turns::WATER != 0 {
                        (behind, water, whole) = (*mark, Uses::default(), false);
                        continue;
                    }
                    water.turned.extend(uses.turned);
                    water.stores.join(uses.stores);
                    let into = &mut water.touch;
                    for (&key, used) in &touch.textures {
                        into.textures.entry(key).or_insert(TexUse { write: false, bracket: false }).write |= used.write || used.bracket;
                    }
                    for (to, of) in
                        [(&mut into.reads, &touch.reads), (&mut into.writes, &touch.writes), (&mut into.steps, &touch.steps)]
                    {
                        for (&key, ranges) in of {
                            to.entry(key).or_default().extend_from_slice(ranges);
                        }
                    }
                }
            }
        }
        if !whole || behind >= upto {
            turns::went(Went::NoWater);
            return None;
        }
        let into = &mut water.touch;
        for ranges in into.reads.values_mut().chain(into.writes.values_mut()).chain(into.steps.values_mut()) {
            *ranges = crate::shadow::joined(std::mem::take(ranges));
        }
        water.stores = water.stores.tidied();
        // (Of the ripples themselves none may be one that keeps its place: all go behind the street.)
        let own = |l: &&HostList| l.keeps_place().or_else(|| crate::query::any(l).then_some("a query"));
        if let Some(why) = runs[..head].iter().find_map(own) {
            turns::stayed(&format!("{why} among the ripples"));
            turns::went(Went::Nothing);
            return None;
        }
        let ripples = Uses::of(&runs[..head]);
        let ties = |lists: &[&HostList]| {
            let theirs = Uses::of(lists);
            ripples.tie(&theirs).or_else(|| water.tie(&theirs))
        };
        let alone = |i: usize| {
            let stores = || (!runs[i].deferred().writes.is_empty()).then_some("a value stored behind its work");
            runs[i].keeps_place().or_else(stores).map(Tie::Alone)
        };
        let parted = turns::apart(runs.len(), of, |i| alone(i).is_some());
        // (All of them at once first: in most frames none uses anything.)
        let parted = match parted {
            Some((head, end)) if ties(&runs[head..end]).is_some() => {
                turns::apart(end, of, |i| ties(&runs[i..=i]).is_some())
            }
            parted => parted,
        };
        // For the log: what the first of those that stay does so for.
        let stays = match parted {
            Some((_, end)) => Some(end).filter(|&end| end < runs.len()),
            None => (head..runs.len()).find(|&i| alone(i).is_some() || ties(&runs[i..=i]).is_some()),
        };
        if let Some(why) = stays.and_then(|i| alone(i).or_else(|| ties(&runs[i..=i]))) {
            turns::stayed(&why.said(runs));
        }
        let Some((head, end)) = parted else {
            turns::went(Went::Nothing);
            return None;
        };
        turns::went(Went::Apart(end - head));
        Some((head, end, behind))
    }

    /// geneva (28 Dec 2026, `crate::turns::sorting`): `runs`, a submission to the compute queue, has the wind and behind it the
    /// light under water, which the drawing queue stands for next: where the wind begins, where the light stands and the place
    /// behind what goes with it. None: there is no such row, or the two are tied to each other.
    pub(crate) fn sorting(&self, runs: &[&HostList]) -> Option<(usize, usize, usize)> {
        use crate::turns::{self, Sorted};
        let row = turns::sorting(runs.len(), |i| runs[i].steps(), |i| runs[i].ends_at_write())?;
        let (wind, sorts, end) = row;
        let tied = self.tied(&runs[wind..sorts], &runs[sorts..end]);
        turns::sorted_how(if tied.is_some() { Sorted::Tied } else { Sorted::Row });
        if let Some(why) = tied {
            turns::tied_by(&why);
            return None;
        }
        Some(row)
    }

    /// Why the lists `a` and `b` of one of the title's queues have to keep their order, as far as the layer can tell (none:
    /// they need not): they use something in common that one of them writes or whose layout one turns ([`Uses::tie`]),
    /// store a value into one place, or one waits for earlier work, was sent before, or is part of a query.
    pub(crate) fn tied(&self, a: &[&HostList], b: &[&HostList]) -> Option<Box<str>> {
        let alone = |l: &&HostList| l.keeps_place().or_else(|| crate::query::any(l).then_some("a query"));
        let why = if let Some(why) = a.iter().chain(b).find_map(alone) {
            Tie::Alone(why)
        } else if a.iter().any(|x| b.iter().any(|y| x.writes_with(y))) {
            Tie::Alone("a value each stores into one place")
        } else {
            Uses::of(a).tie(&Uses::of(b))?
        };
        Some(why.said(&a.iter().chain(b).copied().collect::<Vec<_>>()))
    }

    /// geneva (28 Dec 2026): the light under water goes past `runs`, the wind, which the title has before it: what the drawing
    /// queue is given behind the light's value is compared with it ([`Host::after_passed`]).
    pub(crate) fn goes_past(&self, runs: &[&HostList]) {
        *PASSED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Uses::of(runs));
    }

    /// geneva (30 Dec 2026): `runs`, the wind by itself, is about to go to the compute queue behind that queue's value `from`:
    /// what it uses is kept for the light under water that comes behind it ([`Host::past_sent`]). Its number.
    pub(crate) fn wind_goes(&self, runs: &[&HostList], from: u64) -> u64 {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let alone = runs.iter().any(|l| l.keeps_place().is_some() || crate::query::any(l));
        let went = (!alone).then(|| WindWent { number, from, to: 0, uses: Uses::of(runs), values: value_places(runs) });
        *WIND_WENT.lock().unwrap_or_else(|e| e.into_inner()) = went;
        number
    }

    /// The one of this number went, and `to` is the queue's value behind it.
    pub(crate) fn wind_went(&self, number: u64, to: u64) {
        let mut went = WIND_WENT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(went) = went.as_mut().filter(|w| w.number == number) {
            went.to = to;
        }
    }

    /// `runs`, the light under water by itself, is about to be run by the drawing queue, and the wind was sent to the compute
    /// queue before: where that is the last that queue was given (its value signalled last is `sent`) and the two are not tied
    /// ([`Host::tied`]), the queue's values before and behind the wind. The light goes behind the first alone, and what the
    /// drawing queue is given behind it is compared with the wind ([`Host::after_passed`]).
    pub(crate) fn past_sent(&self, runs: &[&HostList], sent: u64) -> Result<(u64, u64), crate::turns::Waits> {
        use crate::turns::Waits;
        let went = WIND_WENT.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or(Waits::NoWind)?;
        if runs.iter().any(|l| l.keeps_place().is_some() || crate::query::any(l)) {
            return Err(Waits::Tied);
        }
        let values = went.passed_by(&Uses::of(runs), &value_places(runs), sent)?;
        *PASSED.lock().unwrap_or_else(|e| e.into_inner()) = Some(went.uses);
        Ok(values)
    }

    /// The first of `runs` that uses something of what the light went past last ([`Uses::tie`]); none of them does: none.
    pub(crate) fn after_passed(&self, runs: &[&HostList]) -> Option<usize> {
        let passed = PASSED.lock().unwrap_or_else(|e| e.into_inner());
        let passed = passed.as_ref()?;
        passed.tie(&Uses::of(runs))?;
        Some(runs.iter().position(|&l| passed.tie(&Uses::of(&[l])).is_some()).unwrap_or(0))
    }

    /// The value signalled last on the fence of host queue `queue`, and the one its card has reached.
    pub(crate) fn sent_and_reached(&self, queue: usize) -> (u64, u64) {
        (self.signalled[queue].load(Ordering::Acquire), fence_value(&self.fences[queue]))
    }

    /// A queue's submission with [`late`]: the host lists `lists`, taken
    /// from the title's, go to the card in `order` on host queue `queue`
    /// (`crate::queues`), behind the flights whose fence values `after`
    /// names per host queue (the title's value waits before them met by
    /// those flights' bottom-of-pipe writes), and are not waited for.
    /// They join the line of flights and are settled, with the others in
    /// the air, at the next point where what they do can be observed
    /// ([`late`] lists those points); their host lists are reset and kept
    /// for reuse then, as a queue does for the lists it ran.
    pub(crate) fn execute_late(&self, lists: Vec<crate::list::Detached>, order: Vec<usize>, queue: usize, after: [u64; 2]) {
        if order.is_empty() {
            crate::list::recycle(lists, &order);
            return;
        }
        // The profiler's zones of what is done here around the submission.
        let _zones = crate::submitzones::enter(crate::submitzones::Place::Join);
        late_threads();
        let sent = {
            let runs: Vec<&HostList> = order.iter().map(|&i| lists[i].host()).collect();
            self.submit(&runs, true, false, queue, after)
        };
        let Some((submitted, sent)) = sent else {
            // (Not reached: a submission sent ahead always comes back.)
            crate::list::recycle(lists, &order);
            return;
        };
        let most = {
            let mut line = line();
            let Line { line: items, written, by_copy, lists: flying, .. } = &mut *line;
            join_ranges(
                written,
                sent.back
                    .iter()
                    .flat_map(|(_, ranges)| ranges.iter().copied())
                    .chain(sent.backs.iter().copied())
                    .chain(closed_in_line(&sent.closed).map(|(_, a, b)| (a, b))),
            );
            join_copy_ranges(
                by_copy,
                sent.back
                    .iter()
                    .flat_map(|(shadow, ranges)| {
                        let owner = std::sync::Arc::as_ptr(shadow) as usize;
                        ranges.iter().map(move |&(a, b)| (owner, a, b))
                    })
                    .chain(sent.backs.iter().map(|&(a, b)| (0, a, b)))
                    .chain(closed_in_line(&sent.closed)),
            );
            in_air_changed(written, by_copy);
            *flying += order.len();
            items.push(Late::Run(Flight {
                number: sent.number,
                queue: sent.queue,
                fence: sent.fence,
                lists,
                order,
                card: sent.card,
                back: sent.back,
                closed: sent.closed,
                backs: sent.backs,
                touch: sent.touch,
                layers: sent.layers,
                sent_at: sent.sent_at,
                put: std::time::Instant::now(),
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes, mark)| Late::Write(at, what, bytes, mark)));
            *flying >= LATE_MOST
        };
        RUNTIME.late_stats[0].fetch_add(1, Ordering::Relaxed);
        RUNTIME.relay_moved.notify_one();
        crate::submitzones::to(crate::submitzones::Place::Most);
        if most {
            // Until there are fewer, not until there are none.
            relay_wait(WHY_MOST, |line| line.lists < LATE_MOST);
        } else {
            RUNTIME.line_moved.notify_one();
        }
        // (The lists of landed flights are reset by the lander, which each
        // landing wakes: not here, on the thread the frame waits for, nor
        // on the relay, whose landings every settle waits for.)
        drop(submitted);
    }

    /// Runs `list`, a closed list of frame generation's
    /// (`crate::dlssfg`), on the graphics queue, behind everything sent to
    /// it so far, and signals `fence` with `value` behind it. The list
    /// reads the texture the title presents and textures of the caller's
    /// own, and writes those and the swap chain's buffer: nothing a flight
    /// lands, so it is no flight and nothing settles for it.
    pub(crate) fn run_own(&self, list: &ID3D12GraphicsCommandList, fence: &ID3D12Fence, value: u64) -> windows::core::Result<()> {
        // SAFETY: a closed list, our queue and the caller's fence.
        unsafe {
            self.queues[crate::queues::GRAPHICS].ExecuteCommandLists(&[Some(list.cast()?)]);
            crate::cardzones::submitted(crate::queues::GRAPHICS, 1);
            self.queues[crate::queues::GRAPHICS].Signal(fence, value)?;
        }
        self.card_sent(crate::queues::GRAPHICS);
        Ok(())
    }

    /// Sends `list`, a closed list of ours (the present's copy), as a
    /// flight ([`late`]): not waited for, settled with the
    /// others. The caller keeps the list and does not reset it before the
    /// submission whose number comes back has finished ([`FINISHED`]); 0 if
    /// it ran and was waited for after all.
    fn execute_own(&self, list: &HostList) -> u64 {
        late_threads();
        let Some((submitted, sent)) = self.submit(&[list], true, true, crate::queues::GRAPHICS, [0; 2]) else {
            return 0;
        };
        let number = sent.number;
        {
            let mut line = line();
            let Line { line: items, written, by_copy, lists: flying, .. } = &mut *line;
            join_ranges(
                written,
                sent.back
                    .iter()
                    .flat_map(|(_, ranges)| ranges.iter().copied())
                    .chain(sent.backs.iter().copied())
                    .chain(closed_in_line(&sent.closed).map(|(_, a, b)| (a, b))),
            );
            join_copy_ranges(
                by_copy,
                sent.back
                    .iter()
                    .flat_map(|(shadow, ranges)| {
                        let owner = std::sync::Arc::as_ptr(shadow) as usize;
                        ranges.iter().map(move |&(a, b)| (owner, a, b))
                    })
                    .chain(sent.backs.iter().map(|&(a, b)| (0, a, b)))
                    .chain(closed_in_line(&sent.closed)),
            );
            in_air_changed(written, by_copy);
            *flying += 1;
            items.push(Late::Run(Flight {
                number,
                queue: sent.queue,
                fence: sent.fence,
                lists: Vec::new(),
                order: Vec::new(),
                card: sent.card,
                back: sent.back,
                closed: sent.closed,
                backs: sent.backs,
                touch: sent.touch,
                layers: sent.layers,
                sent_at: sent.sent_at,
                put: std::time::Instant::now(),
            }));
            items.extend(sent.writes.into_iter().map(|(at, what, bytes, mark)| Late::Write(at, what, bytes, mark)));
        }
        RUNTIME.late_stats[0].fetch_add(1, Ordering::Relaxed);
        RUNTIME.line_moved.notify_one();
        RUNTIME.relay_moved.notify_one();
        drop(submitted);
        number
    }

    /// Waits until the thread that lands flights ([`relay_worker`]) has
    /// landed everything in the air ([`late`]) and nothing is being landed.
    /// Every point that settled the flights comes here, so each still sees
    /// title memory, fences and bottom-of-pipe values as after a settle.
    /// `submitted` is the submission lock's value (held by the caller; the
    /// landing thread never takes it); `why` one of the `WHY_` places.
    /// Nothing happens if nothing flies.
    fn settle(&self, _submitted: &mut [u64; 2], why: usize) {
        if !late() {
            return;
        }
        let _zone = larp_tracy::zone!("settle: every flight landed", "why {why}");
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::RelayWait);
        relay_wait(why, |line| line.line.is_empty() && !line.settling);
    }

}
