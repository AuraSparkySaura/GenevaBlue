impl Host {
    /// A list for the sends ahead of a submission ([`Host::small_send`]
    /// and the others), open on one of this thread's allocators: one whose
    /// submission has finished, or a new one. [`keep_small`] keeps it once
    /// it is closed and sent.
    fn small_list(&self) -> Option<Small> {
        self.small_list_of(crate::allocators::DIRECT, false)
    }

    /// [`Host::small_list`] of `kind` (`crate::allocators`); `among`: it is sent in one submission with the title's
    /// lists (`crate::onelist`), not by itself.
    fn small_list_of(&self, kind: usize, among: bool) -> Option<Small> {
        let among = among && crate::onelist::wanted(kind);
        let of_kind = |list: &ID3D12GraphicsCommandList| {
            // SAFETY: a plain query.
            let compute = unsafe { list.GetType() } == D3D12_COMMAND_LIST_TYPE_COMPUTE;
            compute == (kind == crate::allocators::COMPUTE) && crate::onelist::is(list) == among
        };
        let finished = RUNTIME.finished.load(Ordering::Acquire);
        let kept = {
            let mut pool = RUNTIME.small_lists.lock().unwrap_or_else(|e| e.into_inner());
            // Those whose submission has finished give their allocators back.
            for (_, lease, ..) in pool.iter_mut().filter(|(n, ..)| *n <= finished) {
                *lease = None;
            }
            pool.iter().position(|(n, _, l, ..)| *n <= finished && of_kind(l)).map(|i| pool.swap_remove(i).2)
        };
        let list = match kept {
            Some(list) => list,
            None if among => self.among_list(kind)?,
            None => self.closed_list(kind)?,
        };
        match crate::submitzones::host(|| crate::allocators::open(kind, &list)) {
            Ok(lease) => Some((lease, list)),
            Err(e) => {
                tracing::warn!(error = %e, "submissions: a list sent ahead of one did not open");
                None
            }
        }
    }

    /// A list of ours with the title's wait for earlier work as
    /// `crate::barriers::sync_wait` records it, for a title list submitted
    /// again with no reset since ([`Repeat`]): one of the small lists, kept
    /// until submission `number` has finished, so that no list is sent
    /// again while it may be on the card. `None` where no list could be
    /// had, the wait not be recorded or the list not be closed.
    fn sync_list(&self, number: u64, kind: usize) -> Option<ID3D12CommandList> {
        let (lease, list) = self.small_list_of(kind, true)?;
        crate::cardzones::layer(&list, false, "layer: title's waits for earlier work, recorded again");
        let recorded = crate::barriers::sync_on(&list).is_ok();
        // (A list not sent is not closed for the card's times: they are
        // not read.)
        if recorded {
            crate::cardzones::layer_close(&list);
        }
        // SAFETY: an open list of ours; closed also where nothing was
        // recorded, as a list kept is.
        let closed = unsafe { list.Close() }.is_ok();
        let out = if recorded && closed { list.cast().ok() } else { None };
        keep_small(number, (lease, list), Vec::new());
        out
    }

    /// The lists that make the triangles of submission `number`'s `runs` (`crate::plain::rows`), and those that clamp
    /// their records (`crate::indirect::rows`), put into `lists` where `says` has each row's first go; `firsts` and
    /// `ends`, places in `lists`, move with what they name.
    #[allow(clippy::type_complexity)]
    fn rows_ahead(
        &self,
        number: u64,
        queue: usize,
        runs: &[&HostList],
        (says, asks): (&[(crate::plain::Says, usize)], &[crate::indirect::Asks]),
        (lists, firsts, ends): (&mut Vec<Option<ID3D12CommandList>>, &mut [usize], &mut [usize]),
    ) {
        let none = || vec![None; runs.len()];
        let triangles = if says.iter().any(|(s, _)| s.has) {
            let said: Vec<_> = says.iter().map(|(s, _)| *s).collect();
            // (Known memory written by a list of the row, where a later one's models have their records.)
            let over = |first: usize, this: usize| {
                let mut wrote = asks[first..this].iter().flat_map(|a| a.stored.iter());
                let triangles = runs[this].plain();
                let reads = triangles.natives.reads();
                !reads.is_empty() && wrote.any(|w| reads.iter().any(|r| r.0 < w.1 && w.0 < r.1))
            };
            crate::plain::rows(&said, over)
        } else {
            none()
        };
        let records = if asks.iter().any(|a| !a.reads.is_empty()) { crate::indirect::rows(asks) } else { none() };
        // geneva (27 Dec 2026): each row's place in the index memory all rows share, worked out in the order they are
        // sent in, not the order they are recorded in below (`crate::native::places`).
        static ONE_PLACE: crate::trial::Quick = crate::trial::Quick::new("one_index_place");
        let mut asked: Vec<Option<u32>> = vec![None; runs.len()];
        for ((s, _), row) in says.iter().zip(&triangles) {
            if let Some(first) = *row
                && s.models
            {
                asked[first] = Some(asked[first].unwrap_or(0).saturating_add(s.room));
            }
        }
        let spans = crate::native::places(&asked, ONE_PLACE.on());
        // (From the last on: the places before it stay as they are.)
        for first in (0..runs.len()).rev() {
            for (rows, clamps) in [(&triangles, false), (&records, true)] {
                if rows[first] != Some(first) {
                    continue;
                }
                let row: Vec<&HostList> = (first..runs.len()).filter(|&i| rows[i] == Some(first)).map(|i| runs[i]).collect();
                let at = says[first].1;
                // (A list the title gives twice in a submission reads at its first run what is made again for its
                // second: that step stays behind the first.)
                let early = !row.iter().any(|l| runs[..first].iter().any(|r| std::ptr::eq(*r, *l)));
                let made = if clamps {
                    self.records_ahead(number, (first, queue), &row, early)
                } else {
                    self.triangles_ahead(number, (first, queue), &row, early, spans[first])
                };
                lists.insert(at, Some(made));
                crate::plain::moved_by_one(at, first, firsts, ends);
            }
        }
    }

    /// The records of `row`, lists of submission `number`, clamped in one list of ours that runs just before the
    /// first of them, its place `run` on host queue `queue` (`crate::indirect::rows`); `early`: it may be played
    /// ahead of draws before it (`crate::onelist::step`).
    fn records_ahead(&self, number: u64, (run, queue): (usize, usize), row: &[&HostList], early: bool) -> ID3D12CommandList {
        let Some((lease, list)) = row.first().and_then(|l| self.small_list_of(l.kind, true)) else {
            fail(format_args!("no host list for the records clamped ahead of a row of lists"));
        };
        crate::cardzones::layer(&list, false, "layer: indirect records clamped ahead of a row of lists");
        // (One the title gives twice in a submission is one list: looked at once, its lock taken once.)
        let mut seen = std::collections::HashSet::new();
        let row: Vec<&HostList> = row.iter().copied().filter(|l| seen.insert(std::ptr::from_ref(*l))).collect();
        let of_each: Vec<_> = row.iter().map(|l| l.records()).collect();
        let recorded = crate::indirect::record_rows(&list, &of_each);
        if early {
            crate::onelist::step(&list, false);
        }
        crate::cardzones::layer_close(&list);
        if let Some(zone) = crate::cardzones::layer_taken(&list) {
            crate::cardzones::layer_at(zone, run, queue);
        }
        // SAFETY: an open list of ours.
        match recorded.and_then(|()| unsafe { list.Close() }).and_then(|()| list.cast()) {
            Ok(out) => {
                keep_small(number, (lease, list), Vec::new());
                out
            }
            Err(e) => fail(format_args!("the records clamped ahead of a row of lists did not record ({e})")),
        }
    }

    /// The triangles of `row`, lists of submission `number`, in one list of ours that runs just before the first
    /// of them, its place `run` on host queue `queue` (`crate::plain::rows`): one wait ahead and one behind.
    /// `early`: it may be played ahead of draws before it, unless a program of it reads textures, whose layouts the
    /// stops between may change.
    fn triangles_ahead(
        &self,
        number: u64,
        (run, queue): (usize, usize),
        row: &[&HostList],
        early: bool,
        span: crate::native::Span,
    ) -> ID3D12CommandList {
        let Some((lease, list)) = row.first().and_then(|l| self.small_list_of(l.kind, true)) else {
            fail(format_args!("no host list for the triangles made ahead of a row of lists"));
        };
        crate::cardzones::layer(&list, false, "layer: triangles made ahead of a row of lists");
        // (One the title gives twice in a submission is one list: made once, its lock taken once.)
        let mut seen = std::collections::HashSet::new();
        let row: Vec<&HostList> = row.iter().copied().filter(|l| seen.insert(std::ptr::from_ref(*l))).collect();
        let lists: Vec<_> = row.iter().map(|l| l.plain()).collect();
        let now = (number, RUNTIME.finished.load(Ordering::Acquire));
        let recorded = crate::native::Row::of(lists.iter().map(|l| &l.natives), now, span).and_then(|models| {
            let models = models.map(|m| crate::native::pool().map(|pool| (m, pool)).ok_or_else(windows::core::Error::empty)).transpose()?;
            let textures = || row.iter().zip(&lists).any(|(l, passes)| !l.ahead_runs.load(Ordering::Relaxed) && passes.textures());
            if early && !textures() {
                crate::onelist::step(&list, models.as_ref().is_some_and(|(m, _)| m.shared()));
            }
            crate::barriers::buffers_on(&list)?;
            if let Some((m, pool)) = &models {
                m.begin(&list, pool)?;
            }
            for (l, passes) in row.iter().zip(&lists) {
                if !l.ahead_runs.load(Ordering::Relaxed) {
                    passes.record(&list);
                }
            }
            if let Some((m, pool)) = &models {
                m.record(&list, pool)?;
            }
            crate::barriers::made_ahead(&list, models.is_some(), true)?;
            if let Some((m, pool)) = &models
                && m.records()
            {
                crate::native::counts_back(&list, pool, now)?;
            }
            Ok(())
        });
        drop(lists);
        crate::cardzones::layer_close(&list);
        if let Some(zone) = crate::cardzones::layer_taken(&list) {
            crate::cardzones::layer_at(zone, run, queue);
        }
        // SAFETY: an open list of ours.
        match recorded.and_then(|()| unsafe { list.Close() }).and_then(|()| list.cast()) {
            Ok(out) => {
                keep_small(number, (lease, list), Vec::new());
                out
            }
            Err(e) => fail(format_args!("the triangles ahead of a row of lists did not record ({e})")),
        }
    }

    /// Ahead of submission `number`'s lists, and of the card's other copies
    /// ([`Host::card_before`]): the bytes of taken buffers of the
    /// write-combined heap and of buffer objects waiting to go up to their
    /// copies (`crate::shadow::owned_sends`, `crate::wcheap`,
    /// `crate::bufobj`).
    ///
    /// Buffer objects' and taken buffers' go to the copy queue
    /// ([`Host::copy_send`]), in the order they were taken, and order
    /// neither host queue: every host submission from this one on goes
    /// behind them ([`Host::behind_copies`]). Each was taken at the title's
    /// event for its bytes (a write lock's close, initial data, a use under
    /// an open lock), into a buffer of its own in the card's memory. On the
    /// console a CPU write there is seen by all GPU work that has not run, so
    /// the title itself keeps lists still to run from depending on those
    /// bytes as they were: a buffer object no shader writes (it leaves the
    /// class otherwise), and a taken ring member is written by the CPU again
    /// only once the lists of its last use are behind the title's latency
    /// limit, their async work joined to the graphics queue.
    /// Nothing the layer's own work in a list does reads or writes
    /// these copies (their shader writes are not declared, compared or
    /// copied back).
    ///
    /// A readback object's (`crate::copyback`) stays on the graphics queue
    /// behind the last compute flight the card may still run that names it: the layer copies
    /// it back behind its writers, and no rule of the title's read so far
    /// orders a CPU write into it against that ([`Host::graphics_send`]).
    fn small_send(&self, number: u64) {
        let _zone = larp_tracy::zone!("small_send");
        let owned = if crate::shadow::owned_sends_waiting() { crate::shadow::owned_sends(number) } else { Vec::new() };
        if owned.is_empty() {
            return;
        }
        let (owned, up): (Vec<_>, Vec<_>) = owned.into_iter().partition(|send| send.copy.readback().is_some());
        if !up.is_empty() {
            let copies: Vec<CopyUp> = up
                .iter()
                .map(|send| CopyUp {
                    class: if send.copy.uploaded() { CopyClass::Object } else { CopyClass::Taken },
                    to: send.copy.buffer.clone(),
                    from: send.upload.clone(),
                    offset: send.offset,
                    at: 0,
                    len: send.len,
                })
                .collect();
            self.copy_send(number, &copies);
            // Until this submission has finished (it is counted started),
            // whose queue runs behind the copies: the copies they go into,
            // and the upload buffers of their own (an arena's piece is kept
            // by its arena until then).
            for send in up {
                if send.own_buffer() {
                    retire(send.upload);
                }
                retire(send.copy);
            }
        }
        if owned.is_empty() {
            return;
        }
        self.graphics_send(crate::queues::SEND_READBACK, |t| owned.iter().any(|send| t.names(std::sync::Arc::as_ptr(&send.copy) as usize)));
        let Some((lease, list)) = self.small_list() else {
            fail(format_args!("no host list to send readback objects' bytes up"));
        };
        crate::cardzones::layer(&list, true, "layer: readback objects' bytes up");
        // SAFETY: the list's last submission finished; live buffers (held
        // with the list until this one has).
        let sent = unsafe {
            (|| -> windows::core::Result<()> {
                // What shaders of submissions before wrote, first.
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
                // In the order they were made: a later one holds later bytes, and waits for the one before it into
                // the same object.
                let mut filled = std::collections::BTreeSet::new();
                for send in &owned {
                    if !filled.insert(std::sync::Arc::as_ptr(&send.copy) as usize) {
                        crate::barriers::sync_on(&list)?;
                        filled.clear();
                        filled.insert(std::sync::Arc::as_ptr(&send.copy) as usize);
                    }
                    list.CopyBufferRegion(&send.copy.buffer, 0, &send.upload, send.offset, send.len);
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
            fail(format_args!("readback objects' bytes could not be sent up ({e})"));
        }
        self.card_sent(crate::queues::GRAPHICS);
        let mut held: Vec<std::sync::Arc<crate::shadow::Shadow>> = Vec::new();
        for send in owned {
            // Until this submission has finished (it is counted started);
            // an arena's piece is kept by its arena until then.
            if send.own_buffer() {
                retire(send.upload);
            }
            held.push(send.copy);
        }
        keep_small(number, (lease, list), held);
    }

}
