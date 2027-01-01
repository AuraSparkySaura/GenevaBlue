
/// The entries kept.
const TRAIL_MOST: usize = 96;

/// Microseconds since the first call.
pub(crate) fn now_us() -> u64 {
    static EPOCH: OnceLock<std::time::Instant> = OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// The calling thread, as the log's other lines name threads.
pub(crate) fn thread_id() -> u32 {
    // SAFETY: a plain query.
    unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
}

/// Notes something done to the host's objects ([`TRAIL`]).
pub(crate) fn trail(what: impl FnOnce() -> String) {
    let entry = (now_us(), thread_id(), what());
    let mut trail = RUNTIME.trail.lock().unwrap_or_else(|e| e.into_inner());
    if trail.len() >= TRAIL_MOST {
        trail.pop_front();
    }
    trail.push_back(entry);
}


fn submitting(phase: u64, lists: usize) {
    if phase != 0 {
        // SAFETY: a plain query.
        SUBMITTER.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
    }
    RUNTIME.submitting[1].store(lists as u64, Ordering::Relaxed);
    RUNTIME.submitting[2].store(now_us(), Ordering::Relaxed);
    RUNTIME.submitting[0].store(phase, Ordering::Relaxed);
}

/// When the submission being prepared began and how long it has been under way, in microseconds; none is
/// ([`crate::freeze`]).
pub(crate) fn sending_for() -> Option<(u64, u64)> {
    let since = RUNTIME.submitting[2].load(Ordering::Relaxed);
    (RUNTIME.submitting[0].load(Ordering::Relaxed) == 1).then(|| (since, now_us().saturating_sub(since)))
}

/// The thread that prepared a submission last ([`submitter`]).
static SUBMITTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The thread that sends to the card now or did last (0: none yet). While a submission is under way it holds the
/// submission lock.
pub(crate) fn submitter() -> u32 {
    SUBMITTER.load(Ordering::Relaxed)
}

/// How far the card is on each of the host's queues: the value signalled last and the one it has reached.
fn card_now() -> String {
    let Some(host) = host() else { return String::new() };
    let at = |queue| match host.sent_and_reached(queue) {
        (_, u64::MAX) => format!("{} queue: the card is lost", crate::queues::name(queue)),
        (sent, reached) => format!("{} queue at {reached} of {sent}", crate::queues::name(queue)),
    };
    format!("; {}, {}", at(crate::queues::GRAPHICS), at(crate::queues::COMPUTE))
}

/// What the submitting thread is doing now and for how long (the stall
/// observer's report, `crate::stall::say`).
pub(crate) fn submitting_now() -> String {
    let phase = match RUNTIME.submitting[0].load(Ordering::Relaxed) {
        0 => "between submissions",
        1 => "preparing a submission",
        2 => "waiting for the card to run a submission",
        _ => "copying back what a submission wrote",
    };
    format!(
        "the submitting thread ({}) is {phase} (of {} lists) for {:.1} ms{}",
        submitter(),
        RUNTIME.submitting[1].load(Ordering::Relaxed),
        now_us().saturating_sub(RUNTIME.submitting[2].load(Ordering::Relaxed)) as f64 / 1000.0,
        card_now()
    )
}

/// What was going on when the host device went: whether a submission was
/// on the card, the pipeline creations running,
/// and the trail.
pub(crate) fn removal_context() -> String {
    use std::fmt::Write;
    let now = now_us();
    let ms = |at: u64| now.saturating_sub(at) as f64 / 1000.0;
    let phase = RUNTIME.submitting[0].load(Ordering::Relaxed);
    // Submissions sent ahead ([`late`]) run on the card whatever the
    // submitting thread is doing.
    let open = RUNTIME.started.load(Ordering::Relaxed).saturating_sub(RUNTIME.finished.load(Ordering::Relaxed));
    let card = match (phase, open) {
        (2, _) => String::new(),
        (_, 0) => " (nothing of ours was running on the card)".to_owned(),
        (_, n) => format!(" ({n} submissions started and not finished)"),
    };
    let phase = match phase {
        0 => "between submissions",
        1 => "preparing a submission",
        2 => "waiting for the card to run a submission",
        _ => "copying back what a submission wrote",
    };
    let mut text = format!(
        "the submitting thread was {phase}{card}, of {} lists, for {:.1} ms; {}; objects let go at once {} and after a running submission {}; submissions started {} finished {}, the last {:.1} ms before; the graphics kernel says: {}",
        RUNTIME.submitting[1].load(Ordering::Relaxed),
        ms(RUNTIME.submitting[2].load(Ordering::Relaxed)),
        crate::pipeline::removal_note(),
        RUNTIME.retirements[0].load(Ordering::Relaxed),
        RUNTIME.retirements[1].load(Ordering::Relaxed),
        RUNTIME.started.load(Ordering::Relaxed),
        RUNTIME.finished.load(Ordering::Relaxed),
        ms(RUNTIME.finished_at.load(Ordering::Relaxed)),
        kernel_says(),
    );
    let _ = write!(
        text,
        "; root views given zeros since the start: {} constants nothing holds, {} left without an address",
        crate::draw::ZERO_CONSTANTS.load(Ordering::Relaxed),
        crate::draw::NO_ADDRESS.load(Ordering::Relaxed),
    );
    let _ = write!(
        text,
        "; waits for a memory value passed at a present without being met since the start: {}",
        crate::queue::UNMET.load(Ordering::Relaxed),
    );
    let trail = RUNTIME.trail.lock().unwrap_or_else(|e| e.into_inner());
    let _ = write!(text, "; the last {} things done, newest last:", trail.len());
    for (at, thread, what) in trail.iter() {
        let _ = write!(text, "\n  {:.1} ms before, thread {thread}: {what}", ms(*at));
    }
    text
}

/// Says [`removal_context`] in the log, once: called by whoever finds the
/// host device removed. Then the flights still in the line, with their
/// lists' pipelines (those the relay took out of it to land are said
/// where it finds the removal, [`Host::relay_land`]); not waited for if
/// another thread holds the line.
pub(crate) fn log_removal_context() {
    // (0: not said, 1: being said, 2: said. Whoever finds the loss second ends the process: on 24 December that cut
    // the report off before its first line. So it waits for the first, 4 s at most.)
    static SAID: AtomicU32 = AtomicU32::new(0);
    if SAID.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
        for _ in 0..400 {
            if SAID.load(Ordering::Acquire) == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        return;
    }
    tracing::error!("device removal: {}", removal_context());
    SAID.store(2, Ordering::Release);
    let line = match RUNTIME.line.try_lock() {
        Ok(line) => line,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            tracing::error!("device removal: the line of flights sent ahead was held by another thread; its flights are not said");
            return;
        }
    };
    let flights = flights_of(&line);
    if !flights.is_empty() {
        say_flights(&flights, "in the line at the removal", 0, true);
    }
}





/// The thread that holds the submission lock starts (`on`) or stops
/// working; whether it worked until now.
fn working(on: bool) -> bool {
    let now = now_us() + 1;
    let since = RUNTIME.working[1].swap(if on { now } else { 0 }, Ordering::Relaxed);
    if since != 0 {
        RUNTIME.working[0].fetch_add(now.saturating_sub(since), Ordering::Relaxed);
    }
    since != 0
}

/// [`WORKING`] as of now: microseconds worked so far.
fn worked() -> u64 {
    let since = RUNTIME.working[1].load(Ordering::Relaxed);
    let now = if since != 0 { (now_us() + 1).saturating_sub(since) } else { 0 };
    RUNTIME.working[0].load(Ordering::Relaxed) + now
}

/// The thread that holds the submission lock stood waiting for the card
/// from `since` until now ([`CARD_CLOCK_US`]).
fn stood(since: std::time::Instant) {
    RUNTIME.card_clock_us[2].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
}

