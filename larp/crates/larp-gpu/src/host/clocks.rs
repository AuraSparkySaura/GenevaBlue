/// What [`CARD_CLOCK_US`] is measured with.
struct CardClock {
    /// A fence per host queue.
    fences: [ID3D12Fence; 2],
    /// The host's own fence per host queue ([`Host::fences`]), which a
    /// queue's wait for the other names.
    host: [ID3D12Fence; 2],
    /// The copy queue's own fence ([`Host::behind_copies`]).
    copies: ID3D12Fence,
    state: Mutex<ClockState>,
    /// Per queue: a signal was sent.
    sent: [std::sync::Condvar; 2],
    /// Per queue: a wait for the other queue was put on it.
    waits: [std::sync::Condvar; 2],
}

/// A wait put on a host queue, for the clock.
struct Stand {
    /// The signals sent on the queue's clock fence before the wait.
    before: u64,
    /// The value it waits for: of the other queue's host fence, or for `WHY_COPIES` of the copy queue's.
    value: u64,
    /// A `WHY_` place of `crate::queues`.
    why: usize,
    /// What it is for in words, where that is known ([`Host::order_for`]).
    says: Option<Box<str>>,
}

/// A stand of host queue `queue` at a wait put on it for `why`, over 4 ms: named in the log, twice a second at most and
/// 2,000 times in a run.
fn long_stand(queue: usize, why: usize, us: u64, says: Option<&str>) {
    static SAID: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
    let now = now_us();
    let [last, times] = &SAID;
    if us < 4000 || now.saturating_sub(last.load(Ordering::Relaxed)) < 500_000 || times.fetch_add(1, Ordering::Relaxed) >= 2000 {
        return;
    }
    last.store(now, Ordering::Relaxed);
    tracing::info!(queue, why, ms = us / 1000, "host queues: a long stand: {}", says.unwrap_or("not said"));
}

/// [`CardClock`]'s state.
struct ClockState {
    /// Signals sent so far on each queue's fence.
    sent: [u64; 2],
    /// Per queue, since when the card has reached its last signal (`None`
    /// while something sent to it is not run).
    idle: [Option<std::time::Instant>; 2],
    /// While both are idle: since when, and what [`worked`] said then.
    none: Option<(std::time::Instant, u64)>,
    /// Per queue, the waits put on it and not yet watched, oldest first.
    waits: [std::collections::VecDeque<Stand>; 2],
    /// Per queue, while it stands at a wait for the other queue (what was
    /// sent to it before the wait has run, the other has not reached the
    /// wait's value): since when.
    held: [Option<std::time::Instant>; 2],
    /// While both have something sent and not run and neither stands at a
    /// wait for the other: since when.
    both: Option<std::time::Instant>,
}

/// After a change of a queue's idle or held time: starts or ends the
/// stretch in which both queues run something ([`ClockState::both`]).
fn clock_both(state: &mut ClockState) {
    let on = (0..2).all(|q| state.idle[q].is_none() && state.held[q].is_none());
    if on {
        state.both.get_or_insert_with(std::time::Instant::now);
    } else if let Some(since) = state.both.take() {
        RUNTIME.card_clock_us[3].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// The clock's second thread for host queue `queue`: for each wait for the
/// other queue put on it, in order, notes from when the queue stands at
/// the wait (what was sent before it has run) until the other queue has
/// reached the wait's value; and the same of its waits for the copy queue, for
/// the sums by reason alone (`crate::queues::stood`).
fn card_clock_held(clock: &'static CardClock, queue: usize) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return;
    };
    let reached = |fence: &ID3D12Fence, value: u64| {
        // SAFETY: a plain query; the fence and this thread's event.
        unsafe {
            if fence.GetCompletedValue() < value && fence.SetEventOnCompletion(value, event).is_ok() {
                WaitForSingleObject(event, INFINITE);
            }
        }
    };
    let other = crate::queues::other(queue);
    loop {
        let Stand { before, value, why, says } = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
            loop {
                if let Some(wait) = state.waits[queue].pop_front() {
                    break wait;
                }
                state = clock.waits[queue].wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        reached(&clock.fences[queue], before);
        let copies = why == crate::queues::WHY_COPIES;
        let awaited = if copies { &clock.copies } else { &clock.host[other] };
        // SAFETY: a plain query.
        if unsafe { awaited.GetCompletedValue() } >= value {
            continue;
        }
        let since = std::time::Instant::now();
        if !copies {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            state.held[queue] = Some(since);
            clock_both(&mut state);
        }
        reached(awaited, value);
        let us = since.elapsed().as_micros() as u64;
        crate::queues::stood(queue, why, us);
        long_stand(queue, why, us, says.as_deref());
        if copies {
            continue;
        }
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(since) = state.held[queue].take() {
            RUNTIME.card_clock_us[4 + queue].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
        }
        clock_both(&mut state);
    }
}

// SAFETY: fences (free-threaded) behind a lock.
unsafe impl Send for CardClock {}
// SAFETY: as above.
unsafe impl Sync for CardClock {}

/// The clock's thread for host queue `queue`: waits for the newest signal
/// sent to it and notes when the card got there with nothing newer behind
/// it.
fn card_clock_watch(clock: &'static CardClock, queue: usize) {
    // SAFETY: a plain event of our own.
    let Ok(event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return;
    };
    let other = crate::queues::other(queue);
    let mut seen = 0;
    loop {
        let target = {
            let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
            let _noted = crate::stall::doing(crate::stall::Doing::Idle, 0);
            while state.sent[queue] == seen {
                state = clock.sent[queue].wait(state).unwrap_or_else(|e| e.into_inner());
            }
            state.sent[queue]
        };
        // SAFETY: the clock's fence and this thread's event.
        unsafe {
            if clock.fences[queue].SetEventOnCompletion(target, event).is_ok() {
                WaitForSingleObject(event, INFINITE);
            }
        }
        seen = target;
        let mut state = clock.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.sent[queue] == target && state.idle[queue].is_none() {
            let now = std::time::Instant::now();
            state.idle[queue] = Some(now);
            clock_both(&mut state);
            if state.idle[other].is_some() {
                state.none = Some((now, worked()));
            }
        }
    }
}

/// Presents sent ahead ([`late`]), since the last frame-rate line: how many
/// earlier ones the card had not finished at each, how long the swap
/// chain's `Present` took, and how long after that call the present's own
/// flight landed (the card had copied the frame to the back buffer). For
/// the question of how far the title's frames run ahead of the picture.
#[derive(Default)]
struct PresentsAhead {
    /// Presents in the air by the submission they flew as, and when their
    /// `Present` returned.
    flying: std::collections::VecDeque<(u64, std::time::Instant)>,
    presents: u64,
    /// Earlier presents in the air at a present: summed, the most.
    air: (u64, u64),
    /// `Present` calls, microseconds: summed, the longest.
    call: (u64, u64),
    /// From `Present` returning to the flight landing, microseconds:
    /// landings, summed, the longest.
    land: (u64, u64, u64),
}


impl PresentsAhead {
    fn track(&mut self, flown: u64, finished: u64) {
        // The copy can land while Present is blocked. Waiting for the next
        // completion in that case would charge another frame to this one.
        if flown <= finished {
            self.land.0 += 1;
        } else {
            self.flying.push_back((flown, std::time::Instant::now()));
        }
    }
}

#[test]
fn a_copy_finished_during_present_has_no_wait_after_present_returns() {
    let mut p = PresentsAhead::default();
    p.track(3, 3);
    p.track(4, 6);
    assert_eq!(p.land, (2, 0, 0));
    assert!(p.flying.is_empty());
    p.track(7, 6);
    assert_eq!(p.flying.len(), 1);
    assert_eq!(p.flying[0].0, 7);
}

fn presents_ahead() -> std::sync::MutexGuard<'static, Option<PresentsAhead>> {
    RUNTIME.presents_ahead.lock().unwrap_or_else(|e| e.into_inner())
}

/// A present sent ahead as submission `flown`, with `air` earlier ones not
/// finished, whose `Present` took `call`.
fn present_ahead(flown: u64, air: u64, call: std::time::Duration) {
    let mut p = presents_ahead();
    let p = p.get_or_insert_with(PresentsAhead::default);
    let us = call.as_micros() as u64;
    p.presents += 1;
    p.air = (p.air.0 + air, p.air.1.max(air));
    p.call = (p.call.0 + us, p.call.1.max(us));
    // Read under the same lock as presents_landed so the notification
    // cannot slip between checking completion and joining the queue.
    p.track(flown, RUNTIME.finished.load(Ordering::Acquire));
}

/// Submissions up to `last` have landed: the presents among them.
fn presents_landed(last: u64) {
    crate::steady::late::landed(last);
    crate::pacer::landed(last);
    let mut p = presents_ahead();
    let Some(p) = p.as_mut() else { return };
    while let Some(&(flown, since)) = p.flying.front() {
        if flown > last {
            break;
        }
        p.flying.pop_front();
        let us = since.elapsed().as_micros() as u64;
        p.land = (p.land.0 + 1, p.land.1 + us, p.land.2.max(us));
    }
}

/// For the frame-rate line: [`PresentsAhead`].
fn presents_ahead_line() {
    let (presents, air, call, land) = {
        let mut guard = presents_ahead();
        let Some(p) = guard.as_mut() else { return };
        if p.presents == 0 && p.land.0 == 0 {
            return;
        }
        (
            std::mem::take(&mut p.presents),
            std::mem::take(&mut p.air),
            std::mem::take(&mut p.call),
            std::mem::take(&mut p.land),
        )
    };
    let n = presents.max(1) as f64;
    if crate::presentgaps::on() {
        tracing::info!(
            "presentation: {presents} calls, {} earlier copies pending at most, Present mean {:.2} ms, max {:.2} ms, \
             {} copies completed, time after Present mean {:.2} ms, max {:.2} ms",
            air.1, call.0 as f64 / n / 1000.0, call.1 as f64 / 1000.0,
            land.0, land.1 as f64 / land.0.max(1) as f64 / 1000.0, land.2 as f64 / 1000.0
        );
        return;
    }
    tracing::debug!(
        "presents sent ahead: {} since the last line; earlier presents the card had not finished at each: {:.2} on \
         average, {} at most; the swap chain's Present call {:.2} ms on average, {:.1} ms the longest; from that call \
         to the present's flight landing {:.1} ms on average, {:.1} ms the longest ({} landed)",
        presents,
        air.0 as f64 / n,
        air.1,
        call.0 as f64 / n / 1000.0,
        call.1 as f64 / 1000.0,
        land.1 as f64 / land.0.max(1) as f64 / 1000.0,
        land.2 as f64 / 1000.0,
        land.0,
    );
}

/// For the frame-rate line: [`CARD_CLOCK_US`] per frame, `ms` being the
/// frame's time. Returns the card's busy share by this count, in percent.
fn card_clock_line(frames: f64, ms: f64) -> f64 {
    let [idle, behind, stood, both, graphics, compute] =
        RUNTIME.card_clock_us.each_ref().map(|c| c.swap(0, Ordering::Relaxed) as f64 / 1000.0 / frames);
    let busy = if ms > 0.0 { (100.0 * (1.0 - idle / ms)).clamp(0.0, 100.0) } else { 0.0 };
    if crate::presentgaps::on() {
        tracing::info!(
            "queue times per real frame: nothing queued {idle:.2} ms, submission thread waiting {stood:.2} ms, \
             both queues ready {both:.2} ms, graphics waiting {graphics:.2} ms, compute waiting {compute:.2} ms"
        );
        if let Some(line) = crate::queues::stood_line(frames) {
            tracing::info!("{line}");
        }
        tracing::info!("{}", crate::queues::sends_line(frames));
        if let Some(line) = crate::submitzones::spent_line(frames) {
            tracing::info!("{line} ({behind:.2} ms of the time with nothing queued was while a submission was being made)");
        }
        if let Some(line) = crate::texevents::makers_line(frames) {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::prio::line() {
            tracing::info!("{line}");
        }
        if let Some(line) = crate::prio::turns_line(frames) {
            tracing::info!("{line}");
        }
    }
    tracing::debug!(
        "the card's clock per frame: nothing of ours queued {idle:.1} ms (the card about {:.0}% busy by this count), \
         {behind:.1} ms of that while the submitting thread was working (the card idle behind us), the rest while the title \
         had not submitted; the submitting thread stood waiting for the card {stood:.1} ms; both host queues had \
         something of ours to run, neither standing at a wait for the other, {both:.1} ms; standing at a wait for \
         the other queue: the graphics queue {graphics:.1} ms, the compute queue {compute:.1} ms",
        busy
    );
    busy
}





/// The process's private bytes (around the making of lists).
#[cfg(feature = "diagnostics")]
pub(crate) fn private_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c.PagefileUsage as u64
}

/// The process's private memory that is in the PC's physical memory (the
/// performance panel's RAM row). The private bytes are not that on
/// Windows: they count every page committed, touched or not, and whatever
/// else the system charges to the process's commit. Windows reports the
/// private working set in the longer form of the counters
/// (`PROCESS_MEMORY_COUNTERS_EX2`, Windows 10 22H2 on); a system that
/// fills only the short form leaves the field 0, or refuses the longer
/// one, and the private bytes stand in: an older Windows, and Wine, whose
/// private bytes are the anonymous memory resident or swapped out, so the
/// same thing already.
pub(crate) fn private_resident() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    /// `PROCESS_MEMORY_COUNTERS_EX2`: `cb`, the page faults, six sizes
    /// (the working set's and the quotas'), `PagefileUsage`, its peak and
    /// `PrivateUsage`, `PrivateWorkingSetSize`, `SharedCommitUsage`.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        _page_faults: u32,
        _before: [usize; 6],
        pagefile: usize,
        _between: [usize; 2],
        private_working_set: usize,
        _shared_commit: u64,
    }
    let mut c = Counters { cb: size_of::<Counters>() as u32, ..Default::default() };
    // SAFETY: our own process; the structure begins as the short form does
    // and `cb` says its whole size, which is what the call may fill.
    let filled = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb) } != 0;
    if filled && c.private_working_set != 0 {
        return c.private_working_set as u64;
    }
    // The short form, which every system fills.
    c = Counters { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: as above; the short form is the structure's beginning, up
    // to the peak of `PagefileUsage`.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast(), c.cb) };
    c.pagefile as u64
}

/// geneva: what the system has promised this process of its memory (the private bytes), and what of it
/// is in memory ([`private_resident`]).
pub(crate) fn private_memory() -> [u64; 2] {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: a structure of plain numbers, our own process, and the size said is the structure's.
    let promised = unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        K32GetProcessMemoryInfo(GetCurrentProcess(), &raw mut c, c.cb);
        c.PagefileUsage as u64
    };
    [promised, private_resident()]
}

