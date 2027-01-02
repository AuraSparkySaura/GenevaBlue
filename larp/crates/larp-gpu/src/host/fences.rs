/// Read the completed prefix without changing the device-removal sentinel.
fn fence_value(fence: &ID3D12Fence) -> u64 {
    // SAFETY: the borrowed interface is live and the query takes no caller storage.
    unsafe { fence.GetCompletedValue() }
}

/// The flights in `line`, oldest first.
fn flights_of(line: &Line) -> Vec<&Flight> {
    line.line
        .iter()
        .filter_map(|l| match l {
            Late::Run(flight) => Some(flight),
            _ => None,
        })
        .collect()
}

/// Says `flights` (oldest first, the order they land in; each host queue
/// runs its own in that order): their numbers, then each one's lists in
/// the order they run, each with its
/// pipelines (the title's programs it binds, and of the layer's own passes
/// the host ray-tracing builds and position copies) and, for the
/// first `noted` flights in a diagnostics build, the commands it noted
/// (`d3d12_dred`). `what` heads every line; `error` says them as
/// errors, else as warnings.
/// geneva (2026-12-11): a landing of `flights` at `landed` (all done on the card): when their time
/// on the card, from the later of the first one's putting in the line and the previous landing, is
/// `slow_flight_ms` or more (default 400; 0: off), their lists' pipelines are said (warnings,
/// the first 60 such landings). One run had frames of 1.7 to 6.2 s on the card outdoors, which
/// the card times could not place.
fn slow_flights(flights: &[&Flight], landed: std::time::Instant) {
    use std::sync::atomic::AtomicU64;
    static LIMIT: OnceLock<u64> = OnceLock::new();
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    static SAID: AtomicU64 = AtomicU64::new(0);
    let limit = *LIMIT.get_or_init(|| {
        let ms = larp_core::config::active().slow_flight_ms.unwrap_or(400);
        tracing::info!(ms, "flights this long or longer on the card are named with their pipelines (slow_flight_ms; 0 off)");
        ms
    });
    let before = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(landed);
    let Some(first) = flights.first() else { return };
    if limit == 0 {
        return;
    }
    let start = match before {
        Some(b) if b > first.put => b,
        _ => first.put,
    };
    let ms = landed.saturating_duration_since(start).as_millis() as u64;
    if ms >= limit && SAID.fetch_add(1, Ordering::Relaxed) < 60 {
        say_flights(flights, &format!("slow flight on the card, {ms} ms (slow_flight_ms)"), 0, false);
    }
}

fn say_flights(flights: &[&Flight], what: &str, noted: usize, error: bool) {
    macro_rules! say {
        ($($t:tt)*) => {
            if error { tracing::error!($($t)*) } else { tracing::warn!($($t)*) }
        };
    }
    let numbers: Vec<u64> = flights.iter().map(|f| f.number).collect();
    say!("{what}: {} flights, oldest first (the order they land in): submissions {numbers:?}", flights.len());
    for (i, f) in flights.iter().enumerate() {
        #[cfg(not(feature = "diagnostics"))]
        let _ = noted;
        // A queue runs its flights in order: it stands in its first one, and what comes after it is not begun.
        if what == "unfinished" && flights[..i].iter().any(|before| before.queue == f.queue) {
            say!("{what}, submission {} ({} queue, fence {}): {} lists", f.number, crate::queues::name(f.queue), f.fence, f.order.len());
            continue;
        }
        for (k, &n) in f.order.iter().enumerate() {
            let Some(list) = f.lists.get(n).map(crate::list::Detached::host) else { continue };
            let pipelines = list.pipelines.lock().unwrap_or_else(|e| e.into_inner()).clone();
            #[cfg(feature = "diagnostics")]
            let notes = list.notes.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(feature = "diagnostics")]
            let count = format!("{} commands noted, ", notes.len());
            #[cfg(not(feature = "diagnostics"))]
            let count = "";
            say!(
                "{what}, submission {} ({} queue, fence {}), list {n} ({} of {} as they run){}: {count}pipelines {pipelines:?}",
                f.number,
                crate::queues::name(f.queue),
                f.fence,
                k + 1,
                f.order.len(),
                crate::marks::state(list.mark.load(Ordering::Relaxed))
            );
            #[cfg(feature = "diagnostics")]
            if i < noted {
                for note in notes.iter().take(400) {
                    say!("{what}, submission {}, list {n} command: {}", f.number, note.0.chars().take(6000).collect::<String>());
                }
            }
        }
    }
}

/// The flights the card has not finished, as the line holds
/// them now, each with its lists' pipelines and host queue, and the first
/// one's noted commands (each host queue runs its flights in order, so the
/// card stands in that one or in the first of the other queue's). Said
/// when a wait for the card does not end ([`wait_card`]).
fn unfinished_flights() {
    // (Not waited for: whoever holds it may wait for the one that asks here.)
    let Ok(line) = RUNTIME.line.try_lock() else {
        tracing::warn!("unfinished: the line of flights is locked");
        return;
    };
    let flights = flights_of(&line);
    if flights.is_empty() {
        tracing::warn!("unfinished: no flight in the line");
        return;
    }
    say_flights(&flights, "unfinished", 1, false);
}

/// The rest of a wait for the card that already took long, in
/// 1 s slices; a removed host device ends the run here. With vkd3d-proton's
/// fault report or breadcrumbs on (`VKD3D_CONFIG=fault`, `breadcrumbs`) a
/// removed device's fences stay where they were (its `command.c`,
/// `d3d12_device_removed_unblocks_fences`), so the wait would never end.
fn wait_long(event: HANDLE, what: &str) {
    loop {
        // SAFETY: an event of ours.
        if unsafe { WaitForSingleObject(event, 1000) } != windows::Win32::Foundation::WAIT_TIMEOUT {
            return;
        }
        // SAFETY: a plain query.
        if let Some(host) = host()
            && unsafe { host.device.GetDeviceRemovedReason() }.is_err()
        {
            fail(format_args!("host GPU device removed while {what} waited for the card"));
        }
    }
}

/// Waits for `event`, which the card sets at a fence value. A wait
/// of more than 10 s is said (once per wait, and
/// again when it ends): a title that stops making frames with no other
/// line then shows whether the card is what it waits for (a shader that
/// does not end, a fence nothing signals) or not; a removed device found
/// after that ends the run ([`wait_long`]).
fn wait_card(event: HANDLE, what: &'static str) {
    let _noted = crate::stall::doing(crate::stall::Doing::CardWait, 0);
    let started = std::time::Instant::now();
    // SAFETY: an event of ours.
    if unsafe { WaitForSingleObject(event, 10_000) } != windows::Win32::Foundation::WAIT_TIMEOUT {
        return;
    }
    tracing::warn!(what, "card wait: not ended after 10 s");
    unfinished_flights();
    wait_long(event, what);
    tracing::warn!(what, ms = started.elapsed().as_millis() as u64, "card wait: ended after all");
}


/// A frame may cover a submission whose signals have not yet been sent.
/// The prefix guards that tail, and the three fences guard published work.
pub(crate) fn return_progress() -> (crate::slotfree::Progress, crate::slotfree::Progress) {
    use crate::slotfree::Progress;
    let mut sent = Progress { prefix: started(), ..Progress::default() };
    let mut done = Progress { prefix: finished(), ..Progress::default() };
    if let Some(Some(h)) = RUNTIME.host.get() {
        sent.lanes = [
            h.signalled[0].load(Ordering::Acquire),
            h.signalled[1].load(Ordering::Acquire),
            h.copy_sent.load(Ordering::Acquire),
        ];
        done.lanes = [fence_value(&h.fences[0]), fence_value(&h.fences[1]), fence_value(&h.copy_fence)];
    }
    (sent, done)
}
