/// At the submission of `list` (its steps, `crate::host`): its watched
/// executions get their submission and frame, their constants' bytes now.
pub(crate) fn submitted(list: &HostList) {
    if !on() {
        return;
    }
    let ordinal = crate::host::started();
    let in_submission = {
        let mut s = lock(&IN_SUBMISSION);
        if s.0 != ordinal {
            *s = (ordinal, 0);
        }
        s.1 += 1;
        s.1 - 1
    };
    let Some(mut execs) = lock(&PENDING).as_mut().and_then(|p| p.remove(&list.id())) else {
        return;
    };
    let frame = crate::queue::presented() + 1;
    let folder = session_folder();
    for e in &mut execs {
        e.submission = ordinal;
        e.in_submission = in_submission;
        e.frame = frame;
        for k in &mut e.consts {
            let mut now = vec![0u8; k.size as usize];
            k.submit = crate::host::read_title(k.address as *const u8, &mut now).then_some(now);
        }
        // A toggle's execution after its session ended goes with the ring's.
        e.toggle &= folder.is_some();
    }
    if let Some(folder) = &folder {
        with_alloc(|a| {
            let mut set = |dest: &Dest| {
                if let Dest::Pool { chunk, offset, .. } = *dest
                    && let Some(entry) = a.chunks.get_mut(chunk).and_then(|ch| ch.entries.iter_mut().find(|e| e.offset == offset))
                {
                    entry.ordinal = Some(ordinal);
                    entry.path = Some(folder.join(format!("f{frame}-{}", entry.tail)));
                }
            };
            for e in &execs {
                for t in &e.copies {
                    if let Outcome::Copied(d) = &t.outcome {
                        set(d);
                    }
                }
                for k in &e.consts {
                    if let Ok(d) = &k.card {
                        set(d);
                    }
                }
            }
        });
    }
    let keep = RING_FRAMES;
    let mut frames = lock(&FRAMES);
    for e in execs {
        let into = if e.toggle { &mut frames.toggle } else { &mut frames.ring };
        let f = frame_in(into, frame);
        if e.full {
            f.execs.push(e);
        } else {
            match f.counted.iter_mut().find(|c| c.0 == e.program) {
                Some(c) => {
                    c.1 += 1;
                    c.3 = ordinal;
                }
                None => f.counted.push((e.program, 1, ordinal, ordinal)),
            }
        }
    }
    while frames.ring.len() > keep + 1 {
        frames.ring.pop_front();
    }
}

/// The title's frame heaps flipped (`crate::heapfeed::flipped`).
pub(crate) fn flip() {
    if !on() {
        return;
    }
    let ordinal = crate::host::started();
    let frame = crate::queue::presented() + 1;
    let mut frames = lock(&FRAMES);
    let into = if TOGGLE.load(Relaxed) { &mut frames.toggle } else { &mut frames.ring };
    frame_in(into, frame).flips.push(ordinal);
}

/// The submission ordinal at the title's present, before the host's.
static PRESENT_AT: AtomicU64 = AtomicU64::new(0);

/// At the title's present, before anything of it is sent.
pub(crate) fn present_begins() {
    if on() {
        PRESENT_AT.store(crate::host::started(), Relaxed);
    }
}

// ----------------------------------------------------------------------------
// Keys and triggers

/// F8 (the toggle) pressed, for the next present.
static TOGGLE_ASKED: AtomicBool = AtomicBool::new(false);
/// Continuous recording is on.
static TOGGLE: AtomicBool = AtomicBool::new(false);

/// The recorder's key was pressed (`larp_hle`'s input, F8): start or
/// stop continuous recording.
pub fn key() {
    TOGGLE_ASKED.store(true, Relaxed);
}

struct Saves {
    written: u32,
    armed_at: u64,
}

static SAVES: Mutex<Saves> = Mutex::new(Saves { written: 0, armed_at: 0 });

/// After the title's present of `frame` and the host's: the frame's
/// ordinals, the flash detector, the keys, a save, the toggle's frames.
pub(crate) fn presented(frame: u64) {
    let Some(c) = config() else { return };
    let host_present = crate::host::started();
    {
        let mut frames = lock(&FRAMES);
        let into = if TOGGLE.load(Relaxed) { &mut frames.toggle } else { &mut frames.ring };
        let f = frame_in(into, frame);
        f.present = Some(PRESENT_AT.load(Relaxed));
        f.host_present = Some(host_present);
        // Also where no watched execution is submitted (`submitted` trims
        // too): the ring holds the frames kept and the one in hand.
        while frames.ring.len() > RING_FRAMES + 1 {
            frames.ring.pop_front();
        }
    }
    // What was left on lists never submitted.
    {
        let mut pending = lock(&PENDING);
        if let Some(p) = pending.as_mut() {
            let mut lost = 0;
            p.retain(|_, v| {
                let old = v.last().is_none_or(|e| e.record_frame + GIVE_UP < frame);
                lost += if old { v.len() as u64 } else { 0 };
                !old
            });
            add(at::PENDING_LOST, lost);
        }
    }
    // geneva: a file named `record` in the folder the records go to ([`base`]) asks for the
    // toggle as F8 does, and is removed: for a run nobody sits at, where the window may not
    // have the focus the key needs (`crate::capture`'s file `now` is the same for a capture).
    if std::fs::remove_file(base().join("record")).is_ok() {
        TOGGLE_ASKED.store(true, Relaxed);
    }
    if TOGGLE_ASKED.swap(false, Relaxed) {
        if TOGGLE.load(Relaxed) {
            toggle_off(frame, "F8");
        } else {
            toggle_on(c, frame);
        }
    }
    let flash = if c.flash { flash_poll() } else { None };
    if let Some((at_frame, blocks, score)) = flash {
        TRIGGERS[0].fetch_add(1, Relaxed);
        trigger(frame, format!("a flash in frame {at_frame} ({blocks} blocks, score {score:.3}), found at the present of frame {frame}"), at_frame);
    }
    if TOGGLE.load(Relaxed) {
        close_toggle_frames(frame);
        let written = SESSION_WRITTEN.load(Relaxed);
        if written > c.session_cap {
            toggle_off(frame, "the session's bytes on disk reached record_toggle_gb");
        }
    }
}

fn trigger(frame: u64, why: String, named: u64) {
    let allowed = {
        let mut s = lock(&SAVES);
        let ok = !TOGGLE.load(Relaxed) && s.written < MOST_SAVES && frame >= s.armed_at;
        if ok {
            s.written += 1;
            s.armed_at = frame + REARM;
        }
        ok.then_some(s.written)
    };
    match allowed {
        Some(n) => save(frame, named, n, &why),
        None => {
            if TRIGGERS[1].fetch_add(1, Relaxed) < 16 {
                tracing::debug!("pass recorder: {why}; not saved (no saves left, not re-armed, or continuous recording on)");
            }
        }
    }
}

/// The folder records go under: the run's capture folder, else the data
/// folder, else the working folder.
fn base() -> PathBuf {
    crate::capture::folder()
        .cloned()
        .or_else(|| larp_core::config::active().data_dir.clone().map(std::path::PathBuf::into_os_string).map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
}

// ----------------------------------------------------------------------------
// The writer

enum Job {
    /// A file: an optional PRB1 header, then the bytes.
    Write(PathBuf, Option<[u32; 5]>, Vec<u8>),
    Append(PathBuf, String),
}
